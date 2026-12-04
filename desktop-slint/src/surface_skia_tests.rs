//! Real-window Skia OpenGL regression test for #254 (filter chips overlap after `set_surface`
//! clears the text layout cache without dirtying dependents).
//!
//! Lives in the binary crate so it exercises `main::watch_start`'s real `Surface.epoch` bump
//! instead of bumping from a test-only notifier. Ignored in CI (needs a display and OpenGL).
//! Run alone so winit + skia-opengl does not clash with `ui_tests`' testing backend:
//! `cargo test -p mkv-anime-batch-slint surface_skia -- --ignored --test-threads=1 --nocapture`

use crate::renderer::GpuStart;
use crate::watch_start;
use i_slint_core::accessibility::AccessibleStringProperty;
use i_slint_core::items::{ComplexText, ItemRc, Orientation, SimpleText};
use i_slint_core::window::WindowInner;
use mkv_anime_batch_slint_ui::{App, QueueCounts, QueueFilter, QueueHead, Surface, Theme};
use slint::{ComponentHandle, LogicalSize, SharedString, Timer, TimerMode};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

/// `.list-tools` `FlexboxLayout` spacing in `desktop-slint/ui/queue.slint`.
const CHIP_SPACING: f32 = 6.0;
/// `Chip` inner horizontal spacing (4px) + horizontal padding (24px) in `queue.slint`.
const CHIP_CHROME_W: f32 = 28.0;
const TOLERANCE: f32 = 1.0;
/// The >=1180px layout (220px sidebar, 320px Inspector). Needs a work area of at least 1200x660
/// logical px (1500x825 physical at 125%): a window manager that clamps it makes step 3 time out.
const WIDE_SIZE: LogicalSize = LogicalSize {
    width: 1200.0,
    height: 660.0,
};
const NARROW_SIZE: LogicalSize = LogicalSize {
    width: 760.0,
    height: 520.0,
};

#[derive(Debug, Clone)]
struct ChipGeom {
    label: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    expected_w: f32,
}

fn window_matches_size(app: &App, want: LogicalSize) -> bool {
    let scale = app.window().scale_factor();
    let got = app.window().size().to_logical(scale);
    (got.width - want.width).abs() <= TOLERANCE && (got.height - want.height).abs() <= TOLERANCE
}

/// Finds the single visible item with `label`. The hidden extract pane is clipped even when
/// it contains controls with the same labels.
fn find_visible_item(root: &ItemRc, label: &str) -> Result<ItemRc, String> {
    let mut matches = Vec::new();
    fn walk(item: ItemRc, label: &str, matches: &mut Vec<ItemRc>) {
        if item
            .accessible_string_property(AccessibleStringProperty::Label)
            .as_deref()
            == Some(label)
            && item.is_visible()
        {
            let geom = item.geometry();
            if geom.width() > 0.0 && geom.height() > 0.0 {
                matches.push(item.clone());
            }
        }
        let mut child = item.first_child();
        while let Some(c) = child {
            let next = c.next_sibling();
            walk(c, label, matches);
            child = next;
        }
    }
    walk(root.clone(), label, &mut matches);
    match matches.len() {
        1 => Ok(matches.pop().unwrap()),
        n => Err(format!(
            "expected 1 visible item labelled {label:?}, found {n}"
        )),
    }
}

