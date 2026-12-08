//! Headless tests of the generated UI through Slint's testing backend. Each test runs on its own
//! thread, where it installs its own platform.

use crate::inspector::sample_view;
use crate::publisher::{install_models, SlintPublisher};
use i_slint_backend_testing::{ElementHandle, TestingBackend, TestingBackendOptions};
use mkv_anime_batch_ui::{App, Focus, FontProbe, Mode, QueueFilter, Sheet, Surface, Theme};
use mkv_desktop_core::actor::{Publisher, ScanView, ViewState};
use mkv_desktop_core::presentation::{self, Bucket, Tone};
use mkv_desktop_core::queue::Row;
use mkv_desktop_core::snapshot::ItemStatus;
use mkv_desktop_core::DirectoryIdentity;
use slint::{Color, ComponentHandle, Model};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// Installs Slint's software-renderer testing backend on the current test thread.
fn init_software_renderer() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
}

/// `desktop-slint/ui/build.rs` keeps Slint element debug info (required by
/// `ElementHandle::find_by_element_type_name`) only when `PROFILE=debug`.
fn assert_slint_debug_info(enabled: bool) {
    assert!(
        enabled,
        "desktop-slint ui_tests require a debug build (PROFILE=debug keeps Slint element debug info for find_by_element_type_name; run without --release)"
    );
}

/// A window with its row models, as `main` builds it.
fn new_app() -> App {
    assert_slint_debug_info(cfg!(slint_debug_info));
    let app = App::new().unwrap();
    install_models(&app);
    app
}

#[test]
fn ui_tests_require_debug_profile() {
    assert_slint_debug_info(cfg!(slint_debug_info));
}

#[test]
#[should_panic(expected = "desktop-slint ui_tests require a debug build")]
fn ui_tests_guard_explains_missing_debug_info() {
    assert_slint_debug_info(false);
}

/// Applies `state` to `app` as a hop to the event loop would, through a fresh publisher: its rows
/// replace the model's. A test of the in-place path keeps one publisher instead.
fn apply(app: &App, state: &ViewState) {
    SlintPublisher::new(app).show(state);
}

#[test]
fn the_window_shows_published_values_and_its_title_bar_buttons_answer() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    let mut state = ViewState::new(None);
    state.remux.title = "Frieren".into();
    state.remux.count_text = "12 episodes".into();
    state.busy = true;
    apply(&app, &state);
    app.show().unwrap();

    for text in ["Frieren", "12 episodes"] {
        assert_eq!(
            ElementHandle::find_by_accessible_label(&app, text).count(),
            1,
            "{text:?} is shown"
        );
    }
    assert!(app.get_busy());

    // The bar shows the mode shown's count and clock, and takes a later publication of them.
    state.extract.count_text = "3 episodes".into();
    state.extract.clock = "0:07 elapsed".into();
    apply(&app, &state);
    app.set_mode(Mode::Extract);
    frame(&app);
    only(&app, "3 episodes");
    only(&app, "0:07 elapsed");
    state.extract.clock = "0:08 elapsed".into();
    apply(&app, &state);
    frame(&app);
    only(&app, "0:08 elapsed");
    app.set_mode(Mode::Remux);
    frame(&app);
    only(&app, "12 episodes");

    let mut controls = app.get_remux_controls();
    controls.tone = mkv_anime_batch_ui::StatusTone::Running;
    controls.status = "Running".into();
    app.set_remux_controls(controls);
    frame(&app);
    assert_eq!(
        only(&app, "Remux").accessible_description().as_deref(),
        Some("Running")
    );

    let closes = Rc::new(Cell::new(0));
    let minimizes = Rc::new(Cell::new(0));
    let maximizes = Rc::new(Cell::new(0));
    let counter = Rc::clone(&closes);
    app.on_close_window(move || counter.set(counter.get() + 1));
    let counter = Rc::clone(&minimizes);
    app.on_minimize_window(move || counter.set(counter.get() + 1));
    let counter = Rc::clone(&maximizes);
    app.on_toggle_maximize_window(move || counter.set(counter.get() + 1));
    let press = |label: &str| {
        let mut buttons: Vec<_> = ElementHandle::find_by_accessible_label(&app, label).collect();
        assert_eq!(buttons.len(), 1, "one {label:?} button");
        buttons.pop().unwrap().invoke_accessible_default_action();
    };

    press("Close window");
    press("Minimize window");
    press("Minimize window");
    press("Maximize window");
    assert!(
        !app.window().is_maximized(),
        "Maximize leaves App.maximized to the window manager's answer"
    );
    press("Maximize window");
    assert_eq!((closes.get(), minimizes.get(), maximizes.get()), (1, 2, 2));
    app.hide().unwrap();
}

/// The middle of the gap between the close and the minimize lights.
fn traffic_light_gap(app: &App) -> slint::LogicalPosition {
    let light = only(app, "Close window");
    let (at, size) = (light.absolute_position(), light.size());
    slint::LogicalPosition::new(at.x + size.width + 4.0, at.y + size.height / 2.0)
}

/// The mouse cursor the window shows now.
fn mouse_cursor(app: &App) -> i_slint_core::cursor::MouseCursorInner {
    use i_slint_backend_testing::testing_backend::TestingWindow;
    let adapter = i_slint_core::window::WindowInner::from_pub(app.window()).window_adapter();
    let window = adapter
        .internal(i_slint_core::InternalToken)
        .and_then(|internal| (internal as &dyn std::any::Any).downcast_ref::<TestingWindow>())
        .expect("TestingWindow");
    window.mouse_cursor()
}

/// The pointer moved to `at`, and the fades given time to end.
fn hover_at(app: &App, at: slint::LogicalPosition) {
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved { position: at });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(300));
}

/// Moves the pointer off to `(1, 1)`, then onto `el`'s centre and waits past the tooltip delay so
/// its `TipCard` shows; returns the centre position.
fn hover_center_for_tip(app: &App, el: &ElementHandle) -> slint::LogicalPosition {
    hover_at(app, slint::LogicalPosition::new(1.0, 1.0));
    let (at, size) = (el.absolute_position(), el.size());
    let p = slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved { position: p });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    frame(app);
    p
}

/// Sends a left mouse press through both `watch_window`'s winit mirror (the testing backend has no
/// winit) and Slint's window event delivery so the child control still receives it.
fn press_left_at(app: &App, position: slint::LogicalPosition) {
    crate::notify_window_press(app);
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed {
            position,
            button: slint::platform::PointerEventButton::Left,
        });
}

/// Sends a left mouse release through `watch_window`'s winit mirror and Slint, as `press_left_at`.
fn release_left_at(app: &App, position: slint::LogicalPosition) {
    crate::notify_window_release(app);
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerReleased {
            position,
            button: slint::platform::PointerEventButton::Left,
        });
}

/// The traffic lights' glyphs light while the pointer is anywhere over the group, the gaps
/// between the lights included (.traffic-lights:hover), and go out away from it.
#[test]
fn the_traffic_lights_glyphs_stay_lit_across_the_gaps() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.show().unwrap();
    let lit = || {
        let glyphs: Vec<_> =
            ElementHandle::find_by_element_id(&app, "TrafficLight::glyph-path").collect();
        assert_eq!(glyphs.len(), 3, "three glyphs");
        glyphs.iter().all(|glyph| glyph.computed_opacity() > 0.99)
    };
    let gap = traffic_light_gap(&app);
    hover_at(&app, slint::LogicalPosition::new(gap.x + 200.0, gap.y));
    assert!(!lit(), "away from the group");
    hover_at(&app, slint::LogicalPosition::new(gap.x - 8.0, gap.y));
    assert!(lit(), "on a light");
    hover_at(&app, gap);
    assert!(lit(), "in the gap");
    app.hide().unwrap();
}

/// A double-click in a gap between the traffic lights maximizes, as on the rest of the title
/// bar; a single click does nothing. (A drag from the gap moving the window rests on
/// WindowMoveArea's filter: the testing window's move counter is behind Slint's internal
/// feature.)
#[test]
fn a_double_click_between_the_traffic_lights_maximizes() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    let maximizes = Rc::new(Cell::new(0));
    let counter = Rc::clone(&maximizes);
    app.on_toggle_maximize_window(move || counter.set(counter.get() + 1));
    app.show().unwrap();
    let gap = traffic_light_gap(&app);

    click_at(&app, gap.x, gap.y);
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1000));
    assert_eq!(maximizes.get(), 0, "a single click does nothing");
    click_at(&app, gap.x, gap.y);
    click_at(&app, gap.x, gap.y);
    assert_eq!(maximizes.get(), 1, "a double-click requests maximize");
    assert!(
        !app.window().is_maximized(),
        "App.maximized waits for the window manager's answer"
    );
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1000));
    click_at(&app, gap.x, gap.y);
    click_at(&app, gap.x, gap.y);
    assert_eq!(
        maximizes.get(),
        2,
        "and a second double-click requests toggle again"
    );
    app.hide().unwrap();
}

/// Publications from another thread hop to the event loop, where the newest one is bound, and so
/// do a draft edit's answer and an Inspect's, through the window's wiring. The only test with a
/// threaded platform: Slint keeps one event loop proxy per process.
#[test]
fn a_publication_from_another_thread_reaches_the_window() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: true,
        ..Default::default()
    })))
    .unwrap();
    let app = new_app();
    let publisher = SlintPublisher::new(&app);
    // A draft edit sent, whose answer comes from the runtime's thread too.
    let edits = publisher.edits();
    let workers = crate::settings::DraftKey::Workers;
    edits
        .lock()
        .unwrap()
        .begin(Mode::Remux, workers, &Default::default());
    let answered =
        crate::settings::settle_later(app.as_weak(), Arc::clone(&edits), Mode::Remux, workers);
    let worker = std::thread::spawn(move || {
        for (seq, title) in [(1, "Older"), (2, "Frieren")] {
            let mut state = ViewState::new(None);
            state.seq = seq;
            state.remux.title = title.into();
            state.busy = true;
            publisher.state(&state);
        }
        answered(Ok(false));
        // Queued behind the hops, so the loop applies them first.
        slint::quit_event_loop().unwrap();
    });
    slint::run_event_loop().unwrap();
    worker.join().unwrap();
    assert_eq!(app.get_remux_head().title, "Frieren");
    assert!(app.get_busy());
    assert!(
        !edits.lock().unwrap().has(Mode::Remux, workers),
        "the answer settled the edit on the event loop"
    );

    // Through the window's wiring, each mode's pick is answered for that mode (pr-p2-review #1):
    // `a` picked in Remux, then in Extract before Remux's answer; that answer drops Remux's mark
    // and leaves Extract's pick marked.
    use crate::intents::tests::{Episodes, NoJobs, NoSamples};
    use mkv_desktop_core::actor::{Core, Ports};
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let publisher = SlintPublisher::new(&app);
    let ports = Ports {
        inspector: Episodes,
        launcher: NoJobs,
        sampler: NoSamples,
    };
    let core = Core::spawn(runtime.handle().clone(), publisher.clone(), ports);
    crate::intents::wire(&app, core, runtime.handle().clone(), publisher);
    app.set_mode(Mode::Remux);
    app.set_remux_pending_inspect("a".into());
    app.invoke_inspect("a".into());
    app.set_mode(Mode::Extract);
    app.set_extract_pending_inspect("a".into());
    // The loop runs until a mark is dropped, or for 5 s.
    let answered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (window, seen) = (app.as_weak(), Arc::clone(&answered));
    let poll = std::thread::spawn(move || {
        use std::sync::atomic::Ordering::Relaxed;
        for _ in 0..500 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            if seen.load(Relaxed) {
                return;
            }
            let seen = Arc::clone(&seen);
            let _ = window.upgrade_in_event_loop(move |app| {
                if app.get_remux_pending_inspect().is_empty()
                    || app.get_extract_pending_inspect().is_empty()
                {
                    seen.store(true, Relaxed);
                    slint::quit_event_loop().unwrap();
                }
            });
        }
        slint::quit_event_loop().unwrap();
    });
    slint::run_event_loop().unwrap();
    poll.join().unwrap();
    assert!(answered.load(std::sync::atomic::Ordering::Relaxed));
    assert_eq!(app.get_remux_pending_inspect(), "", "Remux's answer");
    assert_eq!(app.get_extract_marked(), "a", "Extract keeps its own pick");
}

/// A selected, queued row named `id`.
fn row(id: &str) -> Row {
    Row {
        id: id.into(),
        name: id.into(),
        release: ".".into(),
        in_manifest: true,
        selected: true,
        status: ItemStatus::Queued,
        progress: None,
        participant: false,
        label: "Queued".into(),
        tone: Tone::Mute,
        title: String::new(),
        meta: String::new(),
        meta_error: false,
        bucket: Some(Bucket::Todo),
    }
}

/// The one element labelled `label`.
fn only(app: &App, label: &str) -> ElementHandle {
    let mut found: Vec<_> = ElementHandle::find_by_accessible_label(app, label).collect();
    assert_eq!(found.len(), 1, "one {label:?}");
    found.pop().unwrap()
}

#[test]
fn rows_render_with_their_accessible_labels_and_their_controls_answer() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    let mut state = ViewState::new(None);
    let mut running = row("Frieren - 02.mkv");
    running.status = ItemStatus::Processing;
    running.progress = Some(40.0);
    running.label = "40% · 3s".into();
    running.tone = Tone::Info;
    let mut first = row("Frieren - 01.mkv");
    first.meta = "FLAC → Opus · 2 subtitles".into();
    state.remux.rows = Arc::new(vec![first, running]);
    state.remux.manifest_rev = 1;
    state.remux.empty = None;
    let publisher = SlintPublisher::new(&app);
    publisher.show(&state);
    app.show().unwrap();

    // The pick reads its meta line too, as the webview's button reads its content.
    assert_eq!(
        only(&app, "Frieren - 01.mkv")
            .accessible_description()
            .as_deref(),
        Some("FLAC → Opus · 2 subtitles")
    );
    for label in [
        "Include Frieren - 01.mkv in the batch",
        "Include Frieren - 02.mkv in the batch",
        "Frieren - 01.mkv",
        "40% · 3s",
    ] {
        only(&app, label);
    }
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Move up").count(),
        2
    );
    assert_eq!(app.get_remux_rows().row_count(), 2);

    let calls = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = Rc::clone(&calls);
    app.on_set_selected(move |id, selected| {
        log.borrow_mut().push(format!("select {id} {selected}"))
    });
    let log = Rc::clone(&calls);
    app.on_set_all_selected(move |selected| log.borrow_mut().push(format!("all {selected}")));
    let log = Rc::clone(&calls);
    app.on_reorder(move |id, up| log.borrow_mut().push(format!("reorder {id} {up}")));
    let log = Rc::clone(&calls);
    app.on_inspect(move |id| log.borrow_mut().push(format!("inspect {id}")));
    let log = Rc::clone(&calls);
    app.on_set_filter(move |filter| log.borrow_mut().push(format!("filter {filter:?}")));

    only(&app, "Include Frieren - 01.mkv in the batch").invoke_accessible_default_action();
    only(&app, "Select all").invoke_accessible_default_action();
    only(&app, "None").invoke_accessible_default_action();
    let downs: Vec<_> = ElementHandle::find_by_accessible_label(&app, "Move down").collect();
    downs[0].invoke_accessible_default_action();
    only(&app, "Frieren - 02.mkv").invoke_accessible_default_action();
    // The chip's label carries its count, as the webview chip's text does.
    only(&app, "Done 0").invoke_accessible_default_action();
    assert_eq!(
        *calls.borrow(),
        [
            "select Frieren - 01.mkv false",
            "all true",
            "all false",
            "reorder Frieren - 01.mkv false",
            "inspect Frieren - 02.mkv",
            "filter Done",
        ]
    );
    // Marked at once, before the core answers.
    assert_eq!(app.get_remux_pending_inspect(), "Frieren - 02.mkv");

    // A locked selection refuses the checkbox and the bulk buttons.
    state.seq = 1;
    state.remux.controls.selection_locked = true;
    state.remux.filters.done = 1;
    publisher.show(&state);
    only(&app, "Done 1");
    calls.borrow_mut().clear();
    only(&app, "Include Frieren - 01.mkv in the batch").invoke_accessible_default_action();
    only(&app, "Select all").invoke_accessible_default_action();
    assert!(calls.borrow().is_empty());
    app.hide().unwrap();
}

/// Before the first publication the bar shows the markup's own labels (index.html).
#[test]
fn the_bar_shows_its_own_labels_before_the_first_publication() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.show().unwrap();
    frame(&app);
    for label in ["Run remux", "Ready", "Not started"] {
        only(&app, label);
    }
    app.hide().unwrap();
}

/// An accessibility action uses the current mode even before its button has been repainted.
#[test]
fn a_job_button_action_reads_the_current_mode_before_paint() {
    use mkv_anime_batch_ui::JobControls;

    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.set_extract_controls(JobControls {
        owns: true,
        stop_label: "Stop".into(),
        ..Default::default()
    });
    let actions = Rc::new(RefCell::new(Vec::new()));
    let runs = Rc::clone(&actions);
    app.on_run(move || runs.borrow_mut().push("run"));
    let stops = Rc::clone(&actions);
    app.on_stop(move || stops.borrow_mut().push("stop"));
    app.show().unwrap();
    frame(&app);
    let button = only(&app, "Run remux");

    app.set_mode(Mode::Extract);
    assert_eq!(
        button.accessible_label().as_deref(),
        Some("Stop"),
        "the label is read live too"
    );
    button.invoke_accessible_default_action();
    assert_eq!(*actions.borrow(), ["stop"]);

    app.set_extract_controls(JobControls {
        stop_disabled: true,
        ..app.get_extract_controls()
    });
    button.invoke_accessible_default_action();
    assert_eq!(*actions.borrow(), ["stop"]);
    frame(&app);
    assert_eq!(only(&app, "Stop").accessible_enabled(), Some(false));
    app.hide().unwrap();
}

#[test]
fn an_empty_queue_shows_the_empty_card_and_each_mode_its_own_list() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    let mut state = ViewState::new(None);
    state.extract.rows = Arc::new(vec![row("Frieren - 01.mkv")]);
    state.extract.empty = None;
    state.extract.title = "Frieren".into();
    apply(&app, &state);
    // The window's real size, so the card has room to stretch into.
    app.window().set_size(slint::PhysicalSize::new(920, 640));
    app.show().unwrap();

    let card = only(&app, "No episodes yet");
    // The header keeps its own height over a card: the chips stay right under the title.
    let (title, chip) = (only(&app, "No folder open"), only(&app, "All 0"));
    let gap = chip.absolute_position().y - title.absolute_position().y;
    assert!(gap < 60.0, "the chips sit {gap}px below the title");
    assert!(card.absolute_position().y > chip.absolute_position().y);
    let opened = Rc::new(Cell::new(0));
    let counter = Rc::clone(&opened);
    app.on_open_folder(move || counter.set(counter.get() + 1));
    // The empty card's button and the Library's, each named by its own text.
    let open_folder = || ["Open folder…", "+ Open folder…"].map(|label| only(&app, label));
    open_folder()
        .iter()
        .for_each(ElementHandle::invoke_accessible_default_action);
    assert_eq!(opened.get(), 2);
    // A batch locks both.
    app.set_busy(true);
    open_folder()
        .iter()
        .for_each(ElementHandle::invoke_accessible_default_action);
    assert_eq!(opened.get(), 2);
    app.set_busy(false);
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Frieren - 01.mkv").count(),
        0
    );

    only(&app, "Extract").invoke_accessible_default_action();
    assert_eq!(app.get_mode(), Mode::Extract);
    only(&app, "Frieren");
    only(&app, "Frieren - 01.mkv");
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "No episodes yet").count(),
        0
    );
    // A loaded queue opens another folder from the Library.
    only(&app, "+ Open folder…").invoke_accessible_default_action();
    assert_eq!(opened.get(), 3);
    app.hide().unwrap();
}

/// A path too long for the list's head elides its lead; the leaf keeps the width it has under a
/// short path.
#[test]
fn the_crumbs_elide_their_lead_before_the_leaf() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    app.show().unwrap();
    // The lead's width and the leaf's, under `lead`.
    let widths = |lead: &str| {
        let mut state = ViewState::new(None);
        state.remux.crumbs = vec![lead.into(), "Season 1".into()];
        apply(&app, &state);
        let lead = format!("{lead}{}", crate::queue::CRUMB_SEPARATOR);
        (
            only(&app, &lead).size().width,
            only(&app, "Season 1").size().width,
        )
    };
    let (_, fits) = widths("Anime");
    let (lead, leaf) = widths(&["Anime"; 100].join(" "));
    assert_eq!(leaf, fits, "the leaf keeps its width");
    assert!(lead > 0.0 && lead + leaf < 920.0, "the lead elides: {lead}");
    app.hide().unwrap();
}

/// A filter that matches no row says so; the rows stay in the model, hidden. One that matches
/// hides the reorder buttons, from Tab too.
#[test]
fn a_filter_with_no_match_says_so() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    let publisher = SlintPublisher::new(&app);
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Frieren - 01.mkv"), row("Frieren - 02.mkv")]);
    state.remux.empty = None;
    publisher.show(&state);
    publisher.show_filter(Mode::Remux, QueueFilter::Failed);
    app.show().unwrap();
    assert_eq!(app.get_remux_head().filter, QueueFilter::Failed);
    only(&app, "No episodes match this filter.");
    assert_eq!(app.get_remux_rows().row_count(), 2);
    // A filter that shows the rows: the order cannot change, so Move up / Move down are out of
    // the accessibility tree, as style.css's `visibility: hidden` takes them out, and Tab passes
    // them.
    let movers = || ElementHandle::find_by_accessible_label(&app, "Move up").count();
    // Every control Tab reaches, from the row's pick round to it again.
    let walk = || {
        let start = "pick:remux:Frieren - 01.mkv";
        tab_to(&app, start);
        let mut reached = vec![];
        for _ in 0..400 {
            key(&app, slint::platform::Key::Tab);
            if focused(&app) == start {
                return reached;
            }
            reached.push(focused(&app));
        }
        panic!("Tab never came back to {start:?}");
    };
    let reorder = |reached: &[String]| {
        reached
            .iter()
            .any(|key| key.starts_with("up:") || key.starts_with("down:"))
    };
    publisher.show_filter(Mode::Remux, QueueFilter::Todo);
    only(&app, "Frieren - 01.mkv");
    assert!(!reorder(&walk()), "Tab passes them");
    assert_eq!(movers(), 0);
    // Nor does a programmatic focus (a closing dialog's) reach them.
    app.global::<Focus>()
        .invoke_restore("up:remux:Frieren - 01.mkv".into());
    frame(&app);
    assert_eq!(focused(&app), "pick:remux:Frieren - 01.mkv");
    publisher.show_filter(Mode::Remux, QueueFilter::All);
    assert_eq!(movers(), 2);
    assert!(reorder(&walk()), "Tab reaches them under All");
    app.hide().unwrap();
}

/// Each list marks its own pick, as the webview keeps one per list: a remux pick does not mark
/// Extract's row of the same id, and remux's answer leaves an Extract pick alone.
#[test]
fn each_mode_marks_its_own_pick() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    let mut state = ViewState::new(None);
    for view in [&mut state.remux, &mut state.extract] {
        view.rows = Arc::new(vec![row("a"), row("b")]);
        view.empty = None;
    }
    apply(&app, &state);
    app.set_extract_head(mkv_anime_batch_ui::QueueHead {
        inspected: "b".into(),
        ..app.get_extract_head()
    });
    app.show().unwrap();

    only(&app, "a").invoke_accessible_default_action();
    assert_eq!(app.get_remux_marked(), "a");
    only(&app, "Extract").invoke_accessible_default_action();
    assert_eq!(
        app.get_extract_marked(),
        "b",
        "Extract keeps its own inspected row"
    );

    only(&app, "a").invoke_accessible_default_action();
    crate::intents::inspect_answered(&app, Mode::Remux, "a");
    assert_eq!(
        app.get_extract_marked(),
        "a",
        "remux's answer is not Extract's"
    );
    crate::intents::inspect_answered(&app, Mode::Extract, "a");
    assert_eq!(app.get_extract_marked(), "b");
    app.hide().unwrap();
}

/// A same-directory rescan updates the visible row in place. A reorder still uses the model
/// the window binds.
#[test]
fn a_kept_model_takes_each_publication_in_place() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    let publisher = SlintPublisher::new(&app);
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("a"), row("b"), row("c")]);
    state.remux.directory = Some(DirectoryIdentity::from_display_canonical("/media/Show"));
    state.remux.manifest_rev = 1;
    state.remux.empty = None;
    publisher.show(&state);
    app.show().unwrap();
    let visible_row = only(&app, "b");
    let model = app.get_remux_rows();
    let labels = || {
        (0..model.row_count())
            .map(|i| model.row_data(i).unwrap())
            .map(|row| format!("{} {}", row.id, row.label))
            .collect::<Vec<_>>()
    };
    assert_eq!(labels(), ["a Queued", "b Queued", "c Queued"]);

    let mut rows = (*state.remux.rows).clone();
    rows[1].label = "40% · 3s".into();
    state.seq = 1;
    state.remux.manifest_rev = 2;
    state.remux.rows = Arc::new(rows.clone());
    publisher.show(&state);
    assert_eq!(labels(), ["a Queued", "b 40% · 3s", "c Queued"]);
    only(&app, "40% · 3s");
    assert!(visible_row.is_valid(), "the rescan kept the visible row");
    // The window still binds the model the rows were written into (which rows a patch writes is
    // `queue::diff_rows`'s test).
    assert!(app.get_remux_rows() == model);

    rows.swap(0, 2);
    state.seq = 2;
    state.remux.rows = Arc::new(rows);
    publisher.show(&state);
    assert_eq!(labels(), ["c Queued", "b 40% · 3s", "a Queued"]);
    assert!(app.get_remux_rows() == model);

    let episode_text = || {
        only(&app, "b")
            .query_descendants()
            .match_type_name("Text")
            .find_first()
            .expect("episode number")
    };
    assert_eq!(episode_text().computed_opacity(), 1.0);
    state.seq = 3;
    Arc::make_mut(&mut state.remux.rows)[1].selected = false;
    publisher.show(&state);
    frame(&app);
    assert_eq!(episode_text().computed_opacity(), 0.45);
    app.hide().unwrap();
}

#[test]
fn episode_name_follows_resizes_and_status_width_changes() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.global::<Surface>().set_gpu(true);
    app.global::<Surface>().set_epoch(1);
    app.window()
        .set_size(slint::LogicalSize::new(1220.0, 640.0));
    let publisher = SlintPublisher::new(&app);
    let name = "A long episode name with enough text to elide at the minimum window width.mkv";
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row(name)]);
    state.remux.empty = None;
    publisher.show(&state);
    app.show().unwrap();

    let read_name_width = || {
        let pick = only(&app, name);
        let text = pick
            .query_descendants()
            .match_type_name("Text")
            .find_all()
            .into_iter()
            .nth(1)
            .expect("episode name");
        assert!(text.size().width > 0.0);
        let name_right = text.absolute_position().x + text.size().width;
        let pick_right = pick.absolute_position().x + pick.size().width;
        assert!((name_right - pick_right).abs() < 1.0, "name fills the pick");
        text.size().width
    };
    let name_width = || {
        frame(&app);
        read_name_width()
    };
    let wide = name_width();
    // Resizes update the episode name's width synchronously in the same pass, with zero lag.
    app.window().set_size(slint::LogicalSize::new(760.0, 640.0));
    let narrow_immediate = read_name_width();
    assert!(narrow_immediate < wide, "narrowed immediately on resize");
    let narrow = name_width();
    assert_eq!(narrow_immediate, narrow, "no second-pass catch-up needed");

    state.seq += 1;
    let r = &mut Arc::make_mut(&mut state.remux.rows)[0];
    r.status = ItemStatus::Processing;
    r.progress = Some(20.0);
    r.label = "20% · 12s".into();
    publisher.show(&state);
    // One pre-render instantiation pass (what `WindowInner::draw_contents` runs before paint)
    // settles both the row update and the name's width in the same frame.
    i_slint_core::window::WindowInner::from_pub(app.window()).ensure_tree_instantiated();
    let processing_immediate = read_name_width();
    assert!(
        processing_immediate < narrow,
        "narrowed on wider status in the same frame"
    );
    assert_eq!(name_width(), processing_immediate);
    only(&app, "20% · 12s");

    // At the narrowest window a spinning row still leaves the name room: the status column takes
    // the label's own shape, not a worst-case reservation.
    state.seq += 1;
    let r = &mut Arc::make_mut(&mut state.remux.rows)[0];
    r.progress = None;
    r.label = "Processing · 0s".into();
    publisher.show(&state);
    assert!(
        name_width() > 30.0,
        "a spinning row keeps the name readable at 760px"
    );
    // A long Spin label whose shape reaches the 150px cap still leaves the name its ellipsis,
    // inside the pick (`read_name_width` checks it ends at the pick's right edge).
    state.seq += 1;
    Arc::make_mut(&mut state.remux.rows)[0].label = "Processing · 11m 11s".into();
    publisher.show(&state);
    assert!(
        name_width() > 0.0,
        "the name keeps its ellipsis inside the pick"
    );

    // Widening back also takes effect immediately with zero lag.
    app.window()
        .set_size(slint::LogicalSize::new(1220.0, 640.0));
    let wide_immediate = read_name_width();
    assert!(
        wide_immediate > processing_immediate,
        "widened immediately on resize"
    );
    assert_eq!(name_width(), wide_immediate);

    // Transitioning back to a shorter static status widens the name in the same frame.
    state.seq += 1;
    let r = &mut Arc::make_mut(&mut state.remux.rows)[0];
    r.status = ItemStatus::Completed;
    r.progress = None;
    r.label = "Done in 4.2s".into();
    publisher.show(&state);
    i_slint_core::window::WindowInner::from_pub(app.window()).ensure_tree_instantiated();
    let done_immediate = read_name_width();
    assert!(
        done_immediate > wide_immediate,
        "widened on shorter static status in the same frame"
    );
    assert_eq!(name_width(), done_immediate);
    app.hide().unwrap();
}

#[test]
fn status_labels_fit_their_measured_shape_without_elision() {
    use i_slint_core::items::{ComplexText, ItemRc, Orientation, SimpleText};
    use i_slint_core::window::WindowInner;

    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.global::<Surface>().set_gpu(true);
    app.global::<Surface>().set_epoch(1);
    app.window()
        .set_size(slint::LogicalSize::new(1220.0, 640.0));
    let publisher = SlintPublisher::new(&app);
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Episode 01.mkv")]);
    state.remux.empty = None;
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);

    let window = WindowInner::from_pub(app.window());
    let adapter = window.window_adapter();

    fn find_text_widths(
        item: ItemRc,
        needle: &str,
        adapter: &std::rc::Rc<dyn i_slint_core::window::WindowAdapter>,
    ) -> Option<(f32, f32)> {
        let content = item
            .downcast::<SimpleText>()
            .map(|t| t.as_pin_ref().text())
            .or_else(|| {
                item.downcast::<ComplexText>()
                    .map(|t| t.as_pin_ref().text())
            });
        if content.as_deref() == Some(needle) && item.is_visible() {
            let preferred = item
                .borrow()
                .as_ref()
                .layout_info(Orientation::Horizontal, -1.0, adapter, &item)
                .preferred;
            return Some((item.geometry().width(), preferred));
        }
        let mut child = item.first_child();
        while let Some(c) = child {
            let next = c.next_sibling();
            if let Some(widths) = find_text_widths(c, needle, adapter) {
                return Some(widths);
            }
            child = next;
        }
        None
    }

    fn find_labelled(item: ItemRc, label: &str) -> Option<ItemRc> {
        use i_slint_core::accessibility::AccessibleStringProperty;
        if item.is_visible()
            && item
                .accessible_string_property(AccessibleStringProperty::Label)
                .as_deref()
                == Some(label)
        {
            return Some(item);
        }
        let mut child = item.first_child();
        while let Some(c) = child {
            let next = c.next_sibling();
            if let Some(found) = find_labelled(c, label) {
                return Some(found);
            }
            child = next;
        }
        None
    }
    // Processing labels up to 100% and three-digit minutes (past `.ep-status`'s 150px cap the
    // digits decide: `Processing · 111m 11s` fits), and the outcomes with a mark. The search starts
    // at the row, as Failed is also its filter chip's text.
    let min = |m: u64, s: u64| Some(std::time::Duration::from_secs(m * 60 + s));
    for (status, progress, elapsed, duration) in [
        (ItemStatus::Processing, Some(0.0), min(0, 0), None),
        (ItemStatus::Processing, Some(44.0), min(0, 44), None),
        (ItemStatus::Processing, Some(99.0), min(0, 59), None),
        (ItemStatus::Processing, Some(100.0), min(0, 59), None),
        (ItemStatus::Processing, Some(99.0), min(1, 0), None),
        (ItemStatus::Processing, Some(100.0), min(59, 59), None),
        (ItemStatus::Processing, Some(100.0), min(100, 44), None),
        (ItemStatus::Processing, Some(100.0), min(200, 50), None),
        (ItemStatus::Processing, None, min(0, 0), None),
        (ItemStatus::Processing, None, min(0, 59), None),
        (ItemStatus::Processing, None, min(1, 0), None),
        (ItemStatus::Processing, None, min(59, 59), None),
        (ItemStatus::Processing, None, min(111, 11), None),
        (ItemStatus::Completed, None, None, Some(4.2)),
        (ItemStatus::Completed, None, None, Some(83.0)),
        (ItemStatus::Error, None, None, None),
    ] {
        let label = presentation::status_label(status, progress, elapsed, duration);
        state.seq += 1;
        let r = &mut Arc::make_mut(&mut state.remux.rows)[0];
        r.status = status;
        r.progress = progress;
        r.label = label.clone();
        publisher.show(&state);
        window.ensure_tree_instantiated();

        let root = ItemRc::new_root(window.component());
        let check = find_labelled(root, "Include Episode 01.mkv in the batch").expect("row check");
        let body = check
            .parent_item(i_slint_core::item_tree::ParentItemTraversalMode::FindAllParents)
            .expect("row body");
        let (laid_out, preferred) = find_text_widths(body, &label, &adapter).expect("status text");
        assert!(
            laid_out + 0.01 >= preferred,
            "status {label:?} elided: laid out {laid_out:.2}px < preferred {preferred:.2}px"
        );
    }
    app.hide().unwrap();
}

/// Each mode keeps its own scroll offset, as the webview's two lists do, to the pixel with rows
/// of different heights (a ListView made again would place them by an estimated height); a card
/// (a scan of another folder) or another folder's rows put its list back at the top.
#[test]
fn each_mode_keeps_its_scroll_and_a_new_folder_starts_at_the_top() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let publisher = SlintPublisher::new(&app);
    // Two releases, so the first row and the 21st carry a group head.
    let rows = |prefix: &str| {
        Arc::new(
            (0..40)
                .map(|i| Row {
                    release: if i < 20 { "." } else { "S2" }.into(),
                    ..row(&format!("{prefix}{i:02}"))
                })
                .collect::<Vec<_>>(),
        )
    };
    let mut state = ViewState::new(None);
    for (view, prefix) in [(&mut state.remux, "a"), (&mut state.extract, "b")] {
        view.rows = rows(prefix);
        view.manifest_rev = 1;
        view.empty = None;
        view.directory = Some(DirectoryIdentity::from_display_canonical(format!(
            "/{prefix}"
        )));
    }
    publisher.show(&state);
    app.show().unwrap();
    // Where a row's checkbox is drawn.
    let y = |id: &str| {
        only(&app, &format!("Include {id} in the batch"))
            .absolute_position()
            .y
    };
    let top = y("a05");

    app.set_remux_scroll(-600.0);
    let scrolled = y("a14");
    only(&app, "Extract").invoke_accessible_default_action();
    assert_eq!(y("b05"), top, "Extract has its own offset");
    app.set_extract_scroll(-52.0);
    only(&app, "Remux").invoke_accessible_default_action();
    assert_eq!(y("a14"), scrolled, "Remux keeps its offset");

    // Another folder: the scanning card, then its rows, from the top.
    state.seq = 1;
    state.remux.scan = ScanView::Scanning {
        directory: "/c".into(),
    };
    publisher.show(&state);
    only(&app, "Scanning folder");
    state.seq = 2;
    state.remux.scan = ScanView::Idle;
    state.remux.rows = rows("c");
    state.remux.manifest_rev = 2;
    state.remux.directory = Some(DirectoryIdentity::from_display_canonical("/c"));
    publisher.show(&state);
    assert_eq!(y("c05"), top);
    // The other mode's offset is its own.
    assert_eq!(app.get_extract_scroll(), -52.0);

    // The card and the next folder's rows taken in one hop still start the rows at the top.
    app.set_remux_scroll(-600.0);
    let mut scanning = state.clone();
    scanning.seq = 3;
    scanning.remux.scan = ScanView::Scanning {
        directory: "/d".into(),
    };
    state.seq = 4;
    state.remux.rows = rows("d");
    state.remux.manifest_rev = 3;
    state.remux.directory = Some(DirectoryIdentity::from_display_canonical("/d"));
    publisher.show_coalesced(&[&scanning, &state]);
    assert_eq!(y("d05"), top);
    assert_eq!(app.get_extract_scroll(), -52.0);

    // Another folder's rows with no scanning card published before them (a cached folder
    // settles within one tick): still from the top.
    app.set_remux_scroll(-600.0);
    state.seq = 5;
    state.remux.rows = rows("e");
    state.remux.manifest_rev = 4;
    state.remux.directory = Some(DirectoryIdentity::from_display_canonical("/e"));
    publisher.show(&state);
    assert_eq!(y("e05"), top);
    app.hide().unwrap();
}

/// Three releases of 20, 20 and 4 rows, in one folder, with the Library the core publishes for
/// them.
fn three_releases() -> ViewState {
    let rows: Vec<Row> = (0..44)
        .map(|i| Row {
            release: [".", "S2", "S3"][i / 20].into(),
            ..row(&format!("{}{:02}", ["a", "b", "c"][i / 20], i % 20))
        })
        .collect();
    let mut state = ViewState::new(None);
    state.remux.library = presentation::library(Some("/media/Show"), &rows);
    state.remux.rows = Arc::new(rows);
    state.remux.manifest_rev = 1;
    state.remux.empty = None;
    state.remux.directory = Some(DirectoryIdentity::from_display_canonical("/media/Show"));
    state
}

