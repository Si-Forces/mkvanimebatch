//! End-to-end behavioral smoke tests wiring `App`, `SlintPublisher`, `intents`, `appearance`,
//! and `mkv-desktop-core`'s actor on the headless Slint testing backend.

use crate::appearance;
use crate::intents;
use crate::preferences;
use crate::publisher::{install_models, SlintPublisher};
use crate::run_log;
use i_slint_backend_testing::{mock_elapsed_time, ElementHandle};
use mkv_anime_batch_ui::{App, Languages, Mode, QueueFilter, Sheet, StatusTone, Theme};
use mkv_core::item_id::ItemId;
use mkv_core::log_line::LogLine;
use mkv_core::manifest::{InspectionManifest, InspectionMetadata, ManifestItem};
use mkv_core::pipeline::PipelineMode;
use mkv_core::request::{BatchRequest, EffectiveSettings};
use mkv_desktop_core::actor::{ActorSink, Core, CoreHandle, Intent, Ports, Publisher, ScanView};
use mkv_desktop_core::control::{Launcher, StopTarget};
use mkv_desktop_core::inspection::Inspector;
use mkv_desktop_core::job::{DirectoryIdentity, JobDone, JobSink, JobStarted};
use mkv_desktop_core::language::LanguageStore;
use mkv_desktop_core::log::RunLog;
use mkv_desktop_core::telemetry::{Sampler, TelemetryData};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, Model};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Default)]
struct FakeInspector {
    manifests: Arc<Mutex<HashMap<String, InspectionManifest>>>,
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
        async move {
            let m = manifests
                .lock()
                .unwrap()
                .get(&path)
                .cloned()
                .ok_or_else(|| format!("missing {path}"))?;
            Ok((m, DirectoryIdentity::from_display_canonical(path)))
        }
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
    launcher: FakeLauncher,
) -> (tokio::runtime::Runtime, App, CoreHandle, SlintPublisher) {
    i_slint_backend_testing::init_no_event_loop();
    let languages = LanguageStore {
        loaded: Ok(Some(Default::default())),
        save: Box::new(|_| Ok(())),
    };
    harness_with(inspector, launcher, languages)
}

fn harness_with(
    inspector: FakeInspector,
    launcher: FakeLauncher,
    languages: LanguageStore,
) -> (tokio::runtime::Runtime, App, CoreHandle, SlintPublisher) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let app = App::new().unwrap();
    install_models(&app);
    let publisher = SlintPublisher::new(&app);
    let core = Core::spawn(
        rt.handle().clone(),
        publisher.clone(),
        Ports {
            inspector,
            launcher,
            sampler: NoSamples,
            languages,
        },
    );
    let _ = intents::wire(&app, core.clone(), rt.handle().clone(), publisher.clone());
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