/// Walks only `chip`'s subtree (rather than rect containment, which rejects a stale chip's
/// overflowing text) and requires exactly one visible matching `Text`.
fn live_text_preferred_width(
    chip: &ItemRc,
    chip_label: &str,
    text: &str,
    adapter: &Rc<dyn i_slint_core::window::WindowAdapter>,
) -> Result<f32, String> {
    let mut matches = Vec::new();
    fn walk(
        item: ItemRc,
        needle: &str,
        adapter: &Rc<dyn i_slint_core::window::WindowAdapter>,
        matches: &mut Vec<f32>,
    ) {
        let content = item
            .downcast::<SimpleText>()
            .map(|t| t.as_pin_ref().text())
            .or_else(|| {
                item.downcast::<ComplexText>()
                    .map(|t| t.as_pin_ref().text())
            });
        if content.as_deref() == Some(needle) && item.is_visible() {
            let geom = item.geometry();
            if geom.width() > 0.0 && geom.height() > 0.0 {
                let info = item.borrow().as_ref().layout_info(
                    Orientation::Horizontal,
                    -1.0,
                    adapter,
                    &item,
                );
                matches.push(info.preferred);
            }
        }
        let mut child = item.first_child();
        while let Some(c) = child {
            let next = c.next_sibling();
            walk(c, needle, adapter, matches);
            child = next;
        }
    }
    walk(chip.clone(), text, adapter, &mut matches);
    match matches.as_slice() {
        [w] => Ok(*w),
        _ => Err(format!(
            "expected 1 visible Text {text:?} inside chip {chip_label:?}, found {}",
            matches.len()
        )),
    }
}

fn read_chips(app: &App) -> Result<Vec<ChipGeom>, String> {
    let win_inner = WindowInner::from_pub(app.window());
    let adapter = win_inner.window_adapter();
    let root = ItemRc::new_root(win_inner.component());
    let specs = [
        ("All", "1000"),
        ("To do", "875"),
        ("Done", "125"),
        ("Failed", "0"),
    ];
    let mut out = Vec::with_capacity(specs.len());
    for (name, count) in specs {
        let label = format!("{name} {count}");
        let chip = find_visible_item(&root, &label)?;
        let geom = chip.geometry();
        let pos = chip.map_to_window(geom.origin);
        let expected_w = live_text_preferred_width(&chip, &label, name, &adapter)?
            + live_text_preferred_width(&chip, &label, count, &adapter)?
            + CHIP_CHROME_W;
        out.push(ChipGeom {
            label,
            x: pos.x,
            y: pos.y,
            w: geom.width(),
            h: geom.height(),
            expected_w,
        });
    }
    Ok(out)
}

fn check_chips(scene: &str, chips: &[ChipGeom], single_row: bool) -> Result<(), String> {
    println!("[{scene}] chips:");
    for c in chips {
        println!(
            "  {:<10} x={:6.1} y={:6.1} w={:5.1} (expected {:5.1}) h={:4.1} right={:6.1}",
            c.label,
            c.x,
            c.y,
            c.w,
            c.expected_w,
            c.h,
            c.x + c.w
        );
    }
    if single_row {
        let y0 = chips[0].y;
        for c in &chips[1..] {
            if (c.y - y0).abs() > TOLERANCE {
                return Err(format!(
                    "[{scene}] expected single row, but {} y={:.1} != {} y={:.1}",
                    c.label, c.y, chips[0].label, y0
                ));
            }
        }
    } else if chips.iter().all(|c| (c.y - chips[0].y).abs() <= TOLERANCE) {
        return Err(format!(
            "[{scene}] expected chips to wrap at narrow width, but all sit at y={:.1}",
            chips[0].y
        ));
    }
    for i in 0..chips.len() {
        for j in (i + 1)..chips.len() {
            let (a, b) = (&chips[i], &chips[j]);
            let overlap_x = a.x < b.x + b.w - 0.5 && b.x < a.x + a.w - 0.5;
            let overlap_y = a.y < b.y + b.h - 0.5 && b.y < a.y + a.h - 0.5;
            if overlap_x && overlap_y {
                return Err(format!(
                    "[{scene}] overlap between {} ({:.1}..{:.1}, y={:.1}) and {} ({:.1}..{:.1}, y={:.1})",
                    a.label,
                    a.x,
                    a.x + a.w,
                    a.y,
                    b.label,
                    b.x,
                    b.x + b.w,
                    b.y
                ));
            }
        }
    }
    for pair in chips.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if (a.y - b.y).abs() <= TOLERANCE {
            let gap = b.x - (a.x + a.w);
            if (gap - CHIP_SPACING).abs() > TOLERANCE {
                return Err(format!(
                    "[{scene}] gap between {} and {} is {gap:.1}px, expected {CHIP_SPACING}px",
                    a.label, b.label
                ));
            }
        }
    }
    for c in chips {
        if (c.w - c.expected_w).abs() > TOLERANCE {
            return Err(format!(
                "[{scene}] chip {:?} width {:.1}px != live preferred {:.1}px (stale pre-show size)",
                c.label, c.w, c.expected_w
            ));
        }
    }
    Ok(())
}

