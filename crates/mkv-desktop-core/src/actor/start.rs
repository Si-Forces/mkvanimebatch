//! Run start and Stop teardown state machine driven by the Desktop Core actor.

use super::{Core, CoreHandle, Msg, Outcome, Publisher, Reply, ScanReply, ScanView};
use crate::control::{Launcher, StopTarget};
use crate::coordinator::{preflight, Captured, Phase};
use crate::inspection::Inspector;
use crate::log::error_line;
use crate::telemetry::Sampler;
use mkv_core::log_line::LogLine;
use mkv_core::pipeline::PipelineMode;
use mkv_core::request::{BatchRequest, EffectiveSettings};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Resolving,
    Scanning,
    Launching,
    Launched,
}

pub(super) struct RunState {
    pub(super) attempt: u64,
    pub(super) mode: PipelineMode,
    pub(super) phase: Phase,
    pub(super) step: Step,
    pub(super) request: BatchRequest,
    pub(super) captured: Captured,
    pub(super) settings: Option<EffectiveSettings>,
    pub(super) job_id: Option<u64>,
    pub(super) inspection: Option<u64>,
    pub(super) run_reply: Option<Reply>,
    pub(super) stop_issued: bool,
}

pub const RUN_BUSY: &str = "A job is already running or stopping. Wait for it to finish.";
pub const RUN_SCANNING: &str = "The folder is being scanned; a batch can start once the scan ends.";
const INSPECTION_FAILED: &str = "Input inspection failed; job was not started.";
const STOP_REQUESTED: &str = "Stop requested; waiting for shutdown.";

impl<P: Publisher, I: Inspector, L: Launcher, S: Sampler> Core<P, I, L, S> {
    pub(super) fn current(&mut self, attempt: u64) -> Option<&mut RunState> {
        self.run.as_mut().filter(|r| r.attempt == attempt)
    }

    pub(super) fn start_over(&self, attempt: u64) -> bool {
        self.run
            .as_ref()
            .is_none_or(|r| r.attempt != attempt || r.phase == Phase::Stopping)
    }

    pub(super) fn run_job_is(&self, job_id: u64) -> bool {
        self.run.as_ref().is_some_and(|r| r.job_id == Some(job_id))
    }

    pub(super) fn run_batch(&mut self, mode: PipelineMode, reply: Reply) {
        if self.busy() {
            return self.answer_run(mode, reply, Err(RUN_BUSY.into()));
        }
        let state = self.mode(mode);
        match state.scan {
            ScanView::Idle => {}
            ScanView::Scanning { .. } => {
                return self.answer_run(mode, reply, Err(RUN_SCANNING.into()))
            }
            ScanView::Failed { .. } => {
                return self.answer_run(mode, reply, Err(INSPECTION_FAILED.into()))
            }
        }
        let unflagged = state.draft.invalid.take().is_some();
        let mut request = match state.draft.request(mode) {
            Ok(request) => request,
            Err((field, error)) => {
                state.draft.invalid = Some(field);
                self.dirty = true;
                return self.answer_run(mode, reply, Err(error));
            }
        };
        let captured = Captured::of(&state.queue);
        let languages = &self.last_published.languages.active;
        request.languages.subtitle.clone_from(&languages.subtitle);
        if mode == PipelineMode::Remux {
            request.languages.video.clone_from(&languages.video);
            request.languages.audio.clone_from(&languages.audio);
        }
        self.dirty |= unflagged;
        self.set_outcome(mode, None);
        self.attempt += 1;
        let attempt = self.attempt;
        self.run = Some(RunState {
            attempt,
            mode,
            phase: Phase::Starting,
            step: Step::Resolving,
            request: request.clone(),
            captured,
            settings: None,
            job_id: None,
            inspection: None,
            run_reply: Some(reply),
            stop_issued: false,
        });
        self.dirty = true;
        let launcher = Arc::clone(&self.launcher);
        self.spawn_msg(
            async move { launcher.resolve(request).await },
            move |result| Msg::RequestResolved { attempt, result },
        );
        self.flush();
    }

    fn answer_run(&mut self, mode: PipelineMode, reply: Reply, answer: Result<bool, String>) {
        if let Err(error) = &answer {
            self.log(mode, &[error_line(error)]);
        }
        self.answer(reply, answer);
    }

    pub(super) fn request_resolved(
        &mut self,
        attempt: u64,
        result: Result<EffectiveSettings, String>,
    ) {
        let Some(run) = self.current(attempt) else {
            return;
        };
        if run.phase == Phase::Stopping {
            return;
        }
        match result {
            Err(error) => self.finish_start(Outcome::Failed, Err(error)),
            Ok(settings) => {
                run.step = Step::Scanning;
                run.settings = Some(settings);
                let mode = run.mode;
                let path = run.request.input_dir.to_string_lossy().into_owned();
                let no_cache = run.request.no_cache == Some(true);
                self.dirty = true;
                let cleared = self.mode(mode).log.clear();
                self.publisher.logs(&cleared);
                self.flush();
                self.scan(mode, path, no_cache, ScanReply::Preflight(attempt));
            }
        }
    }