/// Lays the window out and runs the change handlers its layout set off, as a frame does.
fn frame(app: &App) {
    for _ in 0..2 {
        // A search visits the whole tree, which lays the lists out.
        ElementHandle::find_by_accessible_label(app, "").count();
        slint::platform::update_timers_and_animations();
    }
}

/// The Library lists the folder and its releases; a release's entry shows every row again and
/// puts the release's first row at the top of the list, to the pixel, with rows of two heights,
/// even from a filter that hid every row (which leaves the list no row height to measure by).
#[test]
fn the_library_reveals_a_release_at_the_top_of_its_list() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let publisher = SlintPublisher::new(&app);
    publisher.show(&three_releases());
    app.show().unwrap();
    let y = |id: &str| {
        only(&app, &format!("Include {id} in the batch"))
            .absolute_position()
            .y
    };
    let top = y("a00");

    let clicks = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&clicks);
    app.on_reveal_release(move |release, root| log.borrow_mut().push((release.to_string(), root)));
    only(&app, "Show 44").invoke_accessible_default_action();
    only(&app, "S2 20").invoke_accessible_default_action();
    assert_eq!(
        *clicks.borrow(),
        [(String::new(), true), ("S2".to_string(), false)]
    );

    // From a filter that hid every row, laid out: the reveal shows every row again.
    publisher.show_filter(Mode::Remux, QueueFilter::Done);
    frame(&app);
    publisher.show_reveal(Mode::Remux, "S2");
    frame(&app);
    assert_eq!(app.get_remux_head().filter, QueueFilter::All);
    assert_eq!(y("b00"), top, "S2's head is the list's first line");
    // Back up from below.
    publisher.show_reveal(Mode::Remux, "S2");
    assert_eq!(y("b00"), top);
    // The last release cannot reach the top: the list ends at its last row, as scrolling into
    // view stops at the end.
    publisher.show_reveal(Mode::Remux, "S3");
    let last = only(&app, "Include c03 in the batch");
    assert!(y("c00") > top && last.absolute_position().y < 640.0);

    // The top (the folder's entry, or a card), from a filter that hid every row.
    publisher.show_filter(Mode::Remux, QueueFilter::Done);
    frame(&app);
    publisher.show_filter(Mode::Remux, QueueFilter::All);
    app.invoke_reveal(Mode::Remux, 0);
    frame(&app);
    assert_eq!(y("a00"), top, "the folder's first row heads the list");

    // A filter clicked after a release's entry wins: the list does not scroll to the release.
    publisher.reveal(Mode::Remux, "S2".into());
    publisher.show_filter(Mode::Remux, QueueFilter::All);
    frame(&app);
    assert_eq!(y("a00"), top);
    // So does one clicked while the reveal waits for the rows' layout.
    publisher.show_filter(Mode::Remux, QueueFilter::Done);
    frame(&app);
    publisher.show_reveal(Mode::Remux, "S2");
    only(&app, "Done 0").invoke_accessible_default_action();
    frame(&app);
    assert_eq!(y("a00"), top);
    app.hide().unwrap();
}

/// Another folder whose rows the filter hides every one of starts at the top once a chip shows
/// them, not at the last folder's offset; so does a folder rescanned after its Scan failed card.
#[test]
fn rows_after_a_hidden_list_or_a_card_start_at_the_top() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let publisher = SlintPublisher::new(&app);
    // The last folder's rows all done, the next one's all to do.
    let mut state = three_releases();
    state.remux.rows = Arc::new(
        state
            .remux
            .rows
            .iter()
            .map(|row| Row {
                bucket: Some(Bucket::Done),
                ..row.clone()
            })
            .collect(),
    );
    publisher.show(&state);
    app.show().unwrap();
    let y = |id: &str| {
        only(&app, &format!("Include {id} in the batch"))
            .absolute_position()
            .y
    };
    let top = y("a00");
    publisher.show_filter(Mode::Remux, QueueFilter::Done);
    app.set_remux_scroll(-600.0);
    frame(&app);
    assert!(app.get_remux_scroll() < 0.0);

    let mut other = three_releases();
    other.seq = 1;
    other.remux.manifest_rev = 2;
    other.remux.directory = Some(DirectoryIdentity::from_display_canonical("/media/Other"));
    publisher.show(&other);
    frame(&app);
    // The chip clicked, then its rows mapped, as the host does.
    only(&app, "All 0").invoke_accessible_default_action();
    publisher.show_filter(Mode::Remux, QueueFilter::All);
    frame(&app);
    assert_eq!(y("a00"), top, "the new folder's first row heads the list");

    // Scrolled, the Scan failed card, then the same folder's rows again.
    app.set_remux_scroll(-600.0);
    frame(&app);
    other.seq = 2;
    other.remux.scan = ScanView::Failed;
    publisher.show(&other);
    frame(&app);
    only(&app, "Scan failed");
    other.seq = 3;
    other.remux.scan = ScanView::Idle;
    other.remux.manifest_rev = 3;
    other.remux.rows = Arc::new(other.remux.rows.to_vec());
    publisher.show(&other);
    frame(&app);
    assert_eq!(y("a00"), top, "the rescanned rows start at the top");
    app.hide().unwrap();
}

/// A published remux Inspector at the narrowest window: every field shows, the subtitle controls
/// carry their labels and fit the pane; an assignment brings Reset and its options.
#[test]
fn the_inspector_shows_every_field_and_fits_the_narrowest_window() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    let publisher = SlintPublisher::new(&app);
    let mut state = ViewState::new(None);
    app.show().unwrap();
    publisher.show(&state);
    only(
        &app,
        "Open a folder, then pick an episode to see what the batch does with it.",
    );

    state.seq = 1;
    state.remux.rows = Arc::new(vec![row("Show - 01.mkv")]);
    state.remux.empty = None;
    state.remux.inspector = Some(sample_view());
    publisher.show(&state);
    for label in [
        "03",
        "ep1.mkv",
        "media › Season 1",
        "40% · 3s",
        "HEVC 1080p · copied",
        "FLAC 2.0 → Opus 192k",
        "Output folder next to the input",
        "2 Same folder, Season 1 › ep1.ass, Auto",
    ] {
        only(&app, label);
    }
    // Below the fold over the bottom bar: the pane scrolls to them.
    scroll(&app, 640.0, false);
    for label in [
        "FONTS · 2",
        "2 attached fonts · folder: auto",
        "Assign subtitle",
    ] {
        only(&app, label);
    }
    scroll(&app, 640.0, true);
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Reset").count(),
        0
    );
    assert_eq!(app.get_sub_options().row_count(), 3);
    // The list's tools wrap in the list left beside the Inspector (.list-tools): every chip and
    // link shows whole, inside the list, none over another.
    let list_end = 760.0 - 248.0;
    let tools: Vec<_> = [
        "All 0",
        "To do 0",
        "Done 0",
        "Failed 0",
        "Select all",
        "None",
    ]
    .map(|label| only(&app, label))
    .into_iter()
    .map(|tool| (tool.absolute_position(), tool.size()))
    .collect();
    for (at, size) in &tools {
        assert!(
            at.x >= 196.0 && at.x + size.width <= list_end,
            "{at:?} {size:?}"
        );
    }
    for (i, (a, a_size)) in tools.iter().enumerate() {
        for (b, b_size) in &tools[i + 1..] {
            let apart = a.x + a_size.width <= b.x
                || b.x + b_size.width <= a.x
                || a.y + a_size.height <= b.y
                || b.y + b_size.height <= a.y;
            assert!(apart, "{a:?} overlaps {b:?}");
        }
    }
    assert!(
        tools[5].0.y > tools[0].0.y,
        "the tools wrap onto a second line"
    );

    let mut assigned = sample_view();
    assigned.assignment = Some(mkv_core::request::TrackAssignment {
        target_video: "Season 1/ep1.mkv".into(),
        asset_path: "Season 1/ep1.ass".into(),
        track_type: Default::default(),
        language: Some("may".into()),
        title: Some("Signs".into()),
        offset_ms: Some(120),
    });
    assigned.language_choice = "custom";
    assigned.custom_language = "may".into();
    state.seq = 2;
    state.remux.inspector = Some(assigned);
    publisher.show(&state);
    assert_eq!(
        (app.get_sub_choice(), app.get_sub_language()),
        (1, 3),
        "the published fields are written back"
    );
    assert_eq!(
        (
            app.get_sub_custom(),
            app.get_sub_title(),
            app.get_sub_offset()
        ),
        ("may".into(), "Signs".into(), "120".into())
    );
    // The pane's sections scroll; the subtitle options are at their end.
    scroll(&app, 640.0, false);
    for label in [
        "Reset",
        "Language",
        "Language tag",
        "Track title",
        "Offset (ms)",
    ] {
        let control = only(&app, label);
        let right = control.absolute_position().x + control.size().width;
        assert!(
            right <= 760.0,
            "{label} ends at {right}, past the window's 760"
        );
    }

    scroll(&app, 640.0, true);

    // The extract Inspector has no subtitle section.
    state.seq = 3;
    state.extract.rows = Arc::new(vec![row("Show - 01.mkv")]);
    state.extract.empty = None;
    state.extract.inspector = Some(sample_view());
    publisher.show(&state);
    app.set_mode(Mode::Extract);
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Assign subtitle").count(),
        0
    );
    only(&app, "Same folder as the input");
    app.hide().unwrap();
}

/// The Inspector's error can be selected and copied, as its `user-select: text`: a read-only
/// text input with the error as its value, wrapped in the pane at the narrowest window. A Tab
/// stop, it draws the ring for keyboard focus alone (`:focus-visible`).
#[test]
fn the_inspector_error_wraps_and_can_be_selected_and_copied() {
    use i_slint_backend_testing::AccessibleRole;
    use i_slint_core::platform::Clipboard;
    use i_slint_core::window::WindowInner;
    use slint::platform::{Key, WindowEvent};
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    app.show().unwrap();
    let error = "Inspection failed: /media/Some.Long.Release.Name.With.No.Spaces/Season.1/ep1.mkv";
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Show - 01.mkv")]);
    state.remux.empty = None;
    let mut view = sample_view();
    view.error = Some(error.into());
    state.remux.inspector = Some(view);
    apply(&app, &state);

    let found: Vec<_> = ElementHandle::find_by_element_type_name(&app, "TextInput")
        .filter(|element| element.accessible_value().as_deref() == Some(error))
        .collect();
    assert_eq!(found.len(), 1, "one error field");
    let field = &found[0];
    assert_eq!(field.accessible_role(), Some(AccessibleRole::TextInput));
    assert_eq!(field.accessible_read_only(), Some(true));
    let (at, size) = (field.absolute_position(), field.size());
    assert!(
        at.x + size.width <= 760.0,
        "inside the pane: {at:?} {size:?}"
    );
    assert!(size.height > 2.0 * 12.0 * 1.5, "it wraps: {size:?}");

    // Focused by a click, Ctrl+A selects it all and Ctrl+C copies it.
    pointer(&app, field, true);
    pointer(&app, field, false);
    let chord = |text: &str| {
        let press = |text: slint::SharedString| {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        };
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Control.into(),
        });
        press(text.into());
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Control.into(),
        });
    };
    chord("a");
    chord("c");
    let copied = WindowInner::from_pub(app.window())
        .context()
        .platform()
        .clipboard_text(Clipboard::DefaultClipboard);
    assert_eq!(copied.as_deref(), Some(error));

    // The ring goes around the error's box: none after the click, one once Tab reaches it, none
    // once Tab leaves it.
    let around = |&(x, y, width, height): &(f32, f32, f32, f32)| {
        x < at.x && y < at.y && x + width > at.x + size.width && y + height > at.y + size.height
    };
    assert!(!rings(&app).iter().any(around), "no ring after a click");
    for _ in 0..400 {
        if rings(&app).iter().any(around) {
            break;
        }
        key(&app, Key::Tab);
    }
    assert!(rings(&app).iter().any(around), "Tab draws the ring");
    key(&app, Key::Tab);
    assert!(
        !rings(&app).iter().any(around),
        "no ring once the focus has left"
    );
    app.hide().unwrap();
}

/// A release title too long for the list at the narrowest window wraps, as .release-title does,
/// a spaceless one too; it stays inside the list.
#[test]
fn a_long_release_title_wraps_at_the_narrowest_window() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    app.show().unwrap();
    let title = |title: &str| {
        let mut state = ViewState::new(None);
        state.remux.title = title.into();
        apply(&app, &state);
        let element = only(&app, title);
        let (at, size) = (element.absolute_position(), element.size());
        assert!(
            at.x + size.width <= 760.0 - 248.0,
            "inside the list: {size:?}"
        );
        size.height
    };
    let line = title("Frieren");
    for long in [
        "Sousou no Frieren Season 2 BDRip 1080p HEVC FLAC Dual Audio",
        "Sousou.no.Frieren.Season.2.BDRip.1080p.HEVC.FLAC.Dual.Audio",
    ] {
        let height = title(long);
        assert!(
            height > 1.5 * line,
            "{long:?} wraps: {height} against {line}"
        );
    }
    app.hide().unwrap();
}

/// The empty-state card takes the list's width less its 12px side padding, up to 340px
/// (`margin: 48px auto` in `.list { padding: 0 12px }`): 292px at 760px, where the list is
/// 760 - 196 (sidebar) - 248 (Inspector) wide.
#[test]
fn the_empty_card_follows_the_lists_side_padding() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let width = only(&app, "No episodes yet").size().width;
    assert!((width - 292.0).abs() < 0.5, "the card is {width}px wide");
    app.hide().unwrap();
}

/// The number fields and "Encoder complexity" show their label's `title` as a hover tooltip over
/// the whole field, its buttons and box included; the complexity box reads it as its description.
#[test]
fn the_number_fields_and_the_complexity_show_their_tooltips_on_hover() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    app.invoke_open_sheet(Mode::Remux, "".into());
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    let limits = crate::settings::limits();
    let shown = |tip: &str| ElementHandle::find_by_accessible_label(&app, tip).count();
    let over = |label: &str| {
        let element = only(&app, label);
        let (at, size) = (element.absolute_position(), element.size());
        // In from outside the field, then the show delay.
        hover_at(&app, slint::LogicalPosition::new(1.0, 1.0));
        app.window()
            .dispatch_event(slint::platform::WindowEvent::PointerMoved {
                position: slint::LogicalPosition::new(
                    at.x + size.width / 2.0,
                    at.y + size.height / 2.0,
                ),
            });
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    };
    for (label, tip) in [
        ("Increase workers", &limits.workers_tip),
        ("Workers", &limits.workers_tip),
        ("Decrease disk I/O jobs", &limits.io_jobs_tip),
        ("FFmpeg threads", &limits.ffmpeg_threads_tip),
        ("Encoder complexity", &limits.complexity_tip),
        ("Encoder complexity value", &limits.complexity_tip),
    ] {
        assert_eq!(shown(tip), 0, "{label}: hidden before the hover");
        over(label);
        assert_eq!(shown(tip), 1, "{label}: shown on hover");
        hover_at(&app, slint::LogicalPosition::new(1.0, 1.0));
    }
    assert_eq!(
        only(&app, "Encoder complexity value").accessible_description(),
        Some(limits.complexity_tip.clone())
    );
    app.hide().unwrap();
}

/// A locked text field shows style.css `input:disabled`'s not-allowed cursor and keeps its field's
/// tooltip; unlocked, it shows the text cursor. A locked button without a tooltip of its own (a
/// stepper) shows not-allowed too, as `button:disabled`.
#[test]
fn a_disabled_text_field_or_button_shows_not_allowed() {
    use i_slint_core::cursor::MouseCursorInner;
    use i_slint_core::items::BuiltInMouseCursor;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);
    let tip = crate::settings::limits().workers_tip;
    let shown = || ElementHandle::find_by_accessible_label(&app, &tip).count();
    // In from outside, then the tooltip's show delay; the lock can move the field in the sheet.
    let hover = |label: &str| {
        let field = only(&app, label);
        let (at, size) = (field.absolute_position(), field.size());
        hover_at(&app, slint::LogicalPosition::new(1.0, 1.0));
        hover_at(
            &app,
            slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0),
        );
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
        mouse_cursor(&app)
    };

    let mut locked = ViewState::new(None);
    locked.busy = true;
    apply(&app, &locked);
    frame(&app);
    assert_eq!(
        hover("Workers"),
        MouseCursorInner::BuiltIn(BuiltInMouseCursor::NotAllowed),
        "a locked field shows not-allowed"
    );
    assert_eq!(shown(), 1, "a locked field keeps its tooltip");
    assert_eq!(
        hover("Increase workers"),
        MouseCursorInner::BuiltIn(BuiltInMouseCursor::NotAllowed),
        "a locked stepper shows not-allowed"
    );

    apply(&app, &ViewState::new(None));
    frame(&app);
    assert_eq!(
        hover("Workers"),
        MouseCursorInner::BuiltIn(BuiltInMouseCursor::Text),
        "an unlocked field shows the text cursor"
    );
    assert_eq!(
        hover("Increase workers"),
        MouseCursorInner::BuiltIn(BuiltInMouseCursor::Pointer),
        "an unlocked stepper shows the pointer"
    );
    app.hide().unwrap();
}

/// Pressing the complexity slider hides the wrapping Field's tooltip immediately (so it does not
/// cover the track while dragging) and keeps it hidden after release until the pointer leaves and
/// returns, matching a browser's `title` tooltip.
#[test]
fn complexity_slider_press_hides_field_tooltip_until_pointer_leaves() {
    use slint::platform::WindowEvent;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);

    let tip = crate::settings::limits().complexity_tip;
    let shown = || ElementHandle::find_by_accessible_label(&app, &tip).count();
    let slider = only(&app, "Encoder complexity");
    let (at, size) = (slider.absolute_position(), slider.size());
    let center = slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    let outside = slint::LogicalPosition::new(1.0, 1.0);

    let release_at = |position: slint::LogicalPosition| release_left_at(&app, position);

    // Plain hover shows the tooltip.
    hover_at(&app, outside);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: center });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    assert_eq!(shown(), 1, "tooltip shows on plain hover");

    // Pressing the slider hides the tooltip at once, and dragging (even vertically outside the
    // slider's own height, still inside the Field) keeps it hidden.
    press_left_at(&app, center);
    frame(&app);
    assert_eq!(shown(), 0, "tooltip hides immediately on slider press");

    let dragged = slint::LogicalPosition::new(at.x + size.width * 0.75, at.y - 6.0);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: dragged });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    assert_eq!(shown(), 0, "tooltip stays hidden while dragging");

    // Dragging completely out of the Field and back in while still pressed keeps the latch held.
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: outside });
    frame(&app);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: center });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    frame(&app);
    assert_eq!(
        shown(),
        0,
        "dragging out of the Field and back in while still pressed keeps tooltip hidden"
    );

    // Releasing while over the slider keeps the tooltip hidden until the pointer leaves.
    release_at(center);
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    assert_eq!(
        shown(),
        0,
        "tooltip stays hidden after release while pointer remains over slider"
    );

    let nudged = slint::LogicalPosition::new(center.x + 4.0, center.y);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: nudged });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    assert_eq!(
        shown(),
        0,
        "tooltip stays hidden on movement within slider before leaving"
    );

    // Leaving and returning restores the hover tooltip.
    hover_at(&app, outside);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: center });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    assert_eq!(
        shown(),
        1,
        "tooltip returns after pointer leaves and re-enters slider"
    );

    // Dragging off the slider and releasing outside must not leave press-quiet latched.
    press_left_at(&app, center);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: outside });
    release_at(outside);
    frame(&app);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: center });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    assert_eq!(
        shown(),
        1,
        "releasing outside slider clears press-quiet for next hover"
    );

    app.hide().unwrap();
}

/// The text input inside the field labelled `label`.
fn text_input_of(app: &App, label: &str) -> ElementHandle {
    let mut found = only(app, label)
        .query_descendants()
        .match_type_name("TextInput")
        .find_all();
    assert_eq!(found.len(), 1, "one text input in {label:?}");
    found.pop().unwrap()
}

/// A focused field with text shows no clear button, as the webview's `<input>` has none: nothing
/// a pointer can press appears in it, and the complexity box keeps its room for "10". The text
/// starts at `.field`'s inset. Each field reads as a text input with its value and placeholder,
/// and a locked one refuses a screen reader's edit.
#[test]
fn a_focused_field_shows_no_clear_button_and_reads_as_a_text_input() {
    use i_slint_backend_testing::AccessibleRole;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let mut form = app.get_remux_form();
    form.complexity = "10".into();
    app.set_remux_form(form);
    app.invoke_open_sheet(Mode::Remux, "".into());
    let tick = || i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    tick();

    let label = "Encoder complexity value";
    let field = only(&app, label);
    assert_eq!(field.accessible_role(), Some(AccessibleRole::TextInput));
    assert_eq!(field.accessible_value().as_deref(), Some("10"));
    // The field alone reads as the text input: its inner TextInput is not announced again.
    assert_eq!(
        text_input_of(&app, label).accessible_role(),
        Some(AccessibleRole::None)
    );
    // The fluent LineEdit's clear icon (LineEditClearIcon, an Image holding a TouchArea) showed
    // while focused: a focus that adds a TouchArea brings it back.
    let presses = || {
        only(&app, label)
            .query_descendants()
            .match_type_name("TouchArea")
            .find_all()
            .len()
    };
    let room = || text_input_of(&app, label).size().width;
    let unfocused = room();
    let unfocused_presses = presses();
    // The text starts where `.field`'s does: inside its 1px border and 10px padding.
    let inset = text_input_of(&app, label).absolute_position().x - field.absolute_position().x;
    assert_eq!(inset, 11.0, "the text's inset");
    pointer(&app, &field, true);
    pointer(&app, &field, false);
    tick();
    assert_eq!(app.global::<Sheet>().get_focused(), "complexity");
    assert_eq!(
        presses(),
        unfocused_presses,
        "no clear button in the focused field"
    );
    assert_eq!(room(), unfocused, "the focus takes no room from the text");
    assert!(
        unfocused >= 24.0,
        "room for two digits at 12px: {unfocused}"
    );

    let folder = only(&app, "Fonts directory");
    assert_eq!(folder.accessible_role(), Some(AccessibleRole::TextInput));
    assert_eq!(folder.accessible_value().as_deref(), Some(""));
    assert_eq!(
        folder.accessible_placeholder_text().as_deref(),
        Some("Auto: fonts folder")
    );

    // Locked by a batch, a field refuses a screen reader's edit, as it refuses typing.
    app.set_busy(true);
    tick();
    only(&app, label).set_accessible_value("3");
    assert_eq!(
        app.get_remux_form().complexity,
        "10",
        "a locked field keeps its text"
    );
    app.hide().unwrap();
}

/// An empty field keeps its placeholder once it has the focus, as the webview's does, until a key
/// is typed.
#[test]
fn an_empty_focused_field_keeps_its_placeholder() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    app.invoke_open_sheet(Mode::Remux, "".into());
    let tick = || i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    tick();
    let placeholders = || {
        only(&app, "Workers")
            .query_descendants()
            .match_type_name("Text")
            .find_all()
            .len()
    };
    assert_eq!(app.get_remux_form().workers, "");
    assert_eq!(placeholders(), 1, "shown while unfocused");
    let field = only(&app, "Workers");
    pointer(&app, &field, true);
    pointer(&app, &field, false);
    tick();
    assert_eq!(app.global::<Sheet>().get_focused(), "workers");
    assert_eq!(placeholders(), 1, "still shown once focused");
    key(&app, "5");
    tick();
    assert_eq!(placeholders(), 0, "gone once a digit is typed");
    app.hide().unwrap();
}

/// A text longer than its field slides left as it is typed, so its end, with the caret, stays in
/// view; Home brings its start back, End its end, and a text cut back to fit sits at the start. A
/// press in the field's side padding focuses it, as anywhere in an `<input>`'s box.
#[test]
fn a_text_longer_than_its_field_keeps_the_caret_in_view() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1200.0));
    let mut assigned = sample_view();
    assigned.assignment = Some(mkv_core::request::TrackAssignment {
        target_video: "Season 1/ep1.mkv".into(),
        asset_path: "Season 1/ep1.ass".into(),
        track_type: Default::default(),
        language: Some("eng".into()),
        title: None,
        offset_ms: None,
    });
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Season 1/ep1.mkv")]);
    state.remux.empty = None;
    state.remux.inspector = Some(assigned);
    apply(&app, &state);
    app.show().unwrap();

    let field = only(&app, "Track title");
    let (at, size) = (field.absolute_position(), field.size());
    // Pressed in the padding, outside the text's clip: the keys below reach it only if it focused.
    click_at(&app, at.x + 4.0, at.y + size.height / 2.0);
    let typed = "W".repeat(40);
    for letter in typed.chars() {
        key(&app, letter.to_string());
    }
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    assert_eq!(app.get_sub_title(), typed.as_str());
    let text = || {
        let text = text_input_of(&app, "Track title");
        (text.absolute_position().x, text.size().width)
    };
    // The clip: the field less `.field`'s 11px inset on each side.
    let (left, right) = (at.x + 11.0, at.x + size.width - 11.0);
    let end_in_view = |(x, width): (f32, f32)| x < left && x + width <= right;
    assert!(text().1 > size.width, "longer than the field");
    assert!(
        end_in_view(text()),
        "its end in view: {:?} in {left}..{right}",
        text()
    );
    let tick = || i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    key(&app, slint::platform::Key::Home);
    tick();
    assert_eq!(text().0, left, "Home shows its start");
    key(&app, slint::platform::Key::End);
    tick();
    assert!(end_in_view(text()), "End shows its end again: {:?}", text());
    for _ in 0..36 {
        key(&app, slint::platform::Key::Backspace);
    }
    tick();
    assert_eq!(app.get_sub_title(), "WWWW");
    assert_eq!(text().0, left, "a text that fits sits at the start");
    app.hide().unwrap();
}

/// The folder fields type in JetBrains Mono (.field.mono): a run of narrow letters is as wide as
/// any other, wider than the field, where Onest's would fit in it.
#[test]
fn the_folder_fields_type_in_jetbrains_mono() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let mut form = app.get_remux_form();
    form.input_dir = "i".repeat(80).into();
    app.set_remux_form(form);
    app.invoke_open_sheet(Mode::Remux, "".into());
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    // JetBrains Mono advances every glyph 0.6em; Onest's "i" is about a quarter of that, so its
    // text would only fill the clip, the field less its 11px inset on each side.
    let field = only(&app, "Input folder").size().width;
    let width = text_input_of(&app, "Input folder").size().width;
    assert!(width > field - 22.0, "monospaced: {width} in {field}");
    app.hide().unwrap();
}

/// Scrolls the pane at `x` to its end with the mouse wheel, or back to its top for `up`.
fn scroll(app: &App, x: f32, up: bool) {
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position: slint::LogicalPosition::new(x, 300.0),
            delta_x: 0.0,
            delta_y: if up { 5000.0 } else { -5000.0 },
        });
}

/// A folder of 30 releases overflows the sidebar at the narrowest window: it scrolls, so Open
/// folder stays reachable, as `.side`'s overflow keeps it.
#[test]
fn the_sidebar_scrolls_to_open_folder_past_many_releases() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    let rows: Vec<Row> = (0..30)
        .map(|i| Row {
            release: format!("R{i:02}"),
            ..row(&format!("e{i:02}"))
        })
        .collect();
    let mut state = ViewState::new(None);
    state.remux.library = presentation::library(Some("/media/Show"), &rows);
    state.remux.rows = Arc::new(rows);
    state.remux.empty = None;
    apply(&app, &state);
    app.show().unwrap();
    // Clipped out of the sidebar: the search finds only what shows.
    let open_folder = || ElementHandle::find_by_accessible_label(&app, "+ Open folder…").count();
    assert_eq!(open_folder(), 0, "30 releases overflow the window");
    scroll(&app, 90.0, false);
    let open = only(&app, "+ Open folder…");
    let end = open.absolute_position().y + open.size().height;
    assert!(end <= 520.0, "Open folder ends at {end}, past the window");
    app.hide().unwrap();
}

/// A title typed and not committed is committed once before a screen reader's activation of a
/// custom control (a row, Open folder, a filter chip, a Library entry, a mode tab, Reset), as the
/// webview's blur commits it before the click lands; an answered Intent's write-back keeps what is
/// typed meanwhile.
#[test]
fn a_typed_subtitle_field_is_committed_before_a_click_elsewhere() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut assigned = sample_view();
    assigned.assignment = Some(mkv_core::request::TrackAssignment {
        target_video: "Season 1/ep1.mkv".into(),
        asset_path: "Season 1/ep1.ass".into(),
        track_type: Default::default(),
        language: Some("eng".into()),
        title: None,
        offset_ms: None,
    });
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Show - 01.mkv"), row("Show - 02.mkv")]);
    state.remux.empty = None;
    state.remux.library = presentation::library(Some("/media/Show"), &state.remux.rows);
    state.remux.inspector = Some(assigned);
    apply(&app, &state);
    app.show().unwrap();
    let calls = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&calls);
    app.on_subtitle_options_changed(move || {
        let title = log.borrow().len();
        log.borrow_mut().push(format!("options {title}"))
    });
    let log = Rc::clone(&calls);
    app.on_inspect(move |id| log.borrow_mut().push(id.to_string()));
    let log = Rc::clone(&calls);
    app.on_open_folder(move || log.borrow_mut().push("open".into()));
    let log = Rc::clone(&calls);
    app.on_set_filter(move |filter| log.borrow_mut().push(format!("{filter:?}")));
    let log = Rc::clone(&calls);
    app.on_reveal_release(move |_, _| log.borrow_mut().push("library".into()));

    only(&app, "Show - 02.mkv").invoke_accessible_default_action();
    only(&app, "Track title").set_accessible_value("Signs");
    // An answer's write-back on the same row keeps the typed title for its commit.
    crate::inspector::restore_form(&app);
    assert_eq!(app.get_sub_title(), "Signs");
    only(&app, "Show - 01.mkv").invoke_accessible_default_action();
    for click in ["+ Open folder…", "Done 0", "Show 2", "Extract"] {
        only(&app, "Track title").set_accessible_value(click);
        only(&app, click).invoke_accessible_default_action();
        if click == "Extract" {
            only(&app, "Remux").invoke_accessible_default_action();
        }
    }
    assert_eq!(
        *calls.borrow(),
        [
            "Show - 02.mkv",
            "options 1",
            "Show - 01.mkv",
            "options 3",
            "open",
            "options 5",
            "Done",
            "options 7",
            "library",
            "options 9",
        ],
        "committed once, before each click"
    );
    // Reset commits the typed title, then clears; the answer's write-back drops the title.
    let log = Rc::clone(&calls);
    app.on_reset_subtitle(move || log.borrow_mut().push("reset".into()));
    only(&app, "Track title").set_accessible_value("Signs");
    only(&app, "Reset").invoke_accessible_default_action();
    assert_eq!(calls.borrow()[10..], ["options 10", "reset"]);
    crate::inspector::restore_form(&app);
    assert_eq!(
        (app.get_sub_title().as_str(), app.get_sub_dirty()),
        ("", false)
    );
    // Nothing typed since: nothing to commit.
    only(&app, "Show - 02.mkv").invoke_accessible_default_action();
    assert_eq!(calls.borrow().last().unwrap(), "Show - 02.mkv");
    app.hide().unwrap();
}

/// Text typed into the subtitle fields and not committed stays with its episode: the same id in
/// another folder (the core keeps a folder's queue while the next one scans) gets its own
/// published fields, as does the episode once its assignment is cleared, and an Inspector that
/// shows no episode leaves nothing to commit.
#[test]
fn typed_subtitle_text_stays_with_its_folders_episode() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    let publisher = SlintPublisher::new(&app);
    let mut assigned = sample_view();
    assigned.assignment = Some(mkv_core::request::TrackAssignment {
        target_video: "Season 1/ep1.mkv".into(),
        asset_path: "Season 1/ep1.ass".into(),
        track_type: Default::default(),
        language: Some("eng".into()),
        title: Some("Dialogue".into()),
        offset_ms: None,
    });
    let mut state = ViewState::new(None);
    state.remux.directory = Some(DirectoryIdentity::from_display_canonical("/media/A"));
    state.remux.rows = Arc::new(vec![row("Season 1/ep1.mkv")]);
    state.remux.empty = None;
    state.remux.inspector = Some(assigned);
    publisher.show(&state);
    assert_eq!(app.get_sub_title(), "Dialogue");
    let type_signs = || {
        app.set_sub_title("Signs".into());
        app.set_sub_offset("-500".into());
        app.set_sub_dirty(true);
    };
    type_signs();
    crate::inspector::restore_form(&app);
    assert_eq!(app.get_sub_title(), "Signs", "kept on its own episode");

    state.seq = 1;
    state.remux.directory = Some(DirectoryIdentity::from_display_canonical("/media/B"));
    publisher.show(&state);
    let fields = |app: &App| {
        (
            app.get_sub_title().to_string(),
            app.get_sub_offset().to_string(),
            app.get_sub_dirty(),
        )
    };
    assert_eq!(fields(&app), ("Dialogue".into(), "".into(), false));
    assert_eq!(app.get_remux_inspector().directory, "/media/B");

    // The episode still shown, its assignment cleared: nothing is left to send the typing to.
    type_signs();
    state.seq = 2;
    state.remux.inspector = Some(sample_view());
    publisher.show(&state);
    assert!(app.get_remux_inspector().shown);
    assert_eq!(
        fields(&app),
        ("".into(), "".into(), false),
        "no longer assigned"
    );

    type_signs();
    state.seq = 3;
    state.remux.inspector = None;
    publisher.show(&state);
    assert!(!app.get_sub_dirty(), "no episode, nothing to commit");
}

/// Reset removes itself when clicked: the window's keys keep working after it (Esc, Ctrl+T).
#[test]
fn the_window_keys_work_after_reset_removes_itself() {
    use slint::platform::{Key, WindowEvent};
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut assigned = sample_view();
    assigned.assignment = Some(mkv_core::request::TrackAssignment {
        target_video: "Season 1/ep1.mkv".into(),
        asset_path: "Season 1/ep1.ass".into(),
        track_type: Default::default(),
        language: Some("eng".into()),
        title: None,
        offset_ms: None,
    });
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Show - 01.mkv")]);
    state.remux.empty = None;
    state.remux.inspector = Some(assigned);
    apply(&app, &state);
    app.show().unwrap();
    // The core's answer: the assignment is gone, and Reset with it.
    let weak = app.as_weak();
    app.on_reset_subtitle(move || {
        let mut state = ViewState::new(None);
        state.remux.rows = Arc::new(vec![row("Show - 01.mkv")]);
        state.remux.empty = None;
        state.remux.inspector = Some(sample_view());
        apply(&weak.upgrade().unwrap(), &state);
    });
    let toggles = Rc::new(Cell::new(0));
    let count = Rc::clone(&toggles);
    app.global::<Theme>()
        .on_toggle(move || count.set(count.get() + 1));

    let reset = only(&app, "Reset");
    pointer(&app, &reset, true);
    pointer(&app, &reset, false);
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Reset").count(),
        0
    );
    app.set_log_open(true);
    key(&app, Key::Escape);
    assert!(!app.get_log_open(), "Esc closed the drawer");
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    key(&app, "t");
    assert_eq!(toggles.get(), 1, "Ctrl+T toggled the theme");
    app.hide().unwrap();
}

/// A rescan that replaces a mode's rows drops the row that had the focus;
/// the window's key scope takes it, so Esc still closes the drawer. A row of the other mode
/// keeps the focus.
#[test]
fn the_window_keys_work_after_a_reset_drops_the_focused_row() {
    use slint::platform::Key;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Show - 01.mkv"), row("Show - 02.mkv")]);
    state.remux.empty = None;
    // One publisher, so a state whose remux rows did not change leaves their model alone.
    let publisher = SlintPublisher::new(&app);
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);
    app.global::<Focus>()
        .invoke_restore("pick:remux:Show - 01.mkv".into());
    frame(&app);
    assert_eq!(focused(&app), "pick:remux:Show - 01.mkv");

    // An extract reset leaves the remux row its focus.
    let mut extract = state.clone();
    extract.seq += 1;
    extract.extract.rows = Arc::new(vec![row("Show - 01.mkv")]);
    extract.extract.empty = None;
    publisher.show(&extract);
    frame(&app);
    assert_eq!(focused(&app), "pick:remux:Show - 01.mkv");

    // A rescan's new rows reset the remux model.
    let mut rescan = extract.clone();
    rescan.seq += 1;
    rescan.remux.rows = Arc::new(vec![row("Show - 01.mkv"), row("Show - 03.mkv")]);
    publisher.show(&rescan);
    frame(&app);
    assert_eq!(focused(&app), "", "the dropped row's key is cleared");
    app.set_log_open(true);
    key(&app, Key::Escape);
    assert!(!app.get_log_open(), "Esc closed the drawer");
    app.hide().unwrap();
}

/// A status change that the filter no longer shows (a row done under To do, mid-run) hides the
/// row with the focus; the window's key scope takes it. A row hidden beside it leaves the focus.
#[test]
fn the_window_keys_work_after_a_filter_hides_the_focused_row() {
    use slint::platform::Key;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut state = ViewState::new(None);
    let rows = vec![
        row("Show - 01.mkv"),
        row("Show - 02.mkv"),
        row("Show - 03.mkv"),
    ];
    state.remux.rows = Arc::new(rows.clone());
    state.remux.empty = None;
    let publisher = SlintPublisher::new(&app);
    publisher.show(&state);
    publisher.show_filter(Mode::Remux, QueueFilter::Todo);
    app.show().unwrap();
    frame(&app);
    app.global::<Focus>()
        .invoke_restore("pick:remux:Show - 02.mkv".into());
    frame(&app);
    assert_eq!(focused(&app), "pick:remux:Show - 02.mkv");
    let done = |mut row: Row| {
        row.bucket = Some(Bucket::Done);
        row
    };

    // Another row done: the focus stays.
    let mut other = state.clone();
    other.seq += 1;
    other.remux.rows = Arc::new(vec![
        done(rows[0].clone()),
        rows[1].clone(),
        rows[2].clone(),
    ]);
    publisher.show(&other);
    frame(&app);
    assert_eq!(focused(&app), "pick:remux:Show - 02.mkv");

    // The focused row done: the window's keys take it.
    let mut hidden = other.clone();
    hidden.seq += 1;
    hidden.remux.rows = Arc::new(vec![
        done(rows[0].clone()),
        done(rows[1].clone()),
        rows[2].clone(),
    ]);
    publisher.show(&hidden);
    frame(&app);
    assert_eq!(focused(&app), "");
    app.set_log_open(true);
    key(&app, Key::Escape);
    assert!(!app.get_log_open(), "Esc closed the drawer");
    app.hide().unwrap();
}