fn record_err(slot: &RefCell<Option<String>>, result: Result<(), String>) {
    let Err(err) = result else { return };
    if slot.borrow().is_none() {
        *slot.borrow_mut() = Some(err);
    }
}

#[test]
fn full_row_cache_is_used_only_for_static_unfocused_gpu_rows() {
    use i_slint_core::item_tree::ParentItemTraversalMode;
    use i_slint_core::items::Layer;
    use mkv_anime_batch_slint_ui::{Focus, QueueRow, RowMark};
    use slint::{ModelRc, VecModel};

    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    let rows = [
        ("Waiting", RowMark::None),
        ("Finished", RowMark::Ok),
        ("Progressing", RowMark::Ring),
        ("Spinning", RowMark::Spin),
    ]
    .into_iter()
    .map(|(name, mark)| QueueRow {
        id: name.into(),
        name: name.into(),
        mark,
        shown: true,
        selected: true,
        ..Default::default()
    })
    .collect::<Vec<_>>();
    app.set_remux_rows(ModelRc::new(VecModel::from(rows)));
    app.show().unwrap();
    let window = WindowInner::from_pub(app.window());
    let cached = |name| {
        window.ensure_tree_instantiated();
        let root = ItemRc::new_root(window.component());
        let check = find_visible_item(&root, &format!("Include {name} in the batch")).unwrap();
        std::iter::successors(Some(check), |item| {
            item.parent_item(ParentItemTraversalMode::FindAllParents)
        })
        .any(|item| {
            item.downcast::<Layer>()
                .is_some_and(|layer| layer.as_pin_ref().cache_rendering_hint())
        })
    };

    assert!(!cached("Waiting"));
    app.global::<Surface>().set_gpu(true);
    app.global::<Surface>().set_epoch(1);
    assert!(cached("Waiting"));
    assert!(!cached("Progressing"));
    assert!(!cached("Spinning"));

    let focus = app.global::<Focus>();
    focus.set_keyboard(true);
    focus.invoke_restore("check:remux:Waiting".into());
    window.ensure_tree_instantiated();
    assert_eq!(focus.get_current(), "check:remux:Waiting");
    assert!(!cached("Waiting"));
    assert!(cached("Finished"), "only the row with the keyboard focus");
    // A pointer focus draws no ring: the row keeps its cache.
    focus.set_keyboard(false);
    assert!(cached("Waiting"));
    app.hide().unwrap();
}

