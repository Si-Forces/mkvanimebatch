//! End-to-end behavioral smoke tests wiring `App`, `SlintPublisher`, `intents`, `appearance`,
//! and `mkv-desktop-core`'s actor on the headless Slint testing backend.

use crate::appearance;
use crate::intents;
use crate::preferences::LanguageFile;
use crate::publisher::{install_models, SlintPublisher};
use crate::run_log;
use mkv_anime_batch_ui::{
    App, LanguageField, Languages, Mode, QueueFilter, Sheet, StatusTone, Theme,
};
use mkv_core::item_id::ItemId;
use mkv_core::manifest::{InspectionManifest, InspectionMetadata, ManifestItem};
use mkv_core::pipeline::PipelineMode;
use mkv_core::request::{BatchRequest, EffectiveSettings};
use mkv_desktop_core::actor::{ActorSink, Core, CoreHandle, Intent, Ports, ScanView};
use mkv_desktop_core::control::{Launcher, StopTarget};
use mkv_desktop_core::inspection::Inspector;
use mkv_desktop_core::job::{DirectoryIdentity, JobDone, JobSink, JobStarted};
use mkv_desktop_core::telemetry::{Sampler, TelemetryData};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, Model};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct FakeInspector {
    manifests: Arc<Mutex<HashMap<String, InspectionManifest>>>,
    scan_gate: Option<Arc<tokio::sync::Notify>>,
    missing_assets: Option<Arc<tokio::sync::Notify>>,
}

impl FakeInspector {
    fn with(self, dir: &str, ids: &[&str]) -> Self {
        let manifest = InspectionManifest {
            version: 2,
            items: ids
                .iter()
                .map(|id| ManifestItem {
                    id: ItemId::parse(id),
                    name: format!("{id}.mkv"),
                    release: ".".into(),
                    metadata: InspectionMetadata::default(),
                    inspection_error: None,
                })
                .collect(),
            subtitle_candidates: BTreeMap::new(),
        };
        self.manifests.lock().unwrap().insert(dir.into(), manifest);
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
        let gate = self.scan_gate.clone();
        async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            let m = manifests
                .lock()
                .unwrap()
                .get(&path)
                .cloned()
                .ok_or_else(|| format!("missing {path}"))?;
            Ok((m, DirectoryIdentity::from_display_canonical(path)))
        }
    }

    async fn inspect_assets_subtitles(
        &self,
        assets_dir: std::path::PathBuf,
        releases: Vec<String>,
    ) -> mkv_core::assets::AssetsSubtitles {
        if let Some(gate) = self
            .missing_assets
            .as_ref()
            .filter(|_| assets_dir.ends_with("missing"))
        {
            gate.notified().await;
        }
        mkv_core::assets::inspect_assets_subtitles(assets_dir, releases).await
    }

    async fn clear_cache(&self) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Clone, Default)]
struct FakeLauncher {
    sink: Arc<Mutex<Option<(u64, PipelineMode, ActorSink)>>>,
}

impl Launcher for FakeLauncher {
    async fn resolve(&self, _request: BatchRequest) -> Result<EffectiveSettings, String> {
        Ok(EffectiveSettings::defaults())
    }

    async fn launch(&self, request: BatchRequest, sink: ActorSink) -> Result<u64, String> {
        sink.started(&JobStarted {
            job_id: 1,
            mode: request.mode,
            effective_settings: EffectiveSettings::defaults(),
        });
        // Complete the first episode and keep the rest in flight until Stop.
        use mkv_core::pipeline::{BatchItemInfo, ItemOutcome, JobEvent, EVENT_VERSION};
        let items: Vec<_> = request
            .selected_items
            .unwrap()
            .into_iter()
            .map(|id| BatchItemInfo {
                file: format!("{id}.mkv"),
                id: ItemId::parse(&id),
            })
            .collect();
        let first = items[0].clone();
        sink.event(&JobEvent::BatchStart {
            version: EVENT_VERSION,
            total: items.len(),
            input_dir: request.input_dir.display().to_string(),
            items: Some(items),
        });
        sink.event(&JobEvent::ItemComplete {
            version: EVENT_VERSION,
            id: first.id,
            file: first.file,
            status: ItemOutcome::Completed,
            reason: None,
            error: None,
            duration_sec: Some(1.0),
        });
        *self.sink.lock().unwrap() = Some((1, request.mode, sink));
        Ok(1)
    }