/// Esc closes the open drawer: the window's key scope hears it.
fn assert_window_keys(app: &App) {
    app.set_log_open(true);
    key(app, slint::platform::Key::Escape);
    assert!(!app.get_log_open(), "Esc closed the drawer");
}

/// A preset picked from the keyboard is published active: its row is written in place, so it
/// keeps the focus, and the window's keys still work.
#[test]
fn a_preset_picked_from_the_keyboard_keeps_the_focus() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let state = ViewState::new(None);
    let publisher = SlintPublisher::new(&app);
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);
    app.global::<Focus>().invoke_restore("preset:fast".into());
    frame(&app);
    assert_eq!(focused(&app), "preset:fast");

    let mut picked = state.clone();
    picked.seq += 1;
    picked.remux.draft.preset = Some("fast".into());
    publisher.show(&picked);
    frame(&app);
    assert!(app
        .get_presets()
        .iter()
        .any(|row| row.id == "fast" && row.active));
    assert_eq!(focused(&app), "preset:fast");
    assert_window_keys(&app);
    app.hide().unwrap();
}

/// A Library whose counts change is written in place, so its focused entry keeps the focus; one
/// with fewer entries is replaced, and the window's key scope takes the focus.
#[test]
fn a_library_update_keeps_a_focused_entry_or_hands_the_focus_on() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let state = three_releases();
    let publisher = SlintPublisher::new(&app);
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);
    app.global::<Focus>().invoke_restore("library:S2".into());
    frame(&app);
    assert_eq!(focused(&app), "library:S2");

    let mut rows = state.remux.rows.as_ref().clone();
    rows.push(Row {
        release: "S2".into(),
        ..row("b20")
    });
    let mut counted = state.clone();
    counted.seq += 1;
    counted.remux.library = presentation::library(Some("/media/Show"), &rows);
    counted.remux.rows = Arc::new(rows.clone());
    publisher.show(&counted);
    frame(&app);
    only(&app, "S2 21");
    assert_eq!(focused(&app), "library:S2");
    assert_window_keys(&app);

    // S3's rows gone: one entry fewer.
    rows.retain(|row| row.release != "S3");
    let mut fewer = counted.clone();
    fewer.seq += 1;
    fewer.remux.library = presentation::library(Some("/media/Show"), &rows);
    fewer.remux.rows = Arc::new(rows);
    publisher.show(&fewer);
    frame(&app);
    assert_eq!(focused(&app), "");
    assert_window_keys(&app);
    app.hide().unwrap();
}

/// A Library entry renamed in place keeps the focus, and `Focus.current` names it by its new key:
/// a stale key would outlive the focus and later take it from a field.
#[test]
fn a_library_entry_renamed_in_place_keeps_its_focus_key_current() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let state = three_releases();
    let publisher = SlintPublisher::new(&app);
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);
    app.global::<Focus>().invoke_restore("library:S2".into());
    frame(&app);
    assert_eq!(focused(&app), "library:S2");

    // S2 becomes S4: as many entries, the second one renamed.
    let mut rows = state.remux.rows.as_ref().clone();
    for row in rows.iter_mut().filter(|row| row.release == "S2") {
        row.release = "S4".into();
    }
    let mut renamed = state.clone();
    renamed.seq += 1;
    renamed.remux.library = presentation::library(Some("/media/Show"), &rows);
    renamed.remux.rows = Arc::new(rows);
    publisher.show(&renamed);
    frame(&app);
    assert_eq!(focused(&app), "library:S4");
    assert_window_keys(&app);
    app.hide().unwrap();
}

/// Enter on the empty card's Open folder…, then the scan: the Scanning card has no button, and
/// the window's key scope takes the focus.
#[test]
fn the_window_keys_work_after_the_card_drops_its_focused_button() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let state = ViewState::new(None);
    let publisher = SlintPublisher::new(&app);
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);
    app.global::<Focus>()
        .invoke_restore("remux:open-folder".into());
    frame(&app);
    assert_eq!(focused(&app), "remux:open-folder");

    let mut scanning = state.clone();
    scanning.seq += 1;
    scanning.remux.empty = None;
    scanning.remux.scan = ScanView::Scanning {
        directory: "/media/Show".into(),
    };
    publisher.show(&scanning);
    frame(&app);
    assert_eq!(focused(&app), "");
    assert_window_keys(&app);
    app.hide().unwrap();
}

/// A screen reader's expand on the Log toggle focuses it first, as a click does, and opens the
/// drawer.
#[test]
fn the_log_toggle_expand_action_takes_the_focus_first() {
    init_software_renderer();
    let app = new_app();
    let surface = app.global::<Surface>();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    frame(&app);
    let drawer = || ElementHandle::find_by_element_type_name(&app, "LogDrawer").next();
    assert!(drawer().is_none());
    let closed = app.window().take_snapshot().unwrap();
    // Simulate the host's GPU warm-up while the software test renderer checks the stacking.
    surface.set_gpu(true);
    frame(&app);
    let warm_drawer = drawer().expect("drawer chrome pre-renders on the GPU");
    let at = warm_drawer.absolute_position();
    let size = warm_drawer.size();
    let x = (at.x + size.width / 2.0) as u32;
    let y = (at.y + size.height / 2.0) as u32;
    let center = (y * closed.width() + x) as usize;
    let warmed = app.window().take_snapshot().unwrap();
    assert_eq!(
        closed.as_slice()[center],
        warmed.as_slice()[center],
        "the wallpaper hides the warm-up"
    );
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "Copy").count(),
        0
    );
    let log_groups = || {
        ElementHandle::find_by_accessible_label(&app, "Log")
            .filter(|e| {
                e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Groupbox)
            })
            .count()
    };
    assert_eq!(log_groups(), 0, "the warm-up reads as nothing");
    surface.set_epoch(1);
    frame(&app);
    assert!(drawer().is_none());
    app.global::<Focus>().invoke_restore("preset:fast".into());
    frame(&app);
    assert_eq!(focused(&app), "preset:fast");

    only(&app, "Log").invoke_accessible_expand_action();
    assert_eq!(focused(&app), "Log");
    assert!(app.get_log_open());
    only(&app, "Copy");
    assert_eq!(log_groups(), 1, "the open drawer reads as the Log group");
    frame(&app);
    let open = app.window().take_snapshot().unwrap();
    assert_ne!(
        closed.as_slice()[center],
        open.as_slice()[center],
        "the open drawer draws in front of the wallpaper"
    );
    app.hide().unwrap();
}

/// Picking "Custom tag…" puts the cursor in the tag field, also when it already shows.
#[test]
fn picking_the_custom_tag_focuses_the_tag_field() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut assigned = sample_view();
    assigned.assignment = Some(mkv_core::request::TrackAssignment {
        target_video: "Season 1/ep1.mkv".into(),
        asset_path: "Season 1/ep1.ass".into(),
        track_type: Default::default(),
        language: Some("may".into()),
        title: None,
        offset_ms: None,
    });
    assigned.language_choice = "custom";
    assigned.custom_language = "ma".into();
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Show - 01.mkv")]);
    state.remux.empty = None;
    state.remux.inspector = Some(assigned);
    apply(&app, &state);
    app.show().unwrap();
    frame(&app);

    // The language select's "Custom tag…" picked again, from its popup.
    only(&app, "Language").invoke_accessible_expand_action();
    frame(&app);
    only(&app, "Custom tag…").mock_single_click(slint::platform::PointerEventButton::Left);
    frame(&app);
    // Typing goes to the field with the focus.
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: "y".into() });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::KeyReleased { text: "y".into() });
    assert!(
        app.get_sub_custom().contains('y'),
        "typed into the tag field"
    );
    app.hide().unwrap();
}

/// What a screen reader reads in an open select's list: the label of the entry selected in the
/// one `list` whose entries mark a selection. The list's `accessible-delegate-focus` is not
/// checked: the testing backend has no getter for it.
fn heard(app: &App) -> Option<String> {
    use i_slint_backend_testing::AccessibleRole;
    i_slint_backend_testing::ElementQuery::from_root(app)
        .match_descendants()
        .match_accessible_role(AccessibleRole::List)
        .find_all()
        .into_iter()
        .find_map(|list| {
            let entries = list
                .query_descendants()
                .match_accessible_role(AccessibleRole::ListItem)
                .find_all();
            let selected = entries
                .iter()
                .find(|entry| entry.accessible_item_selected() == Some(true))?;
            assert_eq!(list.accessible_item_count(), Some(entries.len()));
            selected.accessible_label().map(String::from)
        })
}

/// A held key: one press, `repeats` repeats, then the release.
fn hold(app: &App, text: slint::platform::Key, repeats: usize) {
    use slint::platform::WindowEvent;
    let window = app.window();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.into() });
    for _ in 0..repeats {
        window.dispatch_event(WindowEvent::KeyPressRepeated { text: text.into() });
    }
    window.dispatch_event(WindowEvent::KeyReleased { text: text.into() });
}

/// The select labelled `label`.
fn select_of(app: &App, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(app, label)
        .find(|element| {
            element.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Combobox)
        })
        .unwrap_or_else(|| panic!("a {label:?} select"))
}

/// Drives the select labelled `label`, in a pane that overflows, as a user who scrolls or arrows
/// over it does, `sent` counting what it sent: a click opens its list and Esc closes it unchanged,
/// the focus back on it; the wheel over it scrolls the pane and sends nothing, as the arrows do,
/// closed or in its list, where a screen reader hears the entry highlighted; a held Return opens
/// the list without picking, and picks the entry highlighted once, the select having the focus
/// again, closed.
fn a_select_sends_a_pick_alone(app: &App, label: &str, sent: &dyn Fn() -> usize) {
    use slint::platform::{Key, WindowEvent};
    let select = select_of(app, label);
    let shown = select.accessible_value();
    pointer(app, &select, true);
    pointer(app, &select, false);
    frame(app);
    assert_eq!(
        select.accessible_expanded(),
        Some(true),
        "{label}: a click opens it"
    );
    key(app, Key::Escape);
    assert_eq!(
        select.accessible_expanded(),
        Some(false),
        "{label}: Esc closes it"
    );
    assert_eq!(focused(app), label, "{label}: the focus is back on it");

    let (at, size) = (select.absolute_position(), select.size());
    let position = slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    for delta_y in [-40.0, 40.0, -40.0, -40.0] {
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y,
        });
    }
    frame(app);
    assert!(
        select.absolute_position().y < at.y,
        "{label}: the wheel over it scrolls its pane"
    );
    key(app, Key::DownArrow);
    key(app, Key::UpArrow);
    assert_eq!(sent(), 0, "{label}: the wheel and the arrows send nothing");
    assert_eq!(select.accessible_value(), shown, "{label}: nor change it");

    // Return held on the closed select: the list opens on the press, and its repeats pick nothing.
    hold(app, Key::Return, 3);
    frame(app);
    assert_eq!(
        select.accessible_expanded(),
        Some(true),
        "{label}: Return opens it"
    );
    assert_eq!(sent(), 0, "{label}: a held Return opens it without a pick");
    assert_eq!(
        heard(app).as_deref(),
        shown.as_deref(),
        "{label}: its list is read from the entry shown"
    );
    key(app, Key::DownArrow);
    let next = heard(app);
    assert_ne!(
        next,
        shown.as_deref().map(String::from),
        "{label}: Down is heard"
    );
    for arrow in [Key::UpArrow, Key::DownArrow] {
        key(app, arrow);
    }
    assert_eq!(heard(app), next);
    assert_eq!(
        sent(),
        0,
        "{label}: the arrows in its list move the highlight only"
    );
    // Return held in the list: the press picks, and the repeats do not open it again.
    hold(app, Key::Return, 3);
    frame(app);
    assert_eq!(sent(), 1, "{label}: a pick sends once");
    assert_eq!(select.accessible_expanded(), Some(false));
    assert_eq!(
        select.accessible_value().map(String::from),
        next,
        "{label}: the entry heard is picked"
    );
}

/// The Inspector's selects change the Track Assignment on a pick alone: the wheel over them
/// scrolls the pane, and the arrows in their list only move the highlight, as a WebKitGTK
/// `<select>` does.
#[test]
fn the_inspector_selects_send_a_pick_alone() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut assigned = sample_view();
    assigned.assignment = Some(mkv_core::request::TrackAssignment {
        target_video: "Season 1/ep1.mkv".into(),
        asset_path: "Season 1/ep1.ass".into(),
        track_type: Default::default(),
        language: Some("eng".into()),
        title: None,
        offset_ms: None,
    });
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Show - 01.mkv")]);
    state.remux.empty = None;
    state.remux.inspector = Some(assigned);
    apply(&app, &state);
    app.show().unwrap();
    frame(&app);
    let calls = Rc::new(Cell::new(0));
    let count = Rc::clone(&calls);
    app.on_choose_subtitle(move |_| count.set(count.get() + 1));
    let count = Rc::clone(&calls);
    app.on_choose_language(move |_| count.set(count.get() + 1));

    for label in ["Assign subtitle", "Language"] {
        calls.set(0);
        // The Inspector back at its top: each select scrolls it.
        scroll(&app, 800.0, true);
        frame(&app);
        a_select_sends_a_pick_alone(&app, label, &|| calls.get());
    }
    app.hide().unwrap();
}

/// The sheet's bitrate select sends its edit on a pick alone, so the wheel over it never turns
/// the preset custom; Esc in its list closes the list, not the sheet.
#[test]
fn the_bitrate_select_sends_a_pick_alone() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);
    let calls = Rc::new(Cell::new(0));
    let count = Rc::clone(&calls);
    app.global::<Sheet>()
        .on_committed(move |_| count.set(count.get() + 1));
    a_select_sends_a_pick_alone(&app, "Opus bitrate", &|| calls.get());
    assert!(app.get_sheet_open());
    // The entry shown picked again sends nothing, as a `<select>` fires no change for it.
    let edits = Rc::new(Cell::new(0));
    let count = Rc::clone(&edits);
    app.global::<Sheet>()
        .on_edited(move |_| count.set(count.get() + 1));
    let select = select_of(&app, "Opus bitrate");
    key(&app, slint::platform::Key::Return);
    frame(&app);
    assert_eq!(select.accessible_expanded(), Some(true));
    key(&app, slint::platform::Key::Return);
    frame(&app);
    assert_eq!(select.accessible_expanded(), Some(false));
    assert_eq!(
        (calls.get(), edits.get()),
        (1, 0),
        "a pick of the entry shown"
    );
    app.hide().unwrap();
}

/// A select locked while its list is open (the Inspector's, as a batch starts): a pick that lands
/// before the list closes picks nothing, and the list closes.
#[test]
fn a_select_locked_while_open_closes_and_picks_nothing() {
    use i_slint_backend_testing::AccessibleRole;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Show - 01.mkv")]);
    state.remux.empty = None;
    state.remux.inspector = Some(sample_view());
    apply(&app, &state);
    app.show().unwrap();
    frame(&app);
    let calls = Rc::new(Cell::new(0));
    let count = Rc::clone(&calls);
    app.on_choose_subtitle(move |_| count.set(count.get() + 1));
    let select = select_of(&app, "Assign subtitle");
    let shown = select.accessible_value();
    pointer(&app, &select, true);
    pointer(&app, &select, false);
    frame(&app);
    assert_eq!(select.accessible_expanded(), Some(true));
    let other = i_slint_backend_testing::ElementQuery::from_root(&app)
        .match_descendants()
        .match_accessible_role(AccessibleRole::ListItem)
        .find_all()
        .into_iter()
        .find(|entry| {
            entry.accessible_item_selectable() == Some(true) && entry.accessible_label() != shown
        })
        .expect("an entry of its list not shown");
    app.set_busy(true);
    other.invoke_accessible_default_action();
    assert_eq!(calls.get(), 0, "no pick while locked");
    frame(&app);
    assert_eq!(select.accessible_expanded(), Some(false), "the list closes");
    assert_eq!(select.accessible_value(), shown);
    app.hide().unwrap();
}

/// A select with no entry opens no list and picks nothing.
#[test]
fn a_select_with_no_entry_opens_nothing() {
    use slint::platform::Key;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    apply(&app, &ViewState::new(None));
    app.set_bitrates(slint::ModelRc::default());
    app.show().unwrap();
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);
    let calls = Rc::new(Cell::new(0));
    let count = Rc::clone(&calls);
    app.global::<Sheet>()
        .on_committed(move |_| count.set(count.get() + 1));
    let select = select_of(&app, "Opus bitrate");
    select.invoke_accessible_default_action();
    frame(&app);
    assert_eq!(select.accessible_expanded(), Some(false));
    for arrow in [Key::DownArrow, Key::Return] {
        key(&app, arrow);
    }
    frame(&app);
    assert_eq!(calls.get(), 0);
    app.hide().unwrap();
}

/// WCAG relative luminance of an sRGB colour.
fn luminance(color: Color) -> f64 {
    let channel = |value: u8| {
        let value = f64::from(value) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(color.red()) + 0.7152 * channel(color.green()) + 0.0722 * channel(color.blue())
}

fn contrast(a: Color, b: Color) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `top` composited over the opaque `below`.
fn over(top: Color, below: Color) -> Color {
    let alpha = f64::from(top.alpha()) / 255.0;
    // Rounded and within 0..=255, so the cast loses nothing.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let mix = |t: u8, b: u8| (f64::from(t) * alpha + f64::from(b) * (1.0 - alpha)).round() as u8;
    Color::from_rgb_u8(
        mix(top.red(), below.red()),
        mix(top.green(), below.green()),
        mix(top.blue(), below.blue()),
    )
}

/// `GlassPaneShadows`'s interior composite over `below`: Slint 1.19 paints each rectangle's drop
/// shadow unclipped behind its translucent fill (weighted by the casting fill's alpha), so the
/// split fills layer as outer shadow -> outer fill -> near shadow -> inner fill.
fn over_glass_shadows(fill: Color, below: Color, shadow: Color, shadow_near: Color) -> Color {
    let fill_a = f64::from(fill.alpha()) / 255.0;
    let shadow_a = f64::from(shadow.alpha()) / 255.0;
    let near_a = f64::from(shadow_near.alpha()) / 255.0;
    let (outer_a, inner_a) = if fill_a >= 1.0 {
        (1.0, 1.0)
    } else {
        let outer = fill_a.min(shadow_a).max(0.01);
        let inner = ((fill_a - outer) / (1.0 - outer)).max(0.01);
        (outer, inner)
    };
    let with_a = |c: Color, a: f64| {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let alpha = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
        Color::from_argb_u8(alpha, c.red(), c.green(), c.blue())
    };
    // Match `GlassPaneShadows`: each shadow colour divides by its casting layer's alpha and Skia
    // (`SrcIn`) / the software renderer weight it back by that alpha.
    let outer_shadow_a = (shadow_a / outer_a).min(1.0) * outer_a;
    let near_shadow_a = (near_a / inner_a).min(1.0) * inner_a;
    let c = over(with_a(shadow, outer_shadow_a), below);
    let c = over(with_a(fill, outer_a), c);
    let c = over(with_a(shadow_near, near_shadow_a), c);
    over(with_a(fill, inner_a), c)
}

/// Appends `(label, composite)` pairs for one glass pane fill over `behind`, both unshadowed and
/// with Slint 1.19's interior drop shadows ([`over_glass_shadows`]).
fn push_glass_pane_surfaces(
    out: &mut Vec<(String, Color)>,
    fill: &str,
    float: Color,
    behind: &[(String, Color)],
    shadow: Color,
    shadow_near: Color,
) {
    for (under, below) in behind {
        out.push((format!("{fill} over {under}"), over(float, *below)));
        out.push((
            format!("{fill} (shadowed) over {under}"),
            over_glass_shadows(float, *below, shadow, shadow_near),
        ));
    }
}

/// Every text token over every surface, bare or under each tint drawn on it (field, sel, hover and
/// the soft tones), each surface over each colour of the wallpaper (its base and the three
/// gradients' peaks), the placeholder hint on the fields, the glass panes over a full queue and
/// under their highlight, and each button's text over its fill: 4.5:1 (WCAG AA body text) in both
/// themes, with transparency reduced or not. Reads the tokens from the generated `Theme`,
/// the one place they are defined.
#[test]
fn every_text_token_meets_wcag_aa_on_every_surface_in_both_themes() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    let theme = app.global::<Theme>();
    let mut failures = Vec::new();
    for (dark, solid) in [(false, false), (true, false), (false, true), (true, true)] {
        theme.invoke_set_dark(dark);
        theme.set_reduce_transparency(solid);
        assert_eq!(theme.get_dark(), dark);
        let name = match (dark, solid) {
            (false, false) => "light",
            (true, false) => "dark",
            (false, true) => "light, reduced transparency",
            (true, true) => "dark, reduced transparency",
        };
        failures.extend(
            theme_contrast_pairs(&theme)
                .into_iter()
                .map(|(text, surface, color, background)| {
                    (text, surface, contrast(color, background))
                })
                .filter(|&(_, _, ratio)| ratio < 4.5)
                .map(|(text, surface, ratio)| format!("{name}: {text} on {surface}: {ratio:.2}")),
        );
    }
    assert!(failures.is_empty(), "below 4.5:1:\n{}", failures.join("\n"));
}

/// A text token, the surface it is drawn on, its colour and that surface's composite colour.
type ContrastPair = (&'static str, String, Color, Color);

/// Every text-on-surface pair the current theme draws, for
/// `every_text_token_meets_wcag_aa_on_every_surface_in_both_themes`.
fn theme_contrast_pairs(theme: &Theme<'_>) -> Vec<ContrastPair> {
    let walls = [
        ("wall-base", theme.get_wall_base()),
        ("wall-a", theme.get_wall_a()),
        ("wall-b", theme.get_wall_b()),
        ("wall-c", theme.get_wall_c()),
    ];
    let texts = [
        ("fg", theme.get_fg()),
        ("mute", theme.get_mute()),
        ("path", theme.get_path()),
        ("accent", theme.get_accent()),
        ("ok", theme.get_ok()),
        ("warn", theme.get_warn()),
        ("err", theme.get_err()),
        ("info", theme.get_info()),
        ("done", theme.get_done()),
    ];
    let surfaces = [
        ("bg", theme.get_bg()),
        ("side", theme.get_side()),
        ("panel", theme.get_panel()),
        ("content", theme.get_content()),
        ("head", theme.get_head()),
        ("float", theme.get_float()),
        ("glass-float", theme.get_glass_float()),
        ("menu", theme.get_menu()),
    ];
    let tints = [
        ("field", theme.get_field()),
        ("sel", theme.get_sel()),
        ("hover", theme.get_hover()),
        ("accent-soft", theme.get_accent_soft()),
        ("err-soft", theme.get_err_soft()),
        ("info-soft", theme.get_info_soft()),
        ("ok-soft", theme.get_ok_soft()),
    ];
    let mut pairs = Vec::new();
    for ((surface, fill), (wall, below)) in surfaces.iter().flat_map(|s| walls.map(|w| (*s, w))) {
        let backgrounds = with_tints(format!("{surface} over {wall}"), over(fill, below), &tints);
        push_text_pairs(&mut pairs, backgrounds, &texts);
    }
    pairs.extend(hint_pairs(theme, &walls));
    // The glass panes (GlassPane), under their top highlight at its strongest. The faked
    // float over a full queue behind, sharp: any text colour under it. The real blur's
    // glass-float over what a σ10 blur leaves of the queue behind a pane: the wallpaper, the
    // panes over it and their tints. Text and the small solid shapes (rings, checkboxes)
    // average out into those, and no large solid fill sits behind a pane (the bar's buttons
    // are below the drawer); the modal dimmer is, behind the sheet and a dialog. Checked both
    // unshadowed (near the top edge above the downward-shifted shadows, the harder case in
    // dark) and with Slint 1.19's unclipped interior drop shadows behind the split translucent
    // fills (`over_glass_shadows`, matching `GlassPaneShadows`, the harder case in light).
    let (shadow, shadow_near) = (theme.get_shadow(), theme.get_shadow_near());
    let sharp: Vec<(String, Color)> = texts
        .iter()
        .chain(&walls)
        .map(|&(name, color)| (name.to_string(), color))
        .collect();
    let mut blurred = Vec::new();
    for (wall, below) in walls {
        blurred.push((wall.to_string(), below));
        for &(surface, fill) in surfaces.iter().filter(|(name, _)| !name.ends_with("float")) {
            blurred.extend(with_tints(
                format!("{surface} over {wall}"),
                over(fill, below),
                &tints,
            ));
        }
    }
    // The sheet and a dialog sit under the modal dimmer, the dialog over the sheet under two;
    // the faked float and glass-float-dim (the panes' `dimmed`) are judged over those too.
    let dim = theme.get_dim();
    let sharp_all = [
        sharp.clone(),
        dimmed(dim, &sharp, 1),
        dimmed(dim, &sharp, 2),
    ]
    .concat();
    let blurred_dim = [dimmed(dim, &blurred, 1), dimmed(dim, &blurred, 2)].concat();
    // The top highlight and the tints drawn on a pane, with the sheet's lock note (warn at 14%,
    // settings.slint).
    let pane_tints: Vec<(&str, Color)> = [("glass-hi", theme.get_glass_hi())]
        .into_iter()
        .chain(tints)
        .chain([("warn 14%", theme.get_warn().transparentize(0.86))])
        .collect();
    let mut pane_surfaces = Vec::new();
    for (fill, float, behind) in [
        ("float", theme.get_float(), &sharp_all),
        ("glass-float", theme.get_glass_float(), &blurred),
        ("glass-float-dim", theme.get_glass_float_dim(), &blurred_dim),
    ] {
        push_glass_pane_surfaces(&mut pane_surfaces, fill, float, behind, shadow, shadow_near);
    }
    for (label, pane) in pane_surfaces {
        push_text_pairs(&mut pairs, with_tints(label, pane, &pane_tints), &texts);
    }
    for (text, fill, color, background) in [
        (
            "accent-fg",
            "accent",
            theme.get_accent_fg(),
            theme.get_accent(),
        ),
        ("run-fg", "run", theme.get_run_fg(), theme.get_run()),
        ("err-fg", "err", theme.get_err_fg(), theme.get_err()),
        // The filter chip that is on.
        ("bg", "fg", theme.get_bg(), theme.get_fg()),
    ] {
        pairs.push((text, fill.to_string(), color, background));
    }
    pairs
}

/// Each of `behind` under the modal dimmer `dim`, `times` over.
fn dimmed(dim: Color, behind: &[(String, Color)], times: usize) -> Vec<(String, Color)> {
    let mut out = behind.to_vec();
    for _ in 0..times {
        for (name, color) in &mut out {
            *name = format!("dim over {name}");
            *color = over(dim, *color);
        }
    }
    out
}

/// A placeholder (hint) is drawn on the sheet's fields (field on float / glass-float /
/// glass-float-dim, also under the glass panes' interior shadows) and the Inspector's (field on
/// panel).
fn hint_pairs(theme: &Theme<'_>, walls: &[(&str, Color)]) -> Vec<ContrastPair> {
    let (shadow, shadow_near) = (theme.get_shadow(), theme.get_shadow_near());
    let surfaces = [
        ("float", theme.get_float()),
        ("glass-float", theme.get_glass_float()),
        ("glass-float-dim", theme.get_glass_float_dim()),
        ("panel", theme.get_panel()),
    ];
    let mut pairs = Vec::new();
    for (&(wall, below), (surface, fill)) in walls.iter().flat_map(|w| surfaces.map(|s| (w, s))) {
        let field = over(theme.get_field(), over(fill, below));
        let on = format!("field on {surface} over {wall}");
        pairs.push(("hint", on, theme.get_hint(), field));
        if surface != "panel" {
            let shadowed = over_glass_shadows(fill, below, shadow, shadow_near);
            let field = over(theme.get_field(), shadowed);
            let on = format!("field on {surface} (shadowed) over {wall}");
            pairs.push(("hint", on, theme.get_hint(), field));
        }
    }
    pairs
}

/// `label` over `pane`, then each tint drawn on it.
fn with_tints(label: String, pane: Color, tints: &[(&str, Color)]) -> Vec<(String, Color)> {
    let tinted = tints
        .iter()
        .map(|&(tint, color)| (format!("{tint} on {label}"), over(color, pane)));
    let mut out: Vec<(String, Color)> = tinted.collect();
    out.insert(0, (label, pane));
    out
}

/// Every text token on every one of `backgrounds`.
fn push_text_pairs(
    pairs: &mut Vec<ContrastPair>,
    backgrounds: Vec<(String, Color)>,
    texts: &[(&'static str, Color)],
) {
    for (on, background) in backgrounds {
        pairs.extend(
            texts
                .iter()
                .map(|&(text, color)| (text, on.clone(), color, background)),
        );
    }
}

/// Renders the probe line in `family` at `weight` and sums its ink: black text on white.
fn ink(family: &str, weight: i32) -> u64 {
    ink_of(family, weight, None)
}

/// Renders `text`, or the probe's own line, as [`ink`] does.
fn ink_of(family: &str, weight: i32, text: Option<&str>) -> u64 {
    let probe = FontProbe::new().unwrap();
    probe.set_family(family.into());
    probe.set_weight(weight);
    if let Some(text) = text {
        probe.set_text(text.into());
    }
    probe.show().unwrap();
    let shot = probe.window().take_snapshot().unwrap();
    probe.hide().unwrap();
    shot.as_slice()
        .iter()
        .map(|pixel| u64::from(255 - pixel.r))
        .sum()
}

/// The embedded variable fonts resolve, and their weights come from the `wght` axis: a heavy line
/// carries far more ink than a light one, and none renders like the fallback font.
#[test]
fn fonts_resolve_their_weights() {
    init_software_renderer();
    let fallback = ink("No Such Family", 400);
    for family in ["Onest", "Unbounded", "JetBrains Mono"] {
        let (light, regular, heavy) = (ink(family, 200), ink(family, 400), ink(family, 800));
        assert_ne!(regular, fallback, "{family} is not the fallback font");
        assert!(
            light < regular && regular < heavy && heavy > light * 2,
            "{family}: ink at 200/400/800 is {light}/{regular}/{heavy}"
        );
    }
}

/// Chinese and Japanese file names render through the system's font fallback (the embedded fonts
/// are Latin-only): each draws differently from as many missing glyphs, which all look alike.
#[test]
fn cjk_names_render_through_the_system_font_fallback() {
    // A Linux machine without a CJK font (a bare CI runner) has nothing to fall back to.
    let no_cjk_font = cfg!(target_os = "linux")
        && std::process::Command::new("fc-list")
            .args([":lang=ja", "family"])
            .output()
            .map_or(true, |out| out.stdout.is_empty());
    if no_cjk_font {
        eprintln!("skipped: no CJK system font (fc-list :lang=ja is empty)");
        return;
    }
    init_software_renderer();
    for name in ["葬送のフリーレン", "药屋少女的呢喃"] {
        // Private Use Area code points: no font has them.
        let missing: String = name.chars().map(|_| '\u{E000}').collect();
        let (shown, tofu) = (
            ink_of("Onest", 400, Some(name)),
            ink_of("Onest", 400, Some(&missing)),
        );
        assert!(
            shown > 0 && shown != tofu,
            "{name}: ink {shown}, missing glyphs {tofu}"
        );
    }
}

/// A key pressed and released in the window.
fn key(app: &App, text: impl Into<slint::SharedString>) {
    use slint::platform::WindowEvent;
    let text = text.into();
    app.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    app.window()
        .dispatch_event(WindowEvent::KeyReleased { text });
}

/// The pointer pressed, or released, at `element`'s centre.
pub(crate) fn pointer(app: &App, element: &ElementHandle, pressed: bool) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let (at, size) = (element.absolute_position(), element.size());
    let position = slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    let button = PointerEventButton::Left;
    app.window().dispatch_event(if pressed {
        WindowEvent::PointerPressed { position, button }
    } else {
        WindowEvent::PointerReleased { position, button }
    });
}

/// The settings sheet, found by its label: the gear that opens it is labelled the same.
fn sheet_panel(app: &App, label: &str) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, label).find(|element| {
        element.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Groupbox)
    })
}

/// Each gear opens its mode's sheet; Done, a click on the backdrop and Esc (from a text field
/// too) close it, and the gear that opened it has the focus again: Enter opens it once more. The
/// sheet fits the narrowest window, its body scrolling.
#[test]
fn the_sheet_opens_from_its_gear_closes_every_way_and_gives_the_focus_back() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let tick = || i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    let gear = |label: &str| {
        ElementHandle::find_by_accessible_label(&app, label)
            .find(|element| {
                element.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button)
            })
            .unwrap()
    };

    gear("Extract settings").invoke_accessible_default_action();
    tick();
    assert!(app.get_sheet_open());
    assert_eq!(app.get_mode(), Mode::Extract);
    let panel = sheet_panel(&app, "Extract settings").expect("the extract sheet shows");
    assert!(
        panel.absolute_position().y + panel.size().height <= 520.0,
        "it fits the window"
    );
    only(&app, "Done").invoke_accessible_default_action();
    tick();
    assert!(!app.get_sheet_open());
    // The gear has the focus back: Enter opens the sheet again.
    key(&app, slint::platform::Key::Return);
    tick();
    assert!(app.get_sheet_open(), "Enter on the focused gear opens it");
    assert_eq!(app.get_mode(), Mode::Extract);

    // Esc, with Done focused as the sheet opens.
    key(&app, slint::platform::Key::Escape);
    tick();
    assert!(!app.get_sheet_open());

    // A click on the backdrop closes it; one on the sheet does not.
    gear("Remux settings").invoke_accessible_default_action();
    tick();
    assert_eq!(app.get_mode(), Mode::Remux);
    let panel = sheet_panel(&app, "Remux settings").unwrap();
    pointer(&app, &panel, true);
    pointer(&app, &panel, false);
    tick();
    assert!(app.get_sheet_open(), "a click on the sheet keeps it open");
    // Bottom left, beside the sheet.
    for pressed in [true, false] {
        use slint::platform::{PointerEventButton, WindowEvent};
        let (position, button) = (
            slint::LogicalPosition::new(20.0, 505.0),
            PointerEventButton::Left,
        );
        app.window().dispatch_event(if pressed {
            WindowEvent::PointerPressed { position, button }
        } else {
            WindowEvent::PointerReleased { position, button }
        });
    }
    tick();
    assert!(!app.get_sheet_open(), "a click on the backdrop closes it");

    // Esc from a text field: the field is left (an input folder left rescans, P4), then closed.
    app.invoke_open_sheet(Mode::Remux, "input_dir".into());
    tick();
    tick();
    let sheet = app.global::<Sheet>();
    assert_eq!(sheet.get_focused(), "input_dir");
    let left = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = Rc::clone(&left);
    sheet.on_left(move |key, _| log.borrow_mut().push(key.into()));
    key(&app, slint::platform::Key::Escape);
    tick();
    assert!(!app.get_sheet_open());
    assert_eq!(sheet.get_focused(), "");
    assert_eq!(left.borrow().first().map(String::as_str), Some("input_dir"));
    app.hide().unwrap();
}

/// A stepper's − and + step on a pointer press and stop on its release, take the focus, and step
/// once on Enter, Space or a screen reader's action; every control is labelled.
#[test]
fn the_steppers_answer_the_pointer_the_keyboard_and_a_screen_reader() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    app.invoke_open_sheet(Mode::Remux, "".into());
    let tick = || i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    tick();
    let calls = Rc::new(RefCell::new(Vec::<String>::new()));
    let sheet = app.global::<Sheet>();
    let log = Rc::clone(&calls);
    sheet.on_step_pressed(move |key, up| log.borrow_mut().push(format!("press {key} {up}")));
    let log = Rc::clone(&calls);
    sheet.on_step_released(move || log.borrow_mut().push("release".into()));
    let log = Rc::clone(&calls);
    sheet.on_step_key(move |key, up| log.borrow_mut().push(format!("key {key} {up}")));

    let plus = only(&app, "Increase workers");
    pointer(&app, &plus, true);
    pointer(&app, &plus, false);
    tick();
    key(&app, slint::platform::Key::Return);
    key(&app, " ");
    // A screen reader's step takes the focus first, as a press does: the field is left, so the
    // stepped value is written into it.
    app.invoke_open_sheet(Mode::Remux, "sub_offset".into());
    for _ in 0..3 {
        tick();
    }
    assert_eq!(sheet.get_focused(), "sub_offset");
    only(&app, "Decrease offset").invoke_accessible_default_action();
    tick();
    assert_eq!(sheet.get_focused(), "");
    assert_eq!(focused(&app), "step:sub_offset-");
    let calls = calls.borrow();
    assert_eq!(calls[0], "press workers true");
    assert!(calls.contains(&"release".to_string()));
    let keys: Vec<_> = calls
        .iter()
        .filter(|call| call.starts_with("key"))
        .collect();
    assert_eq!(
        keys,
        [
            "key workers true",
            "key workers true",
            "key sub_offset false"
        ]
    );

    for label in [
        "Input folder",
        "Output directory",
        "Fonts directory",
        "Assets directory",
        "Browse for the Input folder",
        "Opus bitrate",
        "Subtitle offset (seconds)",
        "Increase offset",
        "Encoder complexity",
        "Encoder complexity value",
        "Workers",
        "Decrease workers",
        "Disk I/O",
        "Increase disk I/O jobs",
        "FFmpeg threads",
        "Decrease FFmpeg threads",
        "Dry run (plan only, write nothing)",
        "Bypass inspection cache",
        "Done",
    ] {
        assert!(
            ElementHandle::find_by_accessible_label(&app, label).count() >= 1,
            "{label:?} is labelled"
        );
    }
    app.hide().unwrap();
}

