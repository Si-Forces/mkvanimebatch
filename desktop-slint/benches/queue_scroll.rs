//! The queue's FrameStats bench (#135; P7 and the P9 gate reuse it), ported from the #102 spike.
//! 1000 synthetic rows (some with CJK names) in the real P2 queue view; a batch publishes at about
//! 15 Hz through the real Publisher path (rows mapped and diffed off the UI thread, then the hop's
//! `set_row_data`); the list scrolls 6 px per frame for 30 s after a 3 s warm-up, on Skia OpenGL,
//! maximized. P6's per-frame content is drawn too: the telemetry sparklines take a synthetic
//! sample every second (the core's busy cadence), the sticky release head pins as the rows
//! scroll, and the glass Log drawer (real σ10 backdrop blur as the app ships; `MKV_BENCH_BLUR=0`
//! for the faked glass) is open over the scrolling list
//! for the window's middle third (`glass_frame` is that third's render max, missed vsyncs, average
//! fps and 1% low fps, the last two as the spike's FrameStats counts them). Prints one `BENCH` line
//! and exits.
//!
//! ```text
//! cargo bench -p mkv-anime-batch --bench queue_scroll
//! env -u WAYLAND_DISPLAY cargo bench -p mkv-anime-batch --bench queue_scroll   # Xwayland
//! MKV_BENCH_BLUR=0 cargo bench -p mkv-anime-batch --bench queue_scroll         # faked glass
//! ```
//!
//! `map_ms` is each publication's push on the publishing thread, off the UI thread: the rows
//! mapped, then the diff against the model under the coalescer's lock. `pub_ms` is the UI-thread
//! time of each publication's hop (the take and the model writes), not the layout those writes
//! cause, which the next frame's `interval_ms` carries: `render_ms` starts at `BeforeRendering`,
//! after Slint's layout, and stays so to compare with earlier runs. `reset_ms` is the first hop,
//! which puts all 1000 rows into the empty model; `filter_ms` the hop of a filter change to Failed
//! at the end, which writes nearly every row (the bench maps it on the UI thread before the timed
//! hop; the app maps it off the UI thread), and `filter_frame` the render and interval of the
//! frame drawn after it, where the ListView lays out the rows the filter hid at 0 px. Its interval
//! also holds the bench's own remap and hop, which run in the frame before it. The Library is the
//! core's for these rows, so each release's group header is its own. `interval_ms` is the time
//! between presented frames (vsync-bound, so a hair over 16.67 ms is jitter, and over 25 ms a
//! missed vsync); `render_ms` each frame's rendering on the UI thread.
//! Halfway through the window a Run's forced scan publishes a new `manifest_rev` for the same
//! directory and row ids, exercising the in-place patch (`queue::diff_rows`). The fields keep
//! their old names so earlier logs compare: `run_reset_ms` is that hop's UI-thread time, and
//! `run_reset_frame` the render and interval of the first frame after it. `filter_frame`'s and
//! `run_reset_frame`'s renders run from winit's `RedrawRequested`, not `BeforeRendering`: Slint
//! instantiates and lays out the ListView's rows before it calls the notifier
//! (`WindowInner::draw_contents`, `ensure_tree_instantiated`).
//! The churn's clock and progress stack redraw the bottom bar (P5).
//! `put_ms` is `ModeList::put` before the window opens, which a publication runs under the
//! coalescer's lock, so a hop's take waits on it: p50 and max of `PUT_RUNS` puts with rows mapped
//! for the list's filter (`match`), and with rows mapped for a filter changed since, which `put`
//! maps again under the lock (`remap`; `remap` minus `match` is that mapping's cost).
//! Run it with no other window animating (#250). Budget (#135): publication p99 < 4 ms, and no
//! frame over 16.7 ms, read as no render over 16.7 ms and no missed vsync. ADR-0017 decision 8's
//! glass numbers (`glass_provisional`, a name kept so earlier logs compare): the glass third at
//! 50 fps or more on average and 45 fps or more at its 1% low. This is the gate's own measurement:
//! the ADR's 2026-12-07 amendment made this bench's workload (the drawer open for the middle third,
//! under synthetic churn and telemetry) decision 8's, in place of the drawer open for the whole
//! 30 s with the real core publishing. Decision 8 defines its numbers on the shipped real σ10 blur
//! (`glass_frame=blur:1` in the line); a `MKV_BENCH_BLUR=0` run prints the faked glass's numbers
//! for comparison, and its glass verdict reads FAKED. The line ends with PASS or FAIL for each, or
//! INSUFFICIENT when the run cannot judge it: under two publications or no frame, and for the
//! glass, under two publications, no glass frame, or a Run rescan that landed in no glass frame
//! (however many samples the run has). The floor only catches an empty or one-hop run or a
//! misplaced rescan: a handful of samples still reads PASS or FAIL, so read the counts beside a
//! verdict.

