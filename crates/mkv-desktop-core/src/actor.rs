//! Desktop Core actor: owns per-mode queues, settings drafts, run logs, active job state,
//! and publishes whole `ViewState` snapshots through `Publisher` at most once per 66 ms.

use crate::control::{
    EngineLauncher, InspectCacheState, Launcher, ScanState, INSPECTION_CANCELLED,
    INSPECTION_SUPERSEDED,
};
use crate::coordinator::Phase;
use crate::draft::{DraftChanges, SettingsDraft, StepField};
use crate::inspection::{EngineInspector, Inspector};
use crate::inspector::{
    initial_subtitle_language, inspected_row, inspector_view, subtitle_assignment, InspectorView,
    SubtitleFields,
};
use crate::job::{DirectoryIdentity, JobDone, JobSink, JobStarted, JobState};
use crate::language::LanguageStore;
pub use crate::language::LanguageView;
use crate::log::{error_line, LogBatch, LogView, RunLog};
use crate::presentation::{
    batch, batch_clock, chips, controls, count_text, empty_list, filter_counts, library,
    list_crumbs, list_title, progress_segments, Chips, Controls, EmptyList, Filters, Hold,
    LibraryEntry, Progress,
};
use crate::queue::{Direction, Queue, Row};
use crate::snapshot::JobSnapshot;
use crate::telemetry::{EngineSampler, Sampler, TelemetryData, TelemetryView};
use mkv_core::assets::{AssetsSubtitles, MatchedSubtitles};
use mkv_core::language::LanguagePreferences;
use mkv_core::log_line::{LogKind, LogLine};
use mkv_core::manifest::InspectionManifest;
use mkv_core::pipeline::{JobEvent, PipelineMode};
use mkv_core::request::EffectiveSettings;
use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant as StdInstant};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

mod start;
mod timers;
use start::{RunState, Step};
pub use start::{RUN_BUSY, RUN_SCANNING};
use timers::Telemetry;

const PUBLISH_INTERVAL: Duration = Duration::from_millis(66);

pub trait Publisher: Send + 'static {
    fn state(&self, state: &ViewState);
    fn logs(&self, batch: &LogBatch);
}