/// Tab and Shift+Tab stay inside the open sheet, wrapping between Done and its last control, so
/// Esc still closes it; keys typed into a field reach the form and are sent as edits, in order.
#[test]
fn the_sheet_keeps_the_focus_and_its_fields_take_typed_keys() {
    use slint::platform::Key;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let tick = || i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    let sheet = app.global::<Sheet>();
    let edited = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = Rc::clone(&edited);
    sheet.on_edited(move |key| log.borrow_mut().push(key.into()));

    app.invoke_open_sheet(Mode::Remux, "".into());
    tick();
    tick();
    // Done has the focus: Tab moves on to the input folder.
    key(&app, Key::Tab);
    tick();
    assert_eq!(sheet.get_focused(), "input_dir");
    // Back to Done, then back once more wraps to the last control, not out of the sheet.
    let back = |app: &App| key(app, Key::Backtab);
    back(&app);
    tick();
    assert_eq!(sheet.get_focused(), "");
    // Back from Done wraps to the last control, Clear inspection cache (the reduced effects moved
    // to the Appearance menu), and on to the one before it (without the wrap, the backdrop and
    // then the window behind it): Esc still closes the sheet.
    back(&app);
    tick();
    assert_eq!(focused(&app), "Clear inspection cache…");
    for effect in [
        "Reduce transparency (solid panes)",
        "Reduce motion (fewer animations)",
    ] {
        assert_eq!(
            ElementHandle::find_by_accessible_label(&app, effect).count(),
            0,
            "the sheet shows no {effect:?}"
        );
    }
    back(&app);
    tick();
    key(&app, Key::Escape);
    tick();
    assert!(!app.get_sheet_open(), "the focus stayed inside the sheet");
    // From the last control, Tab wraps to Done, and on to the input folder.
    app.invoke_open_sheet(Mode::Remux, "".into());
    tick();
    tick();
    back(&app);
    tick();
    key(&app, Key::Tab);
    tick();
    key(&app, Key::Tab);
    tick();
    assert_eq!(
        sheet.get_focused(),
        "input_dir",
        "the focus wrapped inside the sheet"
    );

    // Typed keys reach the form, each an edit.
    key(&app, "/");
    key(&app, "a");
    tick();
    assert_eq!(app.get_remux_form().input_dir, "/a");
    assert_eq!(*edited.borrow(), ["input_dir", "input_dir"]);

    // Esc still closes it.
    key(&app, Key::Escape);
    tick();
    assert!(!app.get_sheet_open());
    app.hide().unwrap();
}

/// The theme toggle and Ctrl+T (from the window, and from a field of the open sheet) flip the
/// theme and save the choice; a saved choice applies before the window shows.
#[test]
fn the_toggle_and_ctrl_t_flip_the_theme_and_save_the_choice() {
    use crate::appearance::Appearance;
    use crate::renderer::Renderer;
    use slint::platform::{Key, WindowEvent};
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("appearance"), "theme=light\n").unwrap();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    let theme = app.global::<Theme>();
    theme.invoke_set_dark(true);
    wire_appearance(&app, dir.path(), Renderer::OpenGl);
    // Applied before the first frame.
    assert!(!theme.get_dark());
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let saved = || Appearance::load(dir.path()).dark;

    only(&app, "Toggle theme").invoke_accessible_default_action();
    assert!(theme.get_dark());
    assert_eq!(saved(), Some(true));

    // Space held on the focused toggle flips it once, as a browser's button activates once.
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Space.into(),
    });
    for _ in 0..3 {
        app.window().dispatch_event(WindowEvent::KeyPressRepeated {
            text: Key::Space.into(),
        });
    }
    app.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Space.into(),
    });
    assert!(!theme.get_dark(), "one flip for a held Space");
    key(&app, Key::Space);
    assert!(theme.get_dark());
    // A held Return flips it once too: the window would flip at the key's repeat rate.
    app.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Return.into(),
    });
    for _ in 0..3 {
        app.window().dispatch_event(WindowEvent::KeyPressRepeated {
            text: Key::Return.into(),
        });
    }
    app.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Return.into(),
    });
    assert!(!theme.get_dark(), "one flip for a held Return");
    key(&app, Key::Return);
    assert!(theme.get_dark());

    let ctrl_t = |app: &App| {
        let press = |text: slint::SharedString| {
            app.window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            app.window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        };
        app.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Control.into(),
        });
        press("t".into());
        app.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Control.into(),
        });
    };
    ctrl_t(&app);
    assert!(!theme.get_dark());
    assert_eq!(saved(), Some(false));
    // A plain t toggles nothing.
    key(&app, "t");
    assert!(!theme.get_dark());

    // From the input folder field of the open sheet: the field takes no "t".
    app.invoke_open_sheet(Mode::Remux, "input_dir".into());
    for _ in 0..2 {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    }
    assert_eq!(app.global::<Sheet>().get_focused(), "input_dir");
    ctrl_t(&app);
    assert!(theme.get_dark());
    assert_eq!(saved(), Some(true));
    assert_eq!(app.get_remux_form().input_dir, "");
    app.hide().unwrap();
}

/// The Appearance menu's two reduced effects apply at once and are saved with the theme: Reduce
/// transparency disables the real blur (`Theme.glass`) and solidifies the panes, Reduce motion
/// stops the spinners. OpenGL draws the real σ10 blur when transparency is not reduced; the
/// software renderer draws the faked glass (`Theme.glass` off).
#[test]
fn the_reduced_effects_apply_at_once_and_are_saved() {
    use crate::appearance::Appearance;
    use crate::renderer::Renderer;
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    wire_appearance(&app, dir.path(), Renderer::OpenGl);
    let theme = app.global::<Theme>();
    assert!(theme.get_glass(), "real blur on Skia OpenGL");
    assert_eq!(theme.get_glass_blur(), 10.0);
    assert_eq!(app.get_log_blur(), 10.0);
    apply(&app, &ViewState::new(None));
    app.show().unwrap();

    appearance_button(&app).invoke_accessible_default_action();
    assert!(app.get_appearance_open());
    only(&app, "Reduce transparency (solid panes)").invoke_accessible_default_action();
    assert!(theme.get_reduce_transparency());
    assert!(!theme.get_glass());
    assert_eq!(theme.get_float().alpha(), 255);
    assert_eq!(app.get_log_blur(), 0.0);
    // Clicking one checkbox saves only that effect; the other stays unset (`system`).
    assert_eq!(
        Appearance::load(dir.path()),
        Appearance {
            dark: None,
            reduce_transparency: Some(true),
            reduce_motion: None,
        }
    );
    only(&app, "Reduce motion (fewer animations)").invoke_accessible_default_action();
    assert!(theme.get_reduce_motion());
    assert_eq!(
        Appearance::load(dir.path()),
        Appearance {
            dark: None,
            reduce_transparency: Some(true),
            reduce_motion: Some(true),
        }
    );
    only(&app, "Reduce transparency (solid panes)").invoke_accessible_default_action();
    assert!(theme.get_glass(), "real blur restored on OpenGL");
    assert_eq!(app.get_log_blur(), 10.0);
    assert_eq!(
        Appearance::load(dir.path()),
        Appearance {
            dark: None,
            reduce_transparency: Some(false),
            reduce_motion: Some(true),
        }
    );
    app.hide().unwrap();

    // A restart on the software renderer keeps the saved effects and draws the faked glass.
    let app = new_app();
    wire_appearance(&app, dir.path(), Renderer::Software);
    let theme = app.global::<Theme>();
    assert!(theme.get_reduce_motion() && !theme.get_reduce_transparency());
    assert!(!theme.get_glass());
    assert!(theme.get_float().alpha() < 255, "the faked glass");
    assert_eq!(app.get_log_blur(), 0.0);
}

/// OS-seeded reduced effects apply before the first frame without being saved; changing the theme
/// keeps unset effects as `system`, clicking one checkbox saves only that effect, and a saved
/// `false` beats the OS on restart.
#[test]
fn os_seeded_effects_show_without_saving_and_a_theme_change_keeps_them_unset() {
    use crate::appearance::{self, Appearance, OsEffects};
    use crate::renderer::Renderer;
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    let os_on = OsEffects {
        reduce_transparency: true,
        reduce_motion: true,
    };
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    appearance::wire_with_os(&app, Some(dir.path().into()), Renderer::OpenGl, os_on);
    let theme = app.global::<Theme>();
    assert!(theme.get_reduce_transparency() && theme.get_reduce_motion());
    assert_eq!(theme.get_float().alpha(), 255, "solid panes from OS seed");
    assert!(
        !dir.path().join("appearance").exists(),
        "OS seed is shown, never written"
    );
    apply(&app, &ViewState::new(None));
    app.show().unwrap();

    // Theme changes (toggle and menu pick) write `system` for unset effects.
    only(&app, "Toggle theme").invoke_accessible_default_action();
    let text = std::fs::read_to_string(dir.path().join("appearance")).unwrap();
    assert!(text.contains("reduce-transparency=system\n"), "{text}");
    assert!(text.contains("reduce-motion=system\n"), "{text}");
    assert_eq!(
        Appearance::load(dir.path()),
        Appearance {
            dark: Some(theme.get_dark()),
            reduce_transparency: None,
            reduce_motion: None,
        }
    );

    appearance_button(&app).invoke_accessible_default_action();
    ElementHandle::find_by_accessible_label(&app, "System")
        .find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::RadioButton))
        .unwrap()
        .invoke_accessible_default_action();
    assert_eq!(Appearance::load(dir.path()), Appearance::default());

    // Unchecking Reduce transparency saves only that effect as `false`; motion stays unset.
    only(&app, "Reduce transparency (solid panes)").invoke_accessible_default_action();
    assert!(!theme.get_reduce_transparency());
    assert!(theme.get_reduce_motion());
    assert!(theme.get_float().alpha() < 255);
    assert_eq!(
        Appearance::load(dir.path()),
        Appearance {
            dark: None,
            reduce_transparency: Some(false),
            reduce_motion: None,
        }
    );
    app.hide().unwrap();

    // Restarting with the same OS preferences: saved `false` wins, unset motion still takes OS.
    let app = new_app();
    appearance::wire_with_os(&app, Some(dir.path().into()), Renderer::OpenGl, os_on);
    let theme = app.global::<Theme>();
    assert!(!theme.get_reduce_transparency());
    assert!(theme.get_reduce_motion());
}

/// A late Linux XDG portal motion seed applies while Reduce motion is unset (without saving it,
/// and without turning it into a saved choice when the other checkbox or theme changes), and is
/// ignored once the user has clicked Reduce motion.
#[test]
fn a_late_os_motion_seed_applies_while_unset_and_is_ignored_after_a_click() {
    use crate::appearance::{self, Appearance};
    use crate::renderer::Renderer;
    i_slint_backend_testing::init_no_event_loop();

    // Part 1: applied while unset, even after clicking the other checkbox.
    let dir = tempfile::tempdir().unwrap();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    let state = wire_appearance(&app, dir.path(), Renderer::OpenGl);
    let theme = app.global::<Theme>();
    apply(&app, &ViewState::new(None));
    app.show().unwrap();

    appearance_button(&app).invoke_accessible_default_action();
    only(&app, "Reduce transparency (solid panes)").invoke_accessible_default_action();
    assert!(!theme.get_reduce_motion());
    assert_eq!(Appearance::load(dir.path()).reduce_motion, None);
    // Close the menu so the late seed arrives while no checkbox is visible.
    appearance_button(&app).invoke_accessible_default_action();
    assert!(!app.get_appearance_open());

    appearance::seed_motion(&app, &state, true);
    assert!(theme.get_reduce_motion());
    assert_eq!(Appearance::load(dir.path()).reduce_motion, None);

    // Clicking Reduce transparency again keeps the late-seeded motion unset (`system`).
    appearance_button(&app).invoke_accessible_default_action();
    only(&app, "Reduce transparency (solid panes)").invoke_accessible_default_action();
    assert!(theme.get_reduce_motion());
    assert_eq!(
        Appearance::load(dir.path()),
        Appearance {
            dark: None,
            reduce_transparency: Some(false),
            reduce_motion: None,
        }
    );

    // Clicking Reduce motion turns the seeded `true` into a saved `false`.
    only(&app, "Reduce motion (fewer animations)").invoke_accessible_default_action();
    assert!(!theme.get_reduce_motion());
    assert_eq!(Appearance::load(dir.path()).reduce_motion, Some(false));
    app.hide().unwrap();

    // Part 2: ignored once the user already clicked Reduce motion before the seed arrives.
    let dir = tempfile::tempdir().unwrap();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    let state = wire_appearance(&app, dir.path(), Renderer::OpenGl);
    let theme = app.global::<Theme>();
    apply(&app, &ViewState::new(None));
    app.show().unwrap();

    appearance_button(&app).invoke_accessible_default_action();
    // Click twice: false -> true -> false (an explicit saved `false`).
    only(&app, "Reduce motion (fewer animations)").invoke_accessible_default_action();
    only(&app, "Reduce motion (fewer animations)").invoke_accessible_default_action();
    assert!(!theme.get_reduce_motion());
    assert_eq!(Appearance::load(dir.path()).reduce_motion, Some(false));
    appearance_button(&app).invoke_accessible_default_action();
    assert!(!app.get_appearance_open());

    appearance::seed_motion(&app, &state, true);
    assert!(
        !theme.get_reduce_motion(),
        "saved choice wins over late OS seed"
    );
    assert_eq!(Appearance::load(dir.path()).reduce_motion, Some(false));

    // And a saved `true` is not cleared by a late `false` seed.
    appearance_button(&app).invoke_accessible_default_action();
    only(&app, "Reduce motion (fewer animations)").invoke_accessible_default_action();
    assert!(theme.get_reduce_motion());
    appearance_button(&app).invoke_accessible_default_action();
    assert!(!app.get_appearance_open());
    appearance::seed_motion(&app, &state, false);
    assert!(theme.get_reduce_motion());
    assert_eq!(Appearance::load(dir.path()).reduce_motion, Some(true));
    app.hide().unwrap();
}

/// A late portal reply that arrives while the Appearance menu is open waits for it to close without
/// touching `Theme` or `state.os`, so it never flips a checkbox under the pointer or causes a click
/// on the other checkbox to save a stale value; then it applies only while the effect is unset.
#[test]
fn a_late_os_motion_seed_never_flips_a_checkbox_under_the_pointer() {
    use crate::appearance::{self, Appearance};
    use crate::renderer::Renderer;
    i_slint_backend_testing::init_no_event_loop();

    // Pressing Reduce motion while a late seed arrives still toggles it on and saves `Some(true)`.
    let dir = tempfile::tempdir().unwrap();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    let state = wire_appearance(&app, dir.path(), Renderer::OpenGl);
    let theme = app.global::<Theme>();
    apply(&app, &ViewState::new(None));
    app.show().unwrap();

    appearance_button(&app).invoke_accessible_default_action();
    frame(&app);
    assert!(app.get_appearance_open());

    let checkbox = only(&app, "Reduce motion (fewer animations)");
    let at = checkbox.absolute_position();
    let size = checkbox.size();
    let center = slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    press_left_at(&app, center);
    appearance::seed_motion(&app, &state, true);
    assert!(!theme.get_reduce_motion());
    release_left_at(&app, center);

    assert!(theme.get_reduce_motion());
    assert_eq!(Appearance::load(dir.path()).reduce_motion, Some(true));
    // A choice made while a reply waits beats it once the menu closes.
    only(&app, "Reduce motion (fewer animations)").invoke_accessible_default_action();
    assert_eq!(Appearance::load(dir.path()).reduce_motion, Some(false));
    appearance_button(&app).invoke_accessible_default_action();
    frame(&app);
    assert!(!app.get_appearance_open());
    assert!(!theme.get_reduce_motion());
    app.hide().unwrap();

    // Clicking the other checkbox while a reply waits keeps motion unset; the reply applies as the
    // menu closes, and stays unsaved.
    let dir = tempfile::tempdir().unwrap();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    let state = wire_appearance(&app, dir.path(), Renderer::OpenGl);
    let theme = app.global::<Theme>();
    apply(&app, &ViewState::new(None));
    app.show().unwrap();

    appearance_button(&app).invoke_accessible_default_action();
    frame(&app);
    appearance::seed_motion(&app, &state, true);
    only(&app, "Reduce transparency (solid panes)").invoke_accessible_default_action();
    assert!(!theme.get_reduce_motion());
    assert_eq!(Appearance::load(dir.path()).reduce_motion, None);
    appearance_button(&app).invoke_accessible_default_action();
    frame(&app);
    assert!(!app.get_appearance_open());
    assert!(theme.get_reduce_motion());
    assert_eq!(Appearance::load(dir.path()).reduce_motion, None);
    appearance_button(&app).invoke_accessible_default_action();
    only(&app, "Reduce transparency (solid panes)").invoke_accessible_default_action();
    assert!(theme.get_reduce_motion());
    assert_eq!(Appearance::load(dir.path()).reduce_motion, None);
    app.hide().unwrap();
}

/// Wires appearance against `dir` with no OS preferences, for deterministic UI tests.
fn wire_appearance(
    app: &App,
    dir: &std::path::Path,
    renderer: crate::renderer::Renderer,
) -> std::rc::Rc<std::cell::Cell<crate::appearance::State>> {
    crate::appearance::wire_with_os(
        app,
        Some(dir.into()),
        renderer,
        crate::appearance::OsEffects::default(),
    )
}

/// The title bar's Appearance button (its menu is labelled the same).
fn appearance_button(app: &App) -> ElementHandle {
    ElementHandle::find_by_accessible_label(app, "Appearance")
        .find(|element| {
            element.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button)
        })
        .expect("the Appearance button")
}

/// The Appearance menu, if open.
fn appearance_menu(app: &App) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, "Appearance").find(|element| {
        element.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Groupbox)
    })
}

/// A left click at `x`, `y` in the window.
fn click_at(app: &App, x: f32, y: f32) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let (position, button) = (slint::LogicalPosition::new(x, y), PointerEventButton::Left);
    app.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    app.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
}

/// The Appearance menu opens from its button, by a click or Enter, under it and right-aligned to
/// it in the narrowest window, with the focus on the current theme; Tab and Shift+Tab wrap
/// inside it. Esc, a click outside and the button close it and give the focus back to the
/// button, ringed after a key alone; a dialog opening closes it first; Esc closes it before the
/// Log drawer.
#[test]
fn the_appearance_menu_opens_from_its_button_and_closes_every_way() {
    use mkv_anime_batch_ui::DialogTexts;
    use slint::platform::Key;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let tick = || i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    let button = appearance_button(&app);
    assert_eq!(
        button.accessible_description().as_deref(),
        Some("Appearance")
    );
    assert!(appearance_menu(&app).is_none());

    // A click opens it, under the button and right-aligned to it, inside the window.
    pointer(&app, &button, true);
    pointer(&app, &button, false);
    tick();
    assert!(app.get_appearance_open());
    let menu = appearance_menu(&app).expect("the menu shows");
    let (at, size) = (menu.absolute_position(), menu.size());
    let (button_at, button_size) = (button.absolute_position(), button.size());
    assert_eq!(at.x + size.width, button_at.x + button_size.width);
    assert!(at.y >= button_at.y + button_size.height);
    assert!(
        at.x >= 0.0 && at.y + size.height <= 520.0,
        "inside the window"
    );
    assert!(
        focused(&app).starts_with("theme:"),
        "the theme choice has it"
    );
    assert!(rings(&app).is_empty(), "opened by the pointer: no ring");

    // Tab and Shift+Tab wrap inside it: the three choices, then the two checkboxes.
    let first = focused(&app);
    key(&app, Key::Backtab);
    key(&app, Key::Tab);
    assert_eq!(
        focused(&app),
        "theme:System",
        "Tab past the last wraps to the first"
    );
    for _ in 0..5 {
        key(&app, Key::Tab);
    }
    assert_eq!(focused(&app), "theme:System", "five stops, wrapping");
    assert!(app.get_appearance_open());

    // Esc closes it: the button has the focus back, ringed; Enter opens it again.
    key(&app, Key::Escape);
    tick();
    assert!(!app.get_appearance_open());
    assert!(appearance_menu(&app).is_none());
    assert_eq!(focused(&app), "Appearance");
    assert_eq!(rings(&app).len(), 1);
    key(&app, Key::Return);
    tick();
    assert!(app.get_appearance_open(), "Enter on the button opens it");
    assert_eq!(focused(&app), first);

    // A click outside closes it, the button focused without a ring.
    click_at(&app, 20.0, 505.0);
    tick();
    assert!(!app.get_appearance_open());
    assert_eq!(focused(&app), "Appearance");
    assert!(rings(&app).is_empty());

    // The button again closes it.
    for _ in 0..2 {
        pointer(&app, &button, true);
        pointer(&app, &button, false);
        tick();
    }
    assert!(!app.get_appearance_open(), "the second click closes it");
    assert_eq!(focused(&app), "Appearance");

    // A dialog opening closes it; the button has the focus back after the dialog.
    key(&app, Key::Return);
    tick();
    assert!(app.get_appearance_open());
    app.set_dialog(DialogTexts {
        title: "Notice".into(),
        text: "Something happened".into(),
        confirm: "OK".into(),
        notice: true,
    });
    app.invoke_show_dialog();
    tick();
    assert!(!app.get_appearance_open());
    assert_eq!(focused(&app), "OK");
    app.set_dialog_open(false);
    tick();
    tick();
    assert_eq!(focused(&app), "Appearance");

    // Over the open Log drawer, Esc closes the menu alone.
    app.set_log_open(true);
    key(&app, Key::Return);
    tick();
    key(&app, Key::Escape);
    tick();
    assert!(!app.get_appearance_open());
    assert!(app.get_log_open(), "the drawer stays open");
    app.hide().unwrap();
}

/// The menu's System, Light and Dark set the theme and save it: System saves no theme and
/// follows the system's scheme live again; the toggle and Ctrl+T still pin the other one, and the
/// menu's choice follows them while open. A saved System applies as the window starts.
#[test]
fn the_appearance_menu_picks_system_light_or_dark_and_saves_it() {
    use crate::appearance::Appearance;
    use crate::renderer::Renderer;
    use i_slint_core::items::ColorScheme;
    use i_slint_core::window::WindowInner;
    i_slint_backend_testing::init_no_event_loop();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("appearance"), "theme=dark\n").unwrap();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    wire_appearance(&app, dir.path(), Renderer::Software);
    let theme = app.global::<Theme>();
    assert!(theme.get_dark() && !theme.get_follows_system());
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let saved = || Appearance::load(dir.path()).dark;
    let system = |scheme| {
        WindowInner::from_pub(app.window())
            .context()
            .set_color_scheme(scheme)
    };
    let choice = |label: &str| {
        ElementHandle::find_by_accessible_label(&app, label)
            .find(|element| {
                element.accessible_role()
                    == Some(i_slint_backend_testing::AccessibleRole::RadioButton)
            })
            .unwrap_or_else(|| panic!("the {label:?} choice"))
    };
    // As AccessKit reads it: a checked state reaches a screen reader only from a checkable element.
    let checked = || {
        ["System", "Light", "Dark"]
            .into_iter()
            .filter(|label| {
                let element = choice(label);
                element.accessible_checkable() == Some(true)
                    && element.accessible_checked() == Some(true)
            })
            .collect::<Vec<_>>()
    };

    appearance_button(&app).invoke_accessible_default_action();
    assert_eq!(checked(), ["Dark"]);
    choice("Light").invoke_accessible_default_action();
    assert!(!theme.get_dark());
    assert_eq!(saved(), Some(false));
    assert_eq!(checked(), ["Light"]);

    // System: the system's scheme, live, saved as no theme.
    system(ColorScheme::Dark);
    assert!(!theme.get_dark(), "Light stays pinned");
    choice("System").invoke_accessible_default_action();
    assert!(theme.get_follows_system());
    assert!(theme.get_dark(), "the system's dark");
    assert_eq!(saved(), None);
    assert_eq!(checked(), ["System"]);
    system(ColorScheme::Light);
    assert!(!theme.get_dark(), "followed live");
    system(ColorScheme::Dark);
    assert!(theme.get_dark());

    // The toggle still pins the other theme in one click; the open menu follows it.
    only(&app, "Toggle theme").invoke_accessible_default_action();
    assert!(!theme.get_dark() && !theme.get_follows_system());
    assert_eq!(saved(), Some(false));
    assert_eq!(checked(), ["Light"]);
    choice("Dark").invoke_accessible_default_action();
    assert!(theme.get_dark());
    assert_eq!(saved(), Some(true));
    choice("System").invoke_accessible_default_action();
    app.hide().unwrap();

    // A restart with System saved follows the system's from the start, the menu saying so.
    let app = new_app();
    wire_appearance(&app, dir.path(), Renderer::Software);
    let theme = app.global::<Theme>();
    assert!(theme.get_follows_system());
    WindowInner::from_pub(app.window())
        .context()
        .set_color_scheme(ColorScheme::Dark);
    assert!(theme.get_dark());
}

/// A checked, selected or expanded state, true or false, reaches a screen reader only from an
/// element that declares it checkable, selectable or expandable (Slint's AccessKit adapter drops
/// it otherwise, and Orca then reads every theme choice as not selected), and the episode list
/// has a name, as do the subtitle ladder and an open Select's list. The sweep covers the window
/// with rows, the Episode Inspector and the Appearance menu open; the sheet stays closed.
#[test]
fn checked_and_selected_states_reach_screen_readers() {
    use i_slint_backend_testing::{AccessibleRole, ElementQuery};
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Frieren - 01.mkv")]);
    state.remux.manifest_rev = 1;
    state.remux.empty = None;
    state.remux.inspector = Some(sample_view());
    SlintPublisher::new(&app).show(&state);
    app.show().unwrap();
    appearance_button(&app).invoke_accessible_default_action();

    let all = ElementQuery::from_root(&app).match_descendants().find_all();
    let unexposed: std::collections::BTreeSet<String> = all
        .iter()
        .filter(|element| {
            (element.accessible_checked().is_some() && element.accessible_checkable() != Some(true))
                || (element.accessible_item_selected().is_some()
                    && element.accessible_item_selectable() != Some(true))
                || (element.accessible_expanded().is_some()
                    && element.accessible_expandable() != Some(true))
        })
        .map(|element| {
            format!(
                "{:?} {:?}",
                element.accessible_role(),
                element.accessible_label().unwrap_or_default()
            )
        })
        .collect();
    assert!(
        unexposed.is_empty(),
        "states AccessKit drops: {unexposed:?}"
    );
    assert!(
        all.iter().any(
            |element| element.accessible_role() == Some(AccessibleRole::RadioButton)
                && element.accessible_checked() == Some(true)
        ),
        "the sweep reached the open Appearance menu"
    );
    assert!(
        all.iter().any(
            |element| element.accessible_role() == Some(AccessibleRole::Tab)
                && element.accessible_item_selected() == Some(true)
        ),
        "the sweep reached the selected mode tab"
    );
    assert!(
        all.iter().any(
            |element| element.accessible_role() == Some(AccessibleRole::Combobox)
                && element.accessible_expanded() == Some(false)
        ),
        "the sweep reached a closed Select"
    );
    let named_list = |label: &str| {
        ElementHandle::find_by_accessible_label(&app, label)
            .any(|element| element.accessible_role() == Some(AccessibleRole::List))
    };
    assert!(named_list("Episodes"), "the episode list is named");
    assert!(
        named_list("Why this subtitle"),
        "the subtitle ladder is named"
    );
    ElementHandle::find_by_accessible_label(&app, "Assign subtitle")
        .find(|element| element.accessible_role() == Some(AccessibleRole::Combobox))
        .expect("the Inspector's subtitle Select")
        .invoke_accessible_expand_action();
    assert!(
        named_list("Assign subtitle"),
        "an open Select's list is named after it"
    );
    app.hide().unwrap();
}

/// The `Focus` key of the custom control with the focus; empty for none of them.
pub(crate) fn focused(app: &App) -> String {
    app.global::<Focus>().get_current().into()
}

/// A screen reader's Focus action on the control labelled `label`: Slint's winit backend runs
/// AccessKit's `Action::Focus` as a focus by the pointer on the control's node, which moves on, in
/// the window's order, to the first item from it that takes the focus.
fn screen_reader_focus(app: &App, label: &str) {
    use i_slint_core::accessibility::AccessibleStringProperty;
    use i_slint_core::input::FocusReason;
    use i_slint_core::item_tree::ItemRc;
    use i_slint_core::window::WindowInner;
    let window = WindowInner::from_pub(app.window());
    let root = ItemRc::new_root(window.component());
    let mut item = root.clone();
    loop {
        if item.is_visible()
            && item
                .accessible_string_property(AccessibleStringProperty::Label)
                .as_deref()
                == Some(label)
        {
            window.set_focus_item(&item, true, FocusReason::PointerClick);
            return;
        }
        item = item.next_focus_item();
        assert!(item != root, "no control labelled {label:?}");
    }
}

/// Presses Tab until the custom control of `key` has the focus.
pub(crate) fn tab_to(app: &App, key: &str) {
    for _ in 0..400 {
        self::key(app, slint::platform::Key::Tab);
        if focused(app) == key {
            return;
        }
    }
    panic!("Tab never reached {key:?}");
}

/// The focus rings drawn, each as its top left corner and size.
fn rings(app: &App) -> Vec<(f32, f32, f32, f32)> {
    ElementHandle::find_by_element_type_name(app, "FocusRing")
        .map(|ring| {
            let (at, size) = (ring.absolute_position(), ring.size());
            (at.x, at.y, size.width, size.height)
        })
        .collect()
}

/// Tab walks the custom controls in their visual order: the title bar, the sidebar, the list's
/// filters and rows, then the bottom bar; a row control's focus shows its Move up / Move down.
/// Enter and Space activate each kind of control.
#[test]
fn tab_walks_the_custom_controls_in_order_and_enter_or_space_activates_them() {
    use slint::platform::Key;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    SlintPublisher::new(&app).show(&three_releases());
    app.show().unwrap();
    frame(&app);

    let visible_chevrons = || {
        ElementHandle::find_by_accessible_label(&app, "Move up")
            .filter_map(|up| up.query_descendants().match_type_name("Path").find_first())
            .collect::<Vec<_>>()
    };
    assert!(visible_chevrons().is_empty(), "idle rows skip the chevron");

    let mut walked = Vec::new();
    while walked.last().is_none_or(|last: &String| last != "Log") {
        // Settled: the focused row's Move up fades in over 150 ms before its opacity is read.
        key_and_settle(&app, Key::Tab);
        walked.push(focused(&app));
        assert!(walked.len() < 400, "Tab reaches the Log toggle: {walked:?}");
        if focused(&app) == "check:remux:a00" {
            let shown = visible_chevrons();
            assert_eq!(shown.len(), 1, "the focused row's Move up shows");
            assert!(shown[0].computed_opacity() > 0.99);
        }
    }
    let order = [
        "Close window",
        "Minimize window",
        "Maximize window",
        "Toggle theme",
        "Appearance",
        "Remux",
        "Remux settings",
        "Extract",
        "Extract settings",
        "library:/",
        "library:S2",
        "library:S3",
        "nav:open-folder",
        "remux:All",
        "remux:To do",
        "remux:Done",
        "remux:Failed",
        "remux:Select all",
        "remux:None",
        "check:remux:a00",
        "pick:remux:a00",
        "up:remux:a00",
        "down:remux:a00",
        "check:remux:a01",
        "run",
        "Log",
    ];
    let at: Vec<usize> = order
        .iter()
        .map(|key| {
            walked
                .iter()
                .position(|walked| walked == key)
                .unwrap_or_else(|| panic!("{key:?} takes the focus: {walked:?}"))
        })
        .collect();
    assert!(at.is_sorted(), "in visual order: {walked:?}");
    assert!(
        !walked.iter().any(|key| key.contains("extract:")),
        "the hidden pane takes no focus"
    );

    let calls = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = Rc::clone(&calls);
    app.on_close_window(move || log.borrow_mut().push("close".into()));
    let log = Rc::clone(&calls);
    app.on_set_filter(move |filter| log.borrow_mut().push(format!("filter {filter:?}")));
    let log = Rc::clone(&calls);
    app.on_set_selected(move |id, on| log.borrow_mut().push(format!("select {id} {on}")));
    let log = Rc::clone(&calls);
    app.on_inspect(move |id| log.borrow_mut().push(format!("inspect {id}")));
    let log = Rc::clone(&calls);
    app.on_reveal_release(move |release, _| log.borrow_mut().push(format!("reveal {release}")));
    let log = Rc::clone(&calls);
    app.on_open_folder(move || log.borrow_mut().push("open".into()));
    for (to, press) in [
        ("Close window", Key::Return),
        ("library:S2", Key::Space),
        ("nav:open-folder", Key::Return),
        ("remux:Done", Key::Space),
        ("check:remux:a00", Key::Space),
        ("pick:remux:a00", Key::Return),
    ] {
        tab_to(&app, to);
        key(&app, press);
    }
    assert_eq!(
        *calls.borrow(),
        [
            "close",
            "reveal S2",
            "open",
            "filter Done",
            "select a00 false",
            "inspect a00"
        ]
    );
    tab_to(&app, "Extract");
    key(&app, Key::Return);
    assert_eq!(app.get_mode(), Mode::Extract);
    app.hide().unwrap();
}

/// The change handlers a key set off, then the time for the smooth scroll Slint starts as a
/// control out of view takes the focus: advancing the clock runs the handlers again and lays the
/// lists out (which makes a row a Tab scrolls in, and focuses it), and the handlers that layout
/// set off run last. Unlike `frame`, it searches no tree, so a long walk stays fast.
fn settle() {
    slint::platform::update_timers_and_animations();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(300));
    slint::platform::update_timers_and_animations();
}

/// A key pressed, then `settle`.
fn key_and_settle(app: &App, step: slint::platform::Key) {
    key(app, step);
    settle();
}

/// Checks the pick of row `id` whole inside the list and below the release header pinned at its
/// top, when one shows: a focused row scrolls fully into view.
fn assert_row_in_view(app: &App, id: &str) {
    let list = ElementHandle::find_by_element_id(app, "QueuePane::list")
        .next()
        .expect("the queue's list");
    let (top, bottom) = (
        list.absolute_position().y,
        list.absolute_position().y + list.size().height,
    );
    // The pinned header is a GroupHead, 34px tall.
    let clear = if app.get_remux_pinned().is_empty() {
        top
    } else {
        top + 34.0
    };
    let pick = only(app, id);
    let (y, height) = (pick.absolute_position().y, pick.size().height);
    assert!(
        y >= clear && y + height <= bottom,
        "{id} in the list ({top}..{bottom}), below the pinned header ({clear}), at {y}..{}",
        y + height
    );
}

/// Presses `step` until the custom control of `to` has the focus, and returns the row picks it
/// passed, each checked to be in view, below the pinned header. A focus leaves no row armed to
/// take it again.
fn row_picks_on_the_way(app: &App, step: slint::platform::Key, to: &str) -> Vec<String> {
    let mut picks = Vec::new();
    for _ in 0..400 {
        key_and_settle(app, step);
        let now = focused(app);
        assert_eq!(
            app.global::<Focus>().get_follow_key(),
            "",
            "{now} took the focus: no row waits for it"
        );
        if now == to {
            return picks;
        }
        if let Some(id) = now.strip_prefix("pick:remux:") {
            assert_row_in_view(app, id);
            picks.push(id.to_string());
        }
    }
    panic!("{step:?} never reached {to:?}");
}

/// Tab walks every row of a long queue in order, the ones a ListView has not made yet (out of
/// view) too, each scrolled into view, then on to the bottom bar; Shift+Tab from Run walks them
/// back, as the webview's DOM order does, each below the release header pinned at the list's
/// top. A filter's hidden rows are passed, a scrolled list is entered at its first shown row (from
/// below at its last control), and a locked selection walks the picks alone.
#[test]
fn tab_and_shift_tab_reach_every_row_of_a_long_queue() {
    use slint::platform::Key;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let publisher = SlintPublisher::new(&app);
    let mut state = three_releases();
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);
    let ids: Vec<String> = app
        .get_remux_rows()
        .iter()
        .map(|row| row.id.to_string())
        .collect();
    assert_eq!((ids.len(), ids[43].as_str()), (44, "c03"));

    tab_to(&app, "remux:None");
    assert_eq!(row_picks_on_the_way(&app, Key::Tab, "run"), ids);
    // Entered from below with the list scrolled to its top: the last row, at its last control.
    app.invoke_reveal(Mode::Remux, 0);
    frame(&app);
    key_and_settle(&app, Key::Backtab);
    assert_eq!(focused(&app), "down:remux:c03");
    let mut back = row_picks_on_the_way(&app, Key::Backtab, "remux:None");
    back.reverse();
    assert_eq!(back, ids);

    // Entered from above with the list scrolled to its end: the first row.
    app.invoke_reveal(Mode::Remux, 43);
    frame(&app);
    assert!(app.get_remux_scroll() < 0.0);
    key(&app, Key::Tab);
    frame(&app);
    assert_eq!(focused(&app), "check:remux:a00");

    // A row under the pinned header that takes the focus from the keyboard (a closing dialog
    // gives it back) scrolls clear of the header too.
    app.invoke_reveal(Mode::Remux, 25);
    frame(&app);
    assert_eq!(app.get_remux_pinned(), "S2");
    app.global::<Focus>().set_keyboard(true);
    app.global::<Focus>()
        .invoke_restore("check:remux:b05".into());
    settle();
    assert_eq!(focused(&app), "check:remux:b05");
    assert_row_in_view(&app, "b05");

    // Every third row done, under To do: the rest, both ways.
    state.seq = 1;
    let mut rows = state.remux.rows.to_vec();
    for row in rows.iter_mut().step_by(3) {
        row.bucket = Some(Bucket::Done);
    }
    state.remux.rows = Arc::new(rows);
    publisher.show(&state);
    publisher.show_filter(Mode::Remux, QueueFilter::Todo);
    frame(&app);
    let todo: Vec<String> = ids
        .iter()
        .enumerate()
        .filter(|(i, _)| i % 3 != 0)
        .map(|(_, id)| id.clone())
        .collect();
    tab_to(&app, "remux:None");
    assert_eq!(row_picks_on_the_way(&app, Key::Tab, "run"), todo);
    let mut back = row_picks_on_the_way(&app, Key::Backtab, "remux:None");
    back.reverse();
    assert_eq!(back, todo);

    // A batch locks the selection: each row's checkbox is disabled, so its pick is its first
    // control and, with Move up / Move down disabled too, its last.
    state.seq = 2;
    state.remux.controls.selection_locked = true;
    publisher.show(&state);
    publisher.show_filter(Mode::Remux, QueueFilter::All);
    frame(&app);
    tab_to(&app, "remux:Failed");
    assert_eq!(row_picks_on_the_way(&app, Key::Tab, "run"), ids);
    let mut back = row_picks_on_the_way(&app, Key::Backtab, "remux:Failed");
    back.reverse();
    assert_eq!(back, ids);
    app.hide().unwrap();
}