    async fn stop(&self, _target: StopTarget) -> Result<(), String> {
        if let Some((job_id, mode, sink)) = self.sink.lock().unwrap().take() {
            sink.done(&JobDone {
                mode,
                job_id,
                code: -1,
            });
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
struct NoSamples;

impl Sampler for NoSamples {
    async fn sample(&self) -> Result<TelemetryData, String> {
        Err("disabled in test".into())
    }
}

struct Harness {
    rt: tokio::runtime::Runtime,
    app: App,
    core: CoreHandle,
    publisher: SlintPublisher,
}

impl Harness {
    fn flush(&self) {
        self.rt.block_on(self.core.state()).unwrap();
        self.publisher.flush();
    }
}

fn launch(dir: &tempfile::TempDir) -> Harness {
    harness(
        FakeInspector::default(),
        LanguageFile(Some(dir.path().to_owned())),
    )
}

fn harness(inspector: FakeInspector, languages: LanguageFile) -> Harness {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let app = App::new().unwrap();
    appearance::wire(&app, languages.0.clone());
    install_models(&app);
    let publisher = SlintPublisher::new(&app);
    let core = Core::spawn(
        rt.handle().clone(),
        publisher.clone(),
        Ports {
            inspector,
            launcher: FakeLauncher::default(),
            languages: Box::new(languages),
            sampler: NoSamples,
        },
    );
    let _ = intents::wire(&app, core.clone(), rt.handle().clone(), publisher.clone());
    publisher.push_state(&rt.block_on(core.state()).unwrap());
    publisher.flush();
    Harness {
        rt,
        app,
        core,
        publisher,
    }
}

fn press(app: &App, keys: &[Key]) {
    for key in keys {
        let text: slint::SharedString = (*key).into();
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text });
    }
}

fn saved_defaults() -> tempfile::TempDir {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("languages"),
        "video=original\naudio=auto\nsubtitle=auto\n",
    )
    .unwrap();
    dir
}

#[test]
fn queue_scan_selection_filter_and_inspector_flow() {
    let dir = saved_defaults();
    let test = harness(
        FakeInspector::default().with("/anime", &["ep1", "ep2", "ep3"]),
        LanguageFile(Some(dir.path().to_owned())),
    );
    let app = &test.app;

    test.rt
        .block_on(test.core.dispatch(Intent::ScanDirectory {
            mode: PipelineMode::Remux,
            path: "/anime".into(),
            no_cache: false,
        }))
        .unwrap();
    test.publisher.flush();

    assert_eq!(app.get_remux_rows().row_count(), 3);
    assert_eq!(app.get_remux_counts().all, 3);
    assert_eq!(app.get_remux_inspector().id, "ep1");

    // Deselect ep2 and inspect ep3 via window callbacks.
    app.invoke_set_selected("ep2".into(), false);
    app.invoke_inspect("ep3".into());
    test.flush();

    assert!(!app.get_remux_rows().row_data(1).unwrap().selected);
    assert_eq!(app.get_remux_inspector().id, "ep3");

    // Filter to Failed hides all Todo rows and shows filter-empty message.
    app.invoke_set_filter(QueueFilter::Failed);
    test.publisher.flush();
    assert!(app.get_remux_head().filter_empty);
    assert!(!app.get_remux_rows().row_data(0).unwrap().shown);

    // A rescan of the folder on screen keeps its rows; scanning another folder shows the card.
    let mut view = test.rt.block_on(test.core.state()).unwrap().remux;
    view.scan = ScanView::Scanning {
        directory: "/anime".into(),
    };
    assert!(!crate::queue::map_head(&view, QueueFilter::All).card_shown);
    view.scan = ScanView::Scanning {
        directory: "/media/Season 2".into(),
    };
    assert!(crate::queue::map_head(&view, QueueFilter::All).card_shown);

    // A failed scan changes the displayed path without changing the queue identity used by the picker.
    test.rt
        .block_on(test.core.dispatch(Intent::ScanDirectory {
            mode: PipelineMode::Remux,
            path: "/media/Season 2".into(),
            no_cache: false,
        }))
        .unwrap();
    test.publisher.flush();
    let head = app.get_remux_head();
    assert!(head.card_shown);
    assert_eq!(head.crumbs, "media › Season 2");
    assert_eq!(head.directory, "/anime");
    let controls = app.get_remux_controls();
    assert!(controls.run_disabled);
    assert_eq!(controls.run_label, "Run remux");
}

