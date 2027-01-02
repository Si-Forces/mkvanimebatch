use super::timers::{BUSY_PERIOD, IDLE_PERIOD};
use super::*;
use crate::control::StopTarget;
use crate::queue::test_support::manifest_of;
use crate::snapshot::test_support::{
    batch_complete, batch_start, effective_settings, item_complete, item_start,
};
use crate::snapshot::ItemStatus;
use mkv_core::assets::SubIndex;
use mkv_core::domain::{AudioTrack, MkvTrack, TrackProperties};
use mkv_core::log_line::LogLine;
use mkv_core::manifest::AudioSelection;
use mkv_core::request::BatchRequest;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

mod audio;
mod languages;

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
    canonical: Arc<Mutex<HashMap<String, String>>>,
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

    fn with_canonical(self, path: &str, canonical: &str, manifest: InspectionManifest) -> Self {
        self.canonical
            .lock()
            .unwrap()
            .insert(path.into(), canonical.into());
        self.with(path, manifest)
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
        let canonical = Arc::clone(&self.canonical);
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
            let resolved = canonical
                .lock()
                .unwrap()
                .get(&path)
                .cloned()
                .unwrap_or(path);
            entry.map(|m| (m, DirectoryIdentity::from_display_canonical(resolved)))
        }
    }

    async fn inspect_assets_subtitles(
        &self,
        dir: std::path::PathBuf,
        releases: std::collections::HashSet<String>,
    ) -> AssetsSubtitles {
        let name = dir.file_name().unwrap().to_string_lossy();
        if name == "slow" {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let index = SubIndex::from_candidates([format!("{name}/Show 01.eng.ass")]);
        let index = Arc::new(index);
        releases.into_iter().map(|r| (r, index.clone())).collect()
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

fn memory_language_store(initial: crate::language::LanguageFile) -> LanguageStore {
    let file = Arc::new(Mutex::new(initial.clone()));
    LanguageStore {
        loaded: initial,
        commit: Box::new(move |plan| {
            let mut guard = file.lock().unwrap();
            let read = guard.clone();
            if let Some(next) = plan(read) {
                *guard = crate::language::LanguageFile::Valid(next);
            }
            Ok(())
        }),
    }
}

fn spawn_core(
    inspector: FakeInspector,
    launcher: FakeLauncher,
    sampler: FakeSampler,
) -> (CoreHandle, RecordingPublisher) {
    spawn_core_with_languages(
        inspector,
        launcher,
        sampler,
        memory_language_store(crate::language::LanguageFile::Valid(Default::default())),
    )
}

fn spawn_core_with_languages(
    inspector: FakeInspector,
    launcher: FakeLauncher,
    sampler: FakeSampler,
    languages: LanguageStore,
) -> (CoreHandle, RecordingPublisher) {
    let publisher = RecordingPublisher::default();
    let core = Core::spawn(
        Handle::current(),
        publisher.clone(),
        Ports {
            inspector,
            launcher,
            sampler,
            languages,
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
            language: String::new(),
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
            language: String::new(),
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
    let save = Intent::SaveLanguages(Default::default());
    assert!(core.dispatch(save).await.is_err());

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

fn track(id: u32, lang: &str, codec: &str, channels: u32) -> AudioTrack {
    AudioTrack {
        id,
        pos: id,
        audio_idx: (id - 1) as usize,
        lang: lang.into(),
        codec: codec.into(),
        channels,
        commentary: false,
        name: String::new(),
    }
}

fn subtitle(id: u32, format: &str, language: &str) -> MkvTrack {
    MkvTrack {
        id: Some(id),
        track_type: "subtitles".into(),
        codec: None,
        properties: TrackProperties {
            codec_id: Some(format!("S_TEXT/{format}")),
            language: Some(language.into()),
            ..Default::default()
        },
    }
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
            subtitle_tracks: Vec::from_iter(embedded_sub.map(|lang| subtitle(2, "ASS", lang))),
            fonts_count: Some(2),
            audio_tracks: vec![track(1, "jpn", "A_FLAC", 2)],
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
async fn unnumbered_movie_with_only_embedded_subtitles_needs_assignment_for_remux() {
    let manifest = InspectionManifest {
        version: 2,
        items: vec![manifest_item("Movie.mkv", "Movie.mkv", ".", Some("eng"))],
        subtitle_candidates: Default::default(),
    };
    let inspector = FakeInspector::default().with("/anime", manifest);
    let (core, _) = spawn_core(inspector, FakeLauncher::default(), FakeSampler::default());
    let scan = |mode| {
        core.dispatch(Intent::ScanDirectory {
            mode,
            path: "/anime".into(),
            no_cache: false,
        })
    };
    scan(REMUX).await.unwrap();
    let view = core.state().await.unwrap().remux;
    let row = &view.rows[0];
    assert!(row.selected);
    assert_eq!(row.status, ItemStatus::Queued);
    assert!(row.meta.contains("Needs assignment"), "{}", row.meta);
    assert_eq!(row.meta_tone, crate::presentation::Tone::Warn);
    let insp = view.inspector.unwrap();
    assert!(insp.ladder[2].found);
    assert_eq!(rung(&insp, 2), (false, "Skipped", "ASS · English (eng)"));
    assert_eq!(insp.options[0].label, "Automatic (skipped — no episode #)");

    scan(EXTRACT).await.unwrap();
    let extract = core.state().await.unwrap().extract;
    assert_eq!(extract.rows[0].meta, "ASS · English (eng) · 2 fonts");
    let insp = extract.inspector.unwrap();
    assert_eq!(insp.audio, "ASS · English (eng)");
    assert!(insp.ladder.is_empty() && insp.options.is_empty());
}

#[tokio::test(start_paused = true)]
async fn unnumbered_video_skips_automatic_sources_even_with_a_manual_assignment() {
    let mut bonus = manifest_item("Bonus.mkv", "Bonus.mkv", ".", None);
    bonus.metadata = Default::default();
    bonus.inspection_error = Some("Failed to probe video".into());
    let manifest = InspectionManifest {
        version: 2,
        items: vec![
            manifest_item("NCOP.mkv", "NCOP.mkv", ".", Some("eng")),
            bonus,
        ],
        subtitle_candidates: std::collections::BTreeMap::from([(
            ".".into(),
            vec!["Opening.ass".into()],
        )]),
    };
    let inspector = FakeInspector::default().with("/anime", manifest);
    let (core, _) = spawn_core(inspector, FakeLauncher::default(), FakeSampler::default());
    core.dispatch(Intent::EditDraft {
        mode: REMUX,
        changes: DraftChanges {
            assets_dir: Some("/shared/assets".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();
    core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/anime".into(),
        no_cache: false,
    })
    .await
    .unwrap();
    let view = core.state().await.unwrap().remux;
    assert!(view.rows[0].meta.contains("Needs assignment"));
    let initial = view.inspector.unwrap();
    assert!(initial.options[0].value.is_empty());
    assert_eq!(
        initial.options[0].label,
        "Automatic (skipped — no episode #)"
    );
    assert_eq!(initial.options[1].value, "Opening.ass");
    assert_eq!(rung(&initial, 0), (false, "None", ""));
    assert_eq!(rung(&initial, 2), (false, "Skipped", "ASS · English (eng)"));
    assert_eq!(rung(&initial, 4), (false, "Skipped", "shared › assets"));

    core.dispatch(Intent::AssignSubtitle {
        mode: REMUX,
        id: "NCOP.mkv".into(),
        path: "Opening.ass".into(),
        language: String::new(),
        custom_language: String::new(),
        title: String::new(),
        offset: String::new(),
    })
    .await
    .unwrap();
    let assigned = core.state().await.unwrap().remux;
    assert!(assigned.rows[0].meta.contains("Manual subs"));
    assert_eq!(assigned.rows[0].meta_tone, crate::presentation::Tone::Mute);
    let insp = assigned.inspector.unwrap();
    assert_eq!(rung(&insp, 0), (true, "Used", "Opening.ass"));
    assert_eq!(rung(&insp, 2), (false, "Skipped", "ASS · English (eng)"));
    assert_eq!(rung(&insp, 4), (false, "Skipped", "shared › assets"));

    core.dispatch(Intent::ClearTrack {
        mode: REMUX,
        id: "NCOP.mkv".into(),
    })
    .await
    .unwrap();
    let cleared = core.state().await.unwrap().remux;
    assert!(cleared.rows[0].meta.contains("Needs assignment"));
    assert_eq!(cleared.rows[0].meta_tone, crate::presentation::Tone::Warn);
    assert_eq!(cleared.inspector.unwrap(), initial);

    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some("Bonus.mkv".into()),
    })
    .await
    .unwrap();
    let failed = core.state().await.unwrap().remux;
    assert_eq!(
        failed.rows[1].meta,
        "Inspection failed: Failed to probe video"
    );
    let insp = failed.inspector.unwrap();
    assert_eq!(insp.options[0].label, "Automatic (skipped — no episode #)");
    assert_eq!(rung(&insp, 4), (false, "Skipped", "shared › assets"));
}

#[tokio::test(start_paused = true)]
async fn test_remux_subtitle_preview_matches_per_episode_not_release_wide() {
    let manifest = InspectionManifest {
        version: 2,
        items: vec![
            manifest_item("Show - 01.mkv", "Show - 01.mkv", ".", Some("eng")),
            manifest_item("Show - 02.mkv", "Show - 02.mkv", ".", Some("eng")),
            manifest_item("Show - 03.mkv", "Show - 03.mkv", ".", Some("eng")),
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
    assert_eq!(rung(&insp1, 2), (false, "Found", "ASS · English (eng)"));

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
        assert_eq!(rung(&insp, 2), (true, "Auto", "ASS · English (eng)"));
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
                Some("eng"),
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
    assert!(state.remux.rows[3].meta.contains("Needs assignment"));

    let insp1 = state.remux.inspector.unwrap();
    assert_eq!(insp1.options[0].label, "Automatic (follow the ladder)");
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

    // Ep 03: a configured assets folder alone is not a match.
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
    assert!(with_assets.remux.rows[2].meta.contains("No subs"));
    assert_eq!(with_assets.remux.inspector.unwrap().ladder[4].tag, "None");

    // An Unnumbered Video can still use any release candidate manually.
    core.dispatch(Intent::Inspect {
        mode: REMUX,
        id: Some("Show/Season 1/Movie.mkv".into()),
    })
    .await
    .unwrap();
    let view = core.state().await.unwrap().remux;
    assert!(view.rows[3].meta.contains("Needs assignment"));
    let movie = view.inspector.unwrap();
    assert!(movie.ladder[4].found);
    assert_eq!(rung(&movie, 4), (false, "Skipped", "shared › assets"));
    assert!(movie
        .options
        .iter()
        .any(|c| c.value == "Show/Season 1/credits.ass"));
    assert!(movie
        .options
        .iter()
        .any(|c| c.value == "Show - 02.ind.ass" && c.label == "Show - 02.ind.ass (Parent folder)"));

    core.dispatch(Intent::EditDraft {
        mode: REMUX,
        changes: DraftChanges {
            assets_dir: Some(String::new()),
            ..Default::default()
        },
    })
    .await
    .unwrap();
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;
    let view = core.state().await.unwrap().remux;
    assert!(view.rows[2].meta.contains("No subs"));
    assert!(view.rows[3].meta.contains("Needs assignment"));
    let movie = view.inspector.unwrap();
    assert!(movie
        .ladder
        .iter()
        .all(|r| !r.found && !r.chosen && r.tag == "None"));
    assert_eq!(movie.options[0].label, "Automatic (skipped — no episode #)");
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
            manifest_item("Show - 01.mkv", "Show - 01.mkv", ".", Some("eng")),
            manifest_item("Show - 02.mkv", "Show - 02.mkv", ".", Some("eng")),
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
                manifest_item("Show - 01.mkv", "Show - 01.mkv", ".", Some("eng")),
                manifest_item("Show - 02.mkv", "Show - 02.mkv", ".", Some("eng")),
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
    assert_eq!(extract.rows[0].meta, "ASS · English (eng) · 2 fonts");
    assert_eq!(extract.rows[1].meta, "ASS · English (eng) · 2 fonts");
    let ext_insp = extract.inspector.unwrap();
    assert!(ext_insp.ladder.is_empty() && ext_insp.options.is_empty());
}

#[tokio::test(start_paused = true)]
async fn failed_scan_hides_previous_batch_clock_and_progress() {
    let inspector = FakeInspector::default()
        .with("/anime", manifest_of(&["ep1", "ep2"]))
        .with_error("/media/Season 2", "permission denied");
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
    launcher.send_event(batch_start(&["ep1", "ep2"]));
    launcher.send_event(item_start("ep1"));
    launcher.send_event(item_complete("ep1", 1.0));
    launcher.send_event(item_start("ep2"));
    launcher.send_event(item_complete("ep2", 1.0));
    launcher.send_event(batch_complete(true, false));
    launcher.end_job(0);
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;

    let finished = core.state().await.unwrap().remux;
    assert!(!finished.scan_covers_queue);
    assert_eq!(finished.clock, "Finished");
    assert!((finished.progress.done - 100.0).abs() < 0.01);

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
    assert!(failed.scan_covers_queue);
    assert_eq!(failed.count_text, "Scan failed");
    assert!(failed.clock.is_empty());
    assert_eq!(failed.progress, Progress::default());
}

#[tokio::test(start_paused = true)]
async fn run_through_symlinked_path_keeps_finished_batch_during_rescan() {
    let inspector = FakeInspector {
        delay: Duration::from_secs(1),
        ..Default::default()
    }
    .with_canonical(
        "/anime-link",
        "/media/Season 1",
        manifest_of(&["ep1", "ep2"]),
    )
    .with("/media/Season 2", manifest_of(&["ep3"]));
    let launcher = FakeLauncher::default();
    let (core, _pub) = spawn_core(inspector, launcher.clone(), FakeSampler::default());

    core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/anime-link".into(),
        no_cache: false,
    })
    .await
    .unwrap();
    core.dispatch(Intent::EditDraft {
        mode: REMUX,
        changes: DraftChanges {
            input_dir: Some("/anime-link".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();

    assert_eq!(core.dispatch(Intent::Run { mode: REMUX }).await, Ok(true));
    launcher.send_event(batch_start(&["ep1", "ep2"]));
    launcher.send_event(item_start("ep1"));
    launcher.send_event(item_complete("ep1", 1.0));
    launcher.send_event(item_start("ep2"));
    launcher.send_event(item_complete("ep2", 1.0));
    launcher.send_event(batch_complete(true, false));
    launcher.end_job(0);
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;

    let second_run = core.dispatch(Intent::Run { mode: REMUX });
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;

    let scanning = core.state().await.unwrap().remux;
    assert_eq!(
        scanning.scan,
        ScanView::Scanning {
            directory: "/anime-link".into(),
        }
    );
    assert!(!scanning.scan_covers_queue);
    assert_eq!(scanning.rows.len(), 2);
    assert_eq!(scanning.clock, "Finished");
    assert!((scanning.progress.done - 100.0).abs() < 0.01);
    assert_eq!(scanning.title, "Season 1");
    assert_eq!(scanning.crumbs, vec!["media", "Season 1"]);
    assert_eq!(scanning.count_text, "Scanning…");

    assert_eq!(second_run.await, Ok(true));
    launcher.end_job(0);
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;

    let other_scan = core.dispatch(Intent::ScanDirectory {
        mode: REMUX,
        path: "/media/Season 2".into(),
        no_cache: false,
    });
    tokio::time::sleep(PUBLISH_INTERVAL * 2).await;

    let other = core.state().await.unwrap().remux;
    assert_eq!(
        other.scan,
        ScanView::Scanning {
            directory: "/media/Season 2".into(),
        }
    );
    assert!(other.scan_covers_queue);
    assert!(other.clock.is_empty());
    assert_eq!(other.title, "Season 2");

    assert_eq!(other_scan.await, Ok(true));
}