    pub(super) fn preflight_scanned(&mut self, attempt: u64, answer: Result<bool, String>) {
        let Some(run) = self.run.as_mut().filter(|r| r.attempt == attempt) else {
            return;
        };
        if run.phase == Phase::Stopping {
            return;
        }
        if answer != Ok(true) {
            return self.finish_start(Outcome::Failed, Err(INSPECTION_FAILED.into()));
        }
        let queue = match run.mode {
            PipelineMode::Remux => &self.remux.queue,
            PipelineMode::Extract => &self.extract.queue,
        };
        let batch = match preflight(run.mode, &run.captured, queue) {
            Ok(batch) => batch,
            Err(error) => return self.finish_start(Outcome::Failed, Err(error)),
        };
        let Some(inbox) = self.inbox.upgrade() else {
            return;
        };
        let sink = CoreHandle(inbox).job_sink();
        run.request.selected_items = Some(batch.selected_items);
        run.request.assignments = batch.assignments;
        run.step = Step::Launching;
        let request = run.request.clone();
        let launcher = Arc::clone(&self.launcher);
        self.spawn_msg(
            async move { launcher.launch(request, sink).await },
            move |result| Msg::Launched { attempt, result },
        );
    }

    pub(super) fn launched(&mut self, attempt: u64, result: Result<u64, String>) {
        let Some(run) = self.current(attempt) else {
            return;
        };
        let job_id = match result {
            Ok(job_id) => job_id,
            Err(error) => return self.finish_start(Outcome::Failed, Err(error)),
        };
        run.job_id = Some(job_id);
        run.step = Step::Launched;
        let reply = run.run_reply.take();
        if run.phase == Phase::Starting {
            run.phase = Phase::Running;
        } else {
            // Stop arrived while launching; tear down now that we have the job ID.
            self.issue_stop(attempt);
        }
        self.dirty = true;
        if let Some(reply) = reply {
            self.answer(reply, Ok(true));
        }
    }

    pub(super) fn stop_batch(&mut self, mode: PipelineMode, reply: Reply) {
        let owned = self
            .run
            .as_ref()
            .filter(|r| r.mode == mode)
            .map(|r| (r.attempt, r.phase, r.step));
        let Some((attempt, phase, step)) = owned else {
            return self.answer(reply, Ok(false));
        };
        if phase == Phase::Running {
            self.log(mode, &[LogLine::note(STOP_REQUESTED)]);
        }
        self.stop_waiters.push((attempt, reply));
        if phase != Phase::Stopping {
            if let Some(run) = self.current(attempt) {
                run.phase = Phase::Stopping;
            }
            self.dirty = true;
            if step != Step::Launching {
                self.issue_stop(attempt);
            }
        }
        self.flush();
    }

    fn issue_stop(&mut self, attempt: u64) {
        let Some(run) = self.current(attempt) else {
            return;
        };
        run.stop_issued = true;
        let mode = run.mode;
        let target = match run.job_id {
            Some(job_id) => StopTarget::Job(job_id),
            None => StopTarget::Start {
                inspection: run.inspection,
            },
        };
        let launcher = Arc::clone(&self.launcher);
        self.spawn_msg(async move { launcher.stop(target).await }, move |result| {
            Msg::StopSettled {
                attempt,
                mode,
                result,
            }
        });
    }

    pub(super) fn stop_settled(
        &mut self,
        attempt: u64,
        mode: PipelineMode,
        result: Result<(), String>,
    ) {
        if let Err(error) = &result {
            self.log(mode, &[error_line(error)]);
        }
        let waiters = self.take_stop_waiters(attempt);
        let step = self.current(attempt).map(|r| r.step);
        match (step, &result) {
            (Some(Step::Resolving | Step::Scanning), _) => {
                // Leave scanning state clean even if the cancelled scan task finishes later.
                if matches!(self.state(mode).scan, ScanView::Scanning { .. }) {
                    self.mode(mode).scan = ScanView::Idle;
                    self.touch(mode);
                }
                self.finish_start(Outcome::Cancelled, Ok(false));
            }
            (Some(Step::Launched), Ok(())) => {
                self.finish_start(Outcome::Failed, Ok(true));
            }
            (Some(Step::Launched), Err(_)) => {
                if let Some(run) = self.current(attempt) {
                    run.stop_issued = false;
                    run.phase = Phase::Running;
                }
                self.dirty = true;
            }
            _ => {}
        }
        self.flush();
        let answer = result.map(|()| true);
        for reply in waiters {
            let _ = reply.send(answer.clone());
        }
    }

    fn take_stop_waiters(&mut self, attempt: u64) -> Vec<Reply> {
        let (stops, rest) = std::mem::take(&mut self.stop_waiters)
            .into_iter()
            .partition::<Vec<_>, _>(|(waiting, _)| *waiting == attempt);
        self.stop_waiters = rest;
        stops.into_iter().map(|(_, reply)| reply).collect()
    }

    pub(super) fn finish_start(&mut self, outcome: Outcome, run_answer: Result<bool, String>) {
        let Some(run) = self.run.take() else {
            return;
        };
        self.dirty = true;
        self.set_outcome(run.mode, Some(outcome));
        let stops = if run.stop_issued {
            Vec::new()
        } else {
            self.take_stop_waiters(run.attempt)
        };
        self.flush();
        if let Some(reply) = run.run_reply {
            self.answer_run(run.mode, reply, run_answer);
        }
        for reply in stops {
            let _ = reply.send(Ok(true));
        }
    }
}