// Only the hop's path is driven here; the rest of these host modules is unused. `clippy
// --all-targets` checks a bench with cfg(test) but without its #[test] items, which leaves their
// imports unused.
#[allow(dead_code, unused_imports)]
#[path = "../src/inspector.rs"]
mod inspector;
#[allow(dead_code, unused_imports)]
#[path = "../src/intents.rs"]
mod intents;
// The hop writes the job controls too (P5).
#[allow(dead_code, unused_imports)]
#[path = "../src/jobs.rs"]
mod jobs;
// The maximized window's opaque region, as the app sets it.
#[cfg(target_os = "linux")]
#[allow(dead_code, unused_imports)]
#[path = "../src/opaque.rs"]
mod opaque;
#[allow(dead_code, unused_imports)]
#[path = "../src/publisher.rs"]
mod publisher;
#[allow(dead_code, unused_imports)]
#[path = "../src/queue.rs"]
mod queue;
// The hop writes the Run Log consoles too (P5).
#[allow(dead_code, unused_imports)]
#[path = "../src/run_log.rs"]
mod run_log;
// The hop writes the drafts, chips and presets too (P4).
#[allow(dead_code, unused_imports)]
#[path = "../src/settings.rs"]
mod settings;
// The hop writes the telemetry too (P6).
#[allow(dead_code, unused_imports)]
#[path = "../src/telemetry.rs"]
mod telemetry;

use mkv_anime_batch_ui::{App, Mode, QueueFilter, Surface, Theme};
use mkv_desktop_core::actor::{ModeView, ViewState};
use mkv_desktop_core::presentation::{
    bucket, filter_counts, library, status_label, status_title, status_tone, Tone,
};
use mkv_desktop_core::queue::Row;
use mkv_desktop_core::snapshot::ItemStatus;
use mkv_desktop_core::telemetry::{TelemetryData, TelemetryView};
use publisher::Coalescer;
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, RenderingState};
use std::cell::Cell;
use std::error::Error;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const ROWS: usize = 1000;
/// Pixels the list scrolls per frame.
const STEP: f32 = 6.0;
const WARMUP: Duration = Duration::from_secs(3);
const WINDOW: Duration = Duration::from_secs(30);
/// The core's publication cap (`PUBLISH_INTERVAL`, about 15 Hz).
const PUBLISH_INTERVAL: Duration = Duration::from_millis(66);
/// How many rows the batch processes at once.
const IN_FLIGHT: usize = 8;
/// A row's and a release header's height in queue.slint (`ListMetrics.head-height`).
const ROW_H: f32 = 52.0;
const HEAD_H: f32 = 34.0;
/// How many times `put_cost` times each kind of put.
const PUT_RUNS: usize = 20;

const SHOWS: &[(&str, &str)] = &[
    ("SubsPlease", "Frieren - Beyond Journey's End"),
    ("Nekomoe kissaten", "葬送のフリーレン"),
    // Third, so the 30 s scroll reaches its Simplified Chinese names after the Japanese ones.
    ("LoliHouse", "药屋少女的呢喃"),
    ("Judas", "Mushoku Tensei - Jobless Reincarnation"),
    ("EMBER", "Dungeon Meshi"),
    ("Sakurato", "ダンジョン飯"),
    ("SubsPlease", "Spy x Family"),
    ("Yameii", "【推しの子】"),
    ("Tsundere-Raws", "Vinland Saga"),
    ("DKB", "Jujutsu Kaisen"),
];