#[test]
fn queue_scan_selection_filter_and_inspector_flow() {
    let (rt, app, core, publisher) = harness(
        FakeInspector::default().with("/anime", &["ep1", "ep2", "ep3"]),
        FakeLauncher::default(),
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

    // A scanning view shows its card only when Desktop Core marks the scan as covering the queue.
    let mut view = rt.block_on(core.state()).unwrap().remux;
    view.scan = ScanView::Scanning {
        directory: "/anime".into(),
    };
    view.scan_covers_queue = false;
    assert!(!crate::queue::map_head(&view, QueueFilter::All).card_shown);
    view.scan_covers_queue = true;
    let scanning = crate::queue::map_head(&view, QueueFilter::All);
    assert!(scanning.card_shown && scanning.card_spinner);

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
    let (rt, app, core, publisher) = harness(
        FakeInspector::default().with("/anime", &["ep1", "ep2"]),
        FakeLauncher::default(),
    );
    let state = rt.block_on(core.state()).unwrap();
    publisher.push_state(&state);
    publisher.flush();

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

    rt.block_on(core.dispatch(Intent::Run {
        mode: PipelineMode::Remux,
    }))
    .unwrap();
    publisher.flush();
    assert!(app.get_busy());
    assert!(app.get_remux_controls().owns);
    assert_eq!(app.get_remux_controls().tone, StatusTone::Running);

    rt.block_on(core.dispatch(Intent::Stop {
        mode: PipelineMode::Remux,
    }))
    .unwrap();
    publisher.flush();
    assert!(!app.get_busy());
    assert_eq!(app.get_remux_controls().tone, StatusTone::Cancelled);
}

#[test]
fn confirm_dialog_and_log_copy_work_end_to_end() {
    let (rt, app, core, publisher) = harness(FakeInspector::default(), FakeLauncher::default());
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

    assert!(app.get_extract_log().row_count() > 1);
    app.invoke_copy_log();
    assert!(copied
        .lock()
        .unwrap()
        .contains("Persistent inspection cache cleared."));
}

fn log_list(app: &App) -> ElementHandle {
    i_slint_backend_testing::ElementQuery::from_root(app)
        .match_id("LogConsole::list")
        .find_first()
        .expect("LogConsole::list")
}

fn line_in_view(app: &App, text: &str) -> bool {
    let list = log_list(app);
    let list_top = list.absolute_position().y;
    let list_bottom = list_top + list.size().height;
    let Some(line) = ElementHandle::find_by_accessible_label(app, text).next() else {
        return false;
    };
    let bottom = line.absolute_position().y + line.size().height;
    bottom >= list_top && bottom <= list_bottom
}

#[test]
fn log_drawer_follows_lines_that_arrive_together() {
    let (_rt, app, _core, publisher) = harness(FakeInspector::default(), FakeLauncher::default());
    app.set_log_open(true);
    app.show().unwrap();

    // A few short lines, then wrapped ones that don't fit the drawer, then more short ones.
    let mut log = RunLog::new(PipelineMode::Remux);
    for (episodes, text) in [
        (0..3, "Skipped".to_owned()),
        (3..11, "Skipped, output exists. ".repeat(12)),
        (11..40, "Skipped".to_owned()),
    ] {
        let lines: Vec<_> = episodes
            .map(|n| LogLine::note(format!("Episode {n}: {text}")))
            .collect();
        publisher.logs(&log.push(&lines));
        publisher.flush();
        mock_elapsed_time(Duration::from_millis(16));

        let newest = &lines.last().unwrap().text;
        assert!(line_in_view(&app, newest), "not in view: {newest}");
    }

    // A single last line taller than the drawer still keeps its end in view.
    let tall = LogLine::error(format!(
        "ERROR: Remux failed: {}Show 01.ass could not be recognized.",
        "nested directory with multiple words ".repeat(80),
    ));
    publisher.logs(&log.push(std::slice::from_ref(&tall)));
    publisher.flush();
    mock_elapsed_time(Duration::from_millis(16));
    let list = log_list(&app);
    let tall_el = ElementHandle::find_by_accessible_label(&app, &tall.text)
        .next()
        .expect("tall line built");
    assert!(
        tall_el.size().height > list.size().height,
        "tall line ({}) should be taller than list ({})",
        tall_el.size().height,
        list.size().height,
    );
    assert!(line_in_view(&app, &tall.text), "tall line end not in view");

    // Closing the drawer, letting it be removed, and reopening shows the end again.
    app.set_log_open(false);
    mock_elapsed_time(Duration::from_millis(16));
    app.set_log_open(true);
    mock_elapsed_time(Duration::from_millis(16));
    assert!(
        line_in_view(&app, &tall.text),
        "tall line end not in view after reopen"
    );

    // Resizing the window narrower then wider keeps the tall line's end in view.
    let size = app.window().size().to_logical(app.window().scale_factor());
    for width in [(size.width - 140.0).max(760.0), size.width + 140.0] {
        app.window()
            .set_size(slint::LogicalSize::new(width, size.height));
        mock_elapsed_time(Duration::from_millis(16));
        assert!(
            line_in_view(&app, &tall.text),
            "tall line end not in view after resize to {width}"
        );
    }

    // More lines arriving after the resizes are still followed.
    let more: Vec<_> = (40..45)
        .map(|n| LogLine::note(format!("Episode {n}: Remuxed.")))
        .collect();
    publisher.logs(&log.push(&more));
    publisher.flush();
    mock_elapsed_time(Duration::from_millis(16));
    assert!(
        line_in_view(&app, &more.last().unwrap().text),
        "newest line not in view after resizes"
    );
}

#[test]
fn log_drawer_stays_put_after_scrolling_up() {
    let (_rt, app, _core, publisher) = harness(FakeInspector::default(), FakeLauncher::default());
    app.set_log_open(true);
    app.show().unwrap();

    let mut log = RunLog::new(PipelineMode::Remux);
    let initial: Vec<_> = (0..40)
        .map(|n| LogLine::note(format!("Episode {n}: Remuxed.")))
        .collect();
    publisher.logs(&log.push(&initial));
    publisher.flush();
    mock_elapsed_time(Duration::from_millis(16));
    assert!(line_in_view(&app, &initial.last().unwrap().text));
    assert!(!line_in_view(&app, &initial[0].text));

    let shown = || -> Vec<&str> {
        initial
            .iter()
            .filter(|line| line_in_view(&app, &line.text))
            .map(|line| line.text.as_str())
            .collect()
    };

    // Scrolling up 10 px (one scrollbar arrow click, inside the old 32 px margin) stops following.
    log_list(&app).scroll(0.0, 10.0);
    mock_elapsed_time(Duration::from_millis(16));
    let before = shown();
    assert!(!before.is_empty());

    let while_up: Vec<_> = (40..45)
        .map(|n| LogLine::note(format!("Episode {n}: arrived while scrolled up.")))
        .collect();
    publisher.logs(&log.push(&while_up));
    publisher.flush();
    mock_elapsed_time(Duration::from_millis(16));
    assert_eq!(shown(), before, "view moved while scrolled up");
    assert!(
        !line_in_view(&app, &while_up.last().unwrap().text),
        "newest line should not come into view after scrolling up 10 px"
    );

    // Scrolling down past the new end shows the newest line and resumes following.
    log_list(&app).scroll(0.0, -300.0);
    mock_elapsed_time(Duration::from_millis(16));
    assert!(
        line_in_view(&app, &while_up.last().unwrap().text),
        "newest line should be in view after scrolling down past the end"
    );
    let resumed: Vec<_> = (45..50)
        .map(|n| LogLine::note(format!("Episode {n}: resumed following.")))
        .collect();
    publisher.logs(&log.push(&resumed));
    publisher.flush();
    mock_elapsed_time(Duration::from_millis(16));
    assert!(
        line_in_view(&app, &resumed.last().unwrap().text),
        "following should resume after scrolling back to the end"
    );

    // Starting a new Run (clear + enough lines to overflow in one flush) follows even from the top.
    log_list(&app).scroll(0.0, 10_000.0);
    mock_elapsed_time(Duration::from_millis(16));
    assert!(line_in_view(&app, &initial[0].text));
    let fresh: Vec<_> = (0..40)
        .map(|n| LogLine::note(format!("Run 2 episode {n}: Remuxed.")))
        .collect();
    publisher.logs(&log.clear());
    publisher.logs(&log.push(&fresh));
    publisher.flush();
    mock_elapsed_time(Duration::from_millis(16));
    assert!(
        line_in_view(&app, &fresh.last().unwrap().text),
        "new Run should follow the newest line even if scrolled up"
    );
    assert!(!line_in_view(&app, &fresh[0].text));

    // A log slightly taller than the drawer, scrolled to the top, resumes following once a single
    // resize grows the list to ~5 px taller than the whole log (< one line taller, so only the
    // end row's layout shrinking content-height brings the end within 2 px).
    let slight: Vec<_> = (0..16)
        .map(|n| LogLine::note(format!("Run 3 episode {n}: Remuxed.")))
        .collect();
    publisher.logs(&log.clear());
    publisher.logs(&log.push(&slight));
    publisher.flush();
    mock_elapsed_time(Duration::from_millis(16));
    assert!(!line_in_view(&app, &slight[0].text));

    // Scroll twice so the second pass settles at content-y == 0 after `ListView` re-estimates
    // heights at the top.
    for _ in 0..2 {
        log_list(&app).scroll(0.0, 10_000.0);
        mock_elapsed_time(Duration::from_millis(16));
    }
    assert!(line_in_view(&app, &slight[0].text));
    assert!(!line_in_view(&app, &slight.last().unwrap().text));

    let list_h = log_list(&app).size().height;
    let first_y = ElementHandle::find_by_accessible_label(&app, &slight[0].text)
        .next()
        .unwrap()
        .absolute_position()
        .y;
    let second_y = ElementHandle::find_by_accessible_label(&app, &slight[1].text)
        .next()
        .unwrap()
        .absolute_position()
        .y;
    let row_h = second_y - first_y;
    let log_h = slight.len() as f32 * row_h + 3.0;
    let target_list_h = log_h + 5.0;
    assert!(
        target_list_h > list_h && target_list_h - log_h < row_h,
        "expected {target_list_h} > {list_h} and within one row ({row_h}) of {log_h}"
    );
    let size = app.window().size().to_logical(app.window().scale_factor());
    // LogDrawer is 44% of the window height (`app.slint`).
    let delta_win_h = (target_list_h - list_h) / 0.44;
    app.window().set_size(slint::LogicalSize::new(
        size.width,
        size.height + delta_win_h,
    ));
    mock_elapsed_time(Duration::from_millis(16));
    assert!(line_in_view(&app, &slight[0].text));
    assert!(line_in_view(&app, &slight.last().unwrap().text));

    let overflow: Vec<_> = (16..60)
        .map(|n| LogLine::note(format!("Run 3 episode {n}: Remuxed.")))
        .collect();
    publisher.logs(&log.push(&overflow));
    publisher.flush();
    mock_elapsed_time(Duration::from_millis(16));
    assert!(
        line_in_view(&app, &overflow.last().unwrap().text),
        "following should resume once a taller window fits the whole log"
    );
    assert!(!line_in_view(&app, &slight[0].text));
}

#[test]
fn theme_choice_survives_relaunch_and_a_failed_save() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    let launch = || {
        let app = App::new().unwrap();
        appearance::wire(&app, Some(dir.path().to_path_buf()));
        app
    };
    let app = launch();
    let theme = app.global::<Theme>();
    assert!(!theme.get_dark());
    theme.invoke_toggle();
    assert!(theme.get_dark());
    assert!(launch().global::<Theme>().get_dark());

    // A folder in the way of the temporary file makes the save fail.
    let temp = format!("appearance.{}.tmp", std::process::id());
    std::fs::create_dir(dir.path().join(temp)).unwrap();
    theme.invoke_toggle();
    assert!(!theme.get_dark());
    assert!(launch().global::<Theme>().get_dark());
}

