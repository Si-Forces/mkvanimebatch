use super::*;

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

    for id in &expected_ids {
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

    for id in expected_ids.iter().rev() {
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
    let extract_scroll = app.get_extract_scroll();
    app.set_sheet_open(true);
    mock_elapsed_time(Duration::from_millis(16));
    press_mod_tab(&app, Key::Shift); // Done wraps to Clear inspection cache…
    press(&app, &[Key::Return]);
    mock_elapsed_time(Duration::from_millis(16));
    assert!(app.get_dialog_open());
    assert_eq!(app.get_extract_scroll(), extract_scroll);
    press(&app, &[Key::Tab, Key::Backtab, Key::Return]);
    mock_elapsed_time(Duration::from_millis(16));
    assert!(!app.get_dialog_open());
    press(&app, &[Key::Tab, Key::Backtab, Key::Return]);
    assert!(!app.get_sheet_open());

    // Status card replacing the list skips hidden episode rows while keeping the card action reachable.
    use std::sync::atomic::{AtomicUsize, Ordering};
    let open_folder_clicks = Arc::new(AtomicUsize::new(0));
    let clicks = Arc::clone(&open_folder_clicks);
    app.on_open_folder(move || {
        clicks.fetch_add(1, Ordering::Relaxed);
    });
    rt.block_on(core.dispatch(Intent::ScanDirectory {
        mode: PipelineMode::Extract,
        path: "/missing".into(),
        no_cache: false,
    }))
    .unwrap();
    flush();
    assert!(app.get_extract_head().card_shown);
    focus_window_root(&app);
    press_mod_tab(&app, Key::Shift); // Log
    press_mod_tab(&app, Key::Shift); // Choose another folder… (status card)
    press(&app, &[Key::Return]);
    assert_eq!(
        open_folder_clicks.load(Ordering::Relaxed),
        1,
        "expected Shift+Tab from Log to activate status card action"
    );
    press_mod_tab(&app, Key::Shift); // Open folder… (sidebar) — skipped hidden queue rows
    press(&app, &[Key::Return]);
    assert_eq!(
        open_folder_clicks.load(Ordering::Relaxed),
        2,
        "expected second Shift+Tab to activate sidebar Open folder…"
    );
    press(&app, &[Key::Tab, Key::Return]); // forward back to Choose another folder…
    assert_eq!(
        open_folder_clicks.load(Ordering::Relaxed),
        3,
        "expected Tab from sidebar Open folder… to activate status card action"
    );
    press(&app, &[Key::Tab, Key::Return]); // directly to Log
    assert!(app.get_log_open());
}

fn click(app: &App, label: &str) {
    ElementHandle::find_by_accessible_label(app, label)
        .next()
        .unwrap_or_else(|| panic!("missing {label}"))
        .mock_single_click(slint::platform::PointerEventButton::Left);
    mock_elapsed_time(Duration::from_millis(16));
}

fn episode_list(app: &App) -> ElementHandle {
    let pane = match app.get_mode() {
        Mode::Remux => "App::remux-pane",
        Mode::Extract => "App::extract-pane",
    };
    ElementHandle::find_by_element_id(app, pane)
        .next()
        .unwrap()
        .query_descendants()
        .match_id("QueuePane::list")
        .find_first()
        .unwrap()
}

fn assert_episode_visible(list: &ElementHandle, name: &str) {
    let episode = list
        .query_descendants()
        .match_accessible_role(i_slint_backend_testing::AccessibleRole::Button)
        .match_accessible_label(name)
        .find_first()
        .expect("episode name button");
    let top = episode.absolute_position().y - list.absolute_position().y;
    assert!(
        episode.size().height > 0.
            && top >= -0.01
            && top + episode.size().height <= list.size().height + 0.01,
        "{name} is clipped: top {top}, height {}, list height {}",
        episode.size().height,
        list.size().height
    );
}

fn long_folder() -> String {
    let title = "Anime Season Collection 1080p BluRay x264 ".repeat(6);
    format!("/media/{}", title.trim_end())
}

#[test]
fn long_folder_title_keeps_episodes_visible_and_scrollable_on_open() {
    let remux = long_folder();
    let extract = remux.replace(' ', "_");
    let inspector = FakeInspector::default();
    for path in [&remux, &extract] {
        inspector
            .manifests
            .lock()
            .unwrap()
            .insert(path.clone(), season_manifest(16, 8));
    }
    let (rt, app, core, publisher) = harness(inspector, FakeLauncher::default());
    app.show().unwrap();
    for (mode, pipeline, path, height) in [
        (Mode::Remux, PipelineMode::Remux, remux, 520.),
        (Mode::Extract, PipelineMode::Extract, extract, 480.),
    ] {
        app.set_mode(mode);
        app.window().set_size(slint::LogicalSize::new(760., height));
        rt.block_on(core.dispatch(Intent::ScanDirectory {
            mode: pipeline,
            path,
            no_cache: false,
        }))
        .unwrap();
        publisher.flush();
        mock_elapsed_time(Duration::from_millis(16));
        let list = episode_list(&app);
        assert_episode_visible(&list, "Show 01.mkv");
        list.scroll(0., -2000.);
        mock_elapsed_time(Duration::from_secs(1));
        assert_episode_visible(&list, "Show 16.mkv");
    }
}

#[test]
fn shrinking_a_long_title_keeps_focus_until_the_user_scrolls_away() {
    let path = long_folder();
    let inspector = FakeInspector::default();
    inspector
        .manifests
        .lock()
        .unwrap()
        .insert(path.clone(), season_manifest(30, 10));
    let (rt, app, core, publisher) = harness(inspector, FakeLauncher::default());
    rt.block_on(core.dispatch(Intent::ScanDirectory {
        mode: PipelineMode::Remux,
        path,
        no_cache: false,
    }))
    .unwrap();
    publisher.flush();
    app.show().unwrap();
    let resize = |width, height| {
        app.window()
            .set_size(slint::LogicalSize::new(width, height));
        mock_elapsed_time(Duration::from_millis(16));
    };
    resize(920., 640.);
    focus_above_remux_queue(&app, false);
    press(&app, &[Key::Tab; 13]); // Episode four's checkbox, below the smaller viewport.
    let list = episode_list(&app);
    // Shrinking while inactive must keep the full focused episode visible on return.
    app.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(false));
    mock_elapsed_time(Duration::from_millis(16));
    resize(760., 480.);
    app.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    mock_elapsed_time(Duration::from_millis(16));
    assert_episode_visible(&list, "Show 04.mkv");
    press(&app, &[Key::Tab, Key::Return]); // Move to episode four's name and inspect it.
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    assert_eq!(app.get_remux_inspector().id, "ep04");

    // The Fluent scrollbar handles wheel events separately from the list body.
    list.query_descendants()
        .match_id("ScrollView::vertical-bar")
        .find_first()
        .expect("episode scrollbar")
        .scroll(0., -2000.);
    mock_elapsed_time(Duration::from_secs(1));
    assert_episode_visible(&list, "Show 30.mkv");
    // Resizing while the window is inactive must keep the scrolled browsing position.
    app.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(false));
    mock_elapsed_time(Duration::from_millis(16));
    resize(760., 520.);
    assert_episode_visible(&list, "Show 30.mkv");
    app.window()
        .dispatch_event(WindowEvent::WindowActiveChanged(true));
    mock_elapsed_time(Duration::from_millis(16));
    press(&app, &[Key::Tab, Key::Tab, Key::Tab, Key::Tab, Key::Return]);
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    assert_eq!(app.get_remux_inspector().id, "ep05");
    assert_episode_visible(&list, "Show 05.mkv");

    // Scrolling a tall release heading off the top edge over the scrollbar must
    // still park focus even when Slint's average-height offset moves oppositely.
    app.invoke_reveal(Mode::Remux, 29);
    mock_elapsed_time(Duration::from_millis(16));
    app.invoke_reveal(Mode::Remux, 20);
    mock_elapsed_time(Duration::from_millis(16));
    click(&app, "Show 21.mkv");
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    assert_eq!(app.get_remux_inspector().id, "ep21");
    list.query_descendants()
        .match_id("ScrollView::vertical-bar")
        .find_first()
        .expect("episode scrollbar")
        .scroll(0., -92.);
    mock_elapsed_time(Duration::from_secs(1));
    assert!(
        list.query_descendants()
            .match_accessible_label("Show 21.mkv")
            .find_first()
            .is_none(),
        "expected Show 21.mkv to scroll out of view"
    );
    resize(760., 480.);
    assert!(
        list.query_descendants()
            .match_accessible_label("Show 21.mkv")
            .find_first()
            .is_none(),
        "resize snapped back to Show 21.mkv after scrolling its heading out of view"
    );
    press(&app, &[Key::Tab, Key::Tab, Key::Tab, Key::Tab, Key::Return]);
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    assert_eq!(app.get_remux_inspector().id, "ep22");
    assert_episode_visible(&list, "Show 22.mkv");
}

