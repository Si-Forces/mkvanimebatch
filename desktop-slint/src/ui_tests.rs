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
    old_assets: Option<Arc<tokio::sync::Barrier>>,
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
        let old = assets_dir.ends_with("old");
        let assets = mkv_core::assets::inspect_assets_subtitles(assets_dir, releases).await;
        if let Some(gate) = self.old_assets.as_ref().filter(|_| old) {
            gate.wait().await;
        }
        assets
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

fn harness(
    inspector: FakeInspector,
    languages: LanguageFile,
) -> (tokio::runtime::Runtime, App, CoreHandle, SlintPublisher) {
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
    (rt, app, core, publisher)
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
    let (rt, app, core, publisher) = harness(
        FakeInspector::default().with("/anime", &["ep1", "ep2", "ep3"]),
        LanguageFile(Some(dir.path().to_owned())),
    );

    rt.block_on(core.dispatch(Intent::ScanDirectory {
        mode: PipelineMode::Remux,
        path: "/anime".into(),
        no_cache: false,
    }))
    .unwrap();
    publisher.flush();

    assert_eq!(app.get_remux_rows().row_count(), 3);
    assert_eq!(app.get_remux_counts().all, 3);
    assert_eq!(app.get_remux_inspector().id, "ep1");

    // Deselect ep2 and inspect ep3 via window callbacks.
    app.invoke_set_selected("ep2".into(), false);
    app.invoke_inspect("ep3".into());
    let _ = rt.block_on(core.state()).unwrap();
    publisher.flush();

    assert!(!app.get_remux_rows().row_data(1).unwrap().selected);
    assert_eq!(app.get_remux_inspector().id, "ep3");

    // Filter to Failed hides all Todo rows and shows filter-empty message.
    app.invoke_set_filter(QueueFilter::Failed);
    publisher.flush();
    assert!(app.get_remux_head().filter_empty);
    assert!(!app.get_remux_rows().row_data(0).unwrap().shown);

    // A rescan of the folder on screen keeps its rows; scanning another folder shows the card.
    let mut view = rt.block_on(core.state()).unwrap().remux;
    view.scan = ScanView::Scanning {
        directory: "/anime".into(),
    };
    assert!(!crate::queue::map_head(&view, QueueFilter::All).card_shown);
    view.scan = ScanView::Scanning {
        directory: "/media/Season 2".into(),
    };
    assert!(crate::queue::map_head(&view, QueueFilter::All).card_shown);

    // A failed scan changes the displayed path without changing the queue identity used by the picker.
    rt.block_on(core.dispatch(Intent::ScanDirectory {
        mode: PipelineMode::Remux,
        path: "/media/Season 2".into(),
        no_cache: false,
    }))
    .unwrap();
    publisher.flush();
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
    let (rt, app, core, publisher) = harness(
        FakeInspector::default().with("/anime", &["ep1", "ep2", "ep3"]),
        LanguageFile(Some(dir.path().to_owned())),
    );

    // Picking a preset updates the remux form draft.
    app.global::<Sheet>().invoke_pick_preset("hifi".into());
    let _ = rt.block_on(core.state()).unwrap();
    publisher.flush();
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
    rt.block_on(async {
        for _ in 0..100 {
            let state = core.state().await.unwrap();
            if !matches!(state.remux.scan, ScanView::Scanning { .. })
                && !state.remux.rows.is_empty()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    });
    publisher.flush();

    app.invoke_reorder("ep2".into(), true);
    app.invoke_set_selected("ep3".into(), false);
    rt.block_on(core.dispatch(Intent::Run {
        mode: PipelineMode::Remux,
    }))
    .unwrap();
    publisher.flush();
    assert!(app.get_busy());
    assert!(app.get_remux_controls().owns);
    assert_eq!(app.get_remux_controls().tone, StatusTone::Running);
    app.global::<Languages>().invoke_open_dialog();
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    assert!(!app.global::<Languages>().get_open());

    rt.block_on(core.dispatch(Intent::Stop {
        mode: PipelineMode::Remux,
    }))
    .unwrap();
    publisher.flush();
    assert!(!app.get_busy());
    assert_eq!(app.get_remux_controls().tone, StatusTone::Cancelled);
    let languages = app.global::<Languages>();
    languages.invoke_open_dialog();
    languages.invoke_choose(LanguageField::Subtitle, "eng".into());
    languages.invoke_save();
    rt.block_on(core.state()).unwrap();
    publisher.flush();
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
    let (rt, app, core, publisher) = harness(
        FakeInspector::default(),
        LanguageFile(Some(dir.path().to_owned())),
    );
    let copied = Arc::new(Mutex::new(String::new()));
    let copied_ref = Arc::clone(&copied);
    run_log::wire(
        &app,
        &publisher,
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
    press(&app, &[Key::Return]);
    assert!(!app.get_dialog_open());
    app.global::<Sheet>().invoke_clear_cache();
    press(&app, &[Key::Tab, Key::Return]);
    assert!(!app.get_dialog_open());
    rt.block_on(async {
        for _ in 0..100 {
            if !core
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
    publisher.flush();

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

#[test]
fn closing_the_window_leaves_setup_for_next_launch_but_escape_remembers_defaults() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    let launch = || {
        harness(
            FakeInspector::default(),
            LanguageFile(Some(dir.path().to_owned())),
        )
    };
    {
        let (rt, app, core, publisher) = launch();
        let scan = Arc::new(crate::ScanState::default());
        crate::wire_close(
            &app,
            crate::JobState::new(rt.handle().clone()),
            Arc::clone(&scan),
        );
        app.show().unwrap();
        assert!(app.global::<Languages>().get_setup());
        app.window().dispatch_event(WindowEvent::CloseRequested);
        rt.block_on(core.state()).unwrap();
        publisher.flush();
        assert!(scan.ensure_accepting_starts().is_err());
        assert!(app.global::<Languages>().get_setup());
    }
    assert!(!dir.path().join("languages").exists());

    let (rt, app, core, publisher) = launch();
    app.show().unwrap();
    let languages = app.global::<Languages>();
    assert!(languages.get_open());
    languages.invoke_choose(LanguageField::Audio, "eng".into());
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    assert_eq!(languages.get_fields().audio, "eng");
    press(&app, &[Key::Escape]);
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    assert!(!languages.get_open());
    let (_rt, next, _, _) = launch();
    assert!(!next.global::<Languages>().get_open());
    assert!(next.global::<Languages>().get_fields().audio.is_empty());
}

#[test]
fn escape_closes_only_the_picker_before_dismissing_setup_or_settings() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    for setup in [true, false] {
        let (rt, app, core, publisher) = harness(
            FakeInspector::default(),
            LanguageFile(Some(dir.path().to_owned())),
        );
        let flush = || {
            rt.block_on(core.state()).unwrap();
            publisher.flush();
        };
        let languages = app.global::<Languages>();
        if !setup {
            app.set_sheet_open(true);
            languages.invoke_open_dialog();
            flush();
        }
        app.show().unwrap();
        assert_eq!(languages.get_setup(), setup);
        languages.invoke_choose(LanguageField::Subtitle, "fin".into());
        flush();
        // Tab from Use defaults / Cancel past Save and × to the video picker.
        press(
            &app,
            &[Key::Tab, Key::Tab, Key::Tab, Key::Return, Key::Escape],
        );
        flush();
        assert!(languages.get_open());
        assert_eq!(languages.get_fields().subtitle, "fin");
        if setup {
            assert!(!dir.path().join("languages").exists());
        }
        press(&app, &[Key::Escape]);
        flush();
        assert!(!languages.get_open());
        assert!(languages.get_fields().subtitle.is_empty());
        assert_eq!(app.get_sheet_open(), !setup);
    }
}

#[test]
fn pending_choices_survive_a_delayed_scan_publication() {
    let dir = saved_defaults();
    let launch = || {
        harness(
            FakeInspector::default().with("/anime", &["Show 01"]),
            LanguageFile(Some(dir.path().to_owned())),
        )
    };
    let (rt, app, core, publisher) = launch();
    let languages = app.global::<Languages>();
    languages.invoke_open_dialog();
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    rt.block_on(core.dispatch(Intent::ScanDirectory {
        mode: PipelineMode::Remux,
        path: "/anime".into(),
        no_cache: false,
    }))
    .unwrap();
    let scanned = rt.block_on(core.state()).unwrap();
    languages.invoke_choose(LanguageField::Audio, "eng".into());
    // Deliver the older scan state after the user has edited the first field.
    crate::languages::show(&app, &scanned.languages);
    languages.invoke_choose(LanguageField::Subtitle, "fin".into());
    languages.invoke_save();
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    let (_rt, next, _, _) = launch();
    let saved = next.global::<Languages>().get_fields();
    assert_eq!(saved.audio, "eng");
    assert_eq!(saved.subtitle, "fin");
}

#[test]
fn language_choices_are_searchable_staged_and_shared_across_settings() {
    let dir = saved_defaults();
    let (rt, app, core, publisher) = harness(
        FakeInspector::default(),
        LanguageFile(Some(dir.path().to_owned())),
    );
    let flush = || {
        rt.block_on(core.state()).unwrap();
        publisher.flush();
    };
    app.set_sheet_open(true);
    app.show().unwrap();
    let languages = app.global::<Languages>();
    // Done has focus when the sheet opens. The next button is Edit Language Preferences.
    press(&app, &[Key::Tab, Key::Return]);
    flush();
    assert!(!languages.get_setup());
    assert!(languages.get_open());
    let original = languages.get_summary();
    let global = languages.invoke_search(LanguageField::Audio, "".into());
    assert!(!global
        .codes
        .iter()
        .any(|c| matches!(c.as_str(), "und" | "mul" | "mis" | "zxx")));
    let regional = languages.invoke_search(LanguageField::Manual, "pt-BR".into());
    assert!(regional.codes.iter().any(|code| code == "custom"));
    for (query, code) in [
        ("English", "eng"),
        ("Chinese", "zho"),
        ("French", "fra"),
        ("Greek", "ell"),
        ("portu", "por"),
        ("Turkish", "tur"),
        ("Persian", "fas"),
        ("Norwegian", "nor"),
        ("Romanian", "ron"),
    ] {
        let hits = languages.invoke_search(LanguageField::Audio, query.into());
        assert_eq!(hits.codes.row_data(0).unwrap(), code, "{query}");
    }
    for (field, query, label) in [
        (LanguageField::Video, "Japanese", "Japanese (jpn)"),
        (LanguageField::Audio, "fre", "French (fra)"),
        (LanguageField::Subtitle, "fi", "Finnish (fin)"),
    ] {
        let matches = languages.invoke_search(field, query.into());
        assert_eq!(matches.items.row_data(0).unwrap().text, label);
        languages.invoke_choose(field, matches.codes.row_data(0).unwrap());
    }
    languages.invoke_save();
    flush();
    assert!(!languages.get_open());
    assert!(app.get_sheet_open());
    let saved = languages.get_summary();
    assert!(saved.contains("Japanese") && saved.contains("French") && saved.contains("Finnish"));

    app.invoke_close_sheet();
    app.set_mode(Mode::Extract);
    app.set_sheet_open(true);
    press(&app, &[Key::Tab, Key::Return]);
    flush();
    assert!(languages.get_open());
    assert_eq!(languages.get_fields().subtitle, "fin");
    languages.invoke_restore_defaults();
    languages.invoke_cancel();
    flush();
    assert_eq!(languages.get_summary(), saved);
    languages.invoke_open_dialog();
    flush();
    languages.invoke_restore_defaults();
    languages.invoke_save();
    flush();
    assert_eq!(languages.get_summary(), original);
    assert!(app.get_sheet_open());
}

#[test]
fn setup_buttons_remember_the_saved_choices_or_defaults_on_upgrade() {
    i_slint_backend_testing::init_no_event_loop();
    // Focus starts on Use defaults, followed by Save preferences and ×.
    for (keys, save) in [
        (&[Key::Return][..], false),
        (&[Key::Tab, Key::Return], true),
        (&[Key::Tab, Key::Tab, Key::Return], false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("appearance"), "theme=dark\n").unwrap();
        let launch = || {
            harness(
                FakeInspector::default(),
                LanguageFile(Some(dir.path().to_owned())),
            )
        };
        let (rt, app, core, publisher) = launch();
        app.show().unwrap();
        let languages = app.global::<Languages>();
        assert!(languages.get_setup());
        assert!(app.global::<Theme>().get_dark());
        languages.invoke_choose(LanguageField::Video, "jpn".into());
        languages.invoke_choose(LanguageField::Audio, "eng".into());
        languages.invoke_choose(LanguageField::Subtitle, "ind".into());
        let expected = if save {
            languages.get_fields()
        } else {
            Default::default()
        };
        press(&app, keys);
        rt.block_on(core.state()).unwrap();
        publisher.flush();
        assert!(!languages.get_open());
        assert_eq!(languages.get_fields(), expected);
        let (_rt, next, _, _) = launch();
        let restored = next.global::<Languages>();
        assert!(!restored.get_open());
        assert!(restored.get_warning().is_empty());
        assert_eq!(restored.get_fields(), expected);
    }
}

#[test]
fn corrupt_preferences_warn_until_dismissed_or_explicitly_replaced() {
    let dir = saved_defaults();
    let path = dir.path().join("languages");
    let invalid = "video=original\naudio=bad-code\nsubtitle=auto\n";
    std::fs::write(&path, invalid).unwrap();
    let launch = || {
        harness(
            FakeInspector::default(),
            LanguageFile(Some(dir.path().to_owned())),
        )
    };
    {
        let (rt, app, core, publisher) = launch();
        let languages = app.global::<Languages>();
        assert!(!languages.get_open());
        assert!(languages.get_fields().audio.is_empty());
        assert!(languages.get_warning().contains("defaults"));
        languages.invoke_dismiss();
        rt.block_on(core.state()).unwrap();
        publisher.flush();
        assert!(languages.get_warning().is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
    }
    let (rt, app, core, publisher) = launch();
    let languages = app.global::<Languages>();
    assert!(!languages.get_warning().is_empty());
    app.set_sheet_open(true);
    languages.invoke_open_dialog();
    languages.invoke_choose(LanguageField::Audio, "eng".into());
    languages.invoke_save();
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    assert!(languages.get_warning().is_empty());
    let (_rt, next, _, _) = launch();
    assert_eq!(next.global::<Languages>().get_fields().audio, "eng");
}

#[test]
fn unavailable_config_keeps_choices_for_the_session_and_shows_a_dismissible_warning() {
    i_slint_backend_testing::init_no_event_loop();
    let (rt, app, core, publisher) = harness(FakeInspector::default(), LanguageFile(None));
    let languages = app.global::<Languages>();
    app.show().unwrap();
    // From Use defaults, tab past Save, × and Video to search Audio by code.
    press(&app, &[Key::Tab, Key::Tab, Key::Tab, Key::Tab, Key::Return]);
    for key in ["f", "r", "e"] {
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    }
    press(&app, &[Key::Return]);
    assert_eq!(languages.get_fields().audio, "fra");
    // Reopen the same picker. The first option should be Automatic again.
    press(&app, &[Key::Return, Key::Return]);
    assert!(languages.get_fields().audio.is_empty());
    languages.invoke_choose(LanguageField::Audio, "fra".into());
    languages.invoke_save();
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    assert!(!languages.get_open());
    assert!(languages.get_summary().contains("French"));
    assert!(languages.get_warning().contains("session only"));
    languages.invoke_dismiss();
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    assert!(languages.get_warning().is_empty());
    assert_eq!(languages.get_fields().audio, "fra");
}

#[cfg(unix)]
#[test]
fn failed_save_keeps_the_previous_preferences_on_disk() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let dir = saved_defaults();
    let file = dir.path().join("languages");
    let saved = fs::read(&file).unwrap();
    let launch = || {
        harness(
            FakeInspector::default(),
            LanguageFile(Some(dir.path().to_owned())),
        )
    };
    let (rt, app, core, publisher) = launch();
    let languages = app.global::<Languages>();
    languages.invoke_open_dialog();
    languages.invoke_choose(LanguageField::Audio, "fra".into());
    let original = fs::metadata(dir.path()).unwrap().permissions();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
    // Privileged test runners can still write to a read-only directory.
    if tempfile::NamedTempFile::new_in(dir.path()).is_ok() {
        fs::set_permissions(dir.path(), original).unwrap();
        return;
    }
    languages.invoke_save();
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    fs::set_permissions(dir.path(), original).unwrap();
    assert_eq!(languages.get_fields().audio, "fra");
    assert!(languages.get_warning().contains("session only"));
    assert_eq!(fs::read(&file).unwrap(), saved);
    let (_rt, next, _, _) = launch();
    assert!(next.global::<Languages>().get_fields().audio.is_empty());
}

#[test]
fn inspector_retags_replacement_files_and_keeps_custom_tags_on_preference_changes() {
    let dir = saved_defaults();
    let inspector = FakeInspector::default().with("/anime", &["Show 01"]);
    inspector
        .manifests
        .lock()
        .unwrap()
        .get_mut("/anime")
        .unwrap()
        .subtitle_candidates
        .insert(
            ".".into(),
            vec!["Show 01.eng.ass".into(), "Show 01.ass".into()],
        );
    let (rt, app, core, publisher) = harness(inspector, LanguageFile(Some(dir.path().to_owned())));
    rt.block_on(core.dispatch(Intent::ScanDirectory {
        mode: PipelineMode::Remux,
        path: "/anime".into(),
        no_cache: false,
    }))
    .unwrap();
    let flush = || {
        rt.block_on(core.state()).unwrap();
        publisher.flush();
    };
    flush();
    app.invoke_choose_subtitle(1);
    flush();
    assert_eq!(app.get_sub_language(), "eng");
    let languages = app.global::<Languages>();
    let matches = languages.invoke_search(LanguageField::Manual, "Hindi".into());
    app.set_sub_language(matches.codes.row_data(0).unwrap());
    app.invoke_subtitle_options_changed();
    flush();
    assert_eq!(app.get_remux_inspector().language, "hin");

    app.invoke_choose_subtitle(2);
    flush();
    assert_eq!(app.get_sub_language(), "und");
    app.set_sub_language("custom".into());
    for partial in ["f", "fi", "fil", "fil-", "fil-PH"] {
        app.set_sub_custom(partial.into());
        app.invoke_subtitle_options_changed();
        flush();
        assert_eq!(app.get_sub_language(), "custom");
    }
    languages.invoke_open_dialog();
    languages.invoke_choose(LanguageField::Subtitle, "ind".into());
    languages.invoke_save();
    flush();
    assert_eq!(app.get_remux_inspector().custom_language, "fil-PH");
    assert!(app.get_remux_inspector().subtitle_warning.is_empty());
    for choice in ["eng", "custom"] {
        app.set_sub_language(choice.into());
        app.invoke_subtitle_options_changed();
        flush();
    }
    assert!(app.get_sub_custom().is_empty());
    assert!(app.get_remux_inspector().custom_language.is_empty());
    app.invoke_choose_subtitle(1);
    flush();
    assert_eq!(app.get_sub_language(), "eng");
    app.invoke_choose_subtitle(2);
    flush();
    assert_eq!(app.get_sub_language(), "ind");
}

#[test]
fn rescan_locks_manual_language_but_applies_global_preferences_saved_mid_scan() {
    let dir = saved_defaults();
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut inspector = FakeInspector::default().with("/anime", &["Show 01"]);
    inspector.scan_gate = Some(gate.clone());
    inspector
        .manifests
        .lock()
        .unwrap()
        .get_mut("/anime")
        .unwrap()
        .subtitle_candidates
        .insert(
            ".".into(),
            vec!["Show 01.eng.ass".into(), "Show 01.ind.ass".into()],
        );
    let (rt, app, core, publisher) = harness(inspector, LanguageFile(Some(dir.path().to_owned())));
    let scan = || {
        core.dispatch(Intent::ScanDirectory {
            mode: PipelineMode::Remux,
            path: "/anime".into(),
            no_cache: false,
        })
    };
    let flush = || {
        rt.block_on(core.state()).unwrap();
        publisher.flush();
    };
    gate.notify_one();
    rt.block_on(scan()).unwrap();
    publisher.flush();
    app.invoke_choose_subtitle(1);
    flush();
    assert_eq!(app.get_sub_language(), "eng");

    let rescan = scan();
    rt.block_on(core.dispatch(Intent::Inspect {
        mode: PipelineMode::Remux,
        id: Some("Show 01".into()),
    }))
    .unwrap();
    publisher.flush();
    assert!(app.get_remux_head().selection_locked);
    // A picker opened just before the lock can still deliver its selection.
    app.set_sub_language("fra".into());
    app.invoke_subtitle_options_changed();
    flush();
    assert_eq!(app.get_sub_language(), "eng");
    let languages = app.global::<Languages>();
    languages.invoke_open_dialog();
    flush();
    languages.invoke_choose(LanguageField::Subtitle, "eng".into());
    languages.invoke_save();
    flush();
    gate.notify_one();
    rt.block_on(rescan).unwrap();
    publisher.flush();
    assert_eq!(app.get_sub_language(), "eng");
    assert!(app.get_remux_inspector().assigned);
    app.invoke_reset_subtitle();
    flush();
    let automatic = app.get_sub_ladder().row_data(1).unwrap();
    assert!(automatic.chosen && automatic.detail.contains("Show 01.eng.ass"));
}

#[test]
fn inspector_and_queue_show_the_selected_tracks_and_format_specific_fallbacks() {
    use mkv_core::domain::{AudioTrack, MkvTrack, TrackProperties};
    let dir = saved_defaults();
    let inspector = FakeInspector::default().with("/anime", &["Show 01", "Show 02"]);
    let sub = |id, codec: &str, language: Option<&str>| MkvTrack {
        id: Some(id),
        track_type: "subtitles".into(),
        codec: None,
        properties: TrackProperties {
            codec_id: Some(codec.into()),
            language: language.map(String::from),
            ..Default::default()
        },
    };
    let mut manifests = inspector.manifests.lock().unwrap();
    let items = &mut manifests.get_mut("/anime").unwrap().items;
    items[0].metadata = InspectionMetadata {
        video_tag: Some("1080p HEVC".into()),
        video_language: Some("en-GB".into()),
        audio_tracks: vec![AudioTrack {
            id: 1,
            pos: 1,
            audio_idx: 0,
            lang: "und-Latn".into(),
            commentary: false,
            visual_impaired: false,
            channels: 2,
            name: String::new(),
            codec: "A_AAC".into(),
        }],
        subtitle_tracks: vec![
            sub(2, "S_TEXT/UTF8", Some("eng")),
            sub(3, "S_TEXT/ASS", Some("ind")),
        ],
        ..Default::default()
    };
    items[1]
        .metadata
        .subtitle_tracks
        .push(sub(2, "S_TEXT/ASS", None));
    drop(manifests);
    let (rt, app, core, publisher) = harness(inspector, LanguageFile(Some(dir.path().to_owned())));
    for mode in [PipelineMode::Remux, PipelineMode::Extract] {
        rt.block_on(core.dispatch(Intent::ScanDirectory {
            mode,
            path: "/anime".into(),
            no_cache: false,
        }))
        .unwrap();
    }
    publisher.flush();
    assert!(app.get_remux_inspector().video.contains("en-GB"));
    let languages = app.global::<Languages>();
    languages.invoke_open_dialog();
    languages.invoke_choose(LanguageField::Video, "jpn".into());
    languages.invoke_choose(LanguageField::Audio, "eng".into());
    languages.invoke_choose(LanguageField::Subtitle, "eng".into());
    languages.invoke_save();
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    let remux = app.get_remux_inspector();
    assert!(remux.video.contains("Japanese"));
    assert_eq!(
        remux.audio_warning,
        "English audio unavailable. Using Undetermined."
    );
    assert!(remux.subtitle_warning.is_empty());
    let extract = app.get_extract_inspector();
    assert!(extract.audio.contains("ASS") && extract.audio.contains("Indonesian"));
    let row = app.get_extract_rows().row_data(0).unwrap();
    assert_eq!(row.meta_tone, mkv_anime_batch_ui::RowTone::Warn);
    assert!(row.meta.contains("ASS · Indonesian"));
    assert!(row.meta.contains(extract.subtitle_warning.as_str()));
    assert_eq!(
        extract.subtitle_warning,
        "No English ASS/SSA subtitle. Using Indonesian."
    );
    app.set_mode(Mode::Extract);
    app.invoke_inspect("Show 02".into());
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    assert_eq!(
        app.get_extract_inspector().subtitle_warning,
        "No English ASS/SSA subtitle. Using Undetermined."
    );
}

#[test]
fn committing_an_assets_directory_refreshes_the_subtitle_preview() {
    let dir = saved_defaults();
    let assets = dir.path().join("assets");
    let parent = assets.join("Show");
    let mirrored = parent.join("Season 1");
    std::fs::create_dir_all(&mirrored).unwrap();
    std::fs::write(parent.join("Show 01.eng.ass"), "[Script Info]").unwrap();
    std::fs::write(mirrored.join("Show 02.eng.ass"), "[Script Info]").unwrap();
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    let mut inspector = FakeInspector::default().with("/anime", &["Show 01", "Show 02", "Show 03"]);
    inspector.old_assets = Some(gate.clone());
    for item in &mut inspector
        .manifests
        .lock()
        .unwrap()
        .get_mut("/anime")
        .unwrap()
        .items
    {
        item.release = "Show/Season 1".into();
    }
    let (rt, app, core, publisher) = harness(inspector, LanguageFile(Some(dir.path().to_owned())));
    rt.block_on(core.dispatch(Intent::ScanDirectory {
        mode: PipelineMode::Remux,
        path: "/anime".into(),
        no_cache: false,
    }))
    .unwrap();
    publisher.flush();
    let commit = |path: &std::path::Path| {
        app.set_sheet_open(true);
        let mut form = app.get_remux_form();
        form.assets_dir = path.to_string_lossy().as_ref().into();
        app.set_remux_form(form);
        app.global::<Sheet>().invoke_committed("assets_dir".into());
        app.invoke_close_sheet();
    };
    let old = dir.path().join("old");
    std::fs::create_dir(&old).unwrap();
    commit(&old);
    app.invoke_inspect("Show 01".into());
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    assert_eq!(app.get_sub_ladder().row_data(4).unwrap().tag, "Pending");
    commit(&assets);
    rt.block_on(async {
        for _ in 0..100 {
            if core.state().await.unwrap().remux.rows[0]
                .meta
                .contains("Assets dir fallback")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    });
    publisher.flush();
    assert!(app.get_sub_ladder().row_data(4).unwrap().chosen);
    // The first folder returns no matches after the new preview has appeared.
    rt.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(2), gate.wait())
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    });
    app.invoke_inspect("Show 02".into());
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    let mirrored = app.get_sub_ladder().row_data(4).unwrap();
    assert!(mirrored.chosen && mirrored.detail.contains("Season 1"));
    app.invoke_inspect("Show 03".into());
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    let missing = app.get_sub_ladder().row_data(4).unwrap();
    assert!(!missing.found);
    assert_eq!(missing.tag, "None");
}