/// Shift+Tab from Run into a list scrolled far from its end jumps to the last row, which makes
/// every row anew; with the last release's first row then whole at the top, its own header
/// shows, and the header pinned before the jump goes.
#[test]
fn a_far_tab_into_the_list_leaves_no_stale_pinned_header() {
    use slint::platform::Key;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    // 20 rows, 20 more, then 8 in a third release: 86px for its first row (with its header),
    // 52px for each other.
    let mut state = three_releases();
    let rows: Vec<Row> = (0..48)
        .map(|i| Row {
            release: [".", "S2", "S3"][(i / 20).min(2)].into(),
            ..row(&format!(
                "{}{:02}",
                ["a", "b", "c"][(i / 20).min(2)],
                i % 20
            ))
        })
        .collect();
    state.remux.library = presentation::library(Some("/media/Show"), &rows);
    state.remux.rows = Arc::new(rows);
    SlintPublisher::new(&app).show(&state);
    app.show().unwrap();
    frame(&app);
    // The list as tall as the third release, with the 16px under its last row.
    let list = || {
        ElementHandle::find_by_element_id(&app, "QueuePane::list")
            .next()
            .unwrap()
            .size()
            .height
    };
    // 86: a release head (queue.slint's `ListMetrics.head-height`, 34px) over a 52px row.
    let height = 640.0 + 86.0 + 7.0 * 52.0 + 16.0 - list();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, height));
    frame(&app);
    assert_eq!(list(), 86.0 + 7.0 * 52.0 + 16.0);

    app.set_remux_scroll(-500.0);
    frame(&app);
    assert_eq!(app.get_remux_pinned(), "MEDIA \u{203a} SHOW");
    app.global::<Focus>().invoke_restore("run".into());
    frame(&app);
    assert_eq!(focused(&app), "run");
    key_and_settle(&app, Key::Backtab);
    assert_eq!(focused(&app), "down:remux:c07");
    assert_eq!(
        app.get_remux_pinned(),
        "",
        "S3's own header shows at the top"
    );
    app.hide().unwrap();
}

/// A queue of one release pins no header: a row focused from the keyboard at the list's top edge
/// stays there, and Shift+Tab lands the row above at that edge, as a browser's focus scrolls it in.
#[test]
fn shift_tab_in_a_one_release_queue_lands_each_row_at_the_lists_top() {
    use slint::platform::Key;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut state = three_releases();
    let rows: Vec<Row> = (0..20).map(|i| row(&format!("a{i:02}"))).collect();
    state.remux.library = presentation::library(Some("/media/Show"), &rows);
    state.remux.rows = Arc::new(rows);
    SlintPublisher::new(&app).show(&state);
    app.show().unwrap();
    frame(&app);
    let y = |id: &str| {
        only(&app, &format!("Include {id} in the batch"))
            .absolute_position()
            .y
    };
    let top = y("a00");

    app.invoke_reveal(Mode::Remux, 10);
    frame(&app);
    app.global::<Focus>().set_keyboard(true);
    app.global::<Focus>()
        .invoke_restore("check:remux:a10".into());
    settle();
    assert_eq!(focused(&app), "check:remux:a10");
    assert_eq!(y("a10"), top, "a10 stays at the top");
    key_and_settle(&app, Key::Backtab);
    assert_eq!(focused(&app), "down:remux:a09");
    assert_eq!(y("a09"), top, "a09 lands at the top");
    app.hide().unwrap();
}

/// The settings sheet and the confirm dialog make the window behind them inert, as the webview's
/// `showModal()` does: a screen reader's action on a control behind one (the mode tab, the title
/// bar's) does nothing and reads as disabled, a dialog over the sheet makes the sheet inert too
/// (a custom control, a stepper, a select, a fluent checkbox, a text field), and the topmost one's
/// controls still act. A screen reader's Focus action on a control behind gives it no focus: the
/// focus moves on into the topmost layer, so Esc still reaches it and typing reaches no field. A
/// field's menu and the Appearance menu close as a layer opens over them.
#[test]
fn a_sheet_or_a_dialog_makes_the_window_behind_it_inert() {
    use mkv_anime_batch_ui::DialogTexts;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    // Tall enough for the sheet's Run options to show unscrolled.
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    // An Inspector with an error, whose selectable text is a Tab stop behind the sheet.
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Show - 01.mkv")]);
    state.remux.empty = None;
    let mut view = sample_view();
    view.error = Some("Inspection failed".into());
    state.remux.inspector = Some(view);
    apply(&app, &state);
    app.show().unwrap();
    frame(&app);
    let answers = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&answers);
    app.on_dialog_answered(move |confirmed| log.borrow_mut().push(confirmed));
    let closes = Rc::new(Cell::new(0));
    let counter = Rc::clone(&closes);
    app.on_close_window(move || counter.set(counter.get() + 1));
    let show_dialog = || {
        app.set_dialog(DialogTexts {
            title: "Clear the inspection cache?".into(),
            text: "Every folder is inspected again.".into(),
            confirm: "Clear cache".into(),
            notice: false,
        });
        app.invoke_show_dialog();
        frame(&app);
    };
    let close_dialog = || {
        app.set_dialog_open(false);
        frame(&app);
    };
    let window_is_inert = || {
        let extract = only(&app, "Extract");
        assert_eq!(extract.accessible_enabled(), Some(false));
        extract.invoke_accessible_default_action();
        assert_eq!(app.get_mode(), Mode::Remux, "Extract is inert");
        only(&app, "Close window").invoke_accessible_default_action();
        assert_eq!(closes.get(), 0, "the title bar is inert");
    };
    let dry_run = || only(&app, "Dry run (plan only, write nothing)");
    let sheet_calls = Rc::new(Cell::new(0));
    let count = Rc::clone(&sheet_calls);
    app.global::<Sheet>()
        .on_step_key(move |_, _| count.set(count.get() + 1));
    let count = Rc::clone(&sheet_calls);
    app.global::<Sheet>()
        .on_clear_cache(move || count.set(count.get() + 1));
    let count = Rc::clone(&sheet_calls);
    app.global::<Sheet>()
        .on_browse(move |_| count.set(count.get() + 1));
    let bitrate = || select_of(&app, "Opus bitrate");

    // The sheet: the window behind it is inert, and takes no focus: Esc still closes the sheet.
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);
    window_is_inert();
    screen_reader_focus(&app, "Extract");
    // Shift+Tab from there stays in the sheet: the queue's entry stop behind it takes no focus.
    key(&app, slint::platform::Key::Backtab);
    key(&app, slint::platform::Key::Escape);
    assert!(!app.get_sheet_open(), "Extract took no focus");
    // Its own checkbox acts.
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);
    dry_run().invoke_accessible_default_action();
    assert!(app.get_remux_form().dry_run);

    // A dialog over the sheet: the sheet is inert too, its select's open list closes; Cancel
    // answers.
    bitrate().invoke_accessible_expand_action();
    frame(&app);
    assert_eq!(bitrate().accessible_expanded(), Some(true));
    show_dialog();
    assert_eq!(
        bitrate().accessible_expanded(),
        Some(false),
        "the list closes"
    );
    assert_eq!(focused(&app), "Cancel", "the list closed under Cancel");
    bitrate().invoke_accessible_expand_action();
    frame(&app);
    assert_eq!(
        bitrate().accessible_expanded(),
        Some(false),
        "the select is inert"
    );
    only(&app, "Increase workers").invoke_accessible_default_action();
    only(&app, "Clear inspection cache…").invoke_accessible_default_action();
    only(&app, "Browse for the Input folder").invoke_accessible_default_action();
    assert_eq!(
        sheet_calls.get(),
        0,
        "the stepper, Clear inspection cache and Browse… are inert"
    );
    let complexity = app.get_remux_form().complexity;
    only(&app, "Encoder complexity").invoke_accessible_increment_action();
    assert_eq!(
        app.get_remux_form().complexity,
        complexity,
        "the slider is inert"
    );
    window_is_inert();
    only(&app, "Done").invoke_accessible_default_action();
    assert!(app.get_sheet_open(), "Done is inert");
    dry_run().invoke_accessible_default_action();
    assert!(app.get_remux_form().dry_run, "the checkbox is inert");
    only(&app, "Input folder").set_accessible_value("/elsewhere");
    assert_eq!(app.get_remux_form().input_dir, "", "the field is inert");
    screen_reader_focus(&app, "Input folder");
    key(&app, "x");
    assert_eq!(
        app.get_remux_form().input_dir,
        "",
        "the field took no focus"
    );
    // The sheet asked to put the cursor in a field under the dialog: the dialog keeps the focus.
    assert_eq!(focused(&app), "Cancel");
    app.invoke_open_sheet(Mode::Remux, "input_dir".into());
    frame(&app);
    assert_eq!(focused(&app), "Cancel", "the inert field takes no focus");
    only(&app, "Cancel").invoke_accessible_default_action();
    assert_eq!(*answers.borrow(), [false]);
    close_dialog();
    // It takes it as the dialog closes.
    assert_eq!(
        app.global::<Sheet>().get_focused(),
        "input_dir",
        "the field asked for under the dialog takes the focus"
    );

    // A field's menu open as a dialog shows closes: its entries would edit the inert field.
    let popups = || {
        i_slint_core::window::WindowInner::from_pub(app.window())
            .active_popups()
            .len()
    };
    let field = only(&app, "Input folder");
    let (at, size) = (field.absolute_position(), field.size());
    let position = slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    let button = slint::platform::PointerEventButton::Right;
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button });
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button });
    assert_eq!(popups(), 1, "the field's menu opens");

    // Again: a Focus action on the window behind both lands on the dialog, not on the sheet
    // under it, so Esc answers the dialog.
    show_dialog();
    assert_eq!(popups(), 0, "the field's menu closes");
    assert_eq!(focused(&app), "Cancel", "the menu closed under Cancel");
    screen_reader_focus(&app, "Extract");
    key(&app, slint::platform::Key::Escape);
    assert_eq!(*answers.borrow(), [false, false], "Esc answers the dialog");
    assert!(app.get_sheet_open());
    close_dialog();

    // The sheet alone again: Done closes it.
    only(&app, "Done").invoke_accessible_default_action();
    assert!(!app.get_sheet_open());

    // A dialog over the window: the window is inert; Clear cache answers.
    show_dialog();
    window_is_inert();
    only(&app, "Clear cache").invoke_accessible_default_action();
    assert_eq!(*answers.borrow(), [false, false, true]);
    close_dialog();

    // The Appearance menu closes as a dialog or the sheet opens, set open directly too.
    for open in [App::set_dialog_open, App::set_sheet_open] {
        app.set_appearance_open(true);
        open(&app, true);
        frame(&app);
        assert!(!app.get_appearance_open(), "the Appearance menu closes");
        open(&app, false);
        frame(&app);
    }

    // Nothing open: Extract acts.
    let extract = only(&app, "Extract");
    assert_eq!(extract.accessible_enabled(), Some(true));
    extract.invoke_accessible_default_action();
    assert_eq!(app.get_mode(), Mode::Extract);
    app.hide().unwrap();
}

/// Shift+Tab as a desktop keyboard sends it, Tab with Shift held (winit has no Backtab), enters
/// the list from below at its last row and hands the focus back row by row, past the rows not made
/// yet; with Shift released Tab goes forward again. Ctrl+Tab on a row's last control moves no
/// focus, as Slint moves none on Tab with Ctrl.
#[test]
fn shift_held_tab_walks_the_queue_back_and_ctrl_tab_stays_in_the_row() {
    use slint::platform::{Key, WindowEvent};
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    SlintPublisher::new(&app).show(&three_releases());
    app.show().unwrap();
    frame(&app);
    let ids: Vec<String> = app
        .get_remux_rows()
        .iter()
        .map(|row| row.id.to_string())
        .collect();
    let modifier = |key: Key, pressed: bool| {
        let text = key.into();
        app.window().dispatch_event(if pressed {
            WindowEvent::KeyPressed { text }
        } else {
            WindowEvent::KeyReleased { text }
        });
    };

    tab_to(&app, "run");
    // The list at its top: its last row is not made.
    app.invoke_reveal(Mode::Remux, 0);
    frame(&app);
    modifier(Key::Shift, true);
    key_and_settle(&app, Key::Tab);
    assert_eq!(focused(&app), "down:remux:c03", "entered from below");
    let mut back = row_picks_on_the_way(&app, Key::Tab, "check:remux:b10");
    back.reverse();
    assert_eq!(back, ids[30..]);
    modifier(Key::Shift, false);
    key_and_settle(&app, Key::Tab);
    assert_eq!(focused(&app), "pick:remux:b10", "Tab goes forward again");

    tab_to(&app, "down:remux:b10");
    modifier(Key::Control, true);
    key_and_settle(&app, Key::Tab);
    modifier(Key::Control, false);
    assert_eq!(focused(&app), "down:remux:b10", "Ctrl+Tab moves no focus");
    app.hide().unwrap();
}

/// The controls whose enabled state is wrong for the topmost open layer (`layer`, its own
/// element): a control outside it that does not read as disabled, or one inside it that does. A
/// control is an element a screen reader can act on, by its role: a list item only when it is
/// selectable (the subtitle ladder's rungs are not). Each is named by its role, label and place,
/// which tell the layer's from the ones behind. Every label in `behind` must name a control found
/// outside the layer, so a sweep that narrows to the layer or misses a part of the window fails
/// instead of passing on what it never checked.
fn modal_offenders(app: &App, layer: &ElementHandle, behind: &[&str]) -> Vec<String> {
    use i_slint_backend_testing::{AccessibleRole as R, ElementQuery};
    let is_control = |element: &ElementHandle| match element.accessible_role() {
        Some(
            R::Button
            | R::Checkbox
            | R::Combobox
            | R::Slider
            | R::Spinbox
            | R::Tab
            | R::TextInput
            | R::Switch
            | R::RadioButton,
        ) => true,
        Some(R::ListItem) => element.accessible_item_selectable() == Some(true),
        _ => false,
    };
    let name = |element: &ElementHandle| {
        let (at, size) = (element.absolute_position(), element.size());
        format!(
            "{:?} {:?} at {},{} {}x{}",
            element.accessible_role().unwrap(),
            element.accessible_label().unwrap_or_default(),
            at.x,
            at.y,
            size.width,
            size.height
        )
    };
    let top: std::collections::HashSet<String> = layer
        .query_descendants()
        .match_predicate(is_control)
        .find_all()
        .iter()
        .map(name)
        .collect();
    assert!(!top.is_empty(), "the layer has controls");
    let all = ElementQuery::from_root(app)
        .match_descendants()
        .match_predicate(is_control)
        .find_all();
    let checked: std::collections::HashSet<String> = all
        .iter()
        .filter(|element| !top.contains(&name(element)))
        .filter_map(|element| element.accessible_label().map(String::from))
        .collect();
    let missed: Vec<&str> = behind
        .iter()
        .copied()
        .filter(|label| !checked.contains(*label))
        .collect();
    assert_eq!(
        missed,
        Vec::<&str>::new(),
        "controls the sweep did not find behind the layer"
    );
    let offenders: std::collections::BTreeSet<String> = all
        .iter()
        .filter_map(|element| {
            let inside = top.contains(&name(element));
            let disabled = element.accessible_enabled() == Some(false);
            (inside == disabled).then(|| {
                let side = if inside { "in the layer" } else { "behind it" };
                format!("{} ({side})", name(element))
            })
        })
        .collect();
    offenders.into_iter().collect()
}

/// Controls every sweep finds behind the topmost layer: the title bar, the side bar, a row, the
/// Inspector and the Log drawer.
const WINDOW_CONTROLS: [&str; 6] = [
    "Close window",
    "Extract",
    "Run remux",
    "Include a00 in the batch",
    "Track title",
    "Copy",
];

/// Every control behind the topmost open layer reads as disabled in the accessibility tree, and
/// every control of that layer as enabled: behind the sheet, behind a dialog over the sheet (the
/// sheet's own controls too) and behind a dialog over the window. A control left unguarded fails
/// here by name.
#[test]
fn the_accessibility_tree_reads_every_control_behind_the_top_layer_as_disabled() {
    use mkv_anime_batch_ui::DialogTexts;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    // Rows, an Inspector with its fields and a selectable error, the Log drawer open.
    let mut state = three_releases();
    let mut view = sample_view();
    view.error = Some("Inspection failed".into());
    view.assignment = Some(mkv_core::request::TrackAssignment {
        target_video: "Season 1/ep1.mkv".into(),
        asset_path: "Season 1/ep1.ass".into(),
        track_type: Default::default(),
        language: Some("eng".into()),
        title: None,
        offset_ms: None,
    });
    state.remux.inspector = Some(view);
    apply(&app, &state);
    app.set_log_open(true);
    app.show().unwrap();
    frame(&app);
    let dialog = || {
        ElementHandle::find_by_accessible_label(&app, "Clear the inspection cache?")
            .find(|element| {
                element.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Groupbox)
            })
            .expect("the dialog")
    };
    let show_dialog = || {
        app.set_dialog(DialogTexts {
            title: "Clear the inspection cache?".into(),
            text: "Every folder is inspected again.".into(),
            confirm: "Clear cache".into(),
            notice: false,
        });
        app.invoke_show_dialog();
        frame(&app);
    };

    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);
    let sheet = sheet_panel(&app, "Remux settings").expect("the sheet");
    assert_eq!(
        modal_offenders(&app, &sheet, &WINDOW_CONTROLS),
        Vec::<String>::new(),
        "the sheet"
    );
    show_dialog();
    assert_eq!(
        modal_offenders(
            &app,
            &dialog(),
            &[
                &WINDOW_CONTROLS[..],
                &[
                    "Done",
                    "Dry run (plan only, write nothing)",
                    "Browse for the Input folder",
                    "Encoder complexity",
                    "Opus bitrate",
                    "Increase workers",
                    "Input folder",
                ]
            ]
            .concat()
        ),
        Vec::<String>::new(),
        "a dialog over the sheet"
    );
    app.set_dialog_open(false);
    app.set_sheet_open(false);
    frame(&app);
    show_dialog();
    assert_eq!(
        modal_offenders(&app, &dialog(), &WINDOW_CONTROLS),
        Vec::<String>::new(),
        "a dialog over the window"
    );
    app.hide().unwrap();
}

/// A dialog that shows over an open popup (the bitrate select's list, a field's menu, over the
/// sheet or over the window) keeps the focus on its first button as the popup closes under it,
/// so Enter or Space answers it; the sheet that opens over a field's menu keeps it on Done.
/// Slint gives a closed popup's focus back to the control that opened it, which is inert by then.
#[test]
fn a_layer_keeps_its_focus_when_a_popup_under_it_closes() {
    use mkv_anime_batch_ui::DialogTexts;
    use slint::platform::Key;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    // An Inspector with an assigned subtitle, whose fields show.
    let mut assigned = sample_view();
    assigned.assignment = Some(mkv_core::request::TrackAssignment {
        target_video: "Season 1/ep1.mkv".into(),
        asset_path: "Season 1/ep1.ass".into(),
        track_type: Default::default(),
        language: Some("eng".into()),
        title: None,
        offset_ms: None,
    });
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Season 1/ep1.mkv")]);
    state.remux.empty = None;
    state.remux.inspector = Some(assigned);
    apply(&app, &state);
    app.show().unwrap();
    frame(&app);
    let answers = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&answers);
    app.on_dialog_answered(move |confirmed| log.borrow_mut().push(confirmed));
    let show_dialog = |notice: bool| {
        app.set_dialog(DialogTexts {
            title: "Clear the inspection cache?".into(),
            text: "Every folder is inspected again.".into(),
            confirm: if notice { "OK" } else { "Clear cache" }.into(),
            notice,
        });
        app.invoke_show_dialog();
        frame(&app);
    };
    let close_dialog = || {
        app.set_dialog_open(false);
        frame(&app);
    };
    let popups = || {
        i_slint_core::window::WindowInner::from_pub(app.window())
            .active_popups()
            .len()
    };
    let open_menu = |label: &str| {
        use slint::platform::{PointerEventButton, WindowEvent};
        let field = only(&app, label);
        let (at, size) = (field.absolute_position(), field.size());
        let position =
            slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
        let button = PointerEventButton::Right;
        app.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        app.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        assert_eq!(popups(), 1, "{label}'s menu opens");
    };

    // Over the sheet, its bitrate list open: Cancel has the focus, Enter answers.
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);
    select_of(&app, "Opus bitrate").invoke_accessible_expand_action();
    frame(&app);
    assert_eq!(popups(), 1, "the list opens");
    show_dialog(false);
    assert_eq!(popups(), 0, "the list closes");
    assert_eq!(focused(&app), "Cancel", "over the bitrate list");
    key(&app, Key::Return);
    assert_eq!(*answers.borrow(), [false]);
    close_dialog();

    // Over the sheet, a field's menu open: Space answers.
    open_menu("Input folder");
    show_dialog(false);
    assert_eq!(popups(), 0, "the menu closes");
    assert_eq!(focused(&app), "Cancel", "over the sheet field's menu");
    key(&app, Key::Space);
    assert_eq!(*answers.borrow(), [false, false]);
    close_dialog();
    only(&app, "Done").invoke_accessible_default_action();
    assert!(!app.get_sheet_open());

    // Over the window, an Inspector field's menu open: a notice's OK has it.
    open_menu("Track title");
    show_dialog(true);
    assert_eq!(popups(), 0, "the menu closes");
    assert_eq!(focused(&app), "OK", "over the Inspector field's menu");
    key(&app, Key::Return);
    assert_eq!(*answers.borrow(), [false, false, true]);
    close_dialog();

    // The sheet over an Inspector field's menu: Done has it, and Enter closes the sheet.
    open_menu("Track title");
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);
    assert_eq!(popups(), 0, "the menu closes");
    assert_eq!(focused(&app), "Done", "the sheet over the field's menu");
    key(&app, Key::Return);
    assert!(!app.get_sheet_open(), "Enter on Done closes the sheet");
    app.hide().unwrap();
}

/// A control focused from the keyboard draws its ring; one pressed with the pointer does not,
/// until a key is typed (a modifier alone does not count), as `:focus-visible` does.
#[test]
fn the_ring_shows_for_keyboard_focus_not_after_a_pointer_press() {
    use slint::platform::Key;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    SlintPublisher::new(&app).show(&three_releases());
    app.show().unwrap();
    assert!(rings(&app).is_empty(), "no ring at start");

    tab_to(&app, "Toggle theme");
    let theme = only(&app, "Toggle theme");
    let (at, size) = (theme.absolute_position(), theme.size());
    assert_eq!(
        rings(&app),
        [(at.x - 4.0, at.y - 4.0, size.width + 8.0, size.height + 8.0)],
        "2px out from the button, 2px wide"
    );

    // Both panes' chips are found, the extract one hidden in the same place.
    let chip = ElementHandle::find_by_accessible_label(&app, "All 0")
        .next()
        .unwrap();
    pointer(&app, &chip, true);
    pointer(&app, &chip, false);
    assert_eq!(focused(&app), "remux:All", "a press takes the focus");
    assert!(rings(&app).is_empty(), "with no ring");
    key(&app, Key::Shift);
    assert!(rings(&app).is_empty(), "a modifier alone shows none");
    key(&app, "x");
    assert_eq!(rings(&app).len(), 1, "a typed key shows it");
    app.hide().unwrap();
}

/// A dialog and the sheet give the focus back to the exact control that had it, the ring only
/// after a key closed them; the sheet's field takes it back after a dialog over the sheet. A
/// control locked meanwhile leaves it with the window, where Esc still closes the Log drawer.
#[test]
fn a_closing_dialog_or_sheet_gives_the_focus_back_to_the_control_that_had_it() {
    use mkv_anime_batch_ui::DialogTexts;
    use slint::platform::Key;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    SlintPublisher::new(&app).show(&three_releases());
    app.show().unwrap();
    let tick = || i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    let notice = DialogTexts {
        title: "Notice".into(),
        text: "Something happened".into(),
        confirm: "OK".into(),
        notice: true,
    };
    let show_notice = || {
        app.set_dialog(notice.clone());
        app.invoke_show_dialog();
        tick();
    };
    let close_dialog = || {
        app.set_dialog_open(false);
        tick();
        tick();
    };

    // A dialog over the window: the Close button has it back.
    tab_to(&app, "Close window");
    show_notice();
    assert_eq!(focused(&app), "OK", "OK takes it as the dialog shows");
    close_dialog();
    assert_eq!(focused(&app), "Close window");
    assert_eq!(rings(&app).len(), 1);

    // The sheet from a gear, closed by Esc: the gear, ringed.
    tab_to(&app, "Remux settings");
    key(&app, Key::Return);
    tick();
    assert!(app.get_sheet_open());
    assert_eq!(focused(&app), "Done");
    key(&app, Key::Escape);
    tick();
    assert!(!app.get_sheet_open());
    assert_eq!(focused(&app), "Remux settings");
    assert_eq!(rings(&app).len(), 1);
    // Closed by a click on the backdrop: the gear, without a ring.
    key(&app, Key::Return);
    tick();
    assert!(app.get_sheet_open());
    for pressed in [true, false] {
        use slint::platform::{PointerEventButton, WindowEvent};
        let (position, button) = (
            slint::LogicalPosition::new(20.0, 625.0),
            PointerEventButton::Left,
        );
        app.window().dispatch_event(if pressed {
            WindowEvent::PointerPressed { position, button }
        } else {
            WindowEvent::PointerReleased { position, button }
        });
    }
    tick();
    assert!(!app.get_sheet_open());
    assert_eq!(focused(&app), "Remux settings");
    assert!(rings(&app).is_empty(), "a pointer closed it");

    // The sheet the host opens: the control that had the focus.
    tab_to(&app, "remux:None");
    app.invoke_open_sheet(Mode::Remux, "".into());
    tick();
    key(&app, Key::Escape);
    tick();
    assert_eq!(focused(&app), "remux:None");

    // A dialog over the sheet's field: the field has the cursor back.
    app.invoke_open_sheet(Mode::Remux, "input_dir".into());
    tick();
    tick();
    let sheet = app.global::<Sheet>();
    assert_eq!(sheet.get_focused(), "input_dir");
    show_notice();
    assert_eq!(sheet.get_focused(), "", "the dialog took the focus");
    close_dialog();
    assert_eq!(sheet.get_focused(), "input_dir");
    key(&app, Key::Escape);
    tick();
    assert!(!app.get_sheet_open());

    // Select all, locked while the dialog shows: the window keeps the focus, Esc still works.
    tab_to(&app, "remux:Select all");
    show_notice();
    app.set_remux_head(mkv_anime_batch_ui::QueueHead {
        selection_locked: true,
        ..app.get_remux_head()
    });
    app.set_log_open(true);
    close_dialog();
    assert_eq!(focused(&app), "", "no control took it");
    key(&app, Key::Escape);
    assert!(!app.get_log_open(), "Esc closed the drawer");
    app.hide().unwrap();
}

/// A notice's hidden Cancel takes no focus: neither a restore nor Tab reaches it.
#[test]
fn a_notices_hidden_cancel_takes_no_focus() {
    use mkv_anime_batch_ui::DialogTexts;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    SlintPublisher::new(&app).show(&three_releases());
    app.show().unwrap();
    let tick = || i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    app.set_dialog(DialogTexts {
        title: "Notice".into(),
        text: "Something happened".into(),
        confirm: "OK".into(),
        notice: true,
    });
    app.invoke_show_dialog();
    tick();
    assert_eq!(focused(&app), "OK");
    app.global::<Focus>().invoke_restore("Cancel".into());
    tick();
    assert_eq!(focused(&app), "OK", "a restore passes it over");
    for _ in 0..4 {
        key(&app, slint::platform::Key::Tab);
        assert_ne!(focused(&app), "Cancel", "Tab passes it over");
    }
    app.hide().unwrap();
}

/// The pinned release header: none at the top of the list, the folder's once its rows scroll
/// under it, none while a release's first row shows its own header whole at the top, that
/// release's once it scrolls on, and still that release's at the end of the list.
#[test]
fn the_current_release_header_stays_pinned_at_the_top_of_the_list() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let publisher = SlintPublisher::new(&app);
    publisher.show(&three_releases());
    app.show().unwrap();
    frame(&app);
    let pinned = |app: &App| {
        let text = app.get_remux_pinned();
        (!text.is_empty()).then(|| format!("{text} {}", app.get_remux_pinned_count()))
    };
    // The checkbox sits 18px into its row, under a 34px head (`ListMetrics.head-height`).
    let top = only(&app, "Include a00 in the batch").absolute_position().y - 34.0 - 18.0;

    assert_eq!(pinned(&app), None, "the first header shows in place");
    app.set_remux_scroll(-500.0);
    frame(&app);
    assert_eq!(pinned(&app).as_deref(), Some("MEDIA › SHOW 20"));
    // The copy over the rows, which no screen reader reads (the row's own header is read).
    let head = ElementHandle::find_by_element_type_name(&app, "GroupHead")
        .find(|head| head.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::None))
        .unwrap();
    assert_eq!(head.absolute_position().y, top, "at the list's top");
    // .ep-group-head: 34px (queue.slint's `ListMetrics.head-height`), its texts on the last 16px
    // line, 6px above the bottom.
    assert_eq!(head.size().height, 34.0, "the header's height");
    // The name and the count: a missing one fails, not a loop with nothing to check.
    let texts = head.query_descendants().match_type_name("Text").find_all();
    assert_eq!(texts.len(), 2, "the header's name and count");
    for text in texts {
        let bottom = text.absolute_position().y + text.size().height;
        assert_eq!(bottom, top + 28.0, "the header's text at its bottom");
    }

    // A filter that hides the pinned release's rows unpins its header, and the count with it.
    publisher.show_filter(Mode::Remux, QueueFilter::Done);
    frame(&app);
    assert_eq!(pinned(&app), None, "no row shows: no header pinned");
    assert_eq!(app.get_remux_pinned_count(), 0);
    publisher.show_filter(Mode::Remux, QueueFilter::All);
    app.set_remux_scroll(-500.0);
    frame(&app);
    assert_eq!(pinned(&app).as_deref(), Some("MEDIA › SHOW 20"));

    // Another folder with the same row ids: the new release header pins when scrolled.
    let mut renamed = three_releases();
    renamed.remux.library = presentation::library(Some("/media/Other"), &renamed.remux.rows);
    renamed.remux.manifest_rev = 2;
    renamed.remux.directory = Some(DirectoryIdentity::from_display_canonical("/media/Other"));
    // A later state: the publisher drops one no newer than the last.
    renamed.seq = 1;
    publisher.show(&renamed);
    frame(&app);
    app.set_remux_scroll(-500.0);
    frame(&app);
    assert_eq!(pinned(&app).as_deref(), Some("MEDIA › OTHER 20"));
    publisher.show(&ViewState {
        seq: 2,
        ..three_releases()
    });
    frame(&app);

    // A rescan of the same folder with the same ids that moves the first release's rows into
    // another release (a Run's new manifest): the rows are patched, and the header follows.
    app.set_remux_scroll(0.0);
    frame(&app);
    let kept = only(&app, "Include a01 in the batch");
    let mut moved = three_releases();
    for row in Arc::make_mut(&mut moved.remux.rows).iter_mut().take(20) {
        row.release = "S1".into();
    }
    moved.remux.library = presentation::library(Some("/media/Show"), &moved.remux.rows);
    moved.remux.manifest_rev = 3;
    moved.seq = 3;
    publisher.show(&moved);
    frame(&app);
    assert!(kept.is_valid(), "patched in place, not reset");
    app.set_remux_scroll(-500.0);
    frame(&app);
    assert_eq!(pinned(&app).as_deref(), Some("S1 20"));
    publisher.show(&ViewState {
        seq: 4,
        ..three_releases()
    });
    frame(&app);

    app.invoke_reveal(Mode::Remux, 20);
    frame(&app);
    assert_eq!(pinned(&app), None, "S2's own header shows whole at the top");
    app.set_remux_scroll(app.get_remux_scroll() - 40.0);
    frame(&app);
    assert_eq!(pinned(&app).as_deref(), Some("S2 20"));

    app.set_remux_scroll(-100_000.0);
    frame(&app);
    assert_eq!(
        pinned(&app).as_deref(),
        Some("S2 20"),
        "S3's four rows fit below S2's last"
    );
    // S3 revealed again from there: the list stays at its end, and so does the header.
    for _ in 0..2 {
        app.invoke_reveal(Mode::Remux, 40);
        frame(&app);
        assert_eq!(pinned(&app).as_deref(), Some("S2 20"), "a repeat reveal");
    }

    // Another folder, of one release (no headers), replaces every row instance: the old
    // folder's header must not stay pinned over its rows.
    let mut one = three_releases();
    let rows: Vec<Row> = (0..44).map(|i| row(&format!("d{i:02}"))).collect();
    one.remux.library = presentation::library(Some("/media/Other"), &rows);
    one.remux.rows = Arc::new(rows);
    one.remux.manifest_rev = 2;
    one.remux.directory = Some(DirectoryIdentity::from_display_canonical("/media/Other"));
    SlintPublisher::new(&app).show(&one);
    frame(&app);
    app.set_remux_scroll(-500.0);
    frame(&app);
    assert_eq!(pinned(&app), None, "no header pinned from the old folder");
    app.hide().unwrap();
}

/// The subtitle ladder is a list of list items, each numbered, as index.html's `ol`.
#[test]
fn the_subtitle_ladder_is_a_list_of_its_rungs() {
    use i_slint_backend_testing::AccessibleRole;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 900.0));
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Show - 01.mkv")]);
    state.remux.empty = None;
    state.remux.inspector = Some(sample_view());
    apply(&app, &state);
    app.show().unwrap();
    let rungs: Vec<_> = app.get_sub_ladder().iter().collect();
    assert!(rungs.len() > 1, "the sample has a ladder");
    // An element is found once per component it is the root of: one of each place.
    let query = |role| {
        let mut found: Vec<ElementHandle> = Vec::new();
        for element in i_slint_backend_testing::ElementQuery::from_root(&app)
            .match_descendants()
            .match_accessible_role(role)
            .find_all()
        {
            let place = |element: &ElementHandle| (element.absolute_position(), element.size());
            if !found.iter().any(|seen| place(seen) == place(&element)) {
                found.push(element);
            }
        }
        found
    };
    let ladder: Vec<_> = query(AccessibleRole::List)
        .into_iter()
        .filter(|list| list.accessible_item_count() == Some(rungs.len()))
        .collect();
    assert_eq!(ladder.len(), 1, "one list of the rungs");
    let items: Vec<_> = query(AccessibleRole::ListItem)
        .iter()
        .map(|item| {
            (
                item.accessible_item_index(),
                item.accessible_label().unwrap().to_string(),
            )
        })
        .collect();
    let expected: Vec<_> = rungs
        .iter()
        .enumerate()
        .map(|(index, rung)| (Some(index), rung.a11y.to_string()))
        .collect();
    assert_eq!(items, expected);
    app.hide().unwrap();
}

/// Move down from the keyboard: the reorder resets the rows, and the moved episode's Move down
/// takes the focus back as its new row is made, step after step. A row a rescan's reset drops
/// still hands the focus to the window's keys.
#[test]
fn a_reorder_keeps_the_focus_on_the_moved_episodes_button() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut state = ViewState::new(None);
    let rows = vec![row("a"), row("b"), row("c")];
    state.remux.rows = Arc::new(rows.clone());
    state.remux.empty = None;
    let publisher = SlintPublisher::new(&app);
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);
    app.global::<Focus>().invoke_restore("down:remux:a".into());
    frame(&app);
    assert_eq!(focused(&app), "down:remux:a");

    for (seq, order) in [(1, [1, 0, 2]), (2, [1, 2, 0])] {
        let mut moved = state.clone();
        moved.seq = seq;
        moved.remux.rows = Arc::new(order.map(|i| rows[i].clone()).into());
        publisher.show(&moved);
        frame(&app);
        assert_eq!(focused(&app), "down:remux:a", "after step {seq}");
    }

    // A rescan without the episode: the window's keys have the focus.
    let mut rescan = state.clone();
    rescan.seq = 3;
    rescan.remux.rows = Arc::new(vec![row("b"), row("c")]);
    publisher.show(&rescan);
    frame(&app);
    assert_eq!(focused(&app), "");
    assert_window_keys(&app);
    app.hide().unwrap();
}

/// A reorder that moves the episode out of view leaves the focus on the window's keys, and a
/// later scroll that makes its row gives its Move down no focus.
#[test]
fn a_reorder_out_of_view_gives_a_row_made_later_no_focus() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut state = ViewState::new(None);
    let rows: Vec<Row> = (0..30).map(|i| row(&format!("r{i:02}"))).collect();
    state.remux.rows = Arc::new(rows.clone());
    state.remux.empty = None;
    let publisher = SlintPublisher::new(&app);
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);
    app.global::<Focus>()
        .invoke_restore("down:remux:r00".into());
    frame(&app);
    assert_eq!(focused(&app), "down:remux:r00");

    let mut moved = state.clone();
    moved.seq = 1;
    let mut order = rows[1..].to_vec();
    order.push(rows[0].clone());
    moved.remux.rows = Arc::new(order);
    publisher.show(&moved);
    frame(&app);
    assert_eq!(focused(&app), "", "the moved row is out of view");

    app.invoke_reveal(Mode::Remux, 29);
    frame(&app);
    assert_eq!(
        focused(&app),
        "",
        "the row made by the scroll takes no focus"
    );
    assert_window_keys(&app);
    app.hide().unwrap();
}