#[test]
fn presets_steppers_and_run_stop_lifecycle() {
    let dir = saved_defaults();
    let test = harness(
        FakeInspector::default().with("/anime", &["ep1", "ep2", "ep3"]),
        LanguageFile(Some(dir.path().to_owned())),
    );
    let app = &test.app;

    // Picking a preset updates the remux form draft.
    app.global::<Sheet>().invoke_pick_preset("hifi".into());
    test.flush();
    assert_eq!(app.get_remux_form().complexity, "10");

    // Type input_dir and close the sheet without Enter: closing commits and scans it. Then run
    // and stop.
    app.set_sheet_open(true);
    let mut form = app.get_remux_form();
    form.input_dir = "/anime".into();
    app.set_remux_form(form);
    app.global::<Sheet>().set_dirty_key("input_dir".into());
    app.invoke_close_sheet();
    assert!(!app.get_sheet_open());
    test.rt.block_on(async {
        for _ in 0..100 {
            let state = test.core.state().await.unwrap();
            if !matches!(state.remux.scan, ScanView::Scanning { .. })
                && !state.remux.rows.is_empty()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    });
    test.publisher.flush();

    app.invoke_reorder("ep2".into(), true);
    app.invoke_set_selected("ep3".into(), false);
    test.rt
        .block_on(test.core.dispatch(Intent::Run {
            mode: PipelineMode::Remux,
        }))
        .unwrap();
    test.publisher.flush();
    assert!(app.get_busy());
    assert!(app.get_remux_controls().owns);
    assert_eq!(app.get_remux_controls().tone, StatusTone::Running);
    app.global::<Languages>().invoke_open_dialog();
    test.flush();
    assert!(!app.global::<Languages>().get_open());

    test.rt
        .block_on(test.core.dispatch(Intent::Stop {
            mode: PipelineMode::Remux,
        }))
        .unwrap();
    test.publisher.flush();
    assert!(!app.get_busy());
    assert_eq!(app.get_remux_controls().tone, StatusTone::Cancelled);
    let languages = app.global::<Languages>();
    languages.invoke_open_dialog();
    languages.invoke_choose(LanguageField::Subtitle, "eng".into());
    languages.invoke_save();
    test.flush();
    assert_eq!(languages.get_fields().subtitle, "eng");
    let rows = app.get_remux_rows();
    let first = rows.row_data(0).unwrap();
    assert_eq!(first.id, "ep2");
    assert_eq!(first.mark, mkv_anime_batch_ui::RowMark::Ok);
    assert!(first.selected && !rows.row_data(2).unwrap().selected);
}

#[test]
fn confirm_dialog_and_log_copy_work_end_to_end() {
    let dir = saved_defaults();
    let test = launch(&dir);
    let app = &test.app;
    let copied = Arc::new(Mutex::new(String::new()));
    let copied_ref = Arc::clone(&copied);
    run_log::wire(
        app,
        &test.publisher,
        Box::new(move |text| {
            *copied_ref.lock().unwrap() = text.to_string();
            Ok(())
        }),
    );

    // Clear cache opens confirm dialog with the keyboard in it: Enter on the focused Cancel
    // closes it; Tab then Enter confirms, which clears cache and writes a log line.
    app.set_mode(Mode::Extract);
    app.show().unwrap();
    app.global::<Sheet>().invoke_clear_cache();
    assert!(app.get_dialog_open());
    press(app, &[Key::Return]);
    assert!(!app.get_dialog_open());
    app.global::<Sheet>().invoke_clear_cache();
    press(app, &[Key::Tab, Key::Return]);
    assert!(!app.get_dialog_open());
    test.rt.block_on(async {
        for _ in 0..100 {
            if !test
                .core
                .log(PipelineMode::Extract)
                .await
                .unwrap()
                .lines
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    });
    test.publisher.flush();

    assert!(app.get_extract_log().row_count() >= 1);
    app.invoke_copy_log();
    assert!(copied
        .lock()
        .unwrap()
        .contains("Persistent inspection cache cleared."));
}

#[test]
fn theme_toggle_flips_dark_and_persists_choice() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    let app = App::new().unwrap();
    appearance::wire(&app, Some(dir.path().to_path_buf()));

    assert!(!app.global::<Theme>().get_dark());
    app.global::<Theme>().invoke_toggle();
    assert!(app.global::<Theme>().get_dark());
    assert_eq!(appearance::load_dark(dir.path()), Some(true));
}

mod languages;
