use super::timers::{BUSY_PERIOD, IDLE_PERIOD};
use super::*;
use crate::control::StopTarget;
use crate::queue::test_support::manifest_of;
use crate::snapshot::test_support::{
    batch_complete, batch_start, effective_settings, item_complete, item_start,
};
use crate::snapshot::ItemStatus;
use mkv_core::log_line::LogLine;
use mkv_core::manifest::{AudioSelection, SelectedAudio};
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
    inspect_calls: Arc<AtomicUsize>,
}

impl FakeInspector {
    fn inspect_calls(&self) -> usize {
        self.inspect_calls.load(Ordering::SeqCst)
    }

    fn with(self, path: &str, manifest: InspectionManifest) -> Self {
        self.set(path, manifest);
        self
    }

    fn set(&self, path: &str, manifest: InspectionManifest) {
        self.manifests
            .lock()
            .unwrap()
            .insert(path.into(), Ok(manifest));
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
        let inspect_calls = Arc::clone(&self.inspect_calls);
        let delay = self.delay;
        async move {
            inspect_calls.fetch_add(1, Ordering::SeqCst);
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

    fn send_logs(&self, lines: &[LogLine]) {
        if let Some((_, _, sink)) = self.0.lock().unwrap().sink.as_ref() {
            sink.logs(lines);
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

fn manifest_item(
    id: &str,
    name: &str,
    release: &str,
    embedded_sub: Option<&str>,
) -> mkv_core::manifest::ManifestItem {
    mkv_core::manifest::ManifestItem {
        id: mkv_core::item_id::ItemId::parse(id),
        name: name.into(),
        release: release.into(),
        metadata: mkv_core::manifest::InspectionMetadata {
            audio_summary: Some("FLAC 2.0".into()),
            has_flac: Some(true),
            sub_summary: embedded_sub.map(str::to_string),
            fonts_count: Some(2),
            selected_audio: track("FLAC 2.0", "A_FLAC", Some(2)),
            ..Default::default()
        },
        inspection_error: None,
    }
}

fn rung(insp: &InspectorView, at: usize) -> (bool, &'static str, &str) {
    let entry = &insp.ladder[at];
    (entry.chosen, entry.tag, entry.detail.as_str())
}

#[tokio::test(start_paused = true)]
async fn test_remux_subtitle_preview_matches_per_episode_not_release_wide() {
    let manifest = InspectionManifest {
        version: 2,
        items: vec![
            manifest_item("Show - 01.mkv", "Show - 01.mkv", ".", Some("ASS (ENG)")),
            manifest_item("Show - 02.mkv", "Show - 02.mkv", ".", Some("ASS (ENG)")),
            manifest_item("Show - 03.mkv", "Show - 03.mkv", ".", Some("ASS (ENG)")),
        ],
        subtitle_candidates: std::collections::BTreeMap::from([(
            ".".into(),
            vec!["Show - 01.ass".into()],
        )]),
    };
    let inspector = FakeInspector::default().with("/anime", manifest);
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

    let state = core.state().await.unwrap();
    assert!(
        state.remux.rows[0].meta.contains("Same folder subs"),
        "ep 01 meta: {}",
        state.remux.rows[0].meta
    );
    assert!(
        state.remux.rows[1].meta.contains("Embedded subs"),
        "ep 02 meta: {}",
        state.remux.rows[1].meta
    );
    assert!(
        state.remux.rows[2].meta.contains("Embedded subs"),
        "ep 03 meta: {}",
        state.remux.rows[2].meta
    );

    // Episode 01 inspector: Same folder wins with exact path; Embedded is Found.
    let insp1 = state.remux.inspector.unwrap();
    assert_eq!(insp1.id, "Show - 01.mkv");
    assert_eq!(rung(&insp1, 1), (true, "Auto", "Show - 01.ass"));
    assert_eq!(rung(&insp1, 2), (false, "Found", "ASS (ENG)"));

    // Episode 02 & 03 inspectors: Same folder is None; Embedded wins; dropdown still offers ep 01's sub.
    for id in ["Show - 02.mkv", "Show - 03.mkv"] {
        assert_eq!(
            core.dispatch(Intent::Inspect {
                mode: REMUX,
                id: Some(id.into()),
            })
            .await,
            Ok(true)
        );
        let insp = core.state().await.unwrap().remux.inspector.unwrap();
        assert_eq!(insp.id, id);
        assert_eq!(rung(&insp, 1), (false, "None", ""));
        assert_eq!(rung(&insp, 2), (true, "Auto", "ASS (ENG)"));
        assert!(insp
            .options
            .iter()
            .any(|c| c.value == "Show - 01.ass" && c.label == "Show - 01.ass (Same folder)"));
    }
}

#[tokio::test(start_paused = true)]
async fn test_remux_subtitle_preview_multi_match_ancestors_manual_override_and_fallbacks() {
    let release = "Show/Season 1";
    let manifest = InspectionManifest {
        version: 2,
        items: vec![
            manifest_item(
                "Show/Season 1/Show - 01.mkv",
                "Show - 01.mkv",
                release,
                Some("ASS (ENG)"),
            ),
            manifest_item(
                "Show/Season 1/Show - 02.mkv",
                "Show - 02.mkv",
                release,
                None,
            ),
            manifest_item(
                "Show/Season 1/Show - 03.mkv",
                "Show - 03.mkv",
                release,
                None,
            ),
            manifest_item("Show/Season 1/Movie.mkv", "Movie.mkv", release, None),
        ],
        subtitle_candidates: std::collections::BTreeMap::from([(
            release.into(),
            vec![
                "Show - 02.ind.ass".into(),
                "Show/Season 1/Show - 01.eng.ass".into(),
                "Show/Season 1/Show - 01.ind.ass".into(),
                "Show/Season 1/credits.ass".into(),
                "Show/Show - 01.eng.ass".into(),
                "Show/Show - 02.eng.ass".into(),
            ],
        )]),
    };
    let inspector = FakeInspector::default().with("/anime", manifest);
    let (core, _pub) = spawn_core(inspector, FakeLauncher::default(), FakeSampler::default());

    core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/anime".into(),
        no_cache: false,
    })
    .await
    .unwrap();

    // Ep 01: multi-match same folder resolves winning file, embedded & ancestor both Found.
    let state = core.state().await.unwrap();
    assert!(state.remux.rows[0].meta.contains("Same folder subs"));
    assert!(state.remux.rows[1].meta.contains("Parent folder subs"));
    assert!(state.remux.rows[2].meta.contains("No subs"));
    assert!(state.remux.rows[3].meta.contains("No subs"));

    let insp1 = state.remux.inspector.unwrap();
    assert_eq!(
        rung(&insp1, 1),
        (true, "Auto", "Show › Season 1 › Show - 01.ind.ass")
    );
    assert_eq!(insp1.ladder[2].tag, "Found");
    assert_eq!(
        rung(&insp1, 3),
        (false, "Found", "Show › Show - 01.eng.ass")
    );

    // Manual override on ep 01 takes precedence while lower rungs stay Found; ClearTrack restores.
    core.dispatch(Intent::AssignSubtitle {
        mode: REMUX,
        id: "Show/Season 1/Show - 01.mkv".into(),
        path: "Show/Season 1/credits.ass".into(),
        language: "ind".into(),
        custom_language: String::new(),
        title: String::new(),
        offset: String::new(),
    })
    .await
    .unwrap();
    let overridden = core.state().await.unwrap();
    assert!(overridden.remux.rows[0].meta.contains("Manual subs"));
    let insp1 = overridden.remux.inspector.unwrap();
    assert_eq!(
        rung(&insp1, 0),
        (true, "Used", "Show › Season 1 › credits.ass")
    );
    assert_eq!(insp1.ladder[1].tag, "Found");
    assert_eq!(insp1.ladder[3].tag, "Found");

    core.dispatch(Intent::ClearTrack {
        mode: REMUX,
        id: "Show/Season 1/Show - 01.mkv".into(),
    })
    .await
    .unwrap();
    let restored = core.state().await.unwrap();
    assert!(restored.remux.rows[0].meta.contains("Same folder subs"));
    assert_eq!(restored.remux.inspector.unwrap().ladder[1].tag, "Auto");

    // Ep 02: nearest ancestor (Show/) wins over grandparent (root) despite .ind.ass at root.
    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some("Show/Season 1/Show - 02.mkv".into()),
    })
    .await
    .unwrap();
    let insp2 = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(insp2.ladder[1].tag, "None");
    assert_eq!(insp2.ladder[2].tag, "None");
    assert_eq!(rung(&insp2, 3), (true, "Auto", "Show › Show - 02.eng.ass"));

    // Ep 03: configuring assets_dir flips No subs to Assets dir fallback.
    core.dispatch(Intent::EditDraft {
        mode: REMUX,
        changes: DraftChanges {
            assets_dir: Some("/shared/assets".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();
    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some("Show/Season 1/Show - 03.mkv".into()),
    })
    .await
    .unwrap();
    let with_assets = core.state().await.unwrap();
    assert!(with_assets.remux.rows[2]
        .meta
        .contains("Assets dir fallback"));
    assert_eq!(
        with_assets.remux.inspector.unwrap().ladder[4].tag,
        "Fallback"
    );

    // Unparsed video: None on same/ancestor rungs, but dropdown still lists all release files.
    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some("Show/Season 1/Movie.mkv".into()),
    })
    .await
    .unwrap();
    let insp_unparsed = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(insp_unparsed.ladder[1].tag, "None");
    assert_eq!(insp_unparsed.ladder[3].tag, "None");
    assert!(insp_unparsed
        .options
        .iter()
        .any(|c| c.value == "Show/Season 1/credits.ass"));
    assert!(insp_unparsed
        .options
        .iter()
        .any(|c| c.value == "Show - 02.ind.ass" && c.label == "Show - 02.ind.ass (Parent folder)"));
}

#[tokio::test(start_paused = true)]
async fn test_subtitle_preview_isolates_releases_when_a_subtitle_is_removed() {
    let mut manifest = InspectionManifest {
        version: 2,
        items: vec![
            manifest_item("S1/Show - 01.mkv", "Show - 01.mkv", "S1", None),
            manifest_item("S2/Show - 01.mkv", "Show - 01.mkv", "S2", None),
        ],
        subtitle_candidates: std::collections::BTreeMap::from([
            ("S1".into(), vec!["S1/Show - 01.eng.ass".into()]),
            ("S2".into(), vec!["S2/Show - 01.ind.ass".into()]),
        ]),
    };
    let inspector = FakeInspector::default().with("/anime", manifest.clone());
    let (core, _pub) = spawn_core(
        inspector.clone(),
        FakeLauncher::default(),
        FakeSampler::default(),
    );
    let scan = || {
        core.dispatch(Intent::ScanDirectory {
            mode: REMUX,
            path: "/anime".into(),
            no_cache: true,
        })
    };
    scan().await.unwrap();
    for (id, expected) in [
        ("S1/Show - 01.mkv", "S1 › Show - 01.eng.ass"),
        ("S2/Show - 01.mkv", "S2 › Show - 01.ind.ass"),
    ] {
        core.dispatch(Intent::Inspect {
            mode: REMUX,
            id: Some(id.into()),
        })
        .await
        .unwrap();
        let insp = core.state().await.unwrap().remux.inspector.unwrap();
        assert_eq!(rung(&insp, 1), (true, "Auto", expected));
    }

    manifest.subtitle_candidates.remove("S2");
    inspector.set("/anime", manifest);
    scan().await.unwrap();
    let view = core.state().await.unwrap().remux;
    assert!(view.rows[0].meta.contains("Same folder subs"));
    assert!(view.rows[1].meta.contains("No subs"));
    assert_eq!(rung(&view.inspector.unwrap(), 1), (false, "None", ""));
}

#[tokio::test(start_paused = true)]
async fn test_rescan_updates_per_episode_subtitle_preview_and_extract_stays_unaffected() {
    let initial = InspectionManifest {
        version: 2,
        items: vec![
            manifest_item("Show - 01.mkv", "Show - 01.mkv", ".", Some("ASS (ENG)")),
            manifest_item("Show - 02.mkv", "Show - 02.mkv", ".", Some("ASS (ENG)")),
        ],
        subtitle_candidates: std::collections::BTreeMap::new(),
    };
    let inspector = FakeInspector::default().with("/anime", initial);
    let (core, _pub) = spawn_core(
        inspector.clone(),
        FakeLauncher::default(),
        FakeSampler::default(),
    );

    core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/anime".into(),
        no_cache: false,
    })
    .await
    .unwrap();
    core.dispatch(Intent::Reorder {
        mode: REMUX,
        id: "Show - 02.mkv".into(),
        direction: Direction::Up,
    })
    .await
    .unwrap();
    core.dispatch(Intent::SetSelected {
        mode: REMUX,
        id: "Show - 01.mkv".into(),
        selected: false,
    })
    .await
    .unwrap();
    core.dispatch(Intent::AssignSubtitle {
        mode: REMUX,
        id: "Show - 01.mkv".into(),
        path: "/manual/ep1.ass".into(),
        language: "ind".into(),
        custom_language: String::new(),
        title: String::new(),
        offset: String::new(),
    })
    .await
    .unwrap();

    // Folder gains Show - 02.ass; rescanning updates ep 02 while keeping order/selection/override.
    inspector.set(
        "/anime",
        InspectionManifest {
            version: 2,
            items: vec![
                manifest_item("Show - 01.mkv", "Show - 01.mkv", ".", Some("ASS (ENG)")),
                manifest_item("Show - 02.mkv", "Show - 02.mkv", ".", Some("ASS (ENG)")),
            ],
            subtitle_candidates: std::collections::BTreeMap::from([(
                ".".into(),
                vec!["Show - 02.ass".into()],
            )]),
        },
    );
    core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/anime".into(),
        no_cache: true,
    })
    .await
    .unwrap();

    let state = core.state().await.unwrap();
    assert_eq!(state.remux.rows[0].id, "Show - 02.mkv");
    assert!(state.remux.rows[0].selected);
    assert!(state.remux.rows[0].meta.contains("Same folder subs"));
    assert_eq!(state.remux.rows[1].id, "Show - 01.mkv");
    assert!(!state.remux.rows[1].selected);
    assert!(state.remux.rows[1].meta.contains("Manual subs"));

    let insp = state.remux.inspector.unwrap();
    assert_eq!(insp.id, "Show - 02.mkv");
    assert_eq!(rung(&insp, 1), (true, "Auto", "Show - 02.ass"));

    // Extract mode ignores external subtitle candidates completely.
    core.dispatch(Intent::ScanDirectory {
        mode: EXTRACT,
        path: "/anime".into(),
        no_cache: false,
    })
    .await
    .unwrap();
    let extract = core.state().await.unwrap().extract;
    assert_eq!(extract.rows[0].meta, "ASS (ENG) · 2 fonts");
    assert_eq!(extract.rows[1].meta, "ASS (ENG) · 2 fonts");
    let ext_insp = extract.inspector.unwrap();
    assert!(ext_insp.ladder.is_empty() && ext_insp.options.is_empty());
}