/// `n` rows in releases of 100 episodes: the first tenth done, a few failed or skipped, the rest
/// queued, with every hundred-and-first left out of the selection.
fn synthetic_rows(n: usize) -> Vec<Row> {
    (0..n)
        .map(|i| {
            let (group, show) = SHOWS[(i / 100) % SHOWS.len()];
            let release = format!("[{group}] {show} (1080p)");
            let hash = (i as u32).wrapping_mul(2_654_435_761) ^ 0x5bd1_e995;
            let name = format!(
                "[{group}] {show} - {:02} (1080p) [{hash:08X}].mkv",
                i % 100 + 1
            );
            let status = match i {
                _ if i < n / 10 => ItemStatus::Completed,
                _ if i % 97 == 13 => ItemStatus::Error,
                _ if i % 53 == 7 => ItemStatus::Skipped,
                _ => ItemStatus::Queued,
            };
            let mut row = Row {
                id: format!("{release}/{name}"),
                name,
                release,
                in_manifest: true,
                selected: i % 101 != 50,
                status,
                progress: None,
                participant: true,
                label: String::new(),
                tone: Tone::Mute,
                title: String::new(),
                meta: match status {
                    ItemStatus::Error => "mkvmerge exited with code 2: unsupported codec".into(),
                    ItemStatus::Completed => {
                        "Opus 128k · subs: same-directory external (ind)".into()
                    }
                    _ => "FLAC → Opus 128k · subs: embedded (eng) · 3 fonts".into(),
                },
                meta_error: status == ItemStatus::Error,
                bucket: None,
            };
            refresh(&mut row, Duration::ZERO, Some(3.0 + (i % 40) as f64 * 0.7));
            row
        })
        .collect()
}

/// Recomputes the presented fields of `row` the way the core does.
fn refresh(row: &mut Row, elapsed: Duration, duration_sec: Option<f64>) {
    row.label = status_label(row.status, row.progress, Some(elapsed), duration_sec);
    row.tone = status_tone(row.status);
    row.title = status_title(row.status, None, None);
    row.bucket = bucket(row.status, row.selected);
}

