use super::timers::{BUSY_PERIOD, IDLE_PERIOD};
use super::*;
use crate::control::StopTarget;
use crate::queue::test_support::manifest_of;
use crate::snapshot::test_support::{
    batch_complete, batch_start, effective_settings, item_complete, item_start,
};
use crate::snapshot::ItemStatus;
use mkv_core::request::BatchRequest;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

const REMUX: PipelineMode = PipelineMode::Remux;
const EXTRACT: PipelineMode = PipelineMode::Extract;

#[derive(Clone, Default)]
struct RecordingPublisher {
    logs: Arc<Mutex<Vec<LogBatch>>>,
}

impl RecordingPublisher {
    fn logs(&self) -> Vec<LogBatch> {
        self.logs.lock().unwrap().clone()
    }
}

impl Publisher for RecordingPublisher {
    fn state(&self, _state: &ViewState) {}

    fn logs(&self, batch: &LogBatch) {
        self.logs.lock().unwrap().push(batch.clone());
    }
}

#[derive(Clone, Default)]
struct FakeInspector {
    manifests: Arc<Mutex<HashMap<String, Result<InspectionManifest, String>>>>,
    delay: Duration,
    cleared: Arc<AtomicUsize>,
}

impl FakeInspector {
    fn with(self, path: &str, manifest: InspectionManifest) -> Self {
        self.manifests
            .lock()
            .unwrap()
            .insert(path.into(), Ok(manifest));
        self
    }

    fn with_error(self, path: &str, error: &str) -> Self {
        self.manifests
            .lock()
            .unwrap()
            .insert(path.into(), Err(error.into()));
        self
    }
}