/// Reduce motion stops the spinning rings: a processing row's ring and the scanning card's
/// spinner, drawn, turn with the animation tick, and stand still under Reduce motion, the window
/// drawing no frame for them.
#[test]
fn reduce_motion_stops_the_spinning_rings() {
    use std::time::Duration;
    init_software_renderer();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![Row {
        status: ItemStatus::Processing,
        label: "Processing".into(),
        tone: Tone::Info,
        ..row("Show - 01.mkv")
    }]);
    state.remux.empty = None;
    apply(&app, &state);
    app.show().unwrap();
    // A frame drawn once the effects settled: does it read the animation tick? The software
    // renderer does not rotate, so the turn itself cannot be seen in the pixels.
    let animated = || {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1000));
        app.window().take_snapshot().unwrap();
        app.window().has_active_animations()
    };
    assert!(animated(), "the ring spins");
    app.global::<Theme>().set_reduce_motion(true);
    assert!(!animated(), "the ring stands still");

    // The scanning card's spinner, with no row left to spin.
    app.global::<Theme>().set_reduce_motion(false);
    let mut scanning = ViewState::new(None);
    scanning.remux.empty = None;
    scanning.remux.scan = ScanView::Scanning {
        directory: "/media/Show".into(),
    };
    apply(&app, &scanning);
    assert!(animated(), "the spinner spins");
    app.global::<Theme>().set_reduce_motion(true);
    assert!(!animated(), "the spinner stands still");
    app.hide().unwrap();
}

/// Ctrl+T held flips the theme once, and Ctrl+Shift+T (an upper-case "T") flips it too.
#[test]
fn ctrl_t_ignores_its_repeats_and_takes_an_upper_case_t() {
    use slint::platform::{Key, WindowEvent};
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let flips = Rc::new(Cell::new(0));
    let count = Rc::clone(&flips);
    app.global::<Theme>()
        .on_toggle(move || count.set(count.get() + 1));
    let send = |event| app.window().dispatch_event(event);
    send(WindowEvent::KeyPressed {
        text: Key::Control.into(),
    });
    send(WindowEvent::KeyPressed { text: "t".into() });
    for _ in 0..3 {
        send(WindowEvent::KeyPressRepeated { text: "t".into() });
    }
    send(WindowEvent::KeyReleased { text: "t".into() });
    assert_eq!(flips.get(), 1, "one flip for a held Ctrl+T");
    key(&app, "T");
    assert_eq!(flips.get(), 2, "an upper-case T flips it");
    send(WindowEvent::KeyReleased {
        text: Key::Control.into(),
    });
    app.hide().unwrap();
}

/// The Appearance button reports its menu open or closed, and a screen reader's expand opens
/// it, as the Log toggle's does.
#[test]
fn the_appearance_button_reports_its_menu_expanded() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let button = appearance_button(&app);
    assert_eq!(button.accessible_expandable(), Some(true));
    assert_eq!(button.accessible_expanded(), Some(false));
    button.invoke_accessible_expand_action();
    assert!(app.get_appearance_open());
    assert_eq!(button.accessible_expanded(), Some(true));
    assert_eq!(focused(&app), "Appearance");
    app.hide().unwrap();
}

/// Text takes style.css's line heights (body 1.45, .nav-text 1.2, .log-body 1.6, .brand-name
/// 1.15, .crumbs 1.5, .insp-num 1), each rounded up to a whole pixel, and the chips their box
/// around it: the list header's title, chips and hint, a mode tab with a wrapped subtitle, a log
/// line that wraps, the brand's subtitle, a crumb, and the Inspector's number and error.
#[test]
fn text_takes_the_webviews_line_heights() {
    use mkv_anime_batch_ui::{LogRow, LogTone};
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    apply(&app, &ViewState::new(None));
    let line = "[12:00:00] a log line long enough to wrap onto a second line in the drawer";
    app.set_remux_log(
        Rc::new(slint::VecModel::from(vec![LogRow {
            text: line.into(),
            tone: LogTone::Plain,
        }]))
        .into(),
    );
    app.set_log_open(true);
    app.show().unwrap();
    frame(&app);
    let height = |label: &str| only(&app, label).size().height;
    // 18px × 1.45 = 26.1, 12px × 1.45 = 17.4.
    assert_eq!(height("No folder open"), 27.0, "the title");
    assert_eq!(
        height("Tick episodes to include them. Click a row to inspect it."),
        18.0,
        "the hint"
    );
    // .chip: the 17.4px line in 4px of padding and a 1px border.
    assert!((height("All 0") - 27.4).abs() < 0.01, "a chip");
    // .nav-text: 13px and two 11px lines × 1.2 (16 + 27), in 7px of padding: .nav's 56px.
    assert_eq!(height("Remux"), 56.0, "a mode tab");
    // Two lines of 12px × 1.6 = 38.4.
    assert_eq!(height(line), 39.0, "a log line on two lines");
    // .brand-name's 1.15: the 11px subtitle 12.65.
    // Unlabelled (`accessible-role: none`): found by its id.
    let subtitle = ElementHandle::find_by_element_id(&app, "TitleBar::subtitle")
        .next()
        .unwrap();
    assert_eq!(subtitle.size().height, 13.0, "the brand's subtitle");

    // A path in the list header and an Inspector with an error.
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Show - 01.mkv")]);
    state.remux.empty = None;
    state.remux.crumbs = vec!["Anime".into(), "Show".into()];
    let mut view = sample_view();
    view.error = Some("Inspection failed".into());
    // No crumbs, so the number sets the header's height, not the column beside it.
    view.crumbs = Vec::new();
    state.remux.inspector = Some(view);
    apply(&app, &state);
    frame(&app);
    // .crumbs's 1.5: 12px × 1.5 = 18.
    assert_eq!(height("Show"), 18.0, "a crumb");
    // .insp-num's 1: 30px.
    assert_eq!(height("03"), 30.0, "the Inspector's number");
    // body's 1.45 in mono: 12px × 1.45 = 17.4.
    let error: Vec<_> = ElementHandle::find_by_element_type_name(&app, "TextInput")
        .filter(|element| element.accessible_value().as_deref() == Some("Inspection failed"))
        .collect();
    assert_eq!(error.len(), 1, "one error field");
    assert_eq!(
        error[0].size().height,
        18.0,
        "the Inspector's error on one line"
    );
    app.hide().unwrap();
}

/// The list ends 16px under its last shown row (.list's bottom padding), under a filter that
/// hides the last row too.
#[test]
fn the_list_ends_16px_under_its_last_row() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let publisher = SlintPublisher::new(&app);
    let mut state = three_releases();
    publisher.show(&state);
    app.show().unwrap();
    let under = |id: &str| {
        // Scrolled to the end as the wheel does, a step at a time: a scroll set far past the end
        // of a list whose last row is hidden (0px) leaves the testing backend's ListView with no
        // row made.
        frame(&app);
        for _ in 0..100 {
            let scroll = app.get_remux_scroll();
            app.set_remux_scroll(scroll - 200.0);
            frame(&app);
            if app.get_remux_scroll() == scroll {
                break;
            }
        }
        let list = ElementHandle::find_by_element_id(&app, "QueuePane::list")
            .next()
            .unwrap();
        // A row's checkbox is 18px under its top, in its 52px.
        let check = only(&app, &format!("Include {id} in the batch"));
        let row_bottom = check.absolute_position().y + check.size().height + 18.0;
        list.absolute_position().y + list.size().height - row_bottom
    };
    assert_eq!(under("c03"), 16.0, "the last row");

    // The last row done, under To do: the one before it is the last shown.
    state.seq = 1;
    let mut rows = state.remux.rows.to_vec();
    rows.last_mut().unwrap().bucket = Some(Bucket::Done);
    state.remux.rows = Arc::new(rows);
    publisher.show(&state);
    publisher.show_filter(Mode::Remux, QueueFilter::Todo);
    assert_eq!(under("c02"), 16.0, "the last row To do shows");
    app.hide().unwrap();
}

/// Theme's `lh-*` factors divide each CSS line height by its font's natural one, (ascent -
/// descent + line gap) / em, which Slint (skrifa) takes from OS/2's typo metrics when the font sets
/// USE_TYPO_METRICS, else from hhea. The compiled factors are checked against the CSS heights
/// and the embedded fonts, so a replaced font or a changed factor fails here, before it shifts
/// every line height.
#[test]
fn the_line_height_factors_divide_by_the_embedded_fonts_natural_heights() {
    /// The natural line height in ems of `font`, which `token` uses.
    fn natural(font: &[u8], token: &str) -> f32 {
        let pair = |at: usize| -> [u8; 2] {
            font.get(at..at + 2)
                .and_then(|bytes| bytes.try_into().ok())
                .unwrap_or_else(|| panic!("{token}'s font ends before byte {at}"))
        };
        let u16_at = |at: usize| u16::from_be_bytes(pair(at));
        let i16_at = |at: usize| f32::from(i16::from_be_bytes(pair(at)));
        // The table directory: 16-byte records from byte 12, each a tag, a checksum, an offset.
        let table = |tag: &[u8; 4]| {
            let record = (0..usize::from(u16_at(4)))
                .map(|i| 12 + 16 * i)
                .find(|&record| font.get(record..record + 4) == Some(&tag[..]))
                .unwrap_or_else(|| {
                    panic!("{token}'s font has no {}", String::from_utf8_lossy(tag))
                });
            (usize::from(u16_at(record + 8)) << 16) | usize::from(u16_at(record + 10))
        };
        let em = f32::from(u16_at(table(b"head") + 18));
        let os2 = table(b"OS/2");
        // fsSelection bit 7; sTypoAscender, sTypoDescender, sTypoLineGap; else hhea's three.
        let metrics = if u16_at(os2 + 62) & 0x80 != 0 {
            os2 + 68
        } else {
            table(b"hhea") + 4
        };
        (i16_at(metrics) - i16_at(metrics + 2) + i16_at(metrics + 4)) / em
    }
    const ONEST: &[u8] = include_bytes!("../ui/fonts/Onest-wght.ttf");
    const UNBOUNDED: &[u8] = include_bytes!("../ui/fonts/Unbounded-wght.ttf");
    const MONO: &[u8] = include_bytes!("../ui/fonts/JetBrainsMono-wght.ttf");
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    let theme = app.global::<Theme>();
    // Each token, its CSS line height, its font and its compiled factor; every wrong one is named.
    let mut wrong = Vec::new();
    for (token, css, font, factor) in [
        ("lh-body", 1.45, ONEST, theme.get_lh_body()),
        ("lh-nav", 1.2, ONEST, theme.get_lh_nav()),
        ("lh-brand", 1.15, ONEST, theme.get_lh_brand()),
        ("lh-crumbs", 1.5, ONEST, theme.get_lh_crumbs()),
        ("lh-num", 1.0, UNBOUNDED, theme.get_lh_num()),
        ("lh-log", 1.6, MONO, theme.get_lh_log()),
        ("lh-body-mono", 1.45, MONO, theme.get_lh_body_mono()),
    ] {
        let natural = natural(font, token);
        // A NaN (a NaN factor, or a font whose em and metrics are all 0) fails too.
        let off = (factor - css / natural).abs();
        if off.is_nan() || off >= 1e-4 {
            wrong.push(format!(
                "{token} is {factor}, not {css} / the font's {natural:.4}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The scanning card's spinner is .scan-spinner's 26px ring, not a row's 20px one.
#[test]
fn the_scanning_card_spins_a_26px_ring() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut state = ViewState::new(None);
    state.remux.empty = None;
    state.remux.scan = ScanView::Scanning {
        directory: "/media/Show".into(),
    };
    apply(&app, &state);
    app.show().unwrap();
    frame(&app);
    let spinners: Vec<_> = ElementHandle::find_by_element_type_name(&app, "ScanSpinner").collect();
    assert_eq!(spinners.len(), 1, "one spinner");
    assert_eq!(spinners[0].size(), slint::LogicalSize::new(26.0, 26.0));
    app.hide().unwrap();
}

/// The traffic lights and the steppers show the pointer: the webview draws both as `<button>`s,
/// which style.css's `button { cursor: pointer }` covers.
#[test]
fn the_traffic_lights_and_the_steppers_show_the_pointer() {
    use i_slint_core::cursor::MouseCursorInner;
    use i_slint_core::items::BuiltInMouseCursor;
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let pointer_over = |label: &str| {
        hover_at(&app, slint::LogicalPosition::new(1.0, 1.0));
        let element = only(&app, label);
        let (at, size) = (element.absolute_position(), element.size());
        hover_at(
            &app,
            slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0),
        );
        matches!(
            mouse_cursor(&app),
            MouseCursorInner::BuiltIn(BuiltInMouseCursor::Pointer)
        )
    };
    assert!(pointer_over("Close window"), "a traffic light");
    app.invoke_open_sheet(Mode::Remux, "".into());
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    assert!(pointer_over("Increase workers"), "a stepper");
    app.hide().unwrap();
}

/// While a batch runs, "Locked" sits at the PRESET heading's right edge (.side-group h2's
/// space-between), 8px in from the preset rows' edge, as the heading's padding.
#[test]
fn the_locked_label_sits_at_the_preset_headings_right_edge() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut state = ViewState::new(None);
    state.busy = true;
    apply(&app, &state);
    app.show().unwrap();
    frame(&app);
    let preset = app.get_presets().row_data(0).unwrap();
    let row = only(&app, &preset.a11y);
    let locked = only(&app, "Locked");
    assert_eq!(
        locked.absolute_position().x + locked.size().width,
        row.absolute_position().x + row.size().width - 8.0,
        "the label's right edge"
    );
    app.hide().unwrap();
}

/// Disabled controls render at style.css's 0.75 opacity through `Theme.disabled-opacity`.
#[test]
fn disabled_controls_render_at_disabled_opacity() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Show - 01.mkv")]);
    state.remux.empty = None;
    apply(&app, &state);
    app.show().unwrap();
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);

    let opacity_of = |label: &str| {
        only(&app, label)
            .query_descendants()
            .match_type_name("Text")
            .find_first()
            .expect("control text")
            .computed_opacity()
    };
    assert_eq!(opacity_of("Select all"), 1.0);
    assert_eq!(opacity_of("Increase workers"), 1.0);

    state.busy = true;
    state.remux.controls.selection_locked = true;
    apply(&app, &state);
    frame(&app);
    assert_eq!(opacity_of("Select all"), 0.75);
    assert_eq!(opacity_of("Increase workers"), 0.75);
    app.hide().unwrap();
}
/// Scaled SVG Path icons grow their Path by `stroke-width` so Slint's default fit maps the
/// 24-unit viewbox into the full icon box rather than insetting it by `stroke-width`.
#[test]
fn scaled_icons_span_their_full_svg_box_without_stroke_inset() {
    init_software_renderer();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![Row {
        status: ItemStatus::Completed,
        label: "Done".into(),
        tone: Tone::Ok,
        ..row("Show - 01.mkv")
    }]);
    state.remux.empty = None;
    apply(&app, &state);
    app.show().unwrap();
    frame(&app);
    let shot = app.window().take_snapshot().unwrap();

    // Row status Glyph tick: 14x14 visual box, viewbox 24x24, path x=5..19 (8.17px centerline)
    // + 1.75px stroke = 9.92px analytic ink width; default-fit inset shrinks it to 8.90px.
    let glyph = ElementHandle::find_by_element_type_name(&app, "Glyph")
        .next()
        .expect("status Glyph");
    assert_eq!(glyph.size(), slint::LogicalSize::new(14.0, 14.0));
    let at = glyph.absolute_position();
    let (x0, y0) = (at.x.round() as u32, at.y.round() as u32);
    let (mut min_x, mut max_x) = (u32::MAX, 0u32);
    for dy in 0..14 {
        for dx in 0..14 {
            let px = shot.as_slice()[((y0 + dy) * shot.width() + (x0 + dx)) as usize];
            if px.g > px.r.saturating_add(50) {
                min_x = min_x.min(dx);
                max_x = max_x.max(dx);
            }
        }
    }
    assert!(min_x <= max_x, "no ok-tone pixels drawn in status Glyph");
    let tick_span = max_x - min_x + 1;
    assert!(
        tick_span >= 9,
        "expected >= 9px painted tick span in 14px Glyph (no stroke inset), got {tick_span}px (x={min_x}..={max_x})"
    );

    // GearIcon: 17x17 visual box, viewbox 24x24, cog spans x=1..23 (15.58px centerline) + 1.35px
    // stroke = 16.93px analytic ink span; default-fit inset shrinks it to 15.70px. Requiring
    // solidly inked pixels (diff > 350, ~85% of full ink) excludes anti-aliasing fringes so the
    // inset gear drops to 14x14 while the un-inset gear spans >= 16x16.
    let gear = ElementHandle::find_by_element_type_name(&app, "GearIcon")
        .next()
        .expect("GearIcon");
    assert_eq!(gear.size(), slint::LogicalSize::new(17.0, 17.0));
    let g_at = gear.absolute_position();
    let (gx0, gy0) = (g_at.x.round() as u32, g_at.y.round() as u32);
    let bg = shot.as_slice()[((gy0 + 8) * shot.width() + (gx0 + 8)) as usize];
    let (mut gmin_x, mut gmax_x, mut gmin_y, mut gmax_y) = (u32::MAX, 0u32, u32::MAX, 0u32);
    for dy in 0..17 {
        for dx in 0..17 {
            let px = shot.as_slice()[((gy0 + dy) * shot.width() + (gx0 + dx)) as usize];
            let diff = px.r.abs_diff(bg.r) as u32
                + px.g.abs_diff(bg.g) as u32
                + px.b.abs_diff(bg.b) as u32;
            if diff > 350 {
                gmin_x = gmin_x.min(dx);
                gmax_x = gmax_x.max(dx);
                gmin_y = gmin_y.min(dy);
                gmax_y = gmax_y.max(dy);
            }
        }
    }
    let gear_span_x = gmax_x - gmin_x + 1;
    let gear_span_y = gmax_y - gmin_y + 1;
    assert!(
        gear_span_x >= 16 && gear_span_y >= 16,
        "expected >= 16x16 painted GearIcon span (no stroke inset), got {gear_span_x}x{gear_span_y}"
    );

    // Queue row checkbox tick: 10x10 Path with fit: preserve (x=1.5..8.5 centerline + 1.8px
    // stroke = 8.80px analytic ink width; default-fit viewbox 10 shrinks it to 7.54px). Scan
    // inside the 16x16 box (2..14) so the white background outside the 4px rounded corners is
    // excluded.
    let check = only(&app, "Include Show - 01.mkv in the batch");
    assert_eq!(check.size(), slint::LogicalSize::new(16.0, 16.0));
    let c_at = check.absolute_position();
    let (cx0, cy0) = (c_at.x.round() as u32, c_at.y.round() as u32);
    let (mut cmin_x, mut cmax_x) = (u32::MAX, 0u32);
    for dy in 2..14 {
        for dx in 2..14 {
            let px = shot.as_slice()[((cy0 + dy) * shot.width() + (cx0 + dx)) as usize];
            if px.r > 128 {
                cmin_x = cmin_x.min(dx);
                cmax_x = cmax_x.max(dx);
            }
        }
    }
    assert!(cmin_x <= cmax_x, "no white tick pixels in row checkbox");
    let row_tick_span = cmax_x - cmin_x + 1;
    assert!(
        row_tick_span >= 8,
        "expected >= 8px painted tick span in row checkbox (fit: preserve), got {row_tick_span}px (x={cmin_x}..={cmax_x})"
    );
    app.hide().unwrap();
}

/// Floating pane shadow and CapButton highlight/shadow tokens follow style.css per theme, and
/// `GlassPane` splits its fill across outer and inner layers so their composite matches `Theme.float`.
#[test]
fn glass_pane_shadow_tokens_and_composite_fill_follow_theme() {
    init_software_renderer();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let theme = app.global::<Theme>();

    theme.invoke_set_dark(false);
    assert_eq!(theme.get_pane_shadow_y(), 12.0);
    assert_eq!(theme.get_pane_shadow_blur(), 32.0);
    assert_eq!(theme.get_pane_shadow_near_blur(), 3.0);
    theme.invoke_set_dark(true);
    assert_eq!(theme.get_pane_shadow_y(), 14.0);
    assert_eq!(theme.get_pane_shadow_blur(), 40.0);
    assert_eq!(theme.get_pane_shadow_near_blur(), 3.0);
    assert_eq!(theme.get_cap_shadow(), Color::from_argb_u8(0x24, 0, 0, 0));
    assert_eq!(
        theme.get_cap_hi(),
        Color::from_argb_u8(0x66, 0xff, 0xff, 0xff)
    );

    for dark in [false, true] {
        theme.invoke_set_dark(dark);
        theme.set_reduce_transparency(false);
        theme.set_glass(false);
        app.set_appearance_open(false);
        frame(&app);
        let bg_shot = app.window().take_snapshot().unwrap();

        app.set_appearance_open(true);
        frame(&app);
        let menu = ElementHandle::find_by_element_type_name(&app, "AppearanceMenu")
            .next()
            .expect("AppearanceMenu");
        let (at, size) = (menu.absolute_position(), menu.size());
        let faked_shot = app.window().take_snapshot().unwrap();

        let in_x = (at.x + size.width - 14.0).round() as u32;
        let in_y = (at.y + size.height - 14.0).round() as u32;
        let bg_in = bg_shot.as_slice()[(in_y * bg_shot.width() + in_x) as usize];
        let pane_in = faked_shot.as_slice()[(in_y * faked_shot.width() + in_x) as usize];
        let float_c = theme.get_float();
        let a = f32::from(float_c.alpha()) / 255.0;
        let blend = |fg: u8, bg: u8| (f32::from(fg) * a + f32::from(bg) * (1.0 - a)).round() as u8;
        assert!(
            pane_in.r.abs_diff(blend(float_c.red(), bg_in.r)) <= 5
                && pane_in.g.abs_diff(blend(float_c.green(), bg_in.g)) <= 5
                && pane_in.b.abs_diff(blend(float_c.blue(), bg_in.b)) <= 5,
            "dark={dark}: GlassPane composite fill diverged from Theme.float: got {pane_in:?}"
        );
    }
    app.hide().unwrap();
}

/// `GlassPane` renders the crisp 1px/3px near shadow below its bottom edge and compensates both
/// shadow layers for its split fill alphas so the near shadow keeps its full strength in both
/// light and dark themes under solid, faked-glass (`Theme.float`), and real-glass fills.
#[test]
fn glass_pane_near_shadow_keeps_full_strength_under_translucent_fills() {
    init_software_renderer();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let theme = app.global::<Theme>();

    for dark in [false, true] {
        theme.invoke_set_dark(dark);
        theme.set_reduce_transparency(false);
        theme.set_glass(false);
        app.set_appearance_open(false);
        frame(&app);
        let bg_shot = app.window().take_snapshot().unwrap();

        app.set_appearance_open(true);
        frame(&app);
        let menu = ElementHandle::find_by_element_type_name(&app, "AppearanceMenu")
            .next()
            .expect("AppearanceMenu");
        let (at, size) = (menu.absolute_position(), menu.size());
        let px_x = (at.x + size.width / 2.0).round() as u32;
        let near_y = (at.y + size.height + 1.0).round() as u32;
        let far_y = (at.y + size.height + 6.0).round() as u32;
        let luma = |shot: &slint::SharedPixelBuffer<slint::Rgba8Pixel>, y: u32| {
            let p = shot.as_slice()[(y * shot.width() + px_x) as usize];
            f32::from(p.r) * 0.2126 + f32::from(p.g) * 0.7152 + f32::from(p.b) * 0.0722
        };
        let darkening = |bg: &slint::SharedPixelBuffer<slint::Rgba8Pixel>,
                         fg: &slint::SharedPixelBuffer<slint::Rgba8Pixel>,
                         y: u32| {
            let b = luma(bg, y);
            (b - luma(fg, y)) / b.max(1.0)
        };

        let faked_shot = app.window().take_snapshot().unwrap();
        let faked_near = darkening(&bg_shot, &faked_shot, near_y);
        let faked_step = faked_near - darkening(&bg_shot, &faked_shot, far_y);

        theme.set_glass(true);
        frame(&app);
        let glass_shot = app.window().take_snapshot().unwrap();
        let glass_near = darkening(&bg_shot, &glass_shot, near_y);
        let glass_step = glass_near - darkening(&bg_shot, &glass_shot, far_y);

        theme.set_glass(false);
        theme.set_reduce_transparency(true);
        app.set_appearance_open(false);
        frame(&app);
        let solid_bg = app.window().take_snapshot().unwrap();
        app.set_appearance_open(true);
        frame(&app);
        let solid_shot = app.window().take_snapshot().unwrap();
        let solid_near = darkening(&solid_bg, &solid_shot, near_y);
        let solid_step = solid_near - darkening(&solid_bg, &solid_shot, far_y);

        // The 1px/3px near shadow decays between y = bottom + 1 and y = bottom + 6 while the
        // 32px/40px far shadow is nearly flat over those 5px, so removing or under-weighting the
        // near shadow collapses this step in both themes.
        let min_step = if dark { 0.10 } else { 0.025 };
        assert!(
            solid_step >= min_step && faked_step >= min_step && glass_step >= min_step,
            "dark={dark}: expected >= {min_step:.3} near-shadow step (bottom+1 vs bottom+6), got solid={solid_step:.4}, faked={faked_step:.4}, glass={glass_step:.4}"
        );
        assert!(
            (faked_near - solid_near).abs() < 0.008 && (glass_near - solid_near).abs() < 0.008,
            "dark={dark}: near shadow weakened under translucent fill: solid={solid_near:.4}, faked={faked_near:.4}, glass={glass_near:.4}"
        );
    }
    app.hide().unwrap();
}

/// The shared teal CheckBox in the settings sheet and Appearance menu keeps checkbox accessibility,
/// toggles on Space only (not Return), outlines only its 16px box on keyboard focus, and paints
/// its 16px box in `Theme.accent` when checked.
#[test]
fn custom_checkboxes_toggle_with_space_and_report_accessibility() {
    use i_slint_backend_testing::AccessibleRole;
    use i_slint_core::cursor::MouseCursorInner;
    use i_slint_core::items::BuiltInMouseCursor;
    use slint::platform::Key;
    init_software_renderer();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1200.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let edited = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = Rc::clone(&edited);
    app.global::<Sheet>()
        .on_edited(move |key| log.borrow_mut().push(key.into()));

    // Sheet checkboxes: Shift+Tab from Done lands on Clear inspection cache, then Bypass cache,
    // then Dry run; Space toggles each (Return does not) and updates accessible-checked.
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);
    let dry_run = only(&app, "Dry run (plan only, write nothing)");
    let no_cache = only(&app, "Bypass inspection cache");
    assert_eq!(dry_run.accessible_role(), Some(AccessibleRole::Checkbox));
    assert_eq!(no_cache.accessible_role(), Some(AccessibleRole::Checkbox));
    assert_eq!(dry_run.accessible_checked(), Some(false));
    assert_eq!(no_cache.accessible_checked(), Some(false));

    key(&app, Key::Backtab); // Clear inspection cache
    key(&app, Key::Backtab); // Bypass inspection cache
    assert_eq!(focused(&app), "Bypass inspection cache");

    // Keyboard focus ring wraps only the 16x16 box (2px gap + 2px border => 24x24), not the row.
    let ring = ElementHandle::find_by_element_type_name(&app, "FocusRing")
        .find(|el| el.size().width > 0.0 && el.size().height > 0.0)
        .expect("focused CheckBox FocusRing");
    assert_eq!(
        ring.size(),
        slint::LogicalSize::new(24.0, 24.0),
        "CheckBox focus ring must outline the 16px box, not the label row"
    );

    // Return must not toggle a checkbox (native <input type=checkbox> toggles on Space only).
    key(&app, Key::Return);
    assert!(!app.get_remux_form().no_cache);
    assert_eq!(no_cache.accessible_checked(), Some(false));

    key(&app, Key::Space);
    assert!(app.get_remux_form().no_cache);
    assert_eq!(no_cache.accessible_checked(), Some(true));

    // Checked box renders in Theme.accent (teal), not fluent's system accent blue.
    frame(&app);
    let shot = app.window().take_snapshot().unwrap();
    let accent = app.global::<Theme>().get_accent();
    let (at, size) = (no_cache.absolute_position(), no_cache.size());
    // Top-left corner pixel inside the 16x16 box (centered vertically inside the checkbox row),
    // clear of the white checkmark stroke.
    let bx = (at.x + 2.0).round() as u32;
    let by = (at.y + (size.height - 16.0) / 2.0 + 2.0).round() as u32;
    let px = shot.as_slice()[(by * shot.width() + bx) as usize];
    assert!(
        px.r.abs_diff(accent.red()) <= 3
            && px.g.abs_diff(accent.green()) <= 3
            && px.b.abs_diff(accent.blue()) <= 3,
        "expected Theme.accent {:?} in 16px checkbox box at ({bx},{by}), got {px:?}",
        (accent.red(), accent.green(), accent.blue())
    );

    key(&app, Key::Backtab); // Dry run
    assert_eq!(focused(&app), "Dry run (plan only, write nothing)");
    key(&app, Key::Space);
    assert!(app.get_remux_form().dry_run);
    assert_eq!(dry_run.accessible_checked(), Some(true));
    assert_eq!(*edited.borrow(), ["no_cache", "dry_run"]);

    // In the locked sheet, only the 16px box dims to Theme.disabled-opacity (0.75) and shows
    // not-allowed; the label stays at 1.0 with the default cursor (style.css `input:disabled`).
    let mut locked = ViewState::new(None);
    locked.busy = true;
    apply(&app, &locked);
    frame(&app);
    let box_el = dry_run
        .query_descendants()
        .match_id("CheckBox::box")
        .find_first()
        .expect("CheckBox::box");
    let label_el = dry_run
        .query_descendants()
        .match_type_name("Text")
        .find_first()
        .expect("CheckBox label");
    assert_eq!(box_el.computed_opacity(), 0.75);
    assert_eq!(label_el.computed_opacity(), 1.0);
    let cursor_at = |x: f32, y: f32| {
        hover_at(&app, slint::LogicalPosition::new(1.0, 1.0));
        hover_at(&app, slint::LogicalPosition::new(x, y));
        mouse_cursor(&app)
    };
    let (bat, bsize) = (box_el.absolute_position(), box_el.size());
    assert_eq!(
        cursor_at(bat.x + bsize.width / 2.0, bat.y + bsize.height / 2.0),
        MouseCursorInner::BuiltIn(BuiltInMouseCursor::NotAllowed),
        "disabled CheckBox box shows not-allowed"
    );
    let (lat, lsize) = (label_el.absolute_position(), label_el.size());
    assert_eq!(
        cursor_at(lat.x + lsize.width / 2.0, lat.y + lsize.height / 2.0),
        MouseCursorInner::BuiltIn(BuiltInMouseCursor::Default),
        "disabled CheckBox label keeps default cursor"
    );

    apply(&app, &ViewState::new(None));
    app.invoke_close_sheet();
    frame(&app);

    // Appearance menu checkboxes: Tab from System -> Light -> Dark -> Reduce transparency -> Reduce motion.
    appearance_button(&app).invoke_accessible_default_action();
    frame(&app);
    let theme = app.global::<Theme>();
    let rt = only(&app, "Reduce transparency (solid panes)");
    let rm = only(&app, "Reduce motion (fewer animations)");
    assert_eq!(rt.accessible_role(), Some(AccessibleRole::Checkbox));
    assert_eq!(rm.accessible_role(), Some(AccessibleRole::Checkbox));
    assert_eq!(rt.accessible_checked(), Some(false));
    assert_eq!(rm.accessible_checked(), Some(false));

    key(&app, Key::Tab); // Light
    key(&app, Key::Tab); // Dark
    key(&app, Key::Tab); // Reduce transparency
    assert_eq!(focused(&app), "Reduce transparency (solid panes)");
    key(&app, Key::Space);
    assert!(theme.get_reduce_transparency());
    assert_eq!(rt.accessible_checked(), Some(true));

    key(&app, Key::Tab); // Reduce motion
    assert_eq!(focused(&app), "Reduce motion (fewer animations)");
    key(&app, Key::Space);
    assert!(theme.get_reduce_motion());
    assert_eq!(rm.accessible_checked(), Some(true));
    app.hide().unwrap();
}

/// The custom teal complexity slider exposes horizontal slider accessibility (value/min/max/step),
/// responds to Left/Right/Up/Down/Home/End keys, snaps pointer drags, commits only on real changes
/// (including cancelled drags), clamps out-of-range mirrored box values, and restores focus after a
/// dialog over the sheet closes.
#[test]
fn custom_complexity_slider_handles_keys_drag_and_accessibility() {
    use i_slint_backend_testing::{AccessibleRole, Orientation};
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    apply(&app, &ViewState::new(None));
    app.show().unwrap();
    let slid = Rc::new(RefCell::new(Vec::<f32>::new()));
    let slid_log = Rc::clone(&slid);
    app.global::<Sheet>()
        .on_slid(move |value| slid_log.borrow_mut().push(value));
    let committed = Rc::new(RefCell::new(Vec::<String>::new()));
    let commit_log = Rc::clone(&committed);
    app.global::<Sheet>()
        .on_committed(move |key| commit_log.borrow_mut().push(key.into()));

    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);
    let slider = ElementHandle::find_by_accessible_label(&app, "Encoder complexity")
        .find(|element| element.accessible_role() == Some(AccessibleRole::Slider))
        .expect("the complexity slider");
    assert_eq!(
        slider.accessible_orientation(),
        Some(Orientation::Horizontal)
    );
    assert_eq!(slider.accessible_value().as_deref(), Some("5"));
    assert_eq!(slider.accessible_value_minimum(), Some(0.0));
    assert_eq!(slider.accessible_value_maximum(), Some(10.0));
    assert_eq!(slider.accessible_value_step(), Some(1.0));

    // Pointer press at ~34% of the track focuses the slider and snaps to 3; drag to ~78% snaps to 8.
    let (at, size) = (slider.absolute_position(), slider.size());
    let track = size.width - 16.0;
    let y = at.y + size.height / 2.0;
    let pos = |frac: f32| slint::LogicalPosition::new(at.x + 8.0 + track * frac, y);
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position: pos(0.34),
        button: PointerEventButton::Left,
    });
    assert_eq!(slider.accessible_value().as_deref(), Some("3"));
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: pos(0.32),
    });
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: pos(0.78),
    });
    assert_eq!(slider.accessible_value().as_deref(), Some("8"));
    app.window().dispatch_event(WindowEvent::PointerReleased {
        position: pos(0.78),
        button: PointerEventButton::Left,
    });
    assert_eq!(*slid.borrow(), [3.0, 8.0]);
    assert_eq!(*committed.borrow(), ["complexity"]);

    // Left, Right, Up, Down, Home and End keys step/jump and commit on key release.
    key(&app, Key::RightArrow);
    assert_eq!(slider.accessible_value().as_deref(), Some("9"));
    key(&app, Key::LeftArrow);
    assert_eq!(slider.accessible_value().as_deref(), Some("8"));
    key(&app, Key::UpArrow);
    assert_eq!(slider.accessible_value().as_deref(), Some("9"));
    key(&app, Key::DownArrow);
    assert_eq!(slider.accessible_value().as_deref(), Some("8"));
    key(&app, Key::Home);
    assert_eq!(slider.accessible_value().as_deref(), Some("0"));
    // No-op at minimum (Home at 0) commits nothing.
    let before_noop = committed.borrow().len();
    key(&app, Key::Home);
    assert_eq!(
        committed.borrow().len(),
        before_noop,
        "Home at min must not commit"
    );
    key(&app, Key::End);
    assert_eq!(slider.accessible_value().as_deref(), Some("10"));
    assert_eq!(*slid.borrow(), [3.0, 8.0, 9.0, 8.0, 9.0, 8.0, 0.0, 10.0]);
    assert_eq!(*committed.borrow(), vec!["complexity"; 7]);

    // No-op a11y increment at maximum commits nothing.
    slider.invoke_accessible_increment_action();
    assert_eq!(
        committed.borrow().len(),
        7,
        "increment at max must not commit"
    );

    // Screen-reader decrement, increment, and set-value actions step and commit when changed.
    slider.invoke_accessible_decrement_action();
    assert_eq!(slider.accessible_value().as_deref(), Some("9"));
    slider.invoke_accessible_increment_action();
    assert_eq!(slider.accessible_value().as_deref(), Some("10"));
    slider.set_accessible_value("4.4");
    assert_eq!(slider.accessible_value().as_deref(), Some("4"));
    assert_eq!(*committed.borrow(), vec!["complexity"; 10]);

    // No-op pointer click+release on the current value (4) commits nothing.
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position: pos(0.4),
        button: PointerEventButton::Left,
    });
    app.window().dispatch_event(WindowEvent::PointerReleased {
        position: pos(0.4),
        button: PointerEventButton::Left,
    });
    assert_eq!(
        committed.borrow().len(),
        10,
        "pointer click at current value must not commit"
    );

    // A form publication that moves the value while the pointer is held is not the user's edit:
    // the release commits nothing (only a pointer step of the drag counts).
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position: pos(0.4),
        button: PointerEventButton::Left,
    });
    let kept = app.get_remux_form();
    let mut form = kept.clone();
    form.complexity = "7".into();
    app.set_remux_form(form);
    frame(&app);
    assert_eq!(slider.accessible_value().as_deref(), Some("7"));
    app.window().dispatch_event(WindowEvent::PointerReleased {
        position: pos(0.4),
        button: PointerEventButton::Left,
    });
    assert_eq!(
        committed.borrow().len(),
        10,
        "a publication during a held press must not commit"
    );
    app.set_remux_form(kept);
    frame(&app);

    // Interrupted drag (PointerExited sends Cancel with button == Other): ends drag once,
    // commits once, and subsequent moves no longer drag.
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position: pos(0.2),
        button: PointerEventButton::Left,
    });
    assert_eq!(slider.accessible_value().as_deref(), Some("2"));
    app.window().dispatch_event(WindowEvent::PointerExited);
    assert_eq!(
        committed.borrow().len(),
        11,
        "PointerExited cancel commits once"
    );
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: pos(0.9) });
    assert_eq!(
        slider.accessible_value().as_deref(),
        Some("2"),
        "cancelled drag stops tracking"
    );
    app.window().dispatch_event(WindowEvent::PointerReleased {
        position: pos(0.9),
        button: PointerEventButton::Left,
    });
    assert_eq!(
        committed.borrow().len(),
        11,
        "release after cancel does not double-commit"
    );

    // Locking mid-drag (busy -> live turns false): ends the drag silently without emitting
    // `released` (so the host does not send a second EditDraft after the lock), and unlocking
    // leaves dragging cleared.
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position: pos(0.6),
        button: PointerEventButton::Left,
    });
    assert_eq!(slider.accessible_value().as_deref(), Some("6"));
    let mut locked = ViewState::new(None);
    locked.busy = true;
    apply(&app, &locked);
    frame(&app);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: pos(0.8) });
    app.window().dispatch_event(WindowEvent::PointerReleased {
        position: pos(0.8),
        button: PointerEventButton::Left,
    });
    assert_eq!(
        committed.borrow().len(),
        11,
        "locking mid-drag must end silently without committing"
    );
    // The locked slider shows style.css `input:disabled`'s not-allowed cursor.
    // Measured again: the lock moves the slider in the sheet.
    let cursor_at = |frac: f32| {
        let (at, size) = (slider.absolute_position(), slider.size());
        hover_at(&app, slint::LogicalPosition::new(1.0, 1.0));
        hover_at(
            &app,
            slint::LogicalPosition::new(
                at.x + 8.0 + (size.width - 16.0) * frac,
                at.y + size.height / 2.0,
            ),
        );
        mouse_cursor(&app)
    };
    use i_slint_core::cursor::MouseCursorInner;
    use i_slint_core::items::BuiltInMouseCursor;
    assert_eq!(
        cursor_at(0.5),
        MouseCursorInner::BuiltIn(BuiltInMouseCursor::NotAllowed),
        "the locked slider shows not-allowed"
    );
    apply(&app, &ViewState::new(None));
    frame(&app);
    assert_eq!(
        cursor_at(0.5),
        MouseCursorInner::BuiltIn(BuiltInMouseCursor::Default),
        "the unlocked slider shows the default cursor"
    );
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: pos(0.9) });
    assert_eq!(
        slider.accessible_value().as_deref(),
        Some("6"),
        "drag stays cleared after unlocking"
    );

    // A release away from the last move (a touch's last position) is the drag's last step.
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position: pos(0.6),
        button: PointerEventButton::Left,
    });
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: pos(0.7) });
    assert_eq!(slider.accessible_value().as_deref(), Some("7"));
    app.window().dispatch_event(WindowEvent::PointerReleased {
        position: pos(0.8),
        button: PointerEventButton::Left,
    });
    assert_eq!(
        slider.accessible_value().as_deref(),
        Some("8"),
        "the release position is the last step"
    );
    assert_eq!(slid.borrow().last(), Some(&8.0));
    assert_eq!(committed.borrow().len(), 12, "the drag commits once");

    // Out-of-range draft text in the complexity box ("15") stays "15" in the form while follow()
    // clamps the slider to 10: increment at the displayed maximum must emit neither slid nor
    // committed (it would fire both if follow() left 15 in the slider), then decrement lands on 9.
    let mut form = app.get_remux_form();
    form.complexity = "15".into();
    app.set_remux_form(form);
    frame(&app);
    assert_eq!(app.get_remux_form().complexity, "15");
    assert_eq!(slider.accessible_value().as_deref(), Some("10"));
    let slid_before_inc = slid.borrow().len();
    let committed_before_inc = committed.borrow().len();
    slider.invoke_accessible_increment_action();
    assert_eq!(
        slid.borrow().len(),
        slid_before_inc,
        "increment at clamped max must not fire slid"
    );
    assert_eq!(
        committed.borrow().len(),
        committed_before_inc,
        "increment at clamped max must not fire committed"
    );
    slider.invoke_accessible_decrement_action();
    assert_eq!(slider.accessible_value().as_deref(), Some("9"));

    // Focus returns to the slider after a dialog over the sheet closes.
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position: pos(0.5),
        button: PointerEventButton::Left,
    });
    app.window().dispatch_event(WindowEvent::PointerReleased {
        position: pos(0.5),
        button: PointerEventButton::Left,
    });
    assert_eq!(slider.accessible_value().as_deref(), Some("5"));
    assert_eq!(focused(&app), "Encoder complexity");
    app.invoke_show_dialog();
    frame(&app);
    app.set_dialog_open(false);
    frame(&app);
    assert_eq!(focused(&app), "Encoder complexity");
    key(&app, Key::RightArrow);
    assert_eq!(
        slider.accessible_value().as_deref(),
        Some("6"),
        "slider still has focus after dialog over sheet closes"
    );
    app.hide().unwrap();
}