fn press_mod_tab(app: &App, modifier: Key) {
    let m: slint::SharedString = modifier.into();
    let tab: slint::SharedString = Key::Tab.into();
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: m.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: tab.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text: tab });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text: m });
}

fn season_manifest(count: usize, per_season: usize) -> InspectionManifest {
    InspectionManifest {
        version: 2,
        items: (1..=count)
            .map(|n| ManifestItem {
                id: ItemId::parse(&format!("ep{n:02}")),
                name: format!("Show {n:02}.mkv"),
                release: format!("Season {}", (n - 1) / per_season + 1),
                metadata: InspectionMetadata::default(),
                inspection_error: None,
            })
            .collect(),
        subtitle_candidates: BTreeMap::new(),
    }
}

fn focus_window_root(app: &App) {
    // Opening and closing a dialog returns focus to `keys` (the window root).
    app.set_dialog_open(true);
    mock_elapsed_time(Duration::from_millis(16));
    app.set_dialog_open(false);
    mock_elapsed_time(Duration::from_millis(16));
}

/// Tabs from the window root to the control immediately above the Remux queue list (`None` when
/// unlocked, `Failed` filter tab when locked).
fn focus_above_remux_queue(app: &App, locked: bool) {
    focus_window_root(app);
    // 4 title bar buttons + 4 mode/settings controls + library entries + (unlocked: Open folder +
    // presets) + 4 filter tabs + (unlocked: Select all + None).
    let library = app.get_remux_library().row_count();
    let unlocked_extra = if locked {
        0
    } else {
        1 + app.get_presets().row_count() + 2
    };
    for _ in 0..(4 + 4 + library + 4 + unlocked_extra) {
        press(app, &[Key::Tab]);
    }
}