impl Inspector for FakeInspector {
    fn inspect(
        &self,
        _id: u64,
        path: String,
        _no_cache: bool,
    ) -> impl Future<Output = Result<(InspectionManifest, DirectoryIdentity), String>> + Send + use<>
    {
        let manifests = Arc::clone(&self.manifests);
        let delay = self.delay;
        async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let entry = manifests
                .lock()
                .unwrap()
                .get(&path)
                .cloned()
                .unwrap_or_else(|| Err(format!("Missing directory: {path}")));
            entry.map(|m| (m, DirectoryIdentity::from_display_canonical(path)))
        }
    }

    async fn clear_cache(&self) -> Result<(), String> {
        self.cleared.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[derive(Default)]
struct LauncherState {
    next_id: u64,
    launched: Vec<BatchRequest>,
    sink: Option<(u64, PipelineMode, ActorSink)>,
    resolve_error: Option<String>,
    stop_error: Option<String>,
    stop_delay: Duration,
}

#[derive(Clone, Default)]
struct FakeLauncher(Arc<Mutex<LauncherState>>);

impl FakeLauncher {
    fn end_job(&self, code: i32) {
        if let Some((job_id, mode, sink)) = self.0.lock().unwrap().sink.take() {
            sink.done(&JobDone { mode, job_id, code });
        }
    }

    fn send_event(&self, event: JobEvent) {
        if let Some((_, _, sink)) = self.0.lock().unwrap().sink.as_ref() {
            sink.event(&event);
        }
    }

    fn launched(&self) -> Vec<BatchRequest> {
        self.0.lock().unwrap().launched.clone()
    }
}

impl Launcher for FakeLauncher {
    async fn resolve(&self, _request: BatchRequest) -> Result<EffectiveSettings, String> {
        if let Some(err) = self.0.lock().unwrap().resolve_error.clone() {
            return Err(err);
        }
        Ok(effective_settings())
    }

    async fn launch(&self, request: BatchRequest, sink: ActorSink) -> Result<u64, String> {
        let mut guard = self.0.lock().unwrap();
        guard.next_id += 1;
        let job_id = guard.next_id;
        let mode = request.mode;
        sink.started(&JobStarted {
            job_id,
            mode,
            effective_settings: effective_settings(),
        });
        guard.launched.push(request);
        guard.sink = Some((job_id, mode, sink));
        Ok(job_id)
    }

    async fn stop(&self, target: StopTarget) -> Result<(), String> {
        let (delay, err) = {
            let guard = self.0.lock().unwrap();
            (guard.stop_delay, guard.stop_error.clone())
        };
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if let Some(err) = err {
            return Err(err);
        }
        if matches!(target, StopTarget::Job(_)) {
            self.end_job(-1);
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
struct FakeSampler {
    calls: Arc<AtomicUsize>,
}

impl FakeSampler {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Sampler for FakeSampler {
    async fn sample(&self) -> Result<TelemetryData, String> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(TelemetryData {
            cpu_pct: n as f32,
            ram_used_mb: 2048,
            ram_total_mb: 8192,
            ram_pct: 25.0,
            io_mb_s: 0.0,
        })
    }
}

fn spawn_core(
    inspector: FakeInspector,
    launcher: FakeLauncher,
    sampler: FakeSampler,
) -> (CoreHandle, RecordingPublisher) {
    let publisher = RecordingPublisher::default();
    let core = Core::spawn(
        Handle::current(),
        publisher.clone(),
        Ports {
            inspector,
            launcher,
            sampler,
        },
    );
    (core, publisher)
}

#[tokio::test(start_paused = true)]
async fn test_scan_queue_selection_assignment_and_inspector() {
    let inspector = FakeInspector::default()
        .with("/anime", manifest_of(&["ep1", "ep2", "ep3"]))
        .with_error("/media/Season 2", "permission denied");
    let (core, _pub) = spawn_core(inspector, FakeLauncher::default(), FakeSampler::default());

    assert_eq!(
        core.dispatch(Intent::ScanDirectory {
            mode: REMUX,
            path: "/anime".into(),
            no_cache: false,
        })
        .await,
        Ok(true)
    );
    assert_eq!(
        core.dispatch(Intent::SetSelected {
            mode: REMUX,
            id: "ep2".into(),
            selected: false,
        })
        .await,
        Ok(true)
    );
    assert_eq!(
        core.dispatch(Intent::Reorder {
            mode: REMUX,
            id: "ep3".into(),
            direction: Direction::Up,
        })
        .await,
        Ok(true)
    );
    assert_eq!(
        core.dispatch(Intent::AssignSubtitle {
            mode: REMUX,
            id: "ep1".into(),
            path: "/subs/ep1.ass".into(),
            language: "eng".into(),
            custom_language: String::new(),
            title: "Dialogue".into(),
            offset: "500".into(),
        })
        .await,
        Ok(true)
    );
    assert_eq!(
        core.dispatch(Intent::Inspect {
            mode: REMUX,
            id: Some("ep1".into()),
        })
        .await,
        Ok(true)
    );

    let state = core.state().await.unwrap();
    let ids: Vec<_> = state.remux.rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["ep1", "ep3", "ep2"]);
    assert_eq!(state.remux.selected_count, 2);
    let insp = state.remux.inspector.unwrap();
    assert_eq!(insp.id, "ep1");
    assert_eq!(insp.assignment.unwrap().offset_ms, Some(500));

    // Extract rejects subtitle assignments.
    assert!(core
        .dispatch(Intent::AssignSubtitle {
            mode: EXTRACT,
            id: "ep1".into(),
            path: "/subs/ep1.ass".into(),
            language: "eng".into(),
            custom_language: String::new(),
            title: String::new(),
            offset: String::new(),
        })
        .await
        .is_err());

    // Failure names the attempted folder while preserving the last successful queue.
    assert_eq!(
        core.dispatch(Intent::ScanDirectory {
            mode: REMUX,
            path: "/media/Season 2".into(),
            no_cache: false,
        })
        .await,
        Ok(false)
    );
    let failed = core.state().await.unwrap().remux;
    assert!(matches!(failed.scan, ScanView::Failed { .. }));
    assert_eq!(failed.title, "Season 2");
    assert_eq!(failed.crumbs, ["media", "Season 2"]);
    assert_eq!(failed.directory.as_deref(), Some("/anime"));
    let log = core.log(REMUX).await.unwrap();
    assert!(log.lines.last().unwrap().text.contains("permission denied"));

    // Empty path resets the queue.
    assert_eq!(
        core.dispatch(Intent::ScanDirectory {
            mode: REMUX,
            path: "   ".into(),
            no_cache: false,
        })
        .await,
        Ok(false)
    );
    assert!(core.state().await.unwrap().remux.rows.is_empty());
}

#[tokio::test(start_paused = true)]
async fn test_run_lifecycle_locks_queues_and_stop_retries_on_failure() {
    let inspector = FakeInspector::default().with("/anime", manifest_of(&["ep1", "ep2"]));
    let launcher = FakeLauncher::default();
    let (core, _pub) = spawn_core(inspector, launcher.clone(), FakeSampler::default());

    core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/anime".into(),
        no_cache: false,
    })
    .await
    .unwrap();
    core.dispatch(Intent::EditDraft {
        mode: REMUX,
        changes: DraftChanges {
            input_dir: Some("/anime".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();

    assert_eq!(core.dispatch(Intent::Run { mode: REMUX }).await, Ok(true));
    assert_eq!(launcher.launched().len(), 1);
    assert_eq!(
        launcher.launched()[0].selected_items,
        Some(vec!["ep1".into(), "ep2".into()])
    );

    let state = core.state().await.unwrap();
    assert!(state.busy);
    assert_eq!(state.run.phase, Phase::Running);
    assert_eq!(state.run.mode, Some(REMUX));

    // Queue edits, draft edits, scans of running mode, and second Run are refused while running.
    assert!(core
        .dispatch(Intent::SetSelected {
            mode: REMUX,
            id: "ep1".into(),
            selected: false,
        })
        .await
        .is_err());
    assert!(core
        .dispatch(Intent::EditDraft {
            mode: EXTRACT,
            changes: DraftChanges {
                out_dir: Some("/out".into()),
                ..Default::default()
            },
        })
        .await
        .is_err());
    assert_eq!(
        core.dispatch(Intent::Run { mode: EXTRACT }).await,
        Err(RUN_BUSY.into())
    );

    // Job progress updates rows; failed stop leaves job running and can be retried.
    launcher.send_event(batch_start(&["ep1", "ep2"]));
    launcher.send_event(item_start("ep1"));
    launcher.send_event(item_complete("ep1", 2.0));
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;
    assert_eq!(
        core.state().await.unwrap().remux.rows[0].status,
        ItemStatus::Completed
    );

    launcher.0.lock().unwrap().stop_error = Some("Timed out".into());
    assert_eq!(
        core.dispatch(Intent::Stop { mode: REMUX }).await,
        Err("Timed out".into())
    );
    assert_eq!(core.state().await.unwrap().run.phase, Phase::Running);

    launcher.0.lock().unwrap().stop_error = None;
    assert_eq!(core.dispatch(Intent::Stop { mode: REMUX }).await, Ok(true));
    let ended = core.state().await.unwrap();
    assert!(!ended.busy);
    assert_eq!(ended.run.phase, Phase::Idle);
    assert_eq!(ended.remux.outcome, Some(Outcome::Cancelled));
}

#[tokio::test(start_paused = true)]
async fn test_clear_cache_and_draft_validation_flag() {
    let inspector = FakeInspector::default();
    let cleared = Arc::clone(&inspector.cleared);
    let (core, publisher) = spawn_core(inspector, FakeLauncher::default(), FakeSampler::default());

    // Running with empty input_dir flags the field.
    assert!(core.dispatch(Intent::Run { mode: REMUX }).await.is_err());
    assert_eq!(
        core.state().await.unwrap().remux.draft.invalid,
        Some("input_dir")
    );

    // ClearCache clears and logs into the requested mode.
    assert_eq!(
        core.dispatch(Intent::ClearCache { mode: EXTRACT }).await,
        Ok(true)
    );
    assert_eq!(cleared.load(Ordering::SeqCst), 1);
    assert!(publisher
        .logs()
        .iter()
        .any(|b| b.mode == EXTRACT && b.lines.iter().any(|l| l.text == CACHE_CLEARED)));
}

#[tokio::test(start_paused = true)]
async fn test_telemetry_cadence_visibility_and_busy_clock_ticks() {
    let inspector = FakeInspector::default().with("/anime", manifest_of(&["ep1"]));
    let launcher = FakeLauncher::default();
    let sampler = FakeSampler::default();
    let (core, _pub) = spawn_core(inspector, launcher.clone(), sampler.clone());

    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;
    assert_eq!(sampler.calls(), 1);
    assert!(core.state().await.unwrap().telemetry.is_some());

    // Hidden view pauses telemetry polling.
    assert_eq!(
        core.dispatch(Intent::ViewVisible { visible: false }).await,
        Ok(true)
    );
    tokio::time::sleep(IDLE_PERIOD * 2).await;
    assert_eq!(sampler.calls(), 1);

    // Showing resumes immediately, and running a job switches to 1 s ticks updating the clock.
    assert_eq!(
        core.dispatch(Intent::ViewVisible { visible: true }).await,
        Ok(true)
    );
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;
    assert_eq!(sampler.calls(), 2);

    core.dispatch(Intent::EditDraft {
        mode: REMUX,
        changes: DraftChanges {
            input_dir: Some("/anime".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();
    core.dispatch(Intent::Run { mode: REMUX }).await.unwrap();
    launcher.send_event(batch_start(&["ep1"]));
    launcher.send_event(item_start("ep1"));
    tokio::time::sleep(BUSY_PERIOD * 2 + PUBLISH_INTERVAL).await;

    assert!(sampler.calls() >= 4);
    let state = core.state().await.unwrap();
    assert_eq!(state.remux.clock, "2s elapsed");
    launcher.send_event(batch_complete(true, false));
    launcher.end_job(0);
}