#[derive(Debug, Clone, PartialEq)]
pub enum Intent {
    OpenLanguages,
    EditLanguages(LanguagePreferences),
    SaveLanguages,
    CancelLanguages,
    DismissLanguageWarning,
    ScanDirectory {
        mode: PipelineMode,
        path: String,
        no_cache: bool,
    },
    SetSelected {
        mode: PipelineMode,
        id: String,
        selected: bool,
    },
    SetAllSelected {
        mode: PipelineMode,
        selected: bool,
    },
    Reorder {
        mode: PipelineMode,
        id: String,
        direction: Direction,
    },
    /// A new or replaced file gets its language from the filename or subtitle preference.
    /// Only edits to the same path apply `language` and `custom_language` from the form.
    AssignSubtitle {
        mode: PipelineMode,
        id: String,
        path: String,
        language: String,
        custom_language: String,
        title: String,
        offset: String,
    },
    ClearTrack {
        mode: PipelineMode,
        id: String,
    },
    EditDraft {
        mode: PipelineMode,
        changes: DraftChanges,
    },
    StepDraft {
        mode: PipelineMode,
        field: StepField,
        direction: Direction,
    },
    SetPreset {
        mode: PipelineMode,
        preset: String,
    },
    Run {
        mode: PipelineMode,
    },
    Stop {
        mode: PipelineMode,
    },
    ClearCache {
        mode: PipelineMode,
    },
    Inspect {
        mode: PipelineMode,
        id: Option<String>,
    },
    ViewVisible {
        visible: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ViewState {
    pub languages: LanguageView,
    pub seq: u64,
    pub run: RunView,
    pub busy: bool,
    pub chips: Chips,
    pub remux: ModeView,
    pub extract: ModeView,
    pub telemetry: Option<TelemetryView>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunView {
    pub phase: Phase,
    pub mode: Option<PipelineMode>,
    pub settings: Option<EffectiveSettings>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Cancelled,
    Failed,
}

impl Outcome {
    fn of_code(code: i32) -> Self {
        match code {
            0 => Self::Done,
            -1 => Self::Cancelled,
            _ => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModeView {
    pub directory: Option<DirectoryIdentity>,
    pub scan: ScanView,
    pub rows: Arc<Vec<Row>>,
    pub draft: SettingsDraft,
    pub outcome: Option<Outcome>,
    pub title: String,
    pub crumbs: Vec<String>,
    pub count_text: String,
    pub clock: String,
    pub progress: Progress,
    pub filters: Filters,
    pub selected_count: usize,
    pub total_count: usize,
    pub library: Vec<LibraryEntry>,
    pub empty: Option<EmptyList>,
    pub inspector: Option<InspectorView>,
    pub controls: Controls,
}

impl ViewState {
    pub fn new(defaults: EffectiveSettings) -> Self {
        let mut state = Self {
            languages: LanguageView::default(),
            seq: 0,
            run: RunView::default(),
            busy: false,
            chips: Chips::default(),
            remux: ModeState::new(PipelineMode::Remux).view(None, StdInstant::now()),
            extract: ModeState::new(PipelineMode::Extract).view(None, StdInstant::now()),
            telemetry: None,
        };
        state.lay_controls(&Hold::default(), None, &defaults);
        state
    }

    fn lay_controls(
        &mut self,
        hold: &Hold,
        batch: Option<&EffectiveSettings>,
        defaults: &EffectiveSettings,
    ) {
        self.remux.controls = controls(PipelineMode::Remux, &self.remux, hold);
        self.extract.controls = controls(PipelineMode::Extract, &self.extract, hold);
        self.chips = chips(hold.busy, batch, defaults);
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum ScanView {
    #[default]
    Idle,
    Scanning {
        directory: String,
    },
    Failed {
        directory: String,
    },
}

type Reply = oneshot::Sender<Result<bool, String>>;

enum ScanReply {
    Intent(Reply),
    Preflight(u64),
}

enum Msg {
    GetState(oneshot::Sender<ViewState>),
    GetLog(PipelineMode, oneshot::Sender<LogView>),
    Dispatch(Intent, Reply),
    AssetsInspected {
        token: u64,
        assets: AssetsSubtitles,
    },
    Inspected {
        mode: PipelineMode,
        token: u64,
        reply: ScanReply,
        result: Result<(InspectionManifest, DirectoryIdentity), String>,
    },
    JobStarted(JobStarted),
    JobEvent {
        job_id: u64,
        event: JobEvent,
    },
    Logs {
        mode: PipelineMode,
        lines: Vec<LogLine>,
    },
    Done(JobDone),
    RequestResolved {
        attempt: u64,
        result: Result<EffectiveSettings, String>,
    },
    Launched {
        attempt: u64,
        result: Result<u64, String>,
    },
    StopSettled {
        attempt: u64,
        mode: PipelineMode,
        result: Result<(), String>,
    },
    CacheCleared {
        mode: PipelineMode,
        result: Result<(), String>,
        reply: Reply,
    },
    Sampled(Result<TelemetryData, String>),
}

#[derive(Clone)]
pub struct CoreHandle(mpsc::UnboundedSender<Msg>);

impl CoreHandle {
    fn send(&self, msg: Msg) {
        let _ = self.0.send(msg);
    }

    fn ask<T: Send + 'static>(
        &self,
        msg: impl FnOnce(oneshot::Sender<T>) -> Msg,
    ) -> impl Future<Output = Result<T, String>> + Send + 'static {
        let (reply, answer) = oneshot::channel();
        self.send(msg(reply));
        async move {
            answer
                .await
                .map_err(|_| "The Desktop Core is not running.".to_string())
        }
    }

    pub(crate) fn job_sink(&self) -> ActorSink {
        ActorSink {
            core: self.clone(),
            job: OnceLock::new(),
        }
    }

    pub fn state(&self) -> impl Future<Output = Result<ViewState, String>> + Send + 'static {
        self.ask(Msg::GetState)
    }

    pub fn log(
        &self,
        mode: PipelineMode,
    ) -> impl Future<Output = Result<LogView, String>> + Send + 'static {
        self.ask(move |reply| Msg::GetLog(mode, reply))
    }

    pub fn dispatch(
        &self,
        intent: Intent,
    ) -> impl Future<Output = Result<bool, String>> + Send + 'static {
        let answer = self.ask(|reply| Msg::Dispatch(intent, reply));
        async move { answer.await? }
    }
}

pub struct ActorSink {
    core: CoreHandle,
    job: OnceLock<(u64, PipelineMode)>,
}

impl JobSink for ActorSink {
    fn started(&self, job: &JobStarted) {
        let _ = self.job.set((job.job_id, job.mode));
        self.core.send(Msg::JobStarted(job.clone()));
    }

    fn event(&self, event: &JobEvent) {
        if let Some(&(job_id, _)) = self.job.get() {
            self.core.send(Msg::JobEvent {
                job_id,
                event: event.clone(),
            });
        }
    }

    fn logs(&self, lines: &[LogLine]) {
        if let Some(&(_, mode)) = self.job.get() {
            self.core.send(Msg::Logs {
                mode,
                lines: lines.to_vec(),
            });
        }
    }

    fn done(&self, done: &JobDone) {
        self.core.send(Msg::Done(done.clone()));
    }
}

struct ModeState {
    queue: Queue,
    draft: SettingsDraft,
    log: RunLog,
    scan: ScanView,
    outcome: Option<Outcome>,
    inspected: Option<String>,
    token: u64,
    changed: bool,
}

impl ModeState {
    fn new(mode: PipelineMode) -> Self {
        Self {
            queue: Queue::new(mode),
            draft: SettingsDraft::new(mode),
            log: RunLog::new(mode),
            scan: ScanView::Idle,
            outcome: None,
            inspected: None,
            token: 0,
            changed: false,
        }
    }

    fn view(&self, job: Option<(&JobSnapshot, StdInstant)>, now: StdInstant) -> ModeView {
        let rows = self
            .queue
            .rows(job.map(|(job, _)| job), self.draft.preview_bitrate(), now);
        let batch = job.and_then(|(job, started_at)| batch(job, started_at, now));
        let directory = self.queue.directory();
        let directory_str = directory.map(DirectoryIdentity::as_str);
        // A scan can fail while the queue still belongs to the last successful scan.
        let header_dir = match &self.scan {
            ScanView::Idle => directory_str,
            ScanView::Scanning { directory } | ScanView::Failed { directory } => {
                Some(directory.as_str())
            }
        };
        ModeView {
            directory: directory.cloned(),
            scan: self.scan.clone(),
            draft: self.draft.clone(),
            outcome: self.outcome,
            title: list_title(header_dir),
            crumbs: list_crumbs(header_dir),
            count_text: count_text(&self.scan, &rows, batch.as_ref()),
            clock: batch_clock(batch.as_ref()),
            progress: progress_segments(&rows, batch.as_ref()),
            filters: filter_counts(&rows),
            selected_count: rows.iter().filter(|row| row.selected).count(),
            total_count: rows.len(),
            library: library(directory_str, &rows),
            empty: empty_list(directory_str, &self.scan, &rows),
            rows: Arc::new(rows),
            inspector: None,
            controls: Controls::default(),
        }
    }
}

pub struct Ports<I, L, S> {
    pub inspector: I,
    pub launcher: L,
    pub sampler: S,
    pub languages: Box<dyn LanguageStore>,
}

impl Ports<EngineInspector, EngineLauncher, EngineSampler> {
    pub fn engine(
        scan: Arc<ScanState>,
        cache: InspectCacheState,
        job: JobState,
        languages: impl LanguageStore,
    ) -> Self {
        Self {
            inspector: EngineInspector {
                scan: Arc::clone(&scan),
                cache: cache.clone(),
            },
            launcher: EngineLauncher { job, scan, cache },
            sampler: EngineSampler::default(),
            languages: Box::new(languages),
        }
    }
}

pub struct Core<P, I, L, S> {
    publisher: P,
    inspector: Arc<I>,
    launcher: Arc<L>,
    sampler: Arc<S>,
    runtime: Handle,
    inbox: mpsc::WeakUnboundedSender<Msg>,
    remux: ModeState,
    extract: ModeState,
    next_scan_id: u64,
    assets_token: u64,
    languages: LanguageView,
    language_store: Box<dyn LanguageStore>,
    snapshot: Option<JobSnapshot>,
    job_started_at: Option<Instant>,
    active: bool,
    run: Option<RunState>,
    attempt: u64,
    stop_waiters: Vec<(u64, Reply)>,
    defaults: EffectiveSettings,
    telemetry: Telemetry,
    dirty: bool,
    last_published: ViewState,
    last_published_at: Option<Instant>,
}

const SCAN_REFUSED: &str = "A batch is running; its folder cannot be scanned until it ends.";
const SCAN_STARTING: &str = "A batch is starting; no folder can be scanned until it has started.";
const CACHE_CLEARED: &str = "Persistent inspection cache cleared.";
const DRAFT_REFUSED: &str = "A batch is running; the settings are locked until it ends.";

impl<P: Publisher, I: Inspector, L: Launcher, S: Sampler> Core<P, I, L, S> {
    pub fn spawn(runtime: Handle, publisher: P, ports: Ports<I, L, S>) -> CoreHandle {
        let defaults = EffectiveSettings::defaults();
        let (inbox_tx, inbox) = mpsc::unbounded_channel();
        let languages = LanguageView::load(ports.languages.as_ref());
        let mut last_published = ViewState::new(defaults.clone());
        last_published.languages = languages.clone();
        let core = Core {
            publisher,
            inspector: Arc::new(ports.inspector),
            launcher: Arc::new(ports.launcher),
            sampler: Arc::new(ports.sampler),
            runtime: runtime.clone(),
            inbox: inbox_tx.downgrade(),
            remux: ModeState::new(PipelineMode::Remux),
            extract: ModeState::new(PipelineMode::Extract),
            next_scan_id: 0,
            assets_token: 0,
            languages,
            language_store: ports.languages,
            snapshot: None,
            job_started_at: None,
            active: false,
            run: None,
            attempt: 0,
            stop_waiters: Vec::new(),
            last_published,
            defaults,
            telemetry: Telemetry::default(),
            dirty: false,
            last_published_at: None,
        };
        runtime.spawn(core.run(inbox));
        CoreHandle(inbox_tx)
    }

    async fn run(mut self, mut inbox: mpsc::UnboundedReceiver<Msg>) {
        let tick = tokio::time::sleep(Duration::ZERO);
        tokio::pin!(tick);
        let mut armed = false;
        let poll = tokio::time::sleep(Duration::ZERO);
        tokio::pin!(poll);
        self.restart_telemetry();
        loop {
            let poll_at = self.telemetry.poll_at;
            if let Some(at) = poll_at.filter(|&at| poll.deadline() != at) {
                poll.as_mut().reset(at);
            }
            tokio::select! {
                biased;
                msg = inbox.recv() => match msg {
                    Some(msg) => self.handle(msg),
                    None => break,
                },
                () = &mut tick, if armed => armed = false,
                () = &mut poll, if poll_at.is_some() => {}
            }
            self.follow_busy();
            self.poll_if_due();
            if self.dirty {
                let due = self
                    .last_published_at
                    .map_or_else(Instant::now, |at| at + PUBLISH_INTERVAL);
                if due <= Instant::now() {
                    self.publish();
                    armed = false;
                } else if !armed || tick.deadline() != due {
                    tick.as_mut().reset(due);
                    armed = true;
                }
            }
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::GetState(reply) => {
                let _ = reply.send(self.last_published.clone());
            }
            Msg::GetLog(mode, reply) => {
                let _ = reply.send(self.state(mode).log.view());
            }
            Msg::Dispatch(intent, reply) => self.dispatch(intent, reply),
            Msg::Inspected {
                mode,
                token,
                reply,
                result,
            } => self.inspected(mode, token, reply, result),
            Msg::AssetsInspected { token, assets } => {
                if self.assets_token == token {
                    self.remux.queue.set_assets(Some(assets));
                    self.touch(PipelineMode::Remux);
                }
            }
            Msg::JobStarted(job) => {
                if let Some(run) = self.run.as_mut().filter(|r| r.step == Step::Launching) {
                    run.job_id = Some(job.job_id);
                }
                self.touch_job();
                self.snapshot = Some(job.snapshot());
                self.job_started_at = Some(Instant::now());
                self.active = true;
                self.touch_job();
            }
            Msg::JobEvent { job_id, event } => {
                if let Some(snapshot) = self.snapshot.as_mut().filter(|s| s.job_id == job_id) {
                    snapshot.apply_at(&event, Instant::now().into_std());
                    self.touch_job();
                }
            }
            Msg::Logs { mode, lines } => self.log(mode, &lines),
            Msg::Done(done) => {
                let outcome = Outcome::of_code(done.code);
                if self
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s.job_id == done.job_id)
                {
                    self.active = false;
                    self.dirty = true;
                    self.set_outcome(done.mode, Some(outcome));
                }
                if self.run_job_is(done.job_id) {
                    self.finish_start(outcome, Ok(true));
                }
                self.flush();
            }
            Msg::RequestResolved { attempt, result } => self.request_resolved(attempt, result),
            Msg::Launched { attempt, result } => self.launched(attempt, result),
            Msg::StopSettled {
                attempt,
                mode,
                result,
            } => self.stop_settled(attempt, mode, result),
            Msg::CacheCleared {
                mode,
                result,
                reply,
            } => {
                let line = match &result {
                    Ok(()) => LogLine::new(LogKind::Cache, CACHE_CLEARED),
                    Err(error) => error_line(error),
                };
                self.log(mode, &[line]);
                self.answer(reply, result.map(|()| true));
            }
            Msg::Sampled(result) => self.sampled(result),
        }
    }

    fn mode(&mut self, mode: PipelineMode) -> &mut ModeState {
        match mode {
            PipelineMode::Remux => &mut self.remux,
            PipelineMode::Extract => &mut self.extract,
        }
    }

    fn state(&self, mode: PipelineMode) -> &ModeState {
        match mode {
            PipelineMode::Remux => &self.remux,
            PipelineMode::Extract => &self.extract,
        }
    }

    fn log(&mut self, mode: PipelineMode, lines: &[LogLine]) {
        let batch = self.mode(mode).log.push(lines);
        self.publisher.logs(&batch);
    }

    fn touch(&mut self, mode: PipelineMode) {
        self.mode(mode).changed = true;
        self.dirty = true;
    }

    fn touch_job(&mut self) {
        self.dirty = true;
        if let Some(mode) = self.snapshot.as_ref().map(|s| s.mode) {
            self.touch(mode);
        }
    }

    fn flush(&mut self) {
        if self.dirty {
            self.publish();
        }
    }

    fn answer(&mut self, reply: Reply, answer: Result<bool, String>) {
        self.flush();
        let _ = reply.send(answer);
    }

    fn spawn_msg<T: Send + 'static>(
        &self,
        task: impl Future<Output = T> + Send + 'static,
        msg: impl FnOnce(T) -> Msg + Send + 'static,
    ) {
        let inbox = self.inbox.clone();
        self.runtime.spawn(async move {
            let value = task.await;
            if let Some(inbox) = inbox.upgrade() {
                let _ = inbox.send(msg(value));
            }
        });
    }

    fn dispatch(&mut self, intent: Intent, reply: Reply) {
        match intent {
            Intent::DismissLanguageWarning => {
                let dismissed = self.languages.warning.take().is_some();
                self.dirty |= dismissed;
                self.answer(reply, Ok(dismissed));
            }
            Intent::OpenLanguages
            | Intent::EditLanguages(_)
            | Intent::SaveLanguages
            | Intent::CancelLanguages => {
                if self.busy() {
                    return self.answer(reply, Err(DRAFT_REFUSED.into()));
                }
                let view = &mut self.languages;
                match intent {
                    Intent::OpenLanguages if view.pending.is_none() => {
                        view.pending = Some(view.active.clone());
                    }
                    Intent::EditLanguages(prefs) if view.pending.is_some() => {
                        view.pending = Some(prefs);
                    }
                    Intent::SaveLanguages | Intent::CancelLanguages => {
                        let Some(pending) = view.pending.take() else {
                            return self.answer(reply, Ok(false));
                        };
                        let previous_subtitle = view.active.subtitle.clone();
                        if view.close(
                            pending,
                            intent == Intent::SaveLanguages,
                            self.language_store.as_ref(),
                        ) {
                            self.remux.queue.set_languages(&view.active);
                            self.remux.changed = true;
                            if view.active.subtitle != previous_subtitle {
                                self.extract.queue.set_languages(&view.active);
                                self.extract.changed = true;
                            }
                        }
                    }
                    _ => return self.answer(reply, Ok(false)),
                }
                self.dirty = true;
                self.answer(reply, Ok(true));
            }
            Intent::ScanDirectory {
                mode,
                path,
                no_cache,
            } => self.scan(mode, path, no_cache, ScanReply::Intent(reply)),
            Intent::Run { mode } => self.run_batch(mode, reply),
            Intent::Stop { mode } => self.stop_batch(mode, reply),
            Intent::ClearCache { mode } => {
                let inspector = Arc::clone(&self.inspector);
                self.spawn_msg(
                    async move { inspector.clear_cache().await },
                    move |result| Msg::CacheCleared {
                        mode,
                        result,
                        reply,
                    },
                );
            }
            Intent::Inspect { mode, id } => {
                let answer = Ok(self.inspect(mode, id));
                self.answer(reply, answer);
            }
            Intent::ViewVisible { visible } => {
                let _ = reply.send(Ok(self.view_visible(visible)));
            }
            Intent::EditDraft { mode, changes } => {
                let assets_changed = mode == PipelineMode::Remux
                    && changes
                        .assets_dir
                        .as_deref()
                        .is_some_and(|dir| dir.trim() != self.remux.draft.preview_assets_dir());
                let result = self.change_draft(mode, |draft| draft.edit(changes));
                if assets_changed && result == Ok(true) {
                    self.refresh_assets();
                    self.touch(mode);
                }
                let _ = reply.send(result);
            }
            Intent::StepDraft {
                mode,
                field,
                direction,
            } => {
                let defaults = self.defaults.clone();
                let _ = reply
                    .send(self.change_draft(mode, |draft| draft.step(field, direction, &defaults)));
            }
            Intent::SetPreset { mode, preset } => {
                let _ = reply.send(self.change_draft(mode, |draft| draft.set_preset(&preset)));
            }
            Intent::SetSelected { mode, id, selected } => {
                let answer = self.edit_queue(mode, |q| Ok(q.set_selected(&id, selected)));
                self.answer(reply, answer);
            }
            Intent::SetAllSelected { mode, selected } => {
                let answer = self.edit_queue(mode, |q| Ok(q.set_all_selected(selected)));
                self.answer(reply, answer);
            }
            Intent::Reorder {
                mode,
                id,
                direction,
            } => {
                let answer = self.edit_queue(mode, |q| Ok(q.reorder(&id, direction)));
                self.answer(reply, answer);
            }
            Intent::AssignSubtitle {
                mode,
                id,
                path,
                language,
                custom_language,
                title,
                offset,
            } => {
                let preferred = self.languages.active.subtitle.clone();
                let answer = self.edit_queue(mode, |q| {
                    if mode == PipelineMode::Extract {
                        return Err("Track Assignments are for remux only.".into());
                    }
                    let mut assignment = subtitle_assignment(
                        &id,
                        &path,
                        SubtitleFields {
                            language: &language,
                            custom_language: &custom_language,
                            title: &title,
                            offset: &offset,
                        },
                    );
                    if q.assignments()
                        .get(&id)
                        .is_none_or(|a| a.asset_path != assignment.asset_path)
                    {
                        assignment.language =
                            Some(initial_subtitle_language(&assignment.asset_path, preferred));
                    }
                    Ok(q.assign(assignment))
                });
                self.answer(reply, answer);
            }
            Intent::ClearTrack { mode, id } => {
                let answer = self.edit_queue(mode, |q| {
                    if mode == PipelineMode::Extract {
                        return Err("Track Assignments are for remux only.".into());
                    }
                    Ok(q.clear_assignment(&id))
                });
                self.answer(reply, answer);
            }
        }
    }

    fn busy(&self) -> bool {
        self.run.is_some() || self.active
    }

    fn edit_queue(
        &mut self,
        mode: PipelineMode,
        edit: impl FnOnce(&mut Queue) -> Result<bool, String>,
    ) -> Result<bool, String> {
        if self.busy() {
            return Err("A batch is running; the queue is locked until it ends.".into());
        }
        let state = self.mode(mode);
        if matches!(state.scan, ScanView::Scanning { .. }) {
            return Err("The folder is being scanned; the queue is locked until it ends.".into());
        }
        let changed = edit(&mut state.queue)?;
        if changed {
            self.touch(mode);
        }
        Ok(changed)
    }

    fn change_draft(
        &mut self,
        mode: PipelineMode,
        change: impl FnOnce(&mut SettingsDraft) -> Result<bool, String>,
    ) -> Result<bool, String> {
        if self.busy() {
            return Err(DRAFT_REFUSED.into());
        }
        let draft = &mut self.mode(mode).draft;
        let bitrate = draft.preview_bitrate().to_owned();
        let changed = change(draft)?;
        if draft.preview_bitrate() != bitrate {
            self.touch(mode);
        }
        self.dirty |= changed;
        Ok(changed)
    }

    fn refresh_assets(&mut self) {
        self.assets_token += 1;
        let token = self.assets_token;
        let dir = self.remux.draft.preview_assets_dir();
        if dir.is_empty() {
            self.remux
                .queue
                .set_assets(Some(AssetsSubtitles::default()));
            return;
        }
        let releases = self.remux.queue.releases();
        if releases.is_empty() {
            return;
        }
        let inspector = Arc::clone(&self.inspector);
        let path = dir.into();
        self.remux.queue.set_assets(None);
        self.spawn_msg(
            async move { inspector.inspect_assets_subtitles(path, releases).await },
            move |assets| Msg::AssetsInspected { token, assets },
        );
    }

    fn inspect(&mut self, mode: PipelineMode, id: Option<String>) -> bool {
        let job = self.snapshot.as_ref().filter(|s| s.mode == mode);
        let state = self.state(mode);
        if let Some(id) = &id {
            let in_job = job.is_some_and(|job| job.items.contains_key(id));
            if !state.queue.contains(id) && !in_job {
                return false;
            }
        }
        if state.inspected == id {
            return false;
        }
        self.mode(mode).inspected = id;
        self.dirty = true;
        true
    }

    fn scan(&mut self, mode: PipelineMode, path: String, no_cache: bool, reply: ScanReply) {
        if let Some(refusal) = self.scan_refusal(mode, &reply) {
            return self.reply_scan(reply, Err(refusal.into()));
        }
        let state = self.mode(mode);
        state.token += 1;
        let token = state.token;
        let path = path.trim().to_string();
        if path.is_empty() {
            state.queue.reset();
            state.scan = ScanView::Idle;
            if mode == PipelineMode::Remux {
                self.assets_token += 1;
            }
            self.touch(mode);
            self.clear_snapshot(mode);
            return self.reply_scan(reply, Ok(false));
        }
        state.scan = ScanView::Scanning {
            directory: path.clone(),
        };
        self.touch(mode);
        self.next_scan_id += 1;
        let id = self.next_scan_id;
        if let ScanReply::Preflight(attempt) = reply {
            if let Some(run) = self.current(attempt) {
                run.inspection = Some(id);
            }
        }
        let inspection = self.inspector.inspect(id, path, no_cache);
        self.spawn_msg(inspection, move |result| Msg::Inspected {
            mode,
            token,
            reply,
            result,
        });
    }

    fn inspected(
        &mut self,
        mode: PipelineMode,
        token: u64,
        reply: ScanReply,
        result: Result<(InspectionManifest, DirectoryIdentity), String>,
    ) {
        let overtaken = match reply {
            ScanReply::Preflight(attempt) => self.start_over(attempt),
            ScanReply::Intent(_) => false,
        };
        let job_runs = matches!(reply, ScanReply::Intent(_)) && self.job_runs(mode);

        if self.state(mode).token != token {
            return self.reply_scan(reply, Ok(false));
        }
        let ScanView::Scanning { directory } = std::mem::take(&mut self.mode(mode).scan) else {
            // Stop already cleared this preflight scan.
            return self.reply_scan(reply, Ok(false));
        };
        if overtaken {
            self.touch(mode);
            return self.reply_scan(reply, Ok(false));
        }
        if job_runs {
            self.touch(mode);
            return self.reply_scan(reply, Err(SCAN_REFUSED.into()));
        }

        let answer = match result {
            Ok((mut manifest, dir)) => {
                // Extract uses only embedded tracks. Skip indexing and retaining external files.
                if mode == PipelineMode::Extract {
                    manifest.subtitle_candidates.clear();
                }
                let languages = self.languages.active.clone();
                let queue = &mut self.mode(mode).queue;
                queue.set_languages(&languages);
                queue.accept(manifest, dir);
                if mode == PipelineMode::Remux {
                    self.refresh_assets();
                }
                self.clear_snapshot(mode);
                Ok(true)
            }
            Err(error) => {
                self.mode(mode).scan = ScanView::Failed { directory };
                let line = scan_failure_line(&error);
                self.log(mode, &[line]);
                Ok(false)
            }
        };
        self.touch(mode);
        self.reply_scan(reply, answer);
    }

    fn scan_refusal(&self, mode: PipelineMode, reply: &ScanReply) -> Option<&'static str> {
        if matches!(reply, ScanReply::Preflight(_)) {
            None
        } else if self.run.as_ref().is_some_and(|r| r.step != Step::Launched) {
            Some(SCAN_STARTING)
        } else {
            self.job_runs(mode).then_some(SCAN_REFUSED)
        }
    }