/// The row status ring keeps its coordinates (`fit: preserve`) so its 3px stroke fills 19px of
/// its 20px box instead of shrinking to the viewbox's inset (both the progress arc and the
/// neutral track in the unpainted quarter).
#[test]
fn status_ring_fills_19px_of_its_20px_box() {
    init_software_renderer();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(760.0, 520.0));
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![Row {
        status: ItemStatus::Processing,
        label: "Processing".into(),
        tone: Tone::Info,
        progress: Some(75.0),
        ..row("Show - 01.mkv")
    }]);
    state.remux.empty = None;
    apply(&app, &state);
    app.show().unwrap();
    let shot = app.window().take_snapshot().unwrap();
    let ring = ElementHandle::find_by_element_type_name(&app, "Ring")
        .next()
        .expect("the status ring");
    let (at, size) = (ring.absolute_position(), ring.size());
    assert_eq!(size, slint::LogicalSize::new(20.0, 20.0));
    let (x0, y0) = (at.x.round() as u32, at.y.round() as u32);
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (u32::MAX, 0, u32::MAX, 0);
    for dy in 0..20 {
        for dx in 0..20 {
            let idx = ((y0 + dy) * shot.width() + (x0 + dx)) as usize;
            let px = shot.as_slice()[idx];
            if px.b > px.r.saturating_add(30) {
                min_x = min_x.min(dx);
                max_x = max_x.max(dx);
                min_y = min_y.min(dy);
                max_y = max_y.max(dy);
            }
        }
    }
    assert!(min_x <= max_x, "no info-tone pixels drawn in Ring");
    let span_x = max_x - min_x + 1;
    let span_y = max_y - min_y + 1;
    assert!(
        (19..=20).contains(&span_x) && (19..=20).contains(&span_y),
        "expected 19px painted ring inside 20px box, got {span_x}x{span_y} (x={min_x}..={max_x}, y={min_y}..={max_y})"
    );

    // Sample the neutral Theme.line track in the unpainted top-left quadrant (dx < 8, dy < 8)
    // against the unpainted ring centre (10, 10): removing or shrinking the track fails this.
    let center = shot.as_slice()[((y0 + 10) * shot.width() + (x0 + 10)) as usize];
    let mut track_pixels = 0u32;
    let mut max_track_r = 0.0f32;
    for dy in 0..8 {
        for dx in 0..8 {
            let px = shot.as_slice()[((y0 + dy) * shot.width() + (x0 + dx)) as usize];
            let diff = px.r.abs_diff(center.r) as u32
                + px.g.abs_diff(center.g) as u32
                + px.b.abs_diff(center.b) as u32;
            if diff >= 18 && px.b <= px.r.saturating_add(20) {
                track_pixels += 1;
                let r = (dx as f32 + 0.5 - 10.0).hypot(dy as f32 + 0.5 - 10.0);
                max_track_r = max_track_r.max(r);
            }
        }
    }
    assert!(
        track_pixels >= 8 && max_track_r >= 8.5,
        "expected full-size neutral track in Ring's unpainted top-left quarter, got {track_pixels} px, max radius {max_track_r:.2}"
    );
    app.hide().unwrap();
}

/// The Inspector's episode path and custom output folder draw each `›` separator as its own `Text`
/// and show the joined path as a hover tooltip; the plain default output folder shows no tooltip.
#[test]
fn inspector_crumbs_show_path_tooltips_and_separate_chevron_texts() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut state = ViewState::new(None);
    let mut view = sample_view();
    view.crumbs = vec!["media".into(), "Anime".into(), "Season 1".into()];
    view.out_crumbs = Some(vec!["out".into(), "Show".into()]);
    state.remux.inspector = Some(view);
    apply(&app, &state);
    app.show().unwrap();

    let hover = |label: &str| {
        let element = only(&app, label);
        let (at, size) = (element.absolute_position(), element.size());
        hover_at(&app, slint::LogicalPosition::new(1.0, 1.0));
        app.window()
            .dispatch_event(slint::platform::WindowEvent::PointerMoved {
                position: slint::LogicalPosition::new(
                    at.x + size.width / 2.0,
                    at.y + size.height / 2.0,
                ),
            });
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    };
    let tips = || ElementHandle::find_by_element_type_name(&app, "TipCard").count();

    assert_eq!(tips(), 0);
    hover("media › Anime › Season 1");
    assert_eq!(tips(), 1, "episode path shows its tooltip on hover");
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "media › Anime › Season 1").count(),
        2,
        "Crumbs plus TipCard"
    );

    hover("out › Show");
    assert_eq!(tips(), 1, "custom output folder shows its tooltip on hover");
    assert_eq!(
        ElementHandle::find_by_accessible_label(&app, "out › Show").count(),
        2
    );

    // Close the hover tooltip before inspecting the Crumbs subtrees, then assert each Text
    // directly by its text string and computed opacity (0.6 on "›", 1.0 on segments).
    hover_at(&app, slint::LogicalPosition::new(1.0, 1.0));
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    {
        use i_slint_core::accessibility::AccessibleStringProperty;
        use i_slint_core::item_tree::ItemRc;
        use i_slint_core::items::{ComplexText, Opacity, SimpleText};
        use i_slint_core::window::WindowInner;

        fn find_by_label(item: &ItemRc, label: &str) -> Option<ItemRc> {
            if item
                .accessible_string_property(AccessibleStringProperty::Label)
                .as_deref()
                == Some(label)
            {
                return Some(item.clone());
            }
            let mut child = item.first_child();
            while let Some(c) = child {
                if let Some(found) = find_by_label(&c, label) {
                    return Some(found);
                }
                child = c.next_sibling();
            }
            None
        }

        fn collect_texts(item: &ItemRc, opacity: f32, out: &mut Vec<(String, f32)>) {
            let opacity = item
                .downcast::<Opacity>()
                .map_or(opacity, |op| opacity * op.as_pin_ref().opacity());
            if let Some(t) = item.downcast::<ComplexText>() {
                out.push((t.as_pin_ref().text().to_string(), opacity));
            } else if let Some(t) = item.downcast::<SimpleText>() {
                out.push((t.as_pin_ref().text().to_string(), opacity));
            }
            let mut child = item.first_child();
            while let Some(c) = child {
                collect_texts(&c, opacity, out);
                child = c.next_sibling();
            }
        }

        let root = ItemRc::new_root(WindowInner::from_pub(app.window()).component());
        let parts_of = |label: &str| {
            let crumbs = find_by_label(&root, label).expect("Crumbs element");
            let mut out = Vec::new();
            collect_texts(&crumbs, 1.0, &mut out);
            out
        };
        assert_eq!(
            parts_of("media › Anime › Season 1"),
            vec![
                ("media".into(), 1.0),
                ("›".into(), 0.6),
                ("Anime".into(), 1.0),
                ("›".into(), 0.6),
                ("Season 1".into(), 1.0),
            ]
        );
        assert_eq!(
            parts_of("out › Show"),
            vec![("out".into(), 1.0), ("›".into(), 0.6), ("Show".into(), 1.0)]
        );
    }

    // Plain default output folder shows no tooltip on hover.
    let mut plain_state = ViewState::new(None);
    let mut plain_view = sample_view();
    plain_view.out_crumbs = None;
    plain_state.remux.inspector = Some(plain_view);
    apply(&app, &plain_state);
    hover("Output folder next to the input");
    assert_eq!(tips(), 0, "plain default output folder shows no tooltip");
    app.hide().unwrap();
}

/// Tooltips drop 24px below the pointer hotspot (clearing a 24px cursor like GTK), flip above near
/// the window bottom, stay on one line for sentence tips while wrapping long paths at 440px,
/// centre horizontally on the pointer, clamp inside both window edges, and keep the tooltip plus
/// `not-allowed` cursor on disabled buttons (`Run remux`).
#[test]
fn tooltips_place_below_cursor_centred_and_clamped_in_window() {
    use i_slint_core::cursor::MouseCursorInner;
    use i_slint_core::items::BuiltInMouseCursor;
    init_software_renderer();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    app.global::<Theme>().invoke_set_dark(true);
    let mut state = ViewState::new(None);
    let mut view = sample_view();
    view.crumbs = vec![
        "media".into(),
        "Anime".into(),
        "Frieren Beyond Journeys End Season 1".into(),
    ];
    state.remux.inspector = Some(view);
    state.remux.controls.run_disabled = true;
    state.remux.controls.run_title = "Open a folder with episodes first".into();
    apply(&app, &state);
    app.show().unwrap();
    frame(&app);

    let card = || {
        ElementHandle::find_by_element_type_name(&app, "TipCard")
            .next()
            .expect("visible TipCard")
    };
    let cursor_now = || mouse_cursor(&app);

    // Near the right window edge: card drops >= 20px below the cursor, right-edge clamp engages
    // (right == 912), and the gap under the cursor is untouched (no 18x12 ToolTipImpl box).
    let crumb = only(&app, "media › Anime › Frieren Beyond Journeys End Season 1");
    let before_right = app.window().take_snapshot().unwrap();
    let pr = hover_center_for_tip(&app, &crumb);
    let cr = card();
    let (cr_at, cr_size) = (cr.absolute_position(), cr.size());
    assert!(
        cr_at.y >= pr.y + 20.0,
        "right tooltip top {} must be >= pointer.y {} + 20",
        cr_at.y,
        pr.y
    );
    assert!(
        ((cr_at.x + cr_size.width) - 912.0).abs() <= 0.5,
        "right tooltip right edge {} must clamp to 912",
        cr_at.x + cr_size.width
    );
    let after_right = app.window().take_snapshot().unwrap();
    let gap_idx =
        ((pr.y + 10.0).round() as u32 * after_right.width() + pr.x.round() as u32) as usize;
    assert_eq!(
        before_right.as_slice()[gap_idx],
        after_right.as_slice()[gap_idx],
        "no ToolTipImpl box painted in the cursor gap above the tooltip card"
    );

    // Near the left window edge: card drops >= 20px below the cursor and left-edge clamp engages
    // (x == 8).
    let close = only(&app, "Close window");
    let pl = hover_center_for_tip(&app, &close);
    let cl = card();
    let (cl_at, _) = (cl.absolute_position(), cl.size());
    assert!(
        cl_at.y >= pl.y + 20.0,
        "left tooltip top {} must be >= pointer.y {} + 20",
        cl_at.y,
        pl.y
    );
    assert!(
        (cl_at.x - 8.0).abs() <= 0.5,
        "left tooltip left edge {} must clamp to 8",
        cl_at.x
    );

    // Near the window bottom on disabled Run remux: flips above the pointer (bottom <= pointer.y - 8,
    // top >= 8), keeps its tooltip while disabled, and shows the not-allowed cursor.
    let run = only(&app, "Run remux");
    let pb = hover_center_for_tip(&app, &run);
    assert_eq!(
        cursor_now(),
        MouseCursorInner::BuiltIn(BuiltInMouseCursor::NotAllowed),
        "disabled Run remux must show not-allowed cursor"
    );
    let cb = card();
    let (cb_at, cb_size) = (cb.absolute_position(), cb.size());
    assert!(
        cb_at.y >= 8.0 && cb_at.y + cb_size.height <= pb.y - 7.5,
        "bottom tooltip [{}, {}] must flip above pointer.y {} within top margin 8",
        cb_at.y,
        cb_at.y + cb_size.height,
        pb.y
    );

    // Long path tip wraps at 440px onto multiple lines.
    let mut long_view = sample_view();
    long_view.crumbs = vec![
        "media".into(),
        "Anime".into(),
        "Very Long Series Title With Season Information And Release Group".into(),
        "Episode 01 Extended Cut 1080p Dual Audio.mkv".into(),
    ];
    let mut long_state = ViewState::new(None);
    long_state.remux.inspector = Some(long_view);
    apply(&app, &long_state);
    frame(&app);
    let long_crumb = only(
        &app,
        "media › Anime › Very Long Series Title With Season Information And Release Group › Episode 01 Extended Cut 1080p Dual Audio.mkv",
    );
    hover_center_for_tip(&app, &long_crumb);
    let cw = card();
    let cw_size = cw.size();
    assert!(
        cw_size.width <= 440.5 && cw_size.width >= 380.0 && cw_size.height > 32.0,
        "long path tooltip should wrap at 440px onto multiple lines, got {}x{}",
        cw_size.width,
        cw_size.height
    );

    // Middle (Encoder complexity box in SettingsSheet): >= 20px below cursor, horizontally centred
    // on the pointer, and single-line (not wrapped at 320px). A taller window, so the box is
    // more than a card and the 8px edge margin above the bottom edge.
    hover_at(&app, slint::LogicalPosition::new(1.0, 1.0));
    app.window().set_size(slint::LogicalSize::new(920.0, 760.0));
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);
    let cplx = only(&app, "Encoder complexity value");
    let pm = hover_center_for_tip(&app, &cplx);
    let cm = card();
    let (cm_at, cm_size) = (cm.absolute_position(), cm.size());
    assert!(
        cm_at.y >= pm.y + 20.0,
        "complexity tooltip top {} must be >= pointer.y {} + 20",
        cm_at.y,
        pm.y
    );
    let center_x = cm_at.x + cm_size.width / 2.0;
    assert!(
        (center_x - pm.x).abs() <= 2.0,
        "complexity tooltip center {center_x} must be within 2px of pointer.x {}",
        pm.x
    );
    assert!(
        cm_size.height <= 32.0 && cm_size.width > 320.0,
        "complexity tooltip should stay on one line (> 320px wide, <= 32px tall), got {}x{}",
        cm_size.width,
        cm_size.height
    );

    // A card whose bottom would land inside the 8px bottom margin flips above the pointer.
    let tip = app.global::<crate::Tip>();
    tip.set_text("Edge margin".into());
    tip.set_x(400.0);
    tip.set_y(100.0);
    tip.set_visible(true);
    frame(&app);
    let height = card().size().height;
    // 4px from the 760px window's bottom edge, were it placed below.
    let pointer_y = 760.0 - 24.0 - height - 4.0;
    tip.set_y(pointer_y);
    frame(&app);
    let flipped = card();
    assert!(
        flipped.absolute_position().y + flipped.size().height <= pointer_y,
        "a card 4px from the bottom edge flips above the pointer"
    );
    app.hide().unwrap();
}

/// Tooltips cannot outlive a removed element, cannot be killed by a stale leave from the previous
/// control, and hide like a browser `title` on pointer exit, any key press, left press over any
/// TipArea (row status, Field label), wheel scroll, and sheet/dialog/mode transitions.
#[test]
fn tooltips_hide_on_removal_exit_key_press_scroll_and_view_changes() {
    use crate::Tip;
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    init_software_renderer();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![Row {
        status: ItemStatus::Processing,
        label: "Processing".into(),
        title: "Encoding audio track".into(),
        tone: Tone::Info,
        progress: Some(50.0),
        ..row("Show - 01.mkv")
    }]);
    state.remux.empty = None;
    apply(&app, &state);
    app.show().unwrap();
    frame(&app);

    let tip_count = || ElementHandle::find_by_element_type_name(&app, "TipCard").count();
    let hover_pos = |p: slint::LogicalPosition| {
        app.window()
            .dispatch_event(WindowEvent::PointerMoved { position: p });
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
        frame(&app);
    };

    // 1. Small moves inside the same control keep a shown tooltip visible (no single-frame blink
    // or premature 0ms stale-timer cancellation before TipArea's deferred `changed` handler runs).
    let ring = ElementHandle::find_by_element_type_name(&app, "Ring")
        .next()
        .expect("row status Ring");
    let row_pos = hover_center_for_tip(&app, &ring);
    assert_eq!(tip_count(), 1, "row status tooltip shows on hover");
    for step in 1..=4 {
        let p = slint::LogicalPosition::new(row_pos.x + (step as f32 - 2.0) * 2.0, row_pos.y);
        app.window()
            .dispatch_event(WindowEvent::PointerMoved { position: p });
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(30));
        assert_eq!(
            tip_count(),
            1,
            "move {step} inside the same control must keep TipCard visible"
        );
    }

    // Left press on a non-Pressable TipArea (row status) hides the tip and keeps it quiet until
    // the pointer leaves; wheel scroll over it also hides it.
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position: row_pos,
        button: PointerEventButton::Left,
    });
    app.window().dispatch_event(WindowEvent::PointerReleased {
        position: row_pos,
        button: PointerEventButton::Left,
    });
    frame(&app);
    assert_eq!(
        tip_count(),
        0,
        "left press over row status TipArea hides tip"
    );
    hover_pos(slint::LogicalPosition::new(row_pos.x + 1.0, row_pos.y));
    assert_eq!(
        tip_count(),
        0,
        "moving inside row status after press keeps tip quiet"
    );

    // Re-enter row status, then wheel scroll hides the tip.
    let row_pos = hover_center_for_tip(&app, &ring);
    assert_eq!(tip_count(), 1, "row status tooltip re-arms after leaving");
    app.window().dispatch_event(WindowEvent::PointerScrolled {
        position: row_pos,
        delta_x: 0.0,
        delta_y: -30.0,
    });
    frame(&app);
    assert_eq!(tip_count(), 0, "wheel scroll hides shown tooltip");

    // 2. A hovered TipArea removed without the publisher's hide (the rows model swapped
    // directly, as a removal the publisher does not know about) leaves the card up while the
    // pointer rests; the window-level watcher (`tip-stale-timer`) clears it ~100ms after the
    // pointer next moves, or at once when it leaves the window, and returning to the old pixel
    // does not revive it.
    let clear_rows = || {
        app.set_remux_rows(slint::ModelRc::new(slint::VecModel::<
            mkv_anime_batch_ui::QueueRow,
        >::default()));
        frame(&app);
    };
    let row_pos = hover_center_for_tip(&app, &ring);
    assert_eq!(
        tip_count(),
        1,
        "row status tooltip shown before its removal"
    );
    clear_rows();
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(400.0, 300.0),
    });
    frame(&app);
    assert_eq!(
        tip_count(),
        1,
        "the orphaned card stays until the stale debounce runs out"
    );
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(120));
    frame(&app);
    assert_eq!(
        tip_count(),
        0,
        "moving after the hovered TipArea disappears hides the orphaned tooltip within ~100ms"
    );
    hover_pos(row_pos);
    assert_eq!(
        tip_count(),
        0,
        "moving back to the removed TipArea's pixel does not revive the old tooltip"
    );

    apply(&app, &state);
    frame(&app);
    let ring = ElementHandle::find_by_element_type_name(&app, "Ring")
        .next()
        .expect("row status Ring restored");
    hover_center_for_tip(&app, &ring);
    assert_eq!(
        tip_count(),
        1,
        "row status tooltip shown before exit-after-removal"
    );
    clear_rows();
    assert_eq!(
        tip_count(),
        1,
        "the orphaned card stays while the pointer rests"
    );
    app.window().dispatch_event(WindowEvent::PointerExited);
    frame(&app);
    assert_eq!(
        tip_count(),
        0,
        "PointerExited hides an orphaned tooltip after its TipArea disappeared"
    );
    apply(&app, &state);
    frame(&app);

    // 3. Direct move from tipped control A to tipped control B: stale leave(A) must not kill B.
    let close = only(&app, "Close window");
    let min = only(&app, "Minimize window");
    hover_center_for_tip(&app, &close);
    assert_eq!(tip_count(), 1, "Close window tip shows");
    let (mat, msize) = (min.absolute_position(), min.size());
    hover_pos(slint::LogicalPosition::new(
        mat.x + msize.width / 2.0,
        mat.y + msize.height / 2.0,
    ));
    assert_eq!(
        tip_count(),
        1,
        "moving directly from Close to Minimize arms Minimize's tip"
    );
    assert_eq!(
        app.global::<Tip>().get_text(),
        "Minimize",
        "Tip holds the new control's text"
    );

    // 4. PointerExited hides a shown tip.
    app.window().dispatch_event(WindowEvent::PointerExited);
    frame(&app);
    assert_eq!(tip_count(), 0, "PointerExited hides shown tooltip");

    // 5. Any key press (window key scope) hides a shown tip.
    hover_center_for_tip(&app, &close);
    assert_eq!(tip_count(), 1, "tip shown before key press");
    key(&app, Key::Shift);
    assert_eq!(tip_count(), 0, "key press hides shown tooltip");

    // 6. UI state transitions: sheet open, dialog open, and mode change each hide a shown tip.
    hover_center_for_tip(&app, &close);
    assert_eq!(tip_count(), 1, "tip shown before opening sheet");
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);
    assert_eq!(tip_count(), 0, "opening sheet hides shown tooltip");

    // Left press on a Field label (non-Pressable TipArea wrapping Encoder complexity) hides tip.
    let cplx_box = only(&app, "Encoder complexity value");
    let (cat, _) = (cplx_box.absolute_position(), cplx_box.size());
    let label_pos = slint::LogicalPosition::new(cat.x + 12.0, cat.y - 10.0);
    hover_at(&app, slint::LogicalPosition::new(1.0, 1.0));
    hover_pos(label_pos);
    assert_eq!(tip_count(), 1, "Field label hover shows complexity tooltip");
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position: label_pos,
        button: PointerEventButton::Left,
    });
    app.window().dispatch_event(WindowEvent::PointerReleased {
        position: label_pos,
        button: PointerEventButton::Left,
    });
    frame(&app);
    assert_eq!(
        tip_count(),
        0,
        "left press over Field label TipArea hides tip"
    );

    app.invoke_close_sheet();
    frame(&app);
    hover_center_for_tip(&app, &close);
    assert_eq!(tip_count(), 1, "tip shown before opening dialog");
    app.invoke_show_dialog();
    frame(&app);
    assert_eq!(tip_count(), 0, "opening dialog hides shown tooltip");
    app.set_dialog_open(false);
    frame(&app);

    hover_center_for_tip(&app, &close);
    assert_eq!(tip_count(), 1, "tip shown before switching mode");
    app.set_mode(Mode::Extract);
    frame(&app);
    assert_eq!(tip_count(), 0, "switching mode hides shown tooltip");
    app.hide().unwrap();
}

/// A hovered subtitle rung's card goes with the Inspector when a publication shows none (a scan
/// that leaves no episodes stages no new ladder), with the pointer still.
#[test]
fn a_rung_tooltip_hides_when_the_inspector_goes() {
    init_software_renderer();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(1100.0, 800.0));
    let publisher = SlintPublisher::new(&app);
    let mut state = ViewState::new(None);
    state.remux.rows = Arc::new(vec![row("Season 1/ep1.mkv")]);
    state.remux.empty = None;
    state.remux.inspector = Some(sample_view());
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);
    let tip = app.global::<crate::Tip>();
    let shown = ElementHandle::find_by_element_type_name(&app, "TipArea").any(|area| {
        hover_center_for_tip(&app, &area);
        tip.get_owner() == "rung" && tip.get_visible()
    });
    assert!(shown, "a found rung shows its detail on hover");

    state.seq += 1;
    state.remux.rows = Arc::new(Vec::new());
    state.remux.inspector = None;
    publisher.show(&state);
    frame(&app);
    assert!(
        !tip.get_visible() && tip.get_owner().is_empty(),
        "the Inspector gone under a resting pointer hides the rung's card"
    );
    app.hide().unwrap();
}

/// A tooltip goes with its area even when the pointer does not move: a title that empties under
/// it (the area stays, off), a row reset or a row patched hidden (the area is destroyed), a
/// disabled button enabled and the bar's chips going under 900px all hide the card at once; a
/// removal hides only its own area's card (`Tip.owner`), so another control's card, another row's
/// with the same title, and one over the other mode's update survive.
#[test]
fn a_tooltip_hides_when_its_area_goes_under_a_resting_pointer() {
    init_software_renderer();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    // Each publication a newer one: the publisher drops a state no newer than the last.
    let seq = std::cell::Cell::new(0);
    let titled_row = |name: &str, title: &str| {
        let mut state = ViewState::new(None);
        seq.set(seq.get() + 1);
        state.seq = seq.get();
        state.remux.rows = Arc::new(vec![Row {
            status: ItemStatus::Processing,
            label: "Processing".into(),
            title: title.into(),
            tone: Tone::Info,
            progress: Some(50.0),
            ..row(name)
        }]);
        state.remux.empty = None;
        state
    };
    let titled = |title: &str| titled_row("Show - 01.mkv", title);
    // One publisher throughout, so a changed title is a row patch in place and another episode's
    // row a reset, as in the app.
    let publisher = SlintPublisher::new(&app);
    publisher.show(&titled("Encoding audio track"));
    app.show().unwrap();
    frame(&app);
    let tip_count = || ElementHandle::find_by_element_type_name(&app, "TipCard").count();
    let show_tip = || {
        let ring = ElementHandle::find_by_element_type_name(&app, "Ring")
            .next()
            .expect("row status Ring");
        hover_at(&app, slint::LogicalPosition::new(1.0, 1.0));
        let (at, size) = (ring.absolute_position(), ring.size());
        app.window()
            .dispatch_event(slint::platform::WindowEvent::PointerMoved {
                position: slint::LogicalPosition::new(
                    at.x + size.width / 2.0,
                    at.y + size.height / 2.0,
                ),
            });
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
        frame(&app);
        assert_eq!(tip_count(), 1, "the row status tooltip shows on hover");
    };

    show_tip();
    publisher.show(&titled(""));
    frame(&app);
    assert_eq!(
        tip_count(),
        0,
        "a title emptied under a resting pointer hides the card"
    );

    publisher.show(&titled("Encoding audio track"));
    frame(&app);
    show_tip();
    // Another episode's row: the model is replaced (`RowPatch::Reset`), destroying the area.
    publisher.show(&titled_row("Show - 02.mkv", "Encoding audio track"));
    frame(&app);
    assert_eq!(
        tip_count(),
        0,
        "a row reset under a resting pointer hides the card"
    );

    // Under To do, a hovered row that is done is patched hidden (no reset): its area goes too.
    let todo = titled_row("Show - 02.mkv", "Encoding audio track");
    publisher.show(&todo);
    publisher.show_filter(Mode::Remux, QueueFilter::Todo);
    frame(&app);
    show_tip();
    let mut done = titled_row("Show - 02.mkv", "Encoding audio track");
    Arc::make_mut(&mut done.remux.rows)[0].bucket = Some(Bucket::Done);
    publisher.show(&done);
    frame(&app);
    assert_eq!(
        tip_count(),
        0,
        "a row patched hidden under a resting pointer hides the card"
    );

    // Another control's tooltip survives a patch that hides a row it does not belong to.
    publisher.show(&titled_row("Show - 02.mkv", "Encoding audio track"));
    frame(&app);
    hover_center_for_tip(&app, &only(&app, "Close window"));
    assert_eq!(tip_count(), 1, "the Close window tooltip shows");
    let mut done = titled_row("Show - 02.mkv", "Encoding audio track");
    Arc::make_mut(&mut done.remux.rows)[0].bucket = Some(Bucket::Done);
    publisher.show(&done);
    frame(&app);
    assert_eq!(
        tip_count(),
        1,
        "a row patched hidden keeps another control's tooltip"
    );

    // Two rows with the same status title: hiding one keeps the other's card, as the card's
    // owner is a row, not a text.
    let same_titles = |second_done: bool| {
        let mut state = titled_row("Show - 03.mkv", "Cancelled");
        let mut second = state.remux.rows[0].clone();
        second.id = "Show - 04.mkv".into();
        if second_done {
            second.bucket = Some(Bucket::Done);
        }
        Arc::make_mut(&mut state.remux.rows).push(second);
        state
    };
    publisher.show(&same_titles(false));
    frame(&app);
    hover_center_for_tip(
        &app,
        &ElementHandle::find_by_element_type_name(&app, "Ring")
            .next()
            .expect("the first row's Ring"),
    );
    assert_eq!(tip_count(), 1, "the first row's status tooltip shows");
    publisher.show(&same_titles(true));
    frame(&app);
    assert_eq!(
        tip_count(),
        1,
        "hiding a row with the same title keeps the hovered row's card"
    );

    // A reset of the shown mode's rows (another folder's) keeps another control's card.
    hover_center_for_tip(&app, &only(&app, "Close window"));
    assert_eq!(tip_count(), 1, "the Close window tooltip shows");
    publisher.show(&titled_row("Show - 05.mkv", "Encoding audio track"));
    frame(&app);
    assert_eq!(
        tip_count(),
        1,
        "a row reset keeps another control's tooltip"
    );

    // The other mode's reset keeps the shown mode's row card.
    let mut extract = titled_row("Show - 05.mkv", "Encoding audio track");
    hover_center_for_tip(
        &app,
        &ElementHandle::find_by_element_type_name(&app, "Ring")
            .next()
            .expect("the remux row's Ring"),
    );
    assert_eq!(tip_count(), 1, "the remux row's status tooltip shows");
    extract.extract.rows = Arc::new(vec![row("Other.mkv")]);
    extract.extract.empty = None;
    publisher.show(&extract);
    frame(&app);
    assert_eq!(
        tip_count(),
        1,
        "extract's row reset keeps the remux row's card"
    );

    // Disabled Run's tooltip goes when Run is enabled under a resting pointer.
    let mut disabled = titled("Encoding audio track");
    disabled.remux.controls.run_disabled = true;
    disabled.remux.controls.run_title = "Open a folder with episodes first".into();
    publisher.show(&disabled);
    publisher.show_filter(Mode::Remux, QueueFilter::All);
    frame(&app);
    hover_center_for_tip(&app, &only(&app, "Run remux"));
    assert_eq!(tip_count(), 1, "disabled Run shows why");
    publisher.show(&titled("Encoding audio track"));
    frame(&app);
    assert_eq!(
        tip_count(),
        0,
        "Run enabled under a resting pointer hides its disabled tooltip"
    );

    // The bar's chips go under 900px with the pointer resting on them (a window snapped narrower).
    let chips = ElementHandle::find_by_element_id(&app, "BottomBar::chip-block")
        .next()
        .expect("the bar's chips at 920px");
    hover_center_for_tip(&app, &chips);
    assert_eq!(tip_count(), 1, "the chips' tooltip shows");
    app.window().set_size(slint::LogicalSize::new(860.0, 640.0));
    frame(&app);
    assert_eq!(
        tip_count(),
        0,
        "the chips removed under a resting pointer hide their card"
    );
    app.hide().unwrap();
}

/// Hovering a subtitle rung's detail shows its tooltip (`Tip.owner == "rung"`), and publishing a
/// new ladder hides it under a resting pointer even while the Inspector stays shown.
#[test]
fn a_rung_tooltip_hides_when_a_new_ladder_is_published() {
    init_software_renderer();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(1100.0, 800.0));
    let publisher = SlintPublisher::new(&app);
    let mut state = ViewState::new(None);
    state.seq = 1;
    state.remux.rows = Arc::new(vec![row("Season 1/ep1.mkv")]);
    state.remux.empty = None;
    state.remux.inspector = Some(sample_view());
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);

    let tip = app.global::<crate::Tip>();
    let shown = ElementHandle::find_by_element_type_name(&app, "TipArea").any(|area| {
        hover_center_for_tip(&app, &area);
        tip.get_owner() == "rung" && tip.get_visible()
    });
    assert!(shown, "a found rung shows its detail on hover");

    // A new episode inspected stages a new ladder while the Inspector stays shown.
    state.seq += 1;
    let mut next = sample_view();
    next.id = "Season 1/ep2.mkv".into();
    state.remux.inspector = Some(next);
    publisher.show(&state);
    frame(&app);
    assert!(
        !tip.get_visible() && tip.get_owner().is_empty(),
        "publishing a new ladder hides a hovered rung's card under a resting pointer"
    );
    app.hide().unwrap();
}