/// Starts a thread that advances `IN_FLIGHT` processing rows and publishes `state` with them every
/// `PUBLISH_INTERVAL`, like a remux run seen through the core. Labels tick once a second; when a
/// row finishes the next queued one starts, and a finished batch starts again.
/// Once `rescan` is set, the next publication made while no hop is in flight (`in_flight` is 0)
/// bumps `manifest_rev`, as the core's forced scan does. Its new rows `Arc` is what makes the hop
/// map and patch them (`ModeList::wants_rows`), so the hop it schedules applies the rescan.
fn spawn_churn(
    mut state: ViewState,
    rescan: Arc<AtomicBool>,
    in_flight: Arc<AtomicUsize>,
    mut publish: impl FnMut(&ViewState, bool) + Send + 'static,
) {
    std::thread::spawn(move || {
        let mut rows = (*state.remux.rows).clone();
        let mut started: Vec<(usize, Instant)> = Vec::new();
        let mut next = 0;
        let t0 = Instant::now();
        let mut last_second = 0;
        let mut telemetry = TelemetryView::default();
        loop {
            while started.len() < IN_FLIGHT {
                while next < rows.len()
                    && !(rows[next].selected && rows[next].status == ItemStatus::Queued)
                {
                    next += 1;
                }
                if next == rows.len() {
                    break;
                }
                rows[next].status = ItemStatus::Processing;
                rows[next].progress = Some(0.0);
                refresh(&mut rows[next], Duration::ZERO, None);
                started.push((next, Instant::now()));
                next += 1;
            }
            let second = t0.elapsed().as_secs();
            let tick = std::mem::replace(&mut last_second, second) != second;
            // A telemetry sample a second, as the core samples during a batch (`BUSY_PERIOD`).
            if tick {
                let wave = (second as f32 * 0.7).sin();
                telemetry.push(&TelemetryData {
                    cpu_pct: 55.0 + 30.0 * wave,
                    ram_used_mb: 5_000 + (second % 7) * 40,
                    ram_total_mb: 8_000,
                    ram_pct: 62.0 + 3.0 * wave,
                    io_mb_s: 40.0 + 35.0 * (second as f32 * 1.3).cos(),
                });
                state.telemetry = Some(telemetry.clone());
            }
            let mut finished = Vec::new();
            for (slot, &(i, at)) in started.iter().enumerate() {
                let row = &mut rows[i];
                // Each slot runs at its own speed: 6 to 13 s per item.
                let speed = 100.0 / (6.0 + slot as f64) * PUBLISH_INTERVAL.as_secs_f64();
                let before = row.progress.map(f64::round);
                let p = (row.progress.unwrap_or(0.0) + speed).min(100.0);
                row.progress = Some(p);
                if p >= 100.0 {
                    row.status = ItemStatus::Completed;
                    row.progress = None;
                    refresh(row, at.elapsed(), Some(at.elapsed().as_secs_f64()));
                    row.meta = "Opus 128k · subs: same-directory external (ind)".into();
                    finished.push(slot);
                } else if tick || before != Some(p.round()) {
                    refresh(row, at.elapsed(), None);
                }
            }
            for slot in finished.into_iter().rev() {
                started.swap_remove(slot);
            }
            if started.is_empty() {
                let done_at_start = rows.len() / 10;
                for row in rows.iter_mut().skip(done_at_start) {
                    if row.status == ItemStatus::Completed {
                        row.status = ItemStatus::Queued;
                        refresh(row, Duration::ZERO, None);
                    }
                }
                next = 0;
            }
            let done = rows
                .iter()
                .filter(|row| row.status == ItemStatus::Completed)
                .count();
            state.seq += 1;
            state.remux.count_text = format!("{done} of {} done", rows.len());
            state.remux.clock = format!("{}:{:02} elapsed", second / 60, second % 60);
            state.remux.progress.done = done as f64 * 100.0 / rows.len() as f64;
            state.remux.progress.live = started.len() as f64 * 100.0 / rows.len() as f64;
            state.remux.filters = filter_counts(&rows);
            state.remux.rows = Arc::new(rows.clone());
            let rescanned =
                rescan.load(Ordering::Relaxed) && in_flight.load(Ordering::Acquire) == 0;
            if rescanned {
                state.remux.manifest_rev += 1;
                rescan.store(false, Ordering::Relaxed);
            }
            publish(&state, rescanned);
            std::thread::sleep(PUBLISH_INTERVAL);
        }
    });
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// The `p` quantile of `sorted`, NaN when empty.
fn pct(sorted: &[f64], p: f64) -> f64 {
    let last = sorted.len().saturating_sub(1);
    sorted
        .get((last as f64 * p).round() as usize)
        .copied()
        .unwrap_or(f64::NAN)
}

/// `name_ms p50=… p99=… max=…` over `values`, which it leaves sorted.
fn summary(name: &str, values: &mut [f64]) -> String {
    values.sort_by(f64::total_cmp);
    format!(
        "{name}_ms p50={:.2} p99={:.2} max={:.2}",
        pct(values, 0.5),
        pct(values, 0.99),
        pct(values, 1.0)
    )
}

/// PASS or FAIL, or INSUFFICIENT without `enough` samples to judge.
fn verdict(enough: bool, pass: bool) -> &'static str {
    match (enough, pass) {
        (false, _) => "INSUFFICIENT",
        (true, true) => "PASS",
        (true, false) => "FAIL",
    }
}

/// Decision 8's glass verdict: FAKED on a faked-glass run, which it does not judge; else judged
/// only on its whole workload, two publications, a glass frame and the Run rescan landing in one.
fn glass_verdict(
    blur: bool,
    published: bool,
    glass_frames: bool,
    rescan_in_glass: bool,
    pass: bool,
) -> &'static str {
    if !blur {
        return "FAKED";
    }
    verdict(published && glass_frames && rescan_in_glass, pass)
}

/// The verdicts above, checked on every run: a `harness = false` bench has no test runner.
fn self_check() {
    assert_eq!(glass_verdict(true, true, true, true, true), "PASS");
    assert_eq!(glass_verdict(true, true, true, true, false), "FAIL");
    assert_eq!(glass_verdict(false, true, true, true, true), "FAKED");
    // A faked run is FAKED before it is judged at all, and a run short of its workload is
    // INSUFFICIENT whether its figures pass or fail.
    assert_eq!(glass_verdict(false, false, false, false, false), "FAKED");
    for (missing, pass) in (0..3).flat_map(|missing| [(missing, true), (missing, false)]) {
        let mut has = [true; 3];
        has[missing] = false;
        assert_eq!(
            glass_verdict(true, has[0], has[1], has[2], pass),
            "INSUFFICIENT"
        );
    }
}