    fn reply_scan(&mut self, reply: ScanReply, answer: Result<bool, String>) {
        match reply {
            ScanReply::Intent(reply) => self.answer(reply, answer),
            ScanReply::Preflight(attempt) => self.preflight_scanned(attempt, answer),
        }
    }

    fn job_runs(&self, mode: PipelineMode) -> bool {
        self.active && self.snapshot.as_ref().is_some_and(|s| s.mode == mode)
    }

    fn clear_snapshot(&mut self, mode: PipelineMode) {
        if !self.active && self.snapshot.as_ref().is_some_and(|s| s.mode == mode) {
            self.touch(mode);
            self.snapshot = None;
            self.job_started_at = None;
        }
    }

    fn mode_view(&self, mode: PipelineMode, now: StdInstant) -> ModeView {
        let job = self
            .snapshot
            .as_ref()
            .filter(|s| s.mode == mode)
            .zip(self.job_started_at.map(Instant::into_std));
        self.state(mode).view(job, now)
    }

    fn publish(&mut self) {
        let now = Instant::now().into_std();
        if std::mem::take(&mut self.remux.changed) {
            self.last_published.remux = self.mode_view(PipelineMode::Remux, now);
        }
        if std::mem::take(&mut self.extract.changed) {
            self.last_published.extract = self.mode_view(PipelineMode::Extract, now);
        }
        self.last_published.seq += 1;
        self.last_published.run = self
            .run
            .as_ref()
            .map_or_else(RunView::default, |run| RunView {
                phase: run.phase,
                mode: Some(run.mode),
                settings: run.settings.clone(),
            });
        self.last_published.busy = self.busy();
        self.last_published.languages.clone_from(&self.languages);
        self.last_published
            .telemetry
            .clone_from(&self.telemetry.view);
        self.last_published
            .remux
            .draft
            .clone_from(&self.remux.draft);
        self.last_published
            .extract
            .draft
            .clone_from(&self.extract.draft);

        let owner = self.run.as_ref().map(|r| r.mode).or_else(|| {
            self.snapshot
                .as_ref()
                .filter(|_| self.active)
                .map(|s| s.mode)
        });
        let hold = Hold {
            owner,
            stopping: self
                .run
                .as_ref()
                .is_some_and(|r| r.phase == Phase::Stopping),
            busy: self.busy(),
        };
        let batch = self
            .run
            .as_ref()
            .and_then(|r| r.settings.as_ref())
            .or_else(|| {
                self.snapshot
                    .as_ref()
                    .filter(|_| self.active)
                    .map(|s| &s.effective_settings)
            });
        self.last_published
            .lay_controls(&hold, batch, &self.defaults);
        self.last_published.remux.inspector = self.inspector(PipelineMode::Remux);
        self.last_published.extract.inspector = self.inspector(PipelineMode::Extract);
        self.dirty = false;
        self.last_published_at = Some(Instant::now());
        self.publisher.state(&self.last_published);
    }