#[test]
fn escape_dismisses_the_full_folder_name_before_the_log() {
    let path = long_folder();
    let inspector = FakeInspector::default().with(&path, &["ep01", "ep02"]);
    let (rt, app, core, publisher) = harness(inspector, FakeLauncher::default());
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(760., 480.));
    for (path, failed) in [
        (path.clone(), false),
        (path.replace("/media/", "/other/"), true),
    ] {
        rt.block_on(core.dispatch(Intent::ScanDirectory {
            mode: PipelineMode::Remux,
            path,
            no_cache: false,
        }))
        .unwrap();
        publisher.flush();
        focus_window_root(&app);
        press(&app, &[Key::Tab; 9]); // Library root
        if failed {
            // The previous Library and the failed scan happen to have the same basename.
            for _ in 0..app.get_presets().row_count() + 2 {
                press(&app, &[Key::Tab]);
            }
        }
        mock_elapsed_time(Duration::from_millis(16));
        app.set_log_open(true);
        press(&app, &[Key::Escape]);
        assert!(
            app.get_log_open(),
            "expected title tooltip for failed={failed}"
        );
        press(&app, &[Key::Escape]);
        assert!(!app.get_log_open());

        if !failed {
            // Leaving the focused Library for an empty one must release its tooltip.
            press(&app, &[Key::Backtab, Key::Tab]);
            click(&app, "Extract");
            click(&app, "Remux");
            app.set_log_open(true);
            press(&app, &[Key::Escape]);
            assert!(!app.get_log_open());
        }
    }

    // Once the failed scan's title fits, Tab still continues to Choose another folder.
    app.window().set_size(slint::LogicalSize::new(1250., 750.));
    mock_elapsed_time(Duration::from_millis(16));
    let opened = std::rc::Rc::new(std::cell::Cell::new(false));
    let clicked = opened.clone();
    app.on_open_folder(move || clicked.set(true));
    press(&app, &[Key::Tab, Key::Return]);
    assert!(opened.get());
}