/// `put_ms` (R3F-155-08): `ModeList::put` of `view` into a list showing every row, `PUT_RUNS`
/// times with its rows mapped for every row and as many with them mapped for Failed, which `put`
/// maps again under the lock. Both stage a diff against the same empty model.
fn put_cost(view: &ModeView) -> String {
    let mut list = queue::ModeList::new(Mode::Remux);
    let mut time = |mapped: QueueFilter| {
        let mut runs: Vec<f64> = (0..PUT_RUNS)
            .map(|_| {
                let rows = queue::map_rows(&view.rows, &view.library, mapped, &[]);
                let view = view.clone();
                let start = Instant::now();
                list.put(view, Some((mapped, rows)));
                ms(start.elapsed())
            })
            .collect();
        runs.sort_by(f64::total_cmp);
        format!("{:.2}/{:.2}", pct(&runs, 0.5), pct(&runs, 1.0))
    };
    let matched = time(QueueFilter::All);
    format!("put_ms=match:{matched},remap:{}", time(QueueFilter::Failed))
}

/// The spike's FrameStats figures over frame `intervals` (ms): the average fps (frames over their
/// total time) and the 1% low (the fps of the mean of the slowest 1% of intervals).
fn fps(intervals: &[f64]) -> (f64, f64) {
    let total: f64 = intervals.iter().sum();
    let mut sorted = intervals.to_vec();
    sorted.sort_by(f64::total_cmp);
    let worst = (sorted.len() / 100).max(1);
    let worst_ms = sorted.iter().rev().take(worst).sum::<f64>() / worst as f64;
    (intervals.len() as f64 * 1000.0 / total, 1000.0 / worst_ms)
}