    fn inspector(&self, mode: PipelineMode) -> Option<InspectorView> {
        let state = self.state(mode);
        let view = match mode {
            PipelineMode::Remux => &self.last_published.remux,
            PipelineMode::Extract => &self.last_published.extract,
        };
        let (at, row) = inspected_row(&view.rows, state.inspected.as_deref())?;
        let job_error = self
            .snapshot
            .as_ref()
            .filter(|s| s.mode == mode)
            .and_then(|s| s.items.get(&row.id))
            .and_then(|item| item.error.as_deref());
        let (entry, matched_subs) = state.queue.entry_with_subtitles(&row.id).unzip();
        Some(inspector_view(
            mode == PipelineMode::Remux,
            &view.draft,
            at,
            row,
            entry,
            job_error,
            state.queue.assignments().get(&row.id).cloned(),
            matched_subs.unwrap_or(&MatchedSubtitles::default()),
            state.queue.assets_pending(),
            state.queue.release_candidates(&row.release),
            &self.languages.active,
        ))
    }

    fn set_outcome(&mut self, mode: PipelineMode, outcome: Option<Outcome>) {
        let state = self.mode(mode);
        if state.outcome != outcome {
            state.outcome = outcome;
            self.touch(mode);
        }
    }
}

fn scan_failure_line(error: &str) -> LogLine {
    if error == INSPECTION_SUPERSEDED {
        error_line("Scan cancelled because another scan started.")
    } else if error == INSPECTION_CANCELLED {
        error_line("Scan cancelled.")
    } else {
        error_line(format_args!("Scan failed: {error}"))
    }
}

#[cfg(test)]
mod tests;