fn audio_item(
    id: &str,
    audio_summary: Option<&str>,
    has_flac: Option<bool>,
    selected_audio: AudioSelection,
) -> mkv_core::manifest::ManifestItem {
    mkv_core::manifest::ManifestItem {
        id: mkv_core::item_id::ItemId::parse(id),
        name: id.into(),
        release: ".".into(),
        metadata: mkv_core::manifest::InspectionMetadata {
            audio_summary: audio_summary.map(str::to_string),
            has_flac,
            fonts_count: Some(2),
            selected_audio,
            ..Default::default()
        },
        inspection_error: None,
    }
}

fn track(label: &str, codec: &str, channels: Option<u32>) -> AudioSelection {
    AudioSelection::Track(SelectedAudio {
        label: label.into(),
        codec: codec.into(),
        channels,
    })
}

fn row_audio_part(meta: &str) -> &str {
    meta.strip_suffix(" · No subs · 2 fonts")
        .unwrap_or_else(|| panic!("unexpected remux row meta: {meta}"))
}

#[tokio::test(start_paused = true)]
async fn test_remux_audio_preview_shows_selected_track_and_mono_cap_under_hifi() {
    let manifest = InspectionManifest {
        version: 2,
        items: vec![
            audio_item(
                "Show - 01.mkv",
                Some("FLAC 1.0"),
                Some(true),
                track("FLAC 1.0", "A_FLAC", Some(1)),
            ),
            audio_item(
                "Show - 02.mkv",
                Some("FLAC 2.0"),
                Some(true),
                track("FLAC 2.0", "A_FLAC", Some(2)),
            ),
            audio_item(
                "Show - 03.mkv",
                Some("FLAC"),
                Some(true),
                track("FLAC", "A_FLAC", None),
            ),
            audio_item(
                "Show - 04.mkv",
                Some("FLAC 2.0 / FLAC 1.0"),
                Some(true),
                track("FLAC 1.0", "A_FLAC", Some(1)),
            ),
            audio_item(
                "Show - 05.mkv",
                Some("FLAC 1.0 / AAC 2.0"),
                Some(true),
                track("AAC 2.0", "A_AAC", Some(2)),
            ),
        ],
        subtitle_candidates: std::collections::BTreeMap::new(),
    };
    let inspector = FakeInspector::default().with("/anime", manifest);
    let (core, _pub) = spawn_core(inspector, FakeLauncher::default(), FakeSampler::default());

    core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/anime".into(),
        no_cache: false,
    })
    .await
    .unwrap();
    core.dispatch(Intent::SetPreset {
        mode: REMUX,
        preset: "hifi".into(),
    })
    .await
    .unwrap();
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;

    let state = core.state().await.unwrap().remux;
    assert_eq!(state.draft.preset.as_deref(), Some("hifi"));
    assert_eq!(state.draft.bitrate.as_deref(), Some("320k"));

    let expected = [
        ("Show - 01.mkv", "FLAC 1.0 → Opus 256k"),
        ("Show - 02.mkv", "FLAC 2.0 → Opus 320k"),
        ("Show - 03.mkv", "FLAC → Opus 320k"),
        ("Show - 04.mkv", "FLAC 1.0 → Opus 256k"),
        ("Show - 05.mkv", "AAC 2.0 · passthrough"),
    ];
    for (idx, (id, preview)) in expected.iter().enumerate() {
        assert_eq!(row_audio_part(&state.rows[idx].meta), *preview);
        core.dispatch(Intent::Inspect {
            mode: REMUX,
            id: Some((*id).into()),
        })
        .await
        .unwrap();
        let insp = core.state().await.unwrap().remux.inspector.unwrap();
        assert_eq!(insp.id, *id);
        assert_eq!(insp.audio, *preview);
    }
}