fn main() -> Result<(), Box<dyn Error>> {
    self_check();
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("skia-opengl".into())
        .select()?;
    let app = App::new()?;
    // The real σ10 backdrop blur the app ships on Skia OpenGL; MKV_BENCH_BLUR=0 draws the faked
    // glass instead.
    let blur = std::env::var_os("MKV_BENCH_BLUR").is_none_or(|v| v != "0");
    app.global::<Theme>().set_glass(blur);
    // Skia OpenGL, selected above, as the app sets it.
    app.global::<Surface>().set_gpu(true);
    publisher::install_models(&app);
    app.window().set_maximized(true);

    let rows = synthetic_rows(ROWS);
    let releases = rows.chunk_by(|a, b| a.release == b.release).count();
    // The list's 16px bottom padding, under the last row.
    let content = ROWS as f32 * ROW_H + releases as f32 * HEAD_H + 16.0;
    let mut state = ViewState::new(None);
    state.remux.title = "Bench".into();
    state.remux.empty = None;
    state.remux.manifest_rev = 1;
    state.remux.directory = Some(mkv_desktop_core::DirectoryIdentity::from_display_canonical(
        "/media/anime",
    ));
    state.remux.library = library(state.remux.directory.as_deref(), &rows);
    state.remux.filters = filter_counts(&rows);
    state.remux.rows = Arc::new(rows);
    let put = put_cost(&state.remux);

    // SlintPublisher's push and schedule, with the hop timed: its time is the publication's
    // UI-thread time.
    let pending = Arc::new(Coalescer::default());
    let (edits, filter_edits) = (settings::Edits::default(), settings::Edits::default());
    let hops: Arc<Mutex<Vec<f64>>> = Arc::default();
    let maps: Arc<Mutex<Vec<f64>>> = Arc::default();
    let (window, timed, mapped) = (app.as_weak(), Arc::clone(&hops), Arc::clone(&maps));
    let (filtered, filter_window) = (Arc::clone(&pending), app.as_weak());
    let want_rescan = Arc::new(AtomicBool::new(false));
    // The Run rescan's hop: its UI-thread time and when it ended.
    let run_rescan: Arc<Mutex<Option<(f64, Instant)>>> = Arc::default();
    let rescan_hop = Arc::clone(&run_rescan);
    // Hops scheduled and not yet finished: at 0 a publication schedules the hop that takes it. A
    // count, not a flag, as a hop that ends may have a later one queued behind it.
    let in_flight = Arc::new(AtomicUsize::new(0));
    spawn_churn(
        state,
        Arc::clone(&want_rescan),
        Arc::clone(&in_flight),
        move |state, rescanned| {
            let start = Instant::now();
            let scheduled = pending.push_state(state).schedule;
            mapped.lock().unwrap().push(ms(start.elapsed()));
            // Published only with no hop in flight, so the rescan always schedules its own hop.
            debug_assert!(scheduled || !rescanned);
            if scheduled {
                in_flight.fetch_add(1, Ordering::AcqRel);
                let (pending, window, hops, edits, done) = (
                    Arc::clone(&pending),
                    window.clone(),
                    Arc::clone(&timed),
                    Arc::clone(&edits),
                    Arc::clone(&in_flight),
                );
                let rescan_hop = rescanned.then(|| Arc::clone(&rescan_hop));
                let queued = slint::invoke_from_event_loop(move || {
                    let start = Instant::now();
                    publisher::hop(&pending, &edits, &window);
                    let took = ms(start.elapsed());
                    hops.lock().unwrap().push(took);
                    if let Some(rescan_hop) = rescan_hop {
                        *rescan_hop.lock().unwrap() = Some((took, Instant::now()));
                    }
                    done.fetch_sub(1, Ordering::AcqRel);
                });
                if queued.is_err() {
                    in_flight.fetch_sub(1, Ordering::AcqRel);
                }
            }
        },
    );

    // When the frame started, for `filter_frame` and `run_reset_frame`: winit's RedrawRequested,
    // before Slint's layout. The window also follows the app's opaque region (`opaque::follow`).
    let redraw = Rc::new(Cell::new(Instant::now()));
    let redraw_at = Rc::clone(&redraw);
    #[cfg(target_os = "linux")]
    let (opaque_app, last_transparent) = (app.as_weak(), Cell::new(None::<bool>));
    app.window().on_winit_window_event(move |_, event| {
        #[cfg(target_os = "linux")]
        if let Some(app) = opaque_app.upgrade() {
            opaque::follow(&app, event, &last_transparent);
        }
        if matches!(event, WindowEvent::RedrawRequested) {
            redraw_at.set(Instant::now());
        }
        EventResult::Propagate
    });
    let weak = app.as_weak();
    let (mut first, mut before, mut last) = (None::<Instant>, Instant::now(), None::<Instant>);
    let (mut intervals, mut renders) = (Vec::new(), Vec::new());
    // The frames drawn with the glass drawer open: their renders and intervals.
    let (mut glass_intervals, mut glass_renders) = (Vec::new(), Vec::new());
    let mut dir = 1.0;
    let (mut reported, mut reset) = (false, f64::NAN);
    // The Run rescan is asked for once: a frame between the bump and its hop must not ask again.
    let mut rescan_asked = false;
    // The render and interval of the frame the Run rescan lands in, and whether it drew the glass.
    let mut rescan_frame: Option<(f64, f64, bool)> = None;
    // At the window's end: its publications' hops and pushes, and the filter change's hop, kept
    // for the report the next frame (the filter's) prints.
    let mut ended: Option<(Vec<f64>, Vec<f64>, f64)> = None;
    app.window()
        .set_rendering_notifier(move |state, _| {
            match state {
                RenderingState::BeforeRendering => return before = Instant::now(),
                RenderingState::AfterRendering => {}
                _ => return,
            }
            let now = Instant::now();
            let (Some(app), false) = (weak.upgrade(), reported) else {
                return;
            };
            if let Some((mut hops, mut maps, filter)) = ended.take() {
                // The frame after the filter change (P2-R3-04), outside the window's figures.
                let filter_render = ms(now.duration_since(redraw.get()));
                let filter_interval = last.map_or(f64::NAN, |last| ms(now.duration_since(last)));
                reported = true;
                let over = |ms: f64| intervals.iter().filter(|&&i| i > ms).count();
                let (over_frame, over_vsync) = (over(16.7), over(25.0));
                let render_max = renders.iter().copied().fold(0.0, f64::max);
                let glass_render_max = glass_renders.iter().copied().fold(0.0, f64::max);
                let glass_over_vsync = glass_intervals.iter().filter(|&&i| i > 25.0).count();
                let (glass_avg, glass_low) = fps(&glass_intervals);
                // ADR-0017 decision 8's glass numbers (see the header).
                let glass_gate = glass_avg >= 50.0 && glass_low >= 45.0;
                let rescan_ms = run_rescan.lock().unwrap().map_or(f64::NAN, |(took, _)| took);
                let (rescan_render, rescan_interval, rescan_in_glass) =
                    rescan_frame.unwrap_or((f64::NAN, f64::NAN, false));
                let published = hops.len() > 1;
                let (map, publ) = (summary("map", &mut maps), summary("pub", &mut hops));
                let frames = intervals.len();
                let (interval, render) = (
                    summary("interval", &mut intervals),
                    summary("render", &mut renders),
                );
                println!(
                    "BENCH session={} renderer=skia-opengl rows={ROWS} publications={} {map} {publ} reset_ms={reset:.2} filter_ms={filter:.2} filter_frame=render:{filter_render:.2},interval:{filter_interval:.2} run_reset_ms={rescan_ms:.2} run_reset_frame=render:{rescan_render:.2},interval:{rescan_interval:.2} {put} frames={frames} {interval} over_16.7ms={over_frame} over_25ms={over_vsync} {render} glass_frame=blur:{},frames:{},render_max:{glass_render_max:.2},over_25ms:{glass_over_vsync},avg_fps:{glass_avg:.1},low1_fps:{glass_low:.1} budget_pub={} budget_frame={} glass_provisional={}",
                    if std::env::var_os("WAYLAND_DISPLAY").is_some() { "wayland" } else { "x11" },
                    hops.len(),
                    u8::from(blur),
                    glass_renders.len(),
                    // `hops` is sorted by its summary.
                    verdict(published, pct(&hops, 0.99) < 4.0),
                    verdict(frames > 0, render_max <= 16.7 && over_vsync == 0),
                    glass_verdict(
                        blur,
                        published,
                        !glass_intervals.is_empty(),
                        rescan_in_glass,
                        glass_gate,
                    ),
                );
                let _ = slint::quit_event_loop();
                return;
            }
            if first.is_none() {
                // End the drawer chrome warm-up as watch_start does on the first GPU frame.
                app.global::<Surface>().set_epoch(1);
            }
            let since = now.duration_since(*first.get_or_insert(now));
            if since >= WARMUP {
                match last.replace(now) {
                    Some(last) => intervals.push(ms(now.duration_since(last))),
                    // The warm-up's publications do not count; the first is the reset.
                    None => {
                        let mut hops = hops.lock().unwrap();
                        reset = hops.first().copied().unwrap_or(f64::NAN);
                        hops.clear();
                        maps.lock().unwrap().clear();
                    }
                }
                renders.push(ms(now.duration_since(before)));
                // This frame drew the glass drawer: its render and interval are the glass third's.
                let glass = app.get_log_open();
                if glass {
                    glass_renders.push(ms(now.duration_since(before)));
                    if let Some(&interval) = intervals.last() {
                        glass_intervals.push(interval);
                    }
                }
                // The glass drawer over the list for the middle third of the window.
                let third = since >= WARMUP + WINDOW / 3 && since < WARMUP + WINDOW * 2 / 3;
                if app.get_log_open() != third {
                    app.set_log_open(third);
                }
                if since >= WARMUP + WINDOW / 2 && !rescan_asked {
                    rescan_asked = true;
                    want_rescan.store(true, Ordering::Relaxed);
                }
                if let (None, Some((_, at))) = (rescan_frame, *run_rescan.lock().unwrap()) {
                    if now > at {
                        let interval = intervals.last().copied().unwrap_or(f64::NAN);
                        rescan_frame = Some((ms(now.duration_since(redraw.get())), interval, glass));
                    }
                }
                // Bounce between the ends; the bottom is approximate (the list is shorter than the
                // window by its header), and 30 s at 6 px a frame (about 10.7k px, into the third
                // release) does not reach it anyway.
                let max = content - app.window().size().to_logical(app.window().scale_factor()).height;
                let y = (-app.get_remux_scroll() + STEP * dir).clamp(0.0, max.max(0.0));
                if y <= 0.0 || y >= max {
                    dir = -dir;
                }
                app.set_remux_scroll(-y);
            }
            if since >= WARMUP + WINDOW {
                let hops = std::mem::take(&mut *hops.lock().unwrap());
                let maps = std::mem::take(&mut *maps.lock().unwrap());
                // A filter change: kept and mapped on the UI thread, then the hop timed; the next
                // frame draws it and reports.
                filtered.set_filter(Mode::Remux, QueueFilter::Failed);
                filtered.remap(Mode::Remux);
                let start = Instant::now();
                publisher::hop(&filtered, &filter_edits, &filter_window);
                ended = Some((hops, maps, ms(start.elapsed())));
            }
            app.window().request_redraw();
        })
        .map_err(|error| format!("no rendering notifier: {error:?}"))?;
    app.run()?;
    Ok(())
}