/// The episode text's cached layer (used on GPU rows with progress or keyboard focus) stays clean
/// across progress arc, percentage and elapsed-second ticks, while updating immediately on window
/// resizes, status-template width changes and episode text changes.
#[test]
fn episode_text_layer_stays_clean_through_progress_ticks_and_follows_resizes() {
    use crate::publisher::{install_models, SlintPublisher};
    use i_slint_core::items::{Layer, Opacity};
    use i_slint_core::properties::PropertyTracker;
    use mkv_anime_batch_slint_ui::Focus;
    use mkv_desktop_core::actor::ViewState;
    use mkv_desktop_core::presentation::{Bucket, Tone};
    use mkv_desktop_core::queue::Row;
    use mkv_desktop_core::snapshot::ItemStatus;
    use std::sync::Arc;

    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    install_models(&app);
    app.global::<Surface>().set_gpu(true);
    app.global::<Surface>().set_epoch(1);
    app.window().set_size(LogicalSize::new(1220.0, 640.0));
    let publisher = SlintPublisher::new(&app);

    let name = "Episode 01 - A very long title that elides when the window shrinks.mkv";
    let mut state = ViewState::new(None);
    state.remux.empty = None;
    state.remux.rows = Arc::new(vec![Row {
        id: name.into(),
        name: name.into(),
        release: ".".into(),
        in_manifest: true,
        selected: true,
        status: ItemStatus::Processing,
        progress: Some(0.2),
        participant: true,
        label: "0% · 0s".into(),
        tone: Tone::Info,
        title: String::new(),
        meta: "FLAC → Opus 128k".into(),
        meta_error: false,
        bucket: Some(Bucket::Todo),
    }]);
    publisher.show(&state);
    app.show().unwrap();

    let window = WindowInner::from_pub(app.window());
    window.ensure_tree_instantiated();
    let root = ItemRc::new_root(window.component());
    let pick = find_visible_item(&root, name).unwrap();

    fn find_layer(item: &ItemRc) -> Option<ItemRc> {
        if item.downcast::<Layer>().is_some() {
            return Some(item.clone());
        }
        let mut child = item.first_child();
        while let Some(c) = child {
            let next = c.next_sibling();
            if let Some(found) = find_layer(&c) {
                return Some(found);
            }
            child = next;
        }
        None
    }

    let text_layer = find_layer(&pick).expect("episode text Layer inside pick");
    let is_cached = |layer: &ItemRc| {
        layer
            .downcast::<Layer>()
            .unwrap()
            .as_pin_ref()
            .cache_rendering_hint()
    };
    assert!(
        is_cached(&text_layer),
        "progressing GPU row caches its episode text layer"
    );

    // Track every property Skia's `render_layer` reads when painting the layer's children.
    fn visit_layer_contents(item: &ItemRc) -> Vec<f32> {
        let mut widths = Vec::new();
        let mut child = item.first_child();
        while let Some(c) = child {
            let next = c.next_sibling();
            let g = c.geometry();
            if let Some(op) = c.downcast::<Opacity>() {
                let _ = op.as_pin_ref().opacity();
            }
            if let Some(t) = c.downcast::<SimpleText>() {
                let t = t.as_pin_ref();
                let _ = (t.text(), t.color());
                widths.push(g.width());
            } else if let Some(t) = c.downcast::<ComplexText>() {
                let t = t.as_pin_ref();
                let _ = (t.text(), t.color());
                widths.push(g.width());
            }
            widths.extend(visit_layer_contents(&c));
            child = next;
        }
        widths
    }

    let tracker = Box::pin(PropertyTracker::<false>::default());
    let initial_widths = tracker
        .as_ref()
        .evaluate(|| visit_layer_contents(&text_layer));
    assert_eq!(initial_widths.len(), 3, "num, name, meta texts");
    assert!(!tracker.is_dirty());

    // Sub-percent arc updates and percentage / elapsed-time ticks (including 99%->100% and
    // 59s->1m 0s) keep the episode text layer clean.
    for (progress, label) in [
        (0.6, "0% · 0s"),
        (1.0, "1% · 0s"),
        (20.0, "20% · 12s"),
        (21.0, "21% · 12s"),
        (77.0, "77% · 34s"),
        (99.0, "99% · 59s"),
        (99.0, "99% · 1m 0s"),
        (100.0, "100% · 1m 0s"),
        (100.0, "100% · 59m 59s"),
    ] {
        state.seq += 1;
        let r = &mut Arc::make_mut(&mut state.remux.rows)[0];
        r.progress = Some(progress);
        r.label = label.into();
        publisher.show(&state);
        window.ensure_tree_instantiated();
        assert!(
            !tracker.is_dirty(),
            "progress tick ({progress}, {label:?}) must not dirty episode text layer"
        );
    }

    // Switching to Spin with its wider template updates the layer once, then subsequent
    // elapsed-time ticks (including 59s->1m 0s) keep it clean.
    state.seq += 1;
    {
        let r = &mut Arc::make_mut(&mut state.remux.rows)[0];
        r.progress = None;
        r.label = "Processing · 0s".into();
    }
    publisher.show(&state);
    window.ensure_tree_instantiated();
    assert!(
        tracker.is_dirty(),
        "wider status template updates layer width"
    );
    let spin_widths = tracker
        .as_ref()
        .evaluate(|| visit_layer_contents(&text_layer));
    assert!(spin_widths[1] < initial_widths[1]);
    for label in [
        "Processing · 1s",
        "Processing · 12s",
        "Processing · 59s",
        "Processing · 1m 0s",
        "Processing · 59m 59s",
    ] {
        state.seq += 1;
        Arc::make_mut(&mut state.remux.rows)[0].label = label.into();
        publisher.show(&state);
        window.ensure_tree_instantiated();
        assert!(
            !tracker.is_dirty(),
            "spin tick ({label:?}) must not dirty episode text layer"
        );
    }

    // Window resize dirties the layer and updates its width synchronously (zero lag, x == 0).
    app.window().set_size(LogicalSize::new(760.0, 640.0));
    assert!(tracker.is_dirty(), "resize dirties episode text layer");
    let narrow_widths = tracker
        .as_ref()
        .evaluate(|| visit_layer_contents(&text_layer));
    assert!(narrow_widths[1] < spin_widths[1]);
    assert_eq!(text_layer.geometry().origin.x, 0.0);
    assert_eq!(text_layer.geometry().width(), pick.geometry().width());

    // Episode text changes (e.g. meta line) dirty the layer so it repaints.
    state.seq += 1;
    Arc::make_mut(&mut state.remux.rows)[0].meta = "Opus 128k · subs: embedded (eng)".into();
    publisher.show(&state);
    window.ensure_tree_instantiated();
    assert!(tracker.is_dirty(), "meta change dirties episode text layer");
    let _ = tracker
        .as_ref()
        .evaluate(|| visit_layer_contents(&text_layer));

    // Static unfocused row hands caching to body; keyboard focus hands it back to the text layer.
    state.seq += 1;
    {
        let r = &mut Arc::make_mut(&mut state.remux.rows)[0];
        r.status = ItemStatus::Completed;
        r.progress = None;
        r.label = "Done in 4.2s".into();
    }
    publisher.show(&state);
    window.ensure_tree_instantiated();
    assert!(
        !is_cached(&text_layer),
        "unfocused static row caches body, not the inner text layer"
    );
    let focus = app.global::<Focus>();
    focus.set_keyboard(true);
    focus.invoke_restore(format!("pick:remux:{name}").into());
    window.ensure_tree_instantiated();
    assert!(
        is_cached(&text_layer),
        "keyboard-focused static row caches its episode text layer"
    );
    app.hide().unwrap();
}