#[tokio::test(start_paused = true)]
async fn test_remux_audio_preview_refreshes_on_preset_and_manual_bitrate_edits() {
    let manifest = InspectionManifest {
        version: 2,
        items: vec![
            audio_item(
                "Show - 01.mkv",
                Some("FLAC 1.0"),
                Some(true),
                track("FLAC 1.0", "A_FLAC", Some(1)),
            ),
            audio_item(
                "Show - 02.mkv",
                Some("FLAC 2.0"),
                Some(true),
                track("FLAC 2.0", "A_FLAC", Some(2)),
            ),
        ],
        subtitle_candidates: std::collections::BTreeMap::new(),
    };
    let inspector = FakeInspector::default().with("/anime", manifest);
    let launcher = FakeLauncher::default();
    let (core, _pub) = spawn_core(inspector.clone(), launcher.clone(), FakeSampler::default());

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
    core.dispatch(Intent::SetPreset {
        mode: REMUX,
        preset: "hifi".into(),
    })
    .await
    .unwrap();
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;

    // Complete mono episode under Hi-Fi with the engine's cap explanation in the Run Log.
    let cap_note =
        "  Opus bitrate 320k is over libopus's limit for 1 channel(s); encoding at 256k.";
    core.dispatch(Intent::Run { mode: REMUX }).await.unwrap();
    launcher.send_event(batch_start(&["Show - 01.mkv", "Show - 02.mkv"]));
    launcher.send_event(item_start("Show - 01.mkv"));
    launcher.send_logs(&[LogLine::note(cap_note)]);
    launcher.send_event(item_complete("Show - 01.mkv", 2.0));
    launcher.send_event(item_start("Show - 02.mkv"));
    launcher.send_event(item_complete("Show - 02.mkv", 2.5));
    launcher.send_event(batch_complete(true, false));
    launcher.end_job(0);
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;

    let after_run = core.state().await.unwrap().remux;
    assert_eq!(after_run.rows[0].status, ItemStatus::Completed);
    assert_eq!(
        row_audio_part(&after_run.rows[0].meta),
        "FLAC 1.0 → Opus 256k"
    );
    assert_eq!(
        after_run.inspector.as_ref().unwrap().audio,
        "FLAC 1.0 → Opus 256k"
    );
    let scans_before_edits = inspector.inspect_calls();

    // Switching Hi-Fi -> Balanced updates completed previews without rescanning and keeps Run Log.
    core.dispatch(Intent::SetPreset {
        mode: REMUX,
        preset: "balanced".into(),
    })
    .await
    .unwrap();
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;

    let balanced = core.state().await.unwrap().remux;
    assert_eq!(inspector.inspect_calls(), scans_before_edits);
    assert_eq!(balanced.draft.preset.as_deref(), Some("balanced"));
    assert_eq!(balanced.draft.bitrate.as_deref(), Some("192k"));
    assert_eq!(balanced.rows[0].status, ItemStatus::Completed);
    assert_eq!(balanced.rows[0].label, "Done in 2.0s");
    assert_eq!(
        row_audio_part(&balanced.rows[0].meta),
        "FLAC 1.0 → Opus 192k"
    );
    assert_eq!(
        row_audio_part(&balanced.rows[1].meta),
        "FLAC 2.0 → Opus 192k"
    );
    assert_eq!(balanced.inspector.unwrap().audio, "FLAC 1.0 → Opus 192k");
    let log = core.log(REMUX).await.unwrap();
    assert!(log.lines.iter().any(|line| line.text == cap_note));

    // Manual bitrate edit (280k) caps mono at 256k while keeping stereo at 280k.
    core.dispatch(Intent::EditDraft {
        mode: REMUX,
        changes: DraftChanges {
            bitrate: Some("280k".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;

    let custom = core.state().await.unwrap().remux;
    assert_eq!(inspector.inspect_calls(), scans_before_edits);
    assert_eq!(custom.draft.preset.as_deref(), Some("custom"));
    assert_eq!(custom.draft.bitrate.as_deref(), Some("280k"));
    assert_eq!(row_audio_part(&custom.rows[0].meta), "FLAC 1.0 → Opus 256k");
    assert_eq!(row_audio_part(&custom.rows[1].meta), "FLAC 2.0 → Opus 280k");
    assert_eq!(custom.inspector.unwrap().audio, "FLAC 1.0 → Opus 256k");

    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some("Show - 02.mkv".into()),
    })
    .await
    .unwrap();
    assert_eq!(
        core.state().await.unwrap().remux.inspector.unwrap().audio,
        "FLAC 2.0 → Opus 280k"
    );
    let log = core.log(REMUX).await.unwrap();
    assert!(log.lines.iter().any(|line| line.text == cap_note));
}

#[tokio::test(start_paused = true)]
async fn test_remux_audio_preview_distinguishes_silent_failed_and_unknown_states() {
    let mut failed = audio_item("Show - 02.mkv", None, None, AudioSelection::Unknown);
    failed.metadata.fonts_count = None;
    failed.inspection_error = Some("mkvmerge failed: broken EBML".into());

    let mut uninspected = audio_item("Show - 03.mkv", None, None, AudioSelection::Unknown);
    uninspected.metadata.fonts_count = None;

    let mut silent = audio_item("Show - 01.mkv", None, None, AudioSelection::NoAudio);
    silent.metadata.fonts_count = Some(0);

    let manifest = InspectionManifest {
        version: 2,
        items: vec![silent, failed, uninspected],
        subtitle_candidates: std::collections::BTreeMap::new(),
    };
    let inspector = FakeInspector::default().with("/anime", manifest);
    let launcher = FakeLauncher::default();
    let (core, _pub) = spawn_core(inspector, launcher.clone(), FakeSampler::default());

    core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/anime".into(),
        no_cache: false,
    })
    .await
    .unwrap();

    // Silent video: "No audio" in both row and inspector.
    let state = core.state().await.unwrap().remux;
    assert_eq!(state.rows[0].meta, "No audio · No subs · 0 fonts");
    assert!(!state.rows[0].meta_error);
    assert_eq!(state.inspector.unwrap().audio, "No audio");

    // Failed inspection: detailed error in row, "Inspection failed" in inspector.
    assert_eq!(
        state.rows[1].meta,
        "Inspection failed: mkvmerge failed: broken EBML"
    );
    assert!(state.rows[1].meta_error);
    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some("Show - 02.mkv".into()),
    })
    .await
    .unwrap();
    let failed_insp = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(failed_insp.audio, "Inspection failed");
    assert_eq!(
        failed_insp.error.as_deref(),
        Some("mkvmerge failed: broken EBML")
    );

    // Uninspected manifest item: "Unknown" in both row and inspector.
    assert_eq!(state.rows[2].meta, "Unknown · No subs · 0 fonts");
    assert!(!state.rows[2].meta_error);
    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some("Show - 03.mkv".into()),
    })
    .await
    .unwrap();
    assert_eq!(
        core.state().await.unwrap().remux.inspector.unwrap().audio,
        "Unknown"
    );

    // Job-only episode with no manifest entry at all: "Unknown" in inspector.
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
    launcher.send_event(batch_start(&["Show - 01.mkv", "Show - 04.mkv"]));
    launcher.send_event(item_complete("Show - 01.mkv", 1.0));
    launcher.send_event(item_complete("Show - 04.mkv", 1.0));
    launcher.send_event(batch_complete(true, false));
    launcher.end_job(0);
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;

    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some("Show - 04.mkv".into()),
    })
    .await
    .unwrap();
    let job_only_insp = core.state().await.unwrap().remux.inspector.unwrap();
    assert_eq!(job_only_insp.id, "Show - 04.mkv");
    assert_eq!(job_only_insp.audio, "Unknown");
}