fn launch_remux_with_done_episodes(
    count: usize,
    per_season: usize,
    done_ids: &[&str],
    stop_after: bool,
) -> (tokio::runtime::Runtime, App, CoreHandle, SlintPublisher) {
    use mkv_core::pipeline::{BatchItemInfo, ItemOutcome, JobEvent, EVENT_VERSION};
    use mkv_desktop_core::draft::DraftChanges;

    let inspector = FakeInspector::default();
    inspector
        .manifests
        .lock()
        .unwrap()
        .insert("/remux".into(), season_manifest(count, per_season));
    let launcher = FakeLauncher::default();
    let (rt, app, core, publisher) = harness(inspector, launcher.clone());

    rt.block_on(core.dispatch(Intent::EditDraft {
        mode: PipelineMode::Remux,
        changes: DraftChanges {
            input_dir: Some("/remux".into()),
            ..DraftChanges::default()
        },
    }))
    .unwrap();
    rt.block_on(core.dispatch(Intent::ScanDirectory {
        mode: PipelineMode::Remux,
        path: "/remux".into(),
        no_cache: false,
    }))
    .unwrap();
    publisher.flush();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(920.0, 520.0));
    mock_elapsed_time(Duration::from_millis(16));

    rt.block_on(core.dispatch(Intent::Run {
        mode: PipelineMode::Remux,
    }))
    .unwrap();
    {
        let sink = launcher.sink.lock().unwrap();
        let (_, _, ref actor_sink) = *sink.as_ref().unwrap();
        let items: Vec<_> = (1..=count)
            .map(|n| BatchItemInfo {
                id: ItemId::parse(&format!("ep{n:02}")),
                file: format!("Show {n:02}.mkv"),
            })
            .collect();
        actor_sink.event(&JobEvent::BatchStart {
            version: EVENT_VERSION,
            total: items.len(),
            input_dir: "/remux".into(),
            items: Some(items),
        });
        for id in done_ids {
            actor_sink.event(&JobEvent::ItemComplete {
                version: EVENT_VERSION,
                id: ItemId::parse(id),
                file: format!("{id}.mkv"),
                status: ItemOutcome::Completed,
                reason: None,
                error: None,
                duration_sec: Some(0.1),
            });
        }
    }
    rt.block_on(async {
        for _ in 0..100 {
            if core.state().await.unwrap().remux.filters.done == done_ids.len() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    if stop_after {
        rt.block_on(core.dispatch(Intent::Stop {
            mode: PipelineMode::Remux,
        }))
        .unwrap();
    }
    let _ = rt.block_on(core.state()).unwrap();
    publisher.flush();
    (rt, app, core, publisher)
}

#[test]
fn queue_tab_traversal_reaches_every_episode() {
    let inspector = FakeInspector::default();
    inspector
        .manifests
        .lock()
        .unwrap()
        .insert("/anime".into(), season_manifest(45, 15));

    let (rt, app, core, publisher) = harness(inspector, FakeLauncher::default());
    rt.block_on(core.dispatch(Intent::ScanDirectory {
        mode: PipelineMode::Remux,
        path: "/anime".into(),
        no_cache: false,
    }))
    .unwrap();
    publisher.flush();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(920.0, 520.0));
    mock_elapsed_time(Duration::from_millis(16));

    let flush = || {
        let _ = rt.block_on(core.state()).unwrap();
        publisher.flush();
    };
    let row_ids = || -> Vec<String> {
        let model = app.get_remux_rows();
        (0..model.row_count())
            .map(|i| model.row_data(i).unwrap().id.to_string())
            .collect()
    };
    let all_selected = |expected: bool| {
        let model = app.get_remux_rows();
        (0..model.row_count()).all(|i| model.row_data(i).unwrap().selected == expected)
    };
    let episode_in_view = |name: &str| {
        let list = i_slint_backend_testing::ElementQuery::from_root(&app)
            .match_id("QueuePane::list")
            .find_first()
            .expect("QueuePane::list");
        let list_top = list.absolute_position().y;
        let list_bottom = list_top + list.size().height;
        let Some(row) = ElementHandle::find_by_accessible_label(&app, name).next() else {
            return false;
        };
        let top = row.absolute_position().y;
        let bottom = top + row.size().height;
        top >= list_top && bottom <= list_bottom
    };

    let expected_ids: Vec<String> = (1..=45).map(|n| format!("ep{n:02}")).collect();
    assert_eq!(row_ids(), expected_ids);

    // Confirm focus lands on "None" (the control immediately above the queue).
    focus_above_remux_queue(&app, false);
    press(&app, &[Key::Return]);
    flush();
    assert!(all_selected(false), "expected focus on None");
    press_mod_tab(&app, Key::Shift);
    press(&app, &[Key::Return]);
    flush();
    assert!(all_selected(true), "expected focus on Select all");
    press(&app, &[Key::Tab]);

    // 1. Scroll into the middle, enter from above, traverse ep01..ep45, and exit in one Tab.
    app.invoke_inspect("ep23".into());
    flush();
    app.invoke_reveal(Mode::Remux, 22);
    mock_elapsed_time(Duration::from_millis(16));
    let mid_scroll = app.get_remux_scroll();
    assert!(mid_scroll < 0.0, "expected queue scrolled into the middle");

    press(&app, &[Key::Tab]);
    mock_elapsed_time(Duration::from_millis(16));
    let top_scroll = app.get_remux_scroll();
    assert!(
        top_scroll > mid_scroll,
        "entering from above should scroll up from {mid_scroll}, got {top_scroll}"
    );
    assert_eq!(
        app.get_remux_inspector().id,
        "ep23",
        "focusing alone must not change inspection"
    );
    assert!(
        all_selected(true),
        "focusing alone must not change inclusion"
    );

    for (n, id) in (1..=45).zip(&expected_ids) {
        let name = format!("Show {n:02}.mkv");
        assert!(
            episode_in_view(&name),
            "forward traversal did not bring {name} into view"
        );
        // Include -> episode name -> activate to confirm identity -> Move up -> Move down -> next.
        press(&app, &[Key::Tab, Key::Return]);
        flush();
        assert_eq!(
            app.get_remux_inspector().id,
            id.as_str(),
            "forward traversal missed {id}"
        );
        press(&app, &[Key::Tab, Key::Tab, Key::Tab]);
    }
    mock_elapsed_time(Duration::from_millis(16));
    let bottom_scroll = app.get_remux_scroll();
    assert!(
        bottom_scroll < top_scroll,
        "forward traversal should scroll down from {top_scroll}, got {bottom_scroll}"
    );

    // The final Tab above exited ep45's Move down to the adjacent control (Subtitle source).
    // Two more Tabs pass Run remux to Log.
    press(&app, &[Key::Tab, Key::Tab, Key::Return]);
    assert!(
        app.get_log_open(),
        "expected one Tab to exit queue to Inspector"
    );
    press(&app, &[Key::Return]);
    assert!(!app.get_log_open());
    assert!(all_selected(true));
    assert_eq!(row_ids(), expected_ids);

    // 2. Scroll into the middle again, enter from below via Shift+Tab, traverse ep45..ep01, and
    // exit in one Shift+Tab back to None.
    press_mod_tab(&app, Key::Shift);
    press_mod_tab(&app, Key::Shift);
    app.invoke_inspect("ep23".into());
    flush();
    app.invoke_reveal(Mode::Remux, 22);
    mock_elapsed_time(Duration::from_millis(16));
    let mid_scroll_again = app.get_remux_scroll();
    assert!(
        mid_scroll_again < top_scroll && mid_scroll_again > bottom_scroll,
        "expected middle scroll between {bottom_scroll} and {top_scroll}, got {mid_scroll_again}"
    );

    press_mod_tab(&app, Key::Shift);
    mock_elapsed_time(Duration::from_millis(16));
    let entered_bottom_scroll = app.get_remux_scroll();
    assert!(
        entered_bottom_scroll < mid_scroll_again,
        "entering from below should scroll down from {mid_scroll_again}, got {entered_bottom_scroll}"
    );
    assert_eq!(app.get_remux_inspector().id, "ep23");

    for (n, id) in (1..=45).rev().zip(expected_ids.iter().rev()) {
        let name = format!("Show {n:02}.mkv");
        assert!(
            episode_in_view(&name),
            "backward traversal did not bring {name} into view"
        );
        // Move down -> Move up -> episode name -> activate to confirm identity -> Include -> prev.
        press_mod_tab(&app, Key::Shift);
        press_mod_tab(&app, Key::Shift);
        press(&app, &[Key::Return]);
        flush();
        assert_eq!(
            app.get_remux_inspector().id,
            id.as_str(),
            "backward traversal missed {id}"
        );
        press_mod_tab(&app, Key::Shift);
        press_mod_tab(&app, Key::Shift);
    }
    mock_elapsed_time(Duration::from_millis(16));
    let returned_top_scroll = app.get_remux_scroll();
    assert!(
        returned_top_scroll > entered_bottom_scroll,
        "backward traversal should scroll up from {entered_bottom_scroll}, got {returned_top_scroll}"
    );

    // The final Shift+Tab above exited ep01's Include directly back to None.
    press(&app, &[Key::Return]);
    flush();
    assert!(
        all_selected(false),
        "expected one Shift+Tab to exit queue directly to None"
    );
    assert_eq!(row_ids(), expected_ids);
}

#[test]
fn queue_tab_traversal_skips_filtered_and_empty_rows() {
    let (rt, app, core, publisher) =
        launch_remux_with_done_episodes(20, 10, &["ep03", "ep19"], true);
    let flush = || {
        let _ = rt.block_on(core.state()).unwrap();
        publisher.flush();
    };
    let press_space = || {
        let sp = slint::SharedString::from(" ");
        app.window()
            .dispatch_event(WindowEvent::KeyPressed { text: sp.clone() });
        app.window()
            .dispatch_event(WindowEvent::KeyReleased { text: sp });
    };

    // Done filter matches only ep03 and ep19 (unlocked: Include -> episode name).
    app.invoke_set_filter(QueueFilter::Done);
    app.invoke_inspect("ep01".into());
    flush();
    focus_above_remux_queue(&app, false);

    // Enter -> ep03 Include -> ep03 name; Ctrl/Alt/Meta+Tab must not advance focus.
    press(&app, &[Key::Tab, Key::Tab, Key::Return]);
    flush();
    assert_eq!(app.get_remux_inspector().id, "ep03");
    press_mod_tab(&app, Key::Control);
    press_mod_tab(&app, Key::Alt);
    press_mod_tab(&app, Key::Meta);

    // One Tab from ep03 name reaches ep19 Include, next Tab reaches ep19 name, one Tab exits.
    press(&app, &[Key::Tab, Key::Tab, Key::Return]);
    flush();
    assert_eq!(app.get_remux_inspector().id, "ep19");
    press(&app, &[Key::Tab, Key::Tab, Key::Tab, Key::Return]);
    assert!(app.get_log_open());
    press(&app, &[Key::Return]);

    // Reverse with Key::Backtab: Subtitle source -> ep19 name -> ep19 Include -> ep03 name -> ep03 Include -> None.
    press(&app, &[Key::Backtab, Key::Backtab]);
    app.invoke_inspect("ep01".into());
    flush();
    press(&app, &[Key::Backtab, Key::Return]);
    flush();
    assert_eq!(app.get_remux_inspector().id, "ep19");
    press(&app, &[Key::Backtab, Key::Backtab, Key::Return]);
    flush();
    assert_eq!(app.get_remux_inspector().id, "ep03");
    press(&app, &[Key::Backtab, Key::Backtab, Key::Return]);
    flush();
    assert!(!app.get_remux_rows().row_data(0).unwrap().selected);
    press(&app, &[Key::Backtab, Key::Return]); // Select all
    flush();
    assert!(app.get_remux_rows().row_data(0).unwrap().selected);

    // Space still activates Include checkboxes without breaking traversal.
    app.invoke_set_filter(QueueFilter::All);
    flush();
    press(&app, &[Key::Tab, Key::Tab]); // Select all -> None -> ep01 Include
    press_space();
    flush();
    assert!(!app.get_remux_rows().row_data(0).unwrap().selected);
    press_space();
    flush();
    assert!(app.get_remux_rows().row_data(0).unwrap().selected);
    press(&app, &[Key::Backtab]); // back to None

    // Empty filter (Failed): one Tab / Backtab skips the list entirely.
    app.invoke_set_filter(QueueFilter::Failed);
    flush();
    assert!(app.get_remux_head().filter_empty);
    press(&app, &[Key::Tab, Key::Tab, Key::Tab, Key::Return]);
    assert!(app.get_log_open());
    press(&app, &[Key::Return]);
    press(
        &app,
        &[Key::Backtab, Key::Backtab, Key::Backtab, Key::Return],
    );
    flush();
    assert!(!app.get_remux_rows().row_data(0).unwrap().selected);
}

#[test]
fn queue_tab_traversal_locked_visits_episode_names_only() {
    let (rt, app, core, publisher) =
        launch_remux_with_done_episodes(20, 10, &["ep03", "ep19"], false);
    let flush = || {
        let _ = rt.block_on(core.state()).unwrap();
        publisher.flush();
    };
    assert!(app.get_remux_head().selection_locked);

    // Locked with Done filter (gaps): episode name only, exiting directly to BottomBar.
    app.invoke_set_filter(QueueFilter::Done);
    app.invoke_inspect("ep01".into());
    flush();
    focus_above_remux_queue(&app, true);

    press(&app, &[Key::Tab, Key::Return]);
    flush();
    assert_eq!(app.get_remux_inspector().id, "ep03");
    press(&app, &[Key::Tab, Key::Return]);
    flush();
    assert_eq!(app.get_remux_inspector().id, "ep19");
    press(&app, &[Key::Tab, Key::Tab, Key::Return]);
    assert!(
        app.get_log_open(),
        "locked queue should exit directly to BottomBar"
    );
    press(&app, &[Key::Return]);

    // Reverse with Shift+Tab: Stop remux -> ep19 name -> ep03 name -> Failed filter tab.
    press_mod_tab(&app, Key::Shift);
    app.invoke_inspect("ep01".into());
    flush();
    press_mod_tab(&app, Key::Shift);
    press(&app, &[Key::Return]);
    flush();
    assert_eq!(app.get_remux_inspector().id, "ep19");
    press_mod_tab(&app, Key::Shift);
    press(&app, &[Key::Return]);
    flush();
    assert_eq!(app.get_remux_inspector().id, "ep03");
    press_mod_tab(&app, Key::Shift);
    press(&app, &[Key::Return]);
    flush();
    assert_eq!(app.get_remux_head().filter, QueueFilter::Failed);

    // Locked with All filter: still episode name only (no checkbox or reorder controls).
    app.invoke_set_filter(QueueFilter::All);
    app.invoke_inspect("ep10".into());
    flush();
    press(&app, &[Key::Tab, Key::Return]);
    flush();
    assert_eq!(app.get_remux_inspector().id, "ep01");
    press(&app, &[Key::Tab, Key::Return]);
    flush();
    assert_eq!(app.get_remux_inspector().id, "ep02");
    press_mod_tab(&app, Key::Shift);
    press(&app, &[Key::Return]);
    flush();
    assert_eq!(app.get_remux_inspector().id, "ep01");
    press_mod_tab(&app, Key::Shift);
    press(&app, &[Key::Return]);
    flush();
    assert_eq!(app.get_remux_head().filter, QueueFilter::Failed);
}

#[test]
fn queue_tab_traversal_handles_extract_mode_cards_and_modals() {
    let inspector = FakeInspector::default();
    {
        let mut manifests = inspector.manifests.lock().unwrap();
        manifests.insert("/remux".into(), season_manifest(20, 10));
        manifests.insert("/extract".into(), season_manifest(45, 15));
    }
    let (rt, app, core, publisher) = harness(inspector, FakeLauncher::default());
    for (mode, path) in [
        (PipelineMode::Remux, "/remux"),
        (PipelineMode::Extract, "/extract"),
    ] {
        rt.block_on(core.dispatch(Intent::ScanDirectory {
            mode,
            path: path.into(),
            no_cache: false,
        }))
        .unwrap();
    }
    publisher.flush();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(920.0, 520.0));
    mock_elapsed_time(Duration::from_millis(16));
    let flush = || {
        let _ = rt.block_on(core.state()).unwrap();
        publisher.flush();
    };

    // Scroll Remux, switch to Extract, and verify independent mode scroll + Extract exit with no
    // interactive Inspector controls.
    app.invoke_reveal(Mode::Remux, 18);
    mock_elapsed_time(Duration::from_millis(16));
    let remux_scroll = app.get_remux_scroll();
    assert!(remux_scroll < 0.0);

    app.set_mode(Mode::Extract);
    mock_elapsed_time(Duration::from_millis(16));
    assert_eq!(app.get_extract_scroll(), 0.0);
    app.invoke_inspect("ep20".into());
    flush();

    focus_window_root(&app);
    press_mod_tab(&app, Key::Shift); // Log
    press_mod_tab(&app, Key::Shift); // Run extract
    press_mod_tab(&app, Key::Shift); // ep45 Move down
    mock_elapsed_time(Duration::from_millis(16));
    assert!(app.get_extract_scroll() < 0.0);
    assert_eq!(app.get_remux_scroll(), remux_scroll);
    press_mod_tab(&app, Key::Shift); // ep45 Move up
    press_mod_tab(&app, Key::Shift); // ep45 name
    press(&app, &[Key::Return]);
    flush();
    assert_eq!(app.get_extract_inspector().id, "ep45");
    // Move up -> Move down -> exits in one Tab to Run extract -> one Tab to Log.
    press(&app, &[Key::Tab, Key::Tab, Key::Tab, Key::Tab, Key::Return]);
    assert!(app.get_log_open());
    press(&app, &[Key::Return]);

    // Modal focus in SettingsSheet and ConfirmDialog stays inside the modal over a long queue.
    app.set_sheet_open(true);
    mock_elapsed_time(Duration::from_millis(16));
    press(&app, &[Key::Tab, Key::Backtab, Key::Return]);
    assert!(!app.get_sheet_open());
    app.global::<Sheet>().invoke_clear_cache();
    mock_elapsed_time(Duration::from_millis(16));
    assert!(app.get_dialog_open());
    press(&app, &[Key::Tab, Key::Backtab, Key::Return]);
    assert!(!app.get_dialog_open());

    // Status card replacing the list skips hidden episode rows while keeping the card action reachable.
    rt.block_on(core.dispatch(Intent::ScanDirectory {
        mode: PipelineMode::Extract,
        path: "/missing".into(),
        no_cache: false,
    }))
    .unwrap();
    flush();
    assert!(app.get_extract_head().card_shown);
    assert!(
        ElementHandle::find_by_accessible_label(&app, "Choose another folder…")
            .next()
            .is_some()
    );
    focus_window_root(&app);
    press_mod_tab(&app, Key::Shift); // Log
    press_mod_tab(&app, Key::Shift); // Choose another folder…
    press_mod_tab(&app, Key::Shift); // Open folder… (sidebar) — skipped hidden queue rows
    press(&app, &[Key::Tab]); // back to Choose another folder…
    press(&app, &[Key::Tab, Key::Return]); // directly to Log
    assert!(app.get_log_open());
}

mod languages;