#[test]
#[ignore = "requires a display, Skia OpenGL and a 1200x660 logical work area; run alone with `cargo test -p mkv-anime-batch-slint surface_skia -- --ignored --test-threads=1`"]
fn filter_chips_resize_and_do_not_overlap_on_skia() {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("skia-opengl".into())
        .select()
        .expect("select winit + skia-opengl");

    let app = App::new().expect("App::new");
    app.global::<Surface>().set_gpu(true);
    // Pin light explicitly so boot-light / wide-light do not inherit a dark desktop scheme.
    app.global::<Theme>().invoke_set_dark(false);
    let start = Rc::new(Cell::new(GpuStart::Setup));
    watch_start(&app, None, Rc::clone(&start));

    let head = QueueHead {
        title: SharedString::from("Initial"),
        filter: QueueFilter::Failed,
        ..Default::default()
    };
    app.set_remux_head(head);

    let error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let step = Rc::new(Cell::new(0u8));
    let ticks = Rc::new(Cell::new(0u32));

    let driver = Timer::default();
    let weak = app.as_weak();
    let start_cb = Rc::clone(&start);
    let error_cb = Rc::clone(&error);
    let step_cb = Rc::clone(&step);
    let ticks_cb = Rc::clone(&ticks);

    // One repeated timer drives the scenes without replacing `watch_start`'s rendering notifier
    // and without manual `request_redraw()` calls, exercising the production repaint path.
    driver.start(TimerMode::Repeated, Duration::from_millis(150), move || {
        ticks_cb.set(ticks_cb.get() + 1);
        if ticks_cb.get() > 60 {
            record_err(
                &error_cb,
                Err(format!(
                    "timed out waiting for Skia frames at step {}",
                    step_cb.get()
                )),
            );
            let _ = slint::quit_event_loop();
            return;
        }
        let Some(app) = weak.upgrade() else { return };

        match step_cb.get() {
            // Wait until `watch_start` observes the first `AfterRendering` (and bumps `Surface.epoch`).
            0 => {
                if start_cb.get() == GpuStart::Drew {
                    step_cb.set(1);
                }
            }
            // One tick after the first frame: mutate counts at boot size (no resize, no request_redraw).
            1 => {
                app.set_remux_counts(QueueCounts {
                    all: 1000,
                    todo: 875,
                    done: 125,
                    failed: 0,
                });
                step_cb.set(2);
            }
            2 => {
                record_err(
                    &error_cb,
                    read_chips(&app).and_then(|c| check_chips("boot-light", &c, true)),
                );
                app.window().set_size(WIDE_SIZE);
                step_cb.set(3);
            }
            // On Wayland (`request_inner_size` returns `Some` and runs `resize_event` inside
            // `set_size`) the size already matches on the next tick; on X11/Windows the `Resized`
            // event arrives later, which is what this wait is for. Advance to check on the next tick.
            3 => {
                if window_matches_size(&app, WIDE_SIZE) {
                    step_cb.set(4);
                }
            }
            4 => {
                record_err(
                    &error_cb,
                    read_chips(&app).and_then(|c| check_chips("wide-light", &c, true)),
                );
                app.global::<Theme>().invoke_set_dark(true);
                step_cb.set(5);
            }
            5 => {
                record_err(
                    &error_cb,
                    read_chips(&app).and_then(|c| check_chips("wide-dark", &c, true)),
                );
                app.window().set_size(NARROW_SIZE);
                step_cb.set(6);
            }
            // Same as step 3: on Wayland the size already matches on the next tick; on X11/Windows
            // this waits for the later `Resized` event before advancing to check on the next tick.
            6 => {
                if window_matches_size(&app, NARROW_SIZE) {
                    step_cb.set(7);
                }
            }
            7 => {
                record_err(
                    &error_cb,
                    read_chips(&app).and_then(|c| check_chips("narrow-dark", &c, false)),
                );
                app.global::<Theme>().invoke_set_dark(false);
                step_cb.set(8);
            }
            8 => {
                record_err(
                    &error_cb,
                    read_chips(&app).and_then(|c| check_chips("narrow-light", &c, false)),
                );
                let _ = slint::quit_event_loop();
                step_cb.set(9);
            }
            _ => {}
        }
    });

    if start.get() == GpuStart::Setup {
        start.set(GpuStart::Pending);
    }
    app.run().expect("app.run");

    let msg = error.borrow().clone();
    if let Some(msg) = msg {
        panic!("{msg}");
    }
    assert_eq!(
        step.get(),
        9,
        "driver did not finish all scenes (ended at step {})",
        step.get()
    );
}