#[test]
fn reordering_across_releases_keeps_the_visible_move_button_active() {
    let path = long_folder();
    let inspector = FakeInspector::default();
    inspector
        .manifests
        .lock()
        .unwrap()
        .insert(path.clone(), season_manifest(18, 3));
    let (rt, app, core, publisher) = harness(inspector, FakeLauncher::default());
    rt.block_on(core.dispatch(Intent::ScanDirectory {
        mode: PipelineMode::Remux,
        path,
        no_cache: false,
    }))
    .unwrap();
    publisher.flush();
    app.show().unwrap();
    app.window().set_size(slint::LogicalSize::new(760., 480.));
    mock_elapsed_time(Duration::from_millis(16));
    focus_above_remux_queue(&app, false);
    press(&app, &[Key::Tab; 12]); // Move down on the last episode of the first release.
    let list = episode_list(&app);
    assert_episode_visible(&list, "Show 03.mkv");
    let move_row = |index| {
        press(&app, &[Key::Return]);
        rt.block_on(core.state()).unwrap();
        publisher.flush();
        mock_elapsed_time(Duration::from_millis(16));
        app.get_remux_rows().row_data(index).unwrap().id
    };
    assert_eq!(move_row(2), "ep04");
    assert_episode_visible(&list, "Show 04.mkv");
    // Reverse at the minimum size too, then confirm moving back up from the next release.
    assert_eq!(move_row(2), "ep03");
    assert_episode_visible(&list, "Show 03.mkv");

    // Focus Move up on ep04 (index 3) and swap it up across the release boundary.
    press(&app, &[Key::Tab, Key::Tab, Key::Tab]);
    assert_episode_visible(&list, "Show 04.mkv");
    assert_eq!(move_row(3), "ep03");
    assert_episode_visible(&list, "Show 03.mkv");

    // Larger viewport: scrolling slightly while the focused button stays visible keeps it active.
    app.window().set_size(slint::LogicalSize::new(920., 640.));
    mock_elapsed_time(Duration::from_millis(16));
    assert_eq!(move_row(3), "ep04");
    focus_above_remux_queue(&app, false);
    press(&app, &[Key::Tab; 12]);
    assert_eq!(move_row(2), "ep04");
    list.scroll(0., -150.);
    mock_elapsed_time(Duration::from_secs(1));
    assert_episode_visible(&list, "Show 04.mkv");
    assert_eq!(move_row(2), "ep03");
}

#[test]
fn filter_clicks_keep_the_episode_anchor_on_screen_and_while_browsing() {
    let (rt, app, core, publisher) =
        launch_remux_with_done_episodes(30, 10, &["ep05", "ep06", "ep19"], true);
    app.window().set_size(slint::LogicalSize::new(920., 640.));
    app.invoke_set_filter(QueueFilter::Done);
    publisher.flush();
    mock_elapsed_time(Duration::from_millis(16));
    focus_above_remux_queue(&app, false);
    press(&app, &[Key::Tab; 2]); // Name of episode five, currently first.

    // Inserting four rows above the focused episode moves it down the screen.
    click(&app, "All 30");
    publisher.flush();
    mock_elapsed_time(Duration::from_millis(16));
    let list = episode_list(&app);
    list.scroll(0., -90.);
    mock_elapsed_time(Duration::from_secs(1));
    assert_episode_visible(&list, "Show 05.mkv");
    press(&app, &[Key::Return]);
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    assert_eq!(app.get_remux_inspector().id, "ep05");

    // Return to Done after scrolling away. Tab resumes from episode five.
    list.scroll(0., -2000.);
    mock_elapsed_time(Duration::from_secs(1));
    click(&app, "Done 3");
    publisher.flush();
    mock_elapsed_time(Duration::from_millis(16));
    press(&app, &[Key::Tab, Key::Tab, Key::Return]);
    rt.block_on(core.state()).unwrap();
    publisher.flush();
    assert_eq!(app.get_remux_inspector().id, "ep06");
}