/// Inspector crumbs (`crumbs:<mode>` and `out-crumbs:<mode>`) hide their tooltip under a resting
/// pointer when their area goes (empty path crumbs or cleared Inspector), in both Remux and
/// Extract modes.
#[test]
fn inspector_crumbs_tooltip_hides_when_area_goes() {
    init_software_renderer();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(1100.0, 800.0));
    let publisher = SlintPublisher::new(&app);
    let tip = app.global::<crate::Tip>();

    let mut state = ViewState::new(None);
    state.seq = 1;
    let mut view = sample_view();
    view.crumbs = vec!["media".into(), "Anime".into(), "ep1.mkv".into()];
    view.out_crumbs = Some(vec!["media".into(), "Out".into()]);
    state.remux.inspector = Some(view);
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);

    // Survival: changing only `out_crumbs` keeps the path crumbs card visible.
    hover_center_for_tip(&app, &only(&app, "media › Anime › ep1.mkv"));
    assert!(tip.get_visible() && tip.get_owner() == "crumbs:remux");
    state.seq += 1;
    let mut out_changed = sample_view();
    out_changed.crumbs = vec!["media".into(), "Anime".into(), "ep1.mkv".into()];
    out_changed.out_crumbs = Some(vec!["media".into(), "Out2".into()]);
    state.remux.inspector = Some(out_changed);
    publisher.show(&state);
    frame(&app);
    assert!(
        tip.get_visible() && tip.get_owner() == "crumbs:remux",
        "changing only output crumbs keeps the path crumbs card visible"
    );

    // Survival: changing path crumbs text while the area remains re-arms with the new path.
    state.seq += 1;
    let mut text_changed = sample_view();
    text_changed.crumbs = vec!["media".into(), "Anime".into(), "ep2.mkv".into()];
    text_changed.out_crumbs = Some(vec!["media".into(), "Out2".into()]);
    state.remux.inspector = Some(text_changed);
    publisher.show(&state);
    frame(&app);
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(600));
    frame(&app);
    assert!(
        tip.get_visible()
            && tip.get_owner() == "crumbs:remux"
            && tip.get_text() == "media › Anime › ep2.mkv",
        "changing path crumbs text keeps the surviving area's tooltip showing the new path"
    );

    // Emptying path crumbs while the Inspector stays shown destroys `Crumbs` and hides its card.
    state.seq += 1;
    let mut no_crumbs = sample_view();
    no_crumbs.crumbs.clear();
    no_crumbs.out_crumbs = Some(vec!["media".into(), "Out2".into()]);
    state.remux.inspector = Some(no_crumbs);
    publisher.show(&state);
    frame(&app);
    assert!(
        !tip.get_visible() && tip.get_owner().is_empty(),
        "emptying Inspector path crumbs hides their card under a resting pointer"
    );

    // Output folder crumbs (`out-crumbs:remux`) stay alive while shown and hide when cleared.
    hover_center_for_tip(&app, &only(&app, "media › Out2"));
    assert!(tip.get_visible() && tip.get_owner() == "out-crumbs:remux");
    state.seq += 1;
    state.remux.inspector = None;
    publisher.show(&state);
    frame(&app);
    assert!(
        !tip.get_visible() && tip.get_owner().is_empty(),
        "clearing the Remux Inspector hides its output-folder crumbs card"
    );

    // Clearing the Remux Inspector also hides its path crumbs card.
    state.seq += 1;
    let mut restored = sample_view();
    restored.crumbs = vec!["media".into(), "Other".into(), "ep2.mkv".into()];
    state.remux.inspector = Some(restored);
    publisher.show(&state);
    frame(&app);
    hover_center_for_tip(&app, &only(&app, "media › Other › ep2.mkv"));
    assert!(tip.get_visible() && tip.get_owner() == "crumbs:remux");
    state.seq += 1;
    state.remux.inspector = None;
    publisher.show(&state);
    frame(&app);
    assert!(
        !tip.get_visible() && tip.get_owner().is_empty(),
        "clearing the Remux Inspector hides its path crumbs card"
    );

    // Extract mode Inspector crumbs use `crumbs:extract` and hide when cleared.
    app.set_mode(Mode::Extract);
    state.seq += 1;
    let mut extract_view = sample_view();
    extract_view.crumbs = vec!["media".into(), "Extract".into(), "ep1.mkv".into()];
    state.extract.inspector = Some(extract_view);
    publisher.show(&state);
    frame(&app);
    hover_center_for_tip(&app, &only(&app, "media › Extract › ep1.mkv"));
    assert!(tip.get_visible() && tip.get_owner() == "crumbs:extract");
    state.seq += 1;
    state.extract.inspector = None;
    publisher.show(&state);
    frame(&app);
    assert!(
        !tip.get_visible() && tip.get_owner().is_empty(),
        "clearing the Extract Inspector hides its crumbs card"
    );
    app.hide().unwrap();
}

/// Queue header crumbs hide their tooltip under a resting pointer when `crumbs-end` becomes empty,
/// and keep it when a scan card shows over the list below while the header crumbs remain.
#[test]
fn queue_header_crumbs_tooltip_hides_when_crumbs_clear() {
    init_software_renderer();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let publisher = SlintPublisher::new(&app);
    let tip = app.global::<crate::Tip>();

    let mut state = ViewState::new(None);
    state.seq = 1;
    state.remux.rows = Arc::new(vec![row("ep1.mkv")]);
    state.remux.empty = None;
    state.remux.crumbs = vec!["media".into(), "Season 1".into()];
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);

    hover_center_for_tip(&app, &only(&app, "Season 1"));
    assert!(tip.get_visible() && tip.get_owner() == "head-crumbs:remux");

    // A scan card covers only the list, not the header: header crumbs keep their card.
    state.seq += 1;
    state.remux.scan = ScanView::Scanning {
        directory: "/media/Season 2".into(),
    };
    publisher.show(&state);
    frame(&app);
    assert!(
        tip.get_visible() && tip.get_owner() == "head-crumbs:remux",
        "showing a scan card keeps the surviving queue header crumbs card"
    );

    // Emptying crumbs removes the header crumbs area and hides its card under a resting pointer.
    state.seq += 1;
    state.remux.crumbs.clear();
    publisher.show(&state);
    frame(&app);
    assert!(
        !tip.get_visible() && tip.get_owner().is_empty(),
        "emptying queue header crumbs hides their card under a resting pointer"
    );
    app.hide().unwrap();
}

/// Showing a scan card over an existing queue hides a hovered row status tooltip under a resting
/// pointer before the rows reset.
#[test]
fn scan_card_over_existing_queue_hides_row_status_tooltip() {
    init_software_renderer();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let publisher = SlintPublisher::new(&app);
    let mut state = ViewState::new(None);
    state.seq = 1;
    state.remux.rows = Arc::new(vec![Row {
        status: ItemStatus::Processing,
        label: "Processing".into(),
        title: "Encoding audio track".into(),
        tone: Tone::Info,
        progress: Some(50.0),
        ..row("Show - 01.mkv")
    }]);
    state.remux.empty = None;
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);

    let ring = ElementHandle::find_by_element_type_name(&app, "Ring")
        .next()
        .expect("row status Ring");
    hover_center_for_tip(&app, &ring);
    let tip = app.global::<crate::Tip>();
    assert!(tip.get_visible() && tip.get_owner().starts_with("status:remux:"));

    // Scan card covers the existing rows without resetting them.
    state.seq += 1;
    state.remux.scan = ScanView::Scanning {
        directory: "/media/Next".into(),
    };
    publisher.show(&state);
    frame(&app);
    assert!(
        !tip.get_visible() && tip.get_owner().is_empty(),
        "showing a scan card over existing rows hides the row status card"
    );
    app.hide().unwrap();
}

/// Replacing the Library model (`show_rows` returning true) hides a hovered Library entry's
/// tooltip under a resting pointer.
#[test]
fn library_model_replacement_hides_library_tooltip() {
    init_software_renderer();
    let app = new_app();
    app.window().set_size(slint::LogicalSize::new(920.0, 640.0));
    let publisher = SlintPublisher::new(&app);
    let mut state = three_releases();
    state.seq = 1;
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);

    hover_center_for_tip(&app, &only(&app, "Show 44"));
    let tip = app.global::<crate::Tip>();
    assert!(tip.get_visible() && tip.get_owner() == "library:remux");

    // Different number of Library entries replaces the model (`show_rows` returns true).
    state.seq += 1;
    let other_rows = vec![row("other01.mkv")];
    state.remux.library = presentation::library(Some("/media/Other"), &other_rows);
    publisher.show(&state);
    frame(&app);
    assert!(
        !tip.get_visible() && tip.get_owner().is_empty(),
        "replacing the Library model hides a hovered Library entry's card"
    );
    app.hide().unwrap();
}

/// Pressing a control inside a tipped Field (such as its number box) hides the card and latches
/// `press-quiet` so small moves inside the Field keep it hidden until the pointer leaves and
/// re-enters; the child control still receives its press.
#[test]
fn field_number_box_press_latches_tooltip_until_pointer_leaves() {
    use slint::platform::WindowEvent;
    init_software_renderer();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    let publisher = SlintPublisher::new(&app);
    let mut state = ViewState::new(None);
    state.seq = 1;
    publisher.show(&state);
    app.show().unwrap();
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);

    let tip_count = || ElementHandle::find_by_element_type_name(&app, "TipCard").count();
    let workers = only(&app, "Workers");
    let center = hover_center_for_tip(&app, &workers);
    assert_eq!(tip_count(), 1, "Workers field tooltip shows on hover");

    // Pressing the number box hides the card (via winit's press path) and still focuses the field.
    press_left_at(&app, center);
    release_left_at(&app, center);
    frame(&app);
    assert_eq!(tip_count(), 0, "pressing the number box hides the card");
    assert_eq!(
        app.global::<Sheet>().get_focused(),
        "workers",
        "the number box still receives its press and takes focus"
    );

    // Moving 1 px inside the field keeps the card hidden after 600 ms.
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(center.x + 1.0, center.y),
    });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(600));
    frame(&app);
    assert_eq!(
        tip_count(),
        0,
        "moving 1 px inside the field keeps the card hidden after 600 ms"
    );

    // Leaving and re-entering re-arms the tooltip.
    hover_center_for_tip(&app, &workers);
    assert_eq!(
        tip_count(),
        1,
        "leaving and re-entering the field shows the card again"
    );
    app.hide().unwrap();
}

/// A card shown from a Field's label covers the control below it; moving the pointer onto the card
/// hides it at once and shows it again below the pointer once it rests there.
#[test]
fn the_pointer_moving_onto_a_field_tooltip_moves_it_below_the_pointer() {
    use slint::platform::WindowEvent;
    init_software_renderer();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    let publisher = SlintPublisher::new(&app);
    let mut state = ViewState::new(None);
    state.seq = 1;
    publisher.show(&state);
    app.show().unwrap();
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);

    let cards = || ElementHandle::find_by_element_type_name(&app, "TipCard").collect::<Vec<_>>();
    let workers = only(&app, "Workers");
    let (at, size) = (workers.absolute_position(), workers.size());
    hover_at(&app, slint::LogicalPosition::new(1.0, 1.0));
    // Rest on the label, about 12 px above the number box `only` finds.
    let label = slint::LogicalPosition::new(at.x + size.width / 2.0, at.y - 12.0);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: label });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    frame(&app);
    let shown = cards();
    assert_eq!(shown.len(), 1, "the label shows the Workers tooltip");
    let (card_at, card_size) = (shown[0].absolute_position(), shown[0].size());
    // Diagonally, so the re-anchor moves on both axes.
    let onto = slint::LogicalPosition::new(
        card_at.x + card_size.width / 2.0 + 20.0,
        card_at.y + card_size.height / 2.0,
    );
    assert!(
        onto.y > at.y && onto.y < at.y + size.height,
        "the card covers the number box (card centre {onto:?}, field {at:?} {size:?})"
    );

    // Onto the card, still inside the field: it hides at once, before the 100 ms stale timer.
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: onto });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    frame(&app);
    assert!(cards().is_empty(), "the pointer over the card hides it");

    // Resting there, it comes back after the show delay, anchored at the pointer, below the box.
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(450));
    frame(&app);
    assert!(cards().is_empty(), "the card waits for the show delay");
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(100));
    frame(&app);
    let back = cards();
    assert_eq!(back.len(), 1, "resting shows the card again");
    let tip = app.global::<crate::Tip>();
    assert_eq!(
        (tip.get_x(), tip.get_y()),
        (onto.x, onto.y),
        "the card is anchored where the pointer rests now"
    );
    assert!(
        back[0].absolute_position().y >= at.y + size.height,
        "the card shows again below the pointer, clear of the number box"
    );
    app.hide().unwrap();
}

/// A card hides only for a pointer inside it: just outside each of its edges, it stays at its
/// anchor. The area's report (`Tip.owner-x/y`) is set directly, since a pointer beside the card
/// leaves the Field, and put back on the real pointer before the 100 ms stale timer can hide it.
#[test]
fn a_tooltip_card_hides_only_for_a_pointer_inside_it() {
    use slint::platform::WindowEvent;
    init_software_renderer();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    let publisher = SlintPublisher::new(&app);
    let mut state = ViewState::new(None);
    state.seq = 1;
    publisher.show(&state);
    app.show().unwrap();
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);

    let workers = only(&app, "Workers");
    let (at, size) = (workers.absolute_position(), workers.size());
    hover_at(&app, slint::LogicalPosition::new(1.0, 1.0));
    let label = slint::LogicalPosition::new(at.x + size.width / 2.0, at.y - 12.0);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: label });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    frame(&app);
    let card = ElementHandle::find_by_element_type_name(&app, "TipCard")
        .next()
        .expect("the label shows the Workers tooltip");
    let (card_at, card_size) = (card.absolute_position(), card.size());
    let tip = app.global::<crate::Tip>();
    let anchor = (tip.get_x(), tip.get_y());
    let report = |x: f32, y: f32| {
        tip.set_owner_x(x);
        tip.set_owner_y(y);
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
        frame(&app);
    };
    let (mid_x, mid_y) = (
        card_at.x + card_size.width / 2.0,
        card_at.y + card_size.height / 2.0,
    );
    for (edge, x, y) in [
        ("left", card_at.x - 1.0, mid_y),
        ("right", card_at.x + card_size.width, mid_y),
        ("top", mid_x, card_at.y - 1.0),
        ("bottom", mid_x, card_at.y + card_size.height),
    ] {
        report(x, y);
        assert!(
            tip.get_visible() && (tip.get_x(), tip.get_y()) == anchor,
            "a pointer just past the card's {edge} edge keeps it at its anchor"
        );
        report(label.x, label.y);
    }
    // Sideways alone onto the left edge, so only `owner-x` changes.
    report(card_at.x - 1.0, mid_y);
    tip.set_owner_x(card_at.x);
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    frame(&app);
    assert!(
        !tip.get_visible(),
        "a pointer moving onto the card's left edge hides it"
    );

    // Up alone onto the top edge, so only `owner-y` changes: back on the label shows the card again.
    report(label.x, label.y);
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    frame(&app);
    assert!(
        tip.get_visible(),
        "resting on the label shows the card again"
    );
    let card = ElementHandle::find_by_element_type_name(&app, "TipCard")
        .next()
        .expect("the card again");
    let (card_at, card_size) = (card.absolute_position(), card.size());
    report(card_at.x + card_size.width / 2.0, card_at.y - 1.0);
    assert!(tip.get_visible(), "just above the card keeps it");
    tip.set_owner_y(card_at.y);
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    frame(&app);
    assert!(
        !tip.get_visible(),
        "a pointer moving onto the card's top edge hides it"
    );
    app.hide().unwrap();
}

/// A press that lands as the pointer first enters a tipped Field still latches it. winit's filter
/// sees the press before Slint flushes the buffered move into the Field, so an area entered while
/// the button is held latches too (`Tip.held`).
#[test]
fn a_press_on_first_entry_into_a_field_latches_its_tooltip() {
    use slint::platform::{PointerEventButton, WindowEvent};
    init_software_renderer();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    let publisher = SlintPublisher::new(&app);
    let mut state = ViewState::new(None);
    state.seq = 1;
    publisher.show(&state);
    app.show().unwrap();
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);

    let tip_count = || ElementHandle::find_by_element_type_name(&app, "TipCard").count();
    let workers = only(&app, "Workers");
    hover_at(&app, slint::LogicalPosition::new(1.0, 1.0));
    let (at, size) = (workers.absolute_position(), workers.size());
    let center = slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    // winit's order: the filter's press first, then the buffered move, then the press itself.
    crate::notify_window_press(&app);
    app.window()
        .dispatch_event(WindowEvent::PointerMoved { position: center });
    app.window().dispatch_event(WindowEvent::PointerPressed {
        position: center,
        button: PointerEventButton::Left,
    });
    release_left_at(&app, center);
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(600));
    frame(&app);
    assert_eq!(tip_count(), 0, "the press hid the card");
    // A move inside the Field re-shows the card unless the press latched it.
    app.window().dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(center.x + 1.0, center.y),
    });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(600));
    frame(&app);
    assert_eq!(tip_count(), 0, "the press latched the Field it entered");
    app.hide().unwrap();
}

/// A click released elsewhere latches no Field the pointer enters next, even when Slint flushes
/// the move into it after both the press and the release (one winit batch).
#[test]
fn a_click_elsewhere_does_not_latch_the_field_entered_next() {
    init_software_renderer();
    let app = new_app();
    app.window()
        .set_size(slint::LogicalSize::new(920.0, 1100.0));
    let publisher = SlintPublisher::new(&app);
    let mut state = ViewState::new(None);
    state.seq = 1;
    publisher.show(&state);
    app.show().unwrap();
    app.invoke_open_sheet(Mode::Remux, "".into());
    frame(&app);

    let tip_count = || ElementHandle::find_by_element_type_name(&app, "TipCard").count();
    let centre = |el: &ElementHandle| {
        let (at, size) = (el.absolute_position(), el.size());
        slint::LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0)
    };
    let (io, workers) = (
        centre(&only(&app, "Disk I/O")),
        centre(&only(&app, "Workers")),
    );
    hover_at(&app, io);
    press_left_at(&app, io);
    release_left_at(&app, io);
    app.window()
        .dispatch_event(slint::platform::WindowEvent::PointerMoved { position: workers });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(2));
    frame(&app);
    assert_eq!(
        tip_count(),
        1,
        "the Field entered after the click shows its card"
    );
    app.hide().unwrap();
}

/// At the 520px minimum window height, a failed row with a long multi-line tool error limits its
/// tooltip card to the room on the bigger side of the pointer (below near the top, above near the
/// bottom, bigger side in the middle), never covering the pointer or leaving the 8px window
/// margins, while keeping the full text in the accessible description and keeping short tips at
/// their usual spot and height.
#[test]
fn a_long_tooltip_card_limits_to_the_room_beside_the_pointer() {
    init_software_renderer();
    let app = new_app();
    let (win_w, win_h) = (920.0_f32, 520.0_f32);
    app.window().set_size(slint::LogicalSize::new(win_w, win_h));
    let publisher = SlintPublisher::new(&app);

    let mut long_error = String::from("ffmpeg failed (exit 1):\n");
    for i in 1..=40 {
        long_error.push_str(&format!(
            "[matroska @ 0x7f0000{i:02}] Non-monotonous DTS in output stream 0:1; previous: {i}000, current: {i}000\n"
        ));
    }

    let mut rows: Vec<Row> = (1..=20)
        .map(|i| row(&format!("Frieren - {i:02}.mkv")))
        .collect();
    rows[8].status = ItemStatus::Error;
    rows[8].label = "Failed".into();
    rows[8].tone = Tone::Err;
    rows[8].title = long_error.clone();
    rows[8].bucket = Some(Bucket::Failed);

    rows[9].label = "Waiting".into();
    rows[9].title = "Queued for remux".into();

    let mut state = ViewState::new(None);
    state.seq = 1;
    state.remux.title = "Frieren".into();
    state.remux.empty = None;
    state.remux.rows = Arc::new(rows);
    state.remux.controls.run_disabled = true;
    state.remux.controls.run_title = "Open a folder with episodes first".into();
    publisher.show(&state);
    app.show().unwrap();
    frame(&app);

    // Move `row_index`'s status element (`label`) to `target_y` by scrolling the queue list.
    let scroll_to = |row_index: i32, label: &str, target_y: f32| -> ElementHandle {
        if ElementHandle::find_by_accessible_label(&app, label)
            .next()
            .is_none()
        {
            app.invoke_reveal(Mode::Remux, row_index);
            frame(&app);
        }
        for _ in 0..4 {
            let el = only(&app, label);
            let center_y = el.absolute_position().y + el.size().height / 2.0;
            if (center_y - target_y).abs() <= 2.0 {
                return el;
            }
            app.set_remux_scroll(app.get_remux_scroll() + (target_y - center_y));
            frame(&app);
        }
        only(&app, label)
    };

    let card = || {
        ElementHandle::find_by_element_type_name(&app, "TipCard")
            .next()
            .expect("visible TipCard")
    };

    let tip_element = |id: &str| {
        ElementHandle::find_by_element_id(&app, id)
            .next()
            .unwrap_or_else(|| panic!("missing {id}"))
    };

    let check_bounds = |name: &str, p: slint::LogicalPosition, expect_below: bool| {
        let c = card();
        let (at, size) = (c.absolute_position(), c.size());
        // `ElementHandle::find_by_element_id` skips `visible: false` items; all four off-screen
        // probes must stay hidden so only `tip-text` paints inside the card.
        assert_eq!(
            ElementHandle::find_by_element_id(&app, "TipCard::line-probe").count(),
            0,
            "{name}: line-probe must stay hidden"
        );
        assert_eq!(
            ElementHandle::find_by_element_id(&app, "TipCard::tip-measure").count(),
            0,
            "{name}: tip-measure must stay hidden"
        );
        assert_eq!(
            ElementHandle::find_by_element_id(&app, "TipCard::fit-probe").count(),
            0,
            "{name}: fit-probe must stay hidden"
        );
        assert_eq!(
            ElementHandle::find_by_element_id(&app, "TipCard::fit-next-probe").count(),
            0,
            "{name}: fit-next-probe must stay hidden"
        );
        assert_eq!(
            ElementHandle::find_by_element_id(&app, "TipCard::tip-text").count(),
            1,
            "{name}: tip-text must be visible"
        );
        assert!(
            size.width <= 440.5,
            "{name}: card width {} must stay <= 440px",
            size.width
        );
        assert!(
            at.x >= 7.5 && at.x + size.width <= win_w - 7.5,
            "{name}: card horizontal [{}, {}] must stay within 8px of 0..{win_w}",
            at.x,
            at.x + size.width
        );
        assert!(
            at.y >= 8.0 && at.y + size.height <= win_h - 8.0,
            "{name}: card vertical [{}, {}] must stay within 8px of 0..{win_h}",
            at.y,
            at.y + size.height
        );
        let contains_pointer =
            p.x >= at.x && p.x < at.x + size.width && p.y >= at.y && p.y < at.y + size.height;
        assert!(
            !contains_pointer,
            "{name}: card ({at:?}, {size:?}) must not contain pointer {p:?}"
        );
        if expect_below {
            assert!(
                (at.y - (p.y + 24.0)).abs() <= 0.5,
                "{name}: card top {} must sit 24px below pointer.y {}",
                at.y,
                p.y
            );
        } else {
            assert!(
                ((at.y + size.height) - (p.y - 8.0)).abs() <= 0.5,
                "{name}: card bottom {} must sit 8px above pointer.y {}",
                at.y + size.height,
                p.y
            );
        }
        (at, size)
    };

    let room_below = |y: f32| win_h - 8.0 - (y + 24.0);
    let room_above = |y: f32| y - 16.0;

    // Measure unlimited n-line text heights (1..=32) once in a tall window; `l_hat` is `TipCard`'s
    // own 32-line probe advance (`measure_lines(32) / 32`).
    let tip = app.global::<crate::Tip>();
    app.window().set_size(slint::LogicalSize::new(win_w, 800.0));
    let mut line_heights = [0.0_f32; 33];
    for (n, slot) in line_heights.iter_mut().enumerate().skip(1) {
        let sample = std::iter::repeat_n("Ag", n).collect::<Vec<_>>().join("\n");
        tip.set_text(sample.into());
        tip.set_x(400.0);
        tip.set_y(50.0);
        tip.set_visible(true);
        frame(&app);
        *slot = tip_element("TipCard::tip-text").size().height;
    }
    tip.invoke_hide();
    app.window().set_size(slint::LogicalSize::new(win_w, win_h));
    frame(&app);
    let measure_lines = |count: usize| line_heights[count];
    let l_hat = measure_lines(32) / 32.0;
    assert!(
        l_hat > 10.0 && l_hat < 20.0,
        "measured 12px line height should be plausible, got {l_hat}"
    );
    let expected_limited_height = |side_room: f32| -> (usize, f32) {
        let text_room = side_room - 10.0;
        let n = (1..=32)
            .take_while(|&k| measure_lines(k) <= text_room)
            .last()
            .expect("at least one line fits in side_room");
        (n, measure_lines(n) + 10.0)
    };

    // Accessible description keeps the full error text; only the visible card is cut.
    let failed_top = scroll_to(8, "Failed", 185.0);
    assert_eq!(
        failed_top.accessible_description().as_deref(),
        Some(long_error.as_str()),
        "accessible description keeps the full multi-line error"
    );

    // 1. Near the top of the list (room below > room above): card goes below, limited.
    let p_top = hover_center_for_tip(&app, &failed_top);
    let top_room_below = room_below(p_top.y);
    assert!(
        top_room_below > room_above(p_top.y),
        "top position has more room below than above (y={})",
        p_top.y
    );
    let (top_at, top_size) = check_bounds("near top", p_top, true);
    let (top_n, top_expected_h) = expected_limited_height(top_room_below);
    assert!(
        (top_size.height - top_expected_h).abs() <= 0.5,
        "near top: limited card height {} should equal exact {top_n}-line height {top_expected_h}",
        top_size.height
    );

    // `uncover-if-covered` uses the limited height: just below the limited card stays visible,
    // while inside it hides.
    tip.set_owner_x(top_at.x + top_size.width / 2.0);
    tip.set_owner_y(top_at.y + top_size.height + 1.0);
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    frame(&app);
    assert!(
        tip.get_visible(),
        "a pointer past the limited card's bottom edge keeps it shown"
    );
    tip.set_owner_y(top_at.y + top_size.height - 1.0);
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    frame(&app);
    assert!(
        !tip.get_visible(),
        "a pointer inside the limited card hides it"
    );

    // 2a. Middle, comfortably above the 252px split (room below > room above): goes below, limited.
    let failed_mid_hi = scroll_to(8, "Failed", 244.0);
    let p_mid_hi = hover_center_for_tip(&app, &failed_mid_hi);
    let mid_hi_room = room_below(p_mid_hi.y);
    assert!(
        mid_hi_room > room_above(p_mid_hi.y),
        "upper-middle position has more room below (y={})",
        p_mid_hi.y
    );
    let (_, mid_hi_size) = check_bounds("middle (below bigger)", p_mid_hi, true);
    let (mid_hi_n, mid_hi_expected_h) = expected_limited_height(mid_hi_room);
    assert!(
        (mid_hi_size.height - mid_hi_expected_h).abs() <= 0.5,
        "middle (below bigger): limited card height {} should equal exact {mid_hi_n}-line height {mid_hi_expected_h}",
        mid_hi_size.height
    );

    // 2b. Middle, comfortably below the 252px split (room above > room below): goes above, limited.
    let failed_mid_lo = scroll_to(8, "Failed", 260.0);
    let p_mid_lo = hover_center_for_tip(&app, &failed_mid_lo);
    let mid_lo_room = room_above(p_mid_lo.y);
    assert!(
        mid_lo_room > room_below(p_mid_lo.y),
        "lower-middle position has more room above (y={})",
        p_mid_lo.y
    );
    let (_, mid_lo_size) = check_bounds("middle (above bigger)", p_mid_lo, false);
    let (mid_lo_n, mid_lo_expected_h) = expected_limited_height(mid_lo_room);
    assert!(
        (mid_lo_size.height - mid_lo_expected_h).abs() <= 0.5,
        "middle (above bigger): limited card height {} should equal exact {mid_lo_n}-line height {mid_lo_expected_h}",
        mid_lo_size.height
    );

    // 3. Near the bottom of the list (room above > room below): card goes above, limited.
    let failed_bot = scroll_to(8, "Failed", 425.0);
    let p_bot = hover_center_for_tip(&app, &failed_bot);
    let bot_room_above = room_above(p_bot.y);
    assert!(
        bot_room_above > room_below(p_bot.y),
        "bottom position has more room above (y={})",
        p_bot.y
    );
    let (_, bot_size) = check_bounds("near bottom", p_bot, false);
    let (bot_n, bot_expected_h) = expected_limited_height(bot_room_above);
    assert!(
        (bot_size.height - bot_expected_h).abs() <= 0.5,
        "near bottom: limited card height {} should equal exact {bot_n}-line height {bot_expected_h}",
        bot_size.height
    );

    // 4. Short tip in the same 520px window: even in the lower half (where room above > room
    // below), a short tip that fits below stays below at its single-line text height + 10px
    // padding; near the bottom edge it flips above at the same height.
    let short_mid = scroll_to(9, "Waiting", 350.0);
    let p_short = hover_center_for_tip(&app, &short_mid);
    assert!(
        room_above(p_short.y) > room_below(p_short.y),
        "short tip sits in the lower half where above has more room (y={})",
        p_short.y
    );
    let (_, short_size) = check_bounds("short tip below", p_short, true);
    let short_text_h = tip_element("TipCard::tip-text").size().height;
    assert!(
        short_text_h <= l_hat + 1.5,
        "short tip text should be one line (got {short_text_h}, l_hat={l_hat})"
    );
    assert!(
        (short_size.height - (short_text_h + 10.0)).abs() <= 0.5,
        "short tip height {} should equal single-line text ({short_text_h}) + 10px padding",
        short_size.height
    );

    let run = only(&app, "Run remux");
    let p_run = hover_center_for_tip(&app, &run);
    let (_, run_size) = check_bounds("short tip flipped above", p_run, false);
    assert!(
        (run_size.height - short_size.height).abs() <= 0.5,
        "flipped short tip height {} should equal the measured single-line card height {}",
        run_size.height,
        short_size.height
    );

    // 5. Exact-fit boundary checks derived from `l_hat` and `measure_lines`.

    // 5a/5b. Find an `n` placed below where `h_n - 0.3 >= n * l_hat`, so at `text_room = h_n - 0.3`
    // `floor(text_room / l_hat)` still equals `n` while `n` lines do not fit, exercising the
    // `raw-lines - 1` branch.
    let (n_over, h_over) = (15..=29)
        .filter_map(|n| {
            let h_n = measure_lines(n);
            let y_tight = win_h - 8.0 - 24.0 - (h_n + 10.0) + 0.3;
            let tight_room = room_below(y_tight) - 10.0;
            if y_tight >= 20.0
                && room_below(y_tight) > room_above(y_tight)
                && (tight_room / l_hat).floor() as usize == n
                && tight_room < h_n
            {
                Some((n, h_n))
            } else {
                None
            }
        })
        .next()
        .expect("font must have an n in 15..=29 where floor((h_n - 0.3) / l_hat) == n");
    let h_over_minus_1 = measure_lines(n_over - 1);

    // 5a. Text room equals `h_over` exactly: card must show all `n_over` lines (`h_over + 10px`).
    let y_exact = win_h - 8.0 - 24.0 - (h_over + 10.0);
    assert!(
        room_below(y_exact) > room_above(y_exact),
        "exact {n_over}-line boundary has more room below (y={y_exact})"
    );
    tip.set_text(long_error.clone().into());
    tip.set_x(400.0);
    tip.set_y(y_exact);
    tip.set_visible(true);
    frame(&app);
    let (_, exact_size) = check_bounds(
        "exact n-line fit",
        slint::LogicalPosition::new(400.0, y_exact),
        true,
    );
    assert!(
        (exact_size.height - (h_over + 10.0)).abs() <= 0.5,
        "exact {n_over}-line boundary: height {} must equal {h_over} + 10px",
        exact_size.height
    );

    // 5b. Text room is 0.3px less than `h_over`: `floor(text_room / l_hat) == n_over` yet `n_over`
    // lines overflow, so the `raw-lines - 1` branch must drop to `n_over - 1` lines.
    let y_tight = y_exact + 0.3;
    let tight_text_room = room_below(y_tight) - 10.0;
    assert_eq!(
        (tight_text_room / l_hat).floor() as usize,
        n_over,
        "5b premise: floor({tight_text_room} / {l_hat}) must still equal {n_over}"
    );
    assert!(
        tight_text_room < h_over,
        "5b premise: {tight_text_room} must be strictly less than {h_over}"
    );
    assert!(
        room_below(y_tight) > room_above(y_tight),
        "0.3px-under boundary still has more room below (y={y_tight})"
    );
    tip.set_y(y_tight);
    frame(&app);
    let (_, tight_size) = check_bounds(
        "0.3px under n-line fit",
        slint::LogicalPosition::new(400.0, y_tight),
        true,
    );
    assert!(
        (tight_size.height - (h_over_minus_1 + 10.0)).abs() <= 0.5,
        "0.3px-under boundary: height {} must drop to {} + 10px ({} lines)",
        tight_size.height,
        h_over_minus_1,
        n_over - 1
    );

    // 5c. Find an `n` placed above where `h_n < n * l_hat`, so `floor(h_n / l_hat) == n - 1` while
    // `n` lines fit, exercising the `raw-lines + 1` branch (`fit-next-probe`).
    let (n_under, h_under) = (15..=29)
        .filter_map(|n| {
            let h_n = measure_lines(n);
            let y_above = 16.0 + h_n + 10.0;
            if y_above <= win_h - 20.0
                && room_above(y_above - 0.3) > room_below(y_above - 0.3)
                && h_n < n as f32 * l_hat
            {
                Some((n, h_n))
            } else {
                None
            }
        })
        .next()
        .expect("font must have an n in 15..=29 where h_n < n * l_hat");
    let h_under_minus_1 = measure_lines(n_under - 1);
    assert_eq!(
        (h_under / l_hat).floor() as usize,
        n_under - 1,
        "5c premise: floor({h_under} / {l_hat}) must equal {}",
        n_under - 1
    );

    let y_plus_exact = 16.0 + h_under + 10.0;
    assert!(
        room_above(y_plus_exact) > room_below(y_plus_exact),
        "exact {n_under}-line above boundary has more room above (y={y_plus_exact})"
    );
    tip.set_text(long_error.clone().into());
    tip.set_x(400.0);
    tip.set_y(y_plus_exact);
    tip.set_visible(true);
    frame(&app);
    let (_, plus_exact_size) = check_bounds(
        "exact raw-lines+1 fit",
        slint::LogicalPosition::new(400.0, y_plus_exact),
        false,
    );
    assert!(
        (plus_exact_size.height - (h_under + 10.0)).abs() <= 0.5,
        "exact {n_under}-line above boundary: height {} must equal {h_under} + 10px",
        plus_exact_size.height
    );

    let y_plus_tight = y_plus_exact - 0.3;
    assert!(
        room_above(y_plus_tight) > room_below(y_plus_tight),
        "0.3px-tighter above boundary still has more room above (y={y_plus_tight})"
    );
    tip.set_y(y_plus_tight);
    frame(&app);
    let (_, plus_tight_size) = check_bounds(
        "0.3px under raw-lines+1 fit",
        slint::LogicalPosition::new(400.0, y_plus_tight),
        false,
    );
    assert!(
        (plus_tight_size.height - (h_under_minus_1 + 10.0)).abs() <= 0.5,
        "0.3px-tighter above boundary: height {} must drop to {} + 10px ({} lines)",
        plus_tight_size.height,
        h_under_minus_1,
        n_under - 1
    );

    // 6. Degenerate window height (< pad-y + 1 line): `max(1, ...)` still caps to 1 line instead
    // of passing 0 (unlimited) to `Text.max-lines`.
    app.window().set_size(slint::LogicalSize::new(win_w, 60.0));
    tip.set_text(long_error.into());
    tip.set_x(400.0);
    tip.set_y(30.0);
    tip.set_visible(true);
    frame(&app);
    let tiny = card();
    assert!(
        (tiny.size().height - (short_text_h + 10.0)).abs() <= 0.5,
        "tiny window caps limited card to 1 line ({} + 10px), got {}",
        short_text_h,
        tiny.size().height
    );

    app.hide().unwrap();
}

/// The bottom bar is as tall as the 40px Run / Stop button and its padding, not its layout's
/// preferred height, so a clock tick or a telemetry sample never lays the queue out again
/// (`BottomBar.control-height`). Everything else in the bar must fit in that band: checked at the
/// widths where the bar changes (the chips from 900px, the sparklines from 1100px).
#[test]
fn the_bottom_bars_contents_fit_its_fixed_height() {
    init_software_renderer();
    let app = new_app();
    let mut state = ViewState::new(None);
    state.seq = 1;
    state.remux.count_text = "1000 episodes".into();
    state.remux.clock = "12:34 elapsed".into();
    apply(&app, &state);
    app.set_telemetry(mkv_anime_batch_ui::Telemetry {
        cpu: "37%".into(),
        ram: "412 MB".into(),
        disk: "48.2 MB/s".into(),
        cpu_line: "M0 10 L64 10".into(),
        ram_line: "M0 10 L64 10".into(),
        disk_line: "M0 10 L64 10".into(),
    });
    app.set_remux_log_badge(mkv_anime_batch_ui::LogBadge {
        count: "3".into(),
        description: "3 errors".into(),
    });
    app.show().unwrap();
    // Only texts are checked: they are the tallest contents (two lines in a telemetry item); the
    // sparklines (20px), the chips block and the Log toggle are shorter.
    for width in [760.0, 920.0, 1200.0] {
        app.window().set_size(slint::LogicalSize::new(width, 640.0));
        frame(&app);
        let bar = ElementHandle::find_by_element_type_name(&app, "BottomBar")
            .next()
            .expect("the bottom bar");
        let top = bar.absolute_position().y;
        assert_eq!(
            bar.size().height,
            9.0 + 40.0 + 8.0,
            "the bar's height at {width}px"
        );
        let texts = bar.query_descendants().match_type_name("Text").find_all();
        assert!(texts.len() >= 8, "the bar's texts at {width}px");
        for text in texts {
            let y = text.absolute_position().y - top;
            let bottom = y + text.size().height;
            assert!(
                y >= 9.0 - 0.5 && bottom <= 49.0 + 0.5,
                "{:?} spans {y}..{bottom} at {width}px, outside the bar's 9..49 band",
                text.accessible_label()
            );
        }
    }
    app.hide().unwrap();
}

/// Each mode's filter chip counts come from its own published counts (`queue::map_counts`).
#[test]
fn each_mode_publishes_its_own_chip_counts() {
    i_slint_backend_testing::init_no_event_loop();
    let app = new_app();
    let mut state = ViewState::new(None);
    state.remux.filters.all = 3;
    state.extract.filters.all = 9;
    state.extract.filters.todo = 5;
    state.extract.filters.done = 2;
    state.extract.filters.failed = 2;
    apply(&app, &state);
    let (remux, extract) = (app.get_remux_counts(), app.get_extract_counts());
    assert_eq!((remux.all, remux.failed), (3, 0));
    assert_eq!(
        (extract.all, extract.todo, extract.done, extract.failed),
        (9, 5, 2, 2)
    );
}
