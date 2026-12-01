//! MKV Anime Batch desktop host on Slint (ADR-0017), beside the Tauri host until the switch.

// No console window on Windows in a release build. desktop-tauri's main.rs hides it in a debug
// build too; this host keeps it there for stderr.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod appearance;
mod diagnostics;
mod inspector;
mod intents;
mod jobs;
#[cfg(target_os = "linux")]
mod opaque;
mod publisher;
mod queue;
mod renderer;
mod run_log;
mod settings;
#[cfg(test)]
mod surface_skia_tests;
mod telemetry;
#[cfg(test)]
mod ui_tests;

use mkv_anime_batch_slint_ui::{App, Focus, Surface, Tip};
use mkv_desktop_core::actor::{Core, Intent, Ports};
use mkv_desktop_core::control::{
    begin_shutdown, cancel_shutdown, cleanup_owned_processes, InspectCacheState, ScanState,
};
use mkv_desktop_core::job::JobState;
use publisher::SlintPublisher;
use renderer::{Answer, Choice, GpuStart, Renderer};
use slint::winit_030::winit::event::{ElementState, MouseButton, Touch, TouchPhase, WindowEvent};
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{CloseRequestResponse, ComponentHandle, RenderingState, Timer};
use std::cell::Cell;
use std::error::Error;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// XDG desktop entry / Wayland app id and X11 WM_CLASS (ADR-0017, 2026-11-27 amendment).
/// Installs beside the shipped `mkv-anime-batch` package until P9 renames it.
const APP_ID: &str = "mkv-anime-batch-slint";

fn main() -> Result<(), Box<dyn Error>> {
    let log_failed = diagnostics::init(diagnostics::log_dir().as_deref());

    let choice_dir = renderer::choice_dir();
    let forced = renderer::forced_from_env(std::env::var_os(renderer::RENDERER_ENV).as_deref());
    let relaunched = std::env::var_os(renderer::RELAUNCHED_ENV).is_some();
    let choice = renderer::choose(
        forced,
        choice_dir.as_deref().is_some_and(renderer::saved_software),
    );
    // Both names pinned, so neither SLINT_BACKEND nor Slint's or Skia's renderer chains pick
    // another renderer behind the host's back (renderer.rs).
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name(choice.renderer.slint_name().into())
        .select()
        .inspect_err(|error| {
            tracing::error!(
                "Cannot select the {} renderer: {error}",
                choice.renderer.slint_name()
            )
        })?;
    // Must run after platform selection (the Slint context exists) and before the window is made.
    if let Err(error) = slint::set_xdg_app_id(APP_ID) {
        tracing::warn!("Cannot set the XDG app id: {error}");
    }
    if choice.renderer == Renderer::Software {
        let why = match (relaunched, forced) {
            (true, _) => "restarted after a GPU failure".to_string(),
            (false, Some(_)) => format!("{} is software", renderer::RENDERER_ENV),
            (false, None) => format!(
                "saved after a GPU failure; {}=opengl tries the GPU again",
                renderer::RENDERER_ENV
            ),
        };
        tracing::warn!("Running on the software renderer ({why})");
    }

    // A re-launched child saves the software choice once it has drawn (save_once_drawn).
    let save = match (std::env::var_os(renderer::SAVE_ENV), &choice_dir) {
        (Some(_), Some(dir)) if choice.renderer == Renderer::Software => Some(dir.clone()),
        (Some(_), None) => {
            tracing::warn!("No local config directory: the software renderer choice is not saved");
            None
        }
        _ => None,
    };
    let start = Rc::new(Cell::new(GpuStart::Setup));
    let result = run(&choice, choice_dir, save, Rc::clone(&start), log_failed);
    if renderer::gpu_failed_at_start(choice.renderer, start.get(), result.is_err()) {
        let error = match result {
            Err(error) => error.to_string(),
            Ok(()) => "no window was created".to_string(),
        };
        if renderer::may_offer_restart(choice.renderer, relaunched) {
            return gpu_failed(&error);
        }
        tracing::error!("The GPU renderer could not start: {error}");
        return Err(error.into());
    }
    result.inspect_err(|error| tracing::error!("The app stopped with an error: {error}"))
}

/// OpenGL failed before the first frame: ask, then on yes re-launch in software mode; the child
/// saves the choice once it has drawn, so a restart that fails too saves nothing. No, or no dialog
/// at all, exits with the error: there is no silent re-launch.
fn gpu_failed(error: &str) -> Result<(), Box<dyn Error>> {
    tracing::error!("The GPU renderer could not start: {error}");
    match renderer::ask_restart() {
        Answer::No => return Err(format!("The GPU renderer could not start: {error}").into()),
        Answer::Unavailable(reason) => {
            tracing::error!("No dialog could be shown to offer software mode: {reason}");
            return Err(format!("The GPU renderer could not start: {error}").into());
        }
        Answer::Yes => {}
    }
    std::env::current_exe()
        .and_then(|exe| {
            renderer::relaunch_command(
                &exe,
                std::env::var_os("APPIMAGE"),
                std::env::var_os("APPDIR"),
                std::env::var_os("ARGV0"),
                std::env::args_os().skip(1),
            )
            .spawn()
        })
        .map(drop)
        .map_err(|error| {
            tracing::error!("Cannot restart in software mode: {error}");
            error.into()
        })
}

/// Builds the window and the Desktop Core, runs the event loop, then tears down. On OpenGL,
/// `start` says whether a frame was drawn or the window never came up (see [`watch_start`]).
/// `choice_dir` holds the saved software choice; `save` names the directory to save it in once a
/// frame is drawn.
fn run(
    choice: &Choice,
    choice_dir: Option<PathBuf>,
    save: Option<PathBuf>,
    start: Rc<Cell<GpuStart>>,
    log_failed: Option<String>,
) -> Result<(), Box<dyn Error>> {
    // The Desktop Core actor, its scans and its jobs run here; Slint keeps the main thread.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let job = JobState::new(runtime.handle().clone());
    let scan = Arc::new(ScanState::default());
    let app = App::new()?;
    // Before the first frame: a saved theme pins the colour scheme from the start.
    appearance::wire(&app, renderer::config_dir(), choice.renderer);
    if choice.renderer == Renderer::OpenGl {
        app.global::<Surface>().set_gpu(true);
        watch_start(
            &app,
            choice_dir.filter(|_| choice.forget_saved),
            Rc::clone(&start),
        );
    }
    publisher::install_models(&app);
    // Held until the end: the actor stops once every handle is gone.
    let publisher = SlintPublisher::new(&app);
    let core = Core::spawn(
        runtime.handle().clone(),
        publisher.clone(),
        Ports::engine(Arc::clone(&scan), InspectCacheState::default(), job.clone()),
    );
    run_log::wire(&app, &publisher, run_log::system_clipboard());
    runtime.spawn(run_log::load(&core, &publisher));
    let send = intents::wire(
        &app,
        core.clone(),
        runtime.handle().clone(),
        publisher.clone(),
    );
    let fit = Rc::new(FitState::default());
    // Kept until the end: it polls whether the window is minimized or maximized and which monitor
    // it is on.
    let _visibility = watch_window(&app, save, send, Rc::clone(&fit));
    // A packaged Windows build has no console, so the log file is its only output: say once, in
    // the window, that there is none (ADR-0017 decision 9). Elsewhere stderr has it.
    if let Some(text) = log_failed.filter(|_| cfg!(target_os = "windows")) {
        app.invoke_notice(diagnostics::LOG_FAILED_TITLE.into(), text.into());
    }
    // Rounded corners over a transparent window on Linux alone, as the webview's `is-linux`
    // styling; Windows and macOS draw a square, opaque window (tauri.conf.json `transparent`).
    app.set_rounded(cfg!(target_os = "linux"));
    let (window, boot) = (app.as_weak(), core.state());
    slint::spawn_local(async move {
        if let (Ok(state), Some(app)) = (boot.await, window.upgrade()) {
            intents::apply_boot_state(&app, &publisher, &state);
        }
    })?;

    let close = {
        let (window, job, scan) = (app.as_weak(), job.clone(), Arc::clone(&scan));
        let closing = Arc::new(AtomicBool::new(false));
        move || {
            start_close(
                window.clone(),
                job.clone(),
                Arc::clone(&scan),
                Arc::clone(&closing),
            )
        }
    };
    app.on_close_window(close.clone());
    app.window().on_close_requested(move || {
        close();
        CloseRequestResponse::KeepWindowShown
    });
    let window = app.as_weak();
    app.on_minimize_window(move || {
        if let Some(app) = window.upgrade() {
            minimize(&app);
        }
    });
    let (window, refit) = (app.as_weak(), Rc::clone(&fit));
    app.on_toggle_maximize_window(move || {
        if let Some(app) = window.upgrade() {
            toggle_maximize(&app, &refit);
        }
    });
    let window = app.as_weak();
    slint::spawn_local(async move {
        if let Some(app) = window.upgrade() {
            fit_and_centre(&app, &fit).await;
        }
    })?;

    // Kept for the end: a failed event loop still tears down first. From here an error before
    // the first frame is the GPU's, unless the first frame cannot be watched.
    if start.get() == GpuStart::Setup {
        start.set(GpuStart::Pending);
    }
    let result = app.run();

    // The event loop can end without a close request, or fail; tear down all the same. Idempotent
    // after a Close that already did, and safe beside one still tearing down: both cancel, then
    // wait (aborting the pipeline after the timeout) for the same job and scan to end.
    begin_shutdown(&job, &scan);
    let scan_state = Arc::clone(&scan);
    match std::thread::spawn(move || cleanup_owned_processes(&job, &scan_state)).join() {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::error!("Teardown after the event loop failed: {error}"),
        Err(payload) => tracing::error!(
            "Teardown after the event loop panicked: {}",
            diagnostics::panic_text(&*payload)
        ),
    }
    // Nothing the teardown stopped is left to wait for; a stuck blocking task must not hold exit.
    runtime.shutdown_background();
    result.map_err(Into::into)
}

/// How long the OpenGL window may take to appear, counted from the event loop's first pass. Skia
/// creates its OpenGL surface on the event loop thread, in the same step that creates the window,
/// once Slint's wait of at most 500 ms for the desktop appearance is over; a slow driver delays
/// this timer as much as the window.
const WINDOW_DEADLINE: std::time::Duration = std::time::Duration::from_secs(2);

/// Watches an OpenGL start. At Slint 1.19.0 a failed OpenGL surface ends the event loop with an
/// error whether Slint creates the window as it resumes or later, after the appearance wait
/// (ADR-0017, 2026-11-20 amendment); at 45cb2b3 the later path kept the error and idled with no
/// window, so the deadline below stays as a backstop. The first drawn frame marks `Drew` (and
/// forgets a saved software choice when `forget` names its directory) and bumps `Surface.epoch`
/// once (independent of `GpuStart`), which also ends the Log drawer's one-frame warm-up; a
/// refused notifier sets it at once, so a closed drawer skips the warm-up. No window by
/// [`WINDOW_DEADLINE`] marks `NoWindow` and quits the loop, which then returns any error Slint
/// kept.
fn watch_start(app: &App, forget: Option<PathBuf>, start: Rc<Cell<GpuStart>>) {
    let drawn = Rc::clone(&start);
    let forgetting = forget.is_some();
    let surface_window = app.as_weak();
    let mut surface_bumped = false;
    // Skia answers the notifier; only the software renderer would refuse it.
    let notified = app.window().set_rendering_notifier(move |state, _| {
        if matches!(state, RenderingState::AfterRendering) {
            if !surface_bumped {
                surface_bumped = true;
                if let Some(app) = surface_window.upgrade() {
                    app.global::<Surface>().set_epoch(1);
                }
            }
            if drawn.get() == GpuStart::Pending {
                drawn.set(GpuStart::Drew);
                if let Some(dir) = &forget {
                    match renderer::forget_saved(dir) {
                        Ok(()) => {
                            tracing::info!("OpenGL drew: the software renderer choice is forgotten")
                        }
                        Err(error) => {
                            tracing::warn!("Cannot forget the software renderer choice: {error}")
                        }
                    }
                }
            }
        }
    });
    if let Err(error) = notified {
        // Unwatched, no error counts as the GPU's: no fallback rather than a false one.
        // With no first-frame callback, skip the drawer's one-frame warm-up.
        app.global::<Surface>().set_epoch(1);
        tracing::warn!("Cannot watch for the first frame, so no GPU fallback: {error:?}");
        if forgetting {
            tracing::warn!(
                "The saved software renderer choice is kept: no frame can confirm the GPU"
            );
        }
        start.set(GpuStart::Unwatched);
    }
    let window = app.as_weak();
    // A timer counts from when it is armed, so arm the deadline on the loop's first pass: time
    // spent before the loop (a loaded machine, a slow Wayland connect) must not count.
    Timer::single_shot(std::time::Duration::ZERO, move || {
        Timer::single_shot(WINDOW_DEADLINE, move || {
            let created = window
                .upgrade()
                .is_some_and(|app| app.window().with_winit_window(|_| ()).is_some());
            if !created && start.get() == GpuStart::Pending {
                start.set(GpuStart::NoWindow);
                let _ = slint::quit_event_loop();
            }
        });
    });
}

/// How often the window asks winit whether it is minimized (X11 and Windows) or maximized and which
/// monitor it is on, which no event says. On X11 each state ask is one synchronous `_NET_WM_STATE`
/// round-trip to the X server on the UI thread, two a second; on Wayland winit answers from its
/// last configure, so the poll costs next to nothing there and is not skipped. The monitor ask
/// reads winit's cached monitor. A minimize, a same-size maximize or a monitor change is seen up to
/// this late.
const WINDOW_POLL: std::time::Duration = std::time::Duration::from_secs(1);

/// The winit window events that affect the hover tooltip or the keyboard-focus ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowTipEvent {
    MousePress { left: bool },
    Release,
    CursorLeft,
    MouseWheel,
    FocusLost,
    Other,
}

impl WindowTipEvent {
    fn from_winit(event: &WindowEvent) -> Self {
        match event {
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } => Self::MousePress {
                left: *button == MouseButton::Left,
            },
            // Slint turns a finger's touch into a left press, but winit sends it as `Touch`.
            WindowEvent::Touch(Touch {
                phase: TouchPhase::Started,
                ..
            }) => Self::MousePress { left: true },
            WindowEvent::MouseInput {
                state: ElementState::Released,
                ..
            }
            | WindowEvent::Touch(Touch {
                phase: TouchPhase::Ended | TouchPhase::Cancelled,
                ..
            }) => Self::Release,
            WindowEvent::CursorLeft { .. } => Self::CursorLeft,
            WindowEvent::MouseWheel { .. } => Self::MouseWheel,
            WindowEvent::Focused(false) => Self::FocusLost,
            _ => Self::Other,
        }
    }
}

/// What a [`WindowTipEvent`] asks of `Tip`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TipEffect {
    None,
    /// Hide any shown card without latching `press-quiet`.
    Hide,
    /// Hide any shown card and latch `press-quiet` on hovered areas, and on areas entered until
    /// the release.
    Press,
    /// End the press: areas entered after it show their cards again.
    Release,
}

/// What a [`WindowTipEvent`] asks of `Focus.keyboard` and `Tip`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowTipAction {
    clear_keyboard: bool,
    tip: TipEffect,
}

/// Decides how a winit window event updates `Focus.keyboard` and `Tip`: any mouse press or touch
/// dismisses the hover tooltip and latches `press-quiet`, until the pointer leaves, on hovered areas
/// and on areas entered before its release (a left press also hides the keyboard-focus ring); the
/// pointer leaving, a wheel and losing focus dismiss the tooltip.
fn window_tip_action(event: WindowTipEvent) -> WindowTipAction {
    match event {
        WindowTipEvent::MousePress { left } => WindowTipAction {
            clear_keyboard: left,
            tip: TipEffect::Press,
        },
        WindowTipEvent::CursorLeft | WindowTipEvent::MouseWheel | WindowTipEvent::FocusLost => {
            WindowTipAction {
                clear_keyboard: false,
                tip: TipEffect::Hide,
            }
        }
        WindowTipEvent::Release => WindowTipAction {
            clear_keyboard: false,
            tip: TipEffect::Release,
        },
        WindowTipEvent::Other => WindowTipAction {
            clear_keyboard: false,
            tip: TipEffect::None,
        },
    }
}

/// Applies a [`WindowTipAction`] to `app` — the single production source of `Tip.pressed()`,
/// called from `watch_window`'s winit filter and mirrored by `ui_tests` (whose testing backend
/// has no winit).
fn apply_window_tip_action(app: &App, action: WindowTipAction) {
    if action.clear_keyboard {
        app.global::<Focus>().set_keyboard(false);
    }
    match action.tip {
        TipEffect::None => {}
        TipEffect::Hide => app.global::<Tip>().invoke_hide(),
        TipEffect::Press => app.global::<Tip>().invoke_pressed(),
        TipEffect::Release => app.global::<Tip>().invoke_released(),
    }
}

/// Mirrors `watch_window`'s winit left-press notification for headless `ui_tests`, which run
/// without winit.
#[cfg(test)]
pub(crate) fn notify_window_press(app: &App) {
    apply_window_tip_action(
        app,
        window_tip_action(WindowTipEvent::MousePress { left: true }),
    );
}

/// Mirrors `watch_window`'s winit release notification for headless `ui_tests`.
#[cfg(test)]
pub(crate) fn notify_window_release(app: &App) {
    apply_window_tip_action(app, window_tip_action(WindowTipEvent::Release));
}

fn handle_window_tip_event(window: &slint::Weak<App>, event: &WindowEvent) {
    let action = window_tip_action(WindowTipEvent::from_winit(event));
    if action.clear_keyboard || action.tip != TipEffect::None {
        if let Some(app) = window.upgrade() {
            apply_window_tip_action(&app, action);
        }
    }
}

/// Watches winit's window events, through Slint's one window event filter:
///
/// - Clears `Focus.keyboard` on any left press, so a later programmatic focus draws no ring.
/// - Hides the hover tooltip on `CursorLeft`, wheel and focus loss, and hides and latches it on
///   any mouse press or touch ([`window_tip_action`]).
/// - Tells the core whether the window shows (`Intent::ViewVisible`), so it samples no telemetry
///   while hidden (`telemetry::Visibility`); the returned timer polls `is_minimized` and must be
///   kept.
/// - With `save`, saves the software choice once the re-launched child has drawn. Slint's
///   software renderer refuses the rendering notifier, so this watches winit's first
///   `RedrawRequested` and saves on a later loop pass, after Slint has drawn: a failed draw ends
///   the loop first, and nothing is saved. A first redraw that drew nothing (the window occluded
///   at start) still saves; the software renderer it saves is the one that does not fail to start.
/// - Resyncs `App.maximized` from winit in the returned timer's poll: Slint does so mainly on
///   `Resized`, which a maximize that keeps the window's size never sends.
/// - Refits the minimum size to the monitor ([`fit_to_monitor`]) when the returned timer's poll
///   sees another monitor or scale factor than its last pass.
fn watch_window(
    app: &App,
    save: Option<PathBuf>,
    send: intents::Intents,
    fit: Rc<FitState>,
) -> Timer {
    let visibility = Rc::new(std::cell::RefCell::new(telemetry::Visibility::default()));
    let tell = move |visible: Option<bool>| {
        if let Some(visible) = visible {
            send.send("view_visible", Intent::ViewVisible { visible }, || {});
        }
    };
    let tell = Rc::new(tell);
    let (seen, told) = (Rc::clone(&visibility), Rc::clone(&tell));
    let mut pending = save;
    #[cfg(target_os = "linux")]
    let last_transparent = Cell::new(None::<bool>);
    let pressed = app.as_weak();
    app.window().on_winit_window_event(move |_, event| {
        handle_window_tip_event(&pressed, event);
        // The borrow ends before `told` sends.
        let change = seen.borrow_mut().event(event);
        told(change);
        #[cfg(target_os = "linux")]
        if let Some(app) = pressed.upgrade() {
            opaque::follow(&app, event, &last_transparent);
        }
        if matches!(event, WindowEvent::RedrawRequested) {
            if let Some(dir) = pending.take() {
                Timer::single_shot(
                    std::time::Duration::ZERO,
                    move || match renderer::save_software(&dir) {
                        Ok(()) => {
                            tracing::info!("Software drew: the software renderer choice is saved")
                        }
                        Err(error) => tracing::warn!(
                            "Cannot save the software renderer choice in {}: {error}",
                            dir.display()
                        ),
                    },
                );
            }
        }
        EventResult::Propagate
    });
    let poll = Timer::default();
    let window = app.as_weak();
    // The monitor size and scale factor the last refit ran for: all the fit reads of the monitor.
    let mut fitted_for = None;
    poll.start(slint::TimerMode::Repeated, WINDOW_POLL, move || {
        let app = window.upgrade();
        let minimized = app
            .as_ref()
            .and_then(|app| {
                app.window()
                    .with_winit_window(|window| window.is_minimized())
            })
            .flatten();
        let change = visibility.borrow_mut().minimized(minimized);
        tell(change);
        if let Some(app) = app {
            // Slint resyncs `maximized` mainly on `Resized`, and a maximize that keeps the window's
            // size sends none: the corners would stay rounded. Not while minimized, where winit's
            // `is_maximized` is false even for a maximized window. Setting it also sends winit the
            // state the window already has, as Slint's cached copy is the stale one.
            if minimized != Some(true) && !app.window().is_minimized() {
                let native = app
                    .window()
                    .with_winit_window(|window| window.is_maximized());
                if let Some(native) = native.filter(|&native| native != app.window().is_maximized())
                {
                    app.window().set_maximized(native);
                }
            }
            // No event says the window reached another monitor: winit's X11 backend sends
            // `Moved` before it updates the window's monitor, and Wayland sends nothing for
            // another output of the same scale, or for the first output the window enters. The
            // size, not the monitor's handle, so another resolution on the same output refits too.
            let now = (
                app.window()
                    .with_winit_window(|window| monitor_of(window).map(|monitor| monitor.size()))
                    .flatten(),
                app.window().scale_factor(),
            );
            if fitted_for != Some(now) {
                fit_to_monitor(&app, &fit);
                fitted_for = Some(now);
            }
        }
    });
    poll
}

/// Close: refuse new starts at once, tear down on a thread of its own (never the UI thread or a
/// tokio worker, ADR-0017 decision 9), then quit; on failure reopen starts and say why. The
/// window stays up during the teardown, so a second Close or Alt+F4 meanwhile is ignored rather
/// than racing a second teardown; `closing` clears only when the teardown failed.
fn start_close(
    window: slint::Weak<App>,
    job: JobState,
    scan: Arc<ScanState>,
    closing: Arc<AtomicBool>,
) {
    if closing.swap(true, Ordering::SeqCst) {
        return;
    }
    begin_shutdown(&job, &scan);
    std::thread::spawn(move || {
        // A panicking teardown takes the failure path too: left set, `closing` would refuse every
        // later Close and the window could not be closed at all.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            cleanup_owned_processes(&job, &scan)
        }))
        .unwrap_or_else(|payload| {
            Err(format!(
                "the teardown panicked: {}",
                diagnostics::panic_text(&*payload)
            ))
        });
        match result {
            Ok(()) => {
                let _ = slint::quit_event_loop();
            }
            Err(error) => {
                cancel_shutdown(&job, &scan);
                tracing::error!("Close failed: {error}");
                // `closing` clears as the failure shows, not before: a Close in between would
                // start a second teardown under the first one's failure.
                let _ = window.upgrade_in_event_loop(move |app| {
                    closing.store(false, Ordering::SeqCst);
                    app.invoke_close_failed(error.into());
                });
            }
        }
    });
}

/// Minimizes through winit. Slint caches `minimized` and only calls winit when it changes, but on
/// Wayland winit cannot report the minimized state, so after a restore the cache stays set and
/// every later minimize is dropped (ADR-0017 decision 4). Re-checked at Slint 1.19.0: still so
/// (`winitwindowadapter.rs` caches it, and winit 0.30.13's Wayland `is_minimized` is `None`).
fn minimize(app: &App) {
    app.window()
        .with_winit_window(|window| window.set_minimized(true));
}

/// Maximizes or restores through winit. Setting Slint's `Window.maximized` squares the corners and
/// drops `resize-border-width` at once, even when the window manager then refuses; through winit,
/// Slint's `window_state_event` sets `App.maximized` from the window's state on the next `Resized`.
/// The direction is winit's `is_maximized` (one X11 round trip per click), not Slint's state: a
/// maximize that keeps the size sends no `Resized`, so Slint's state says restored until
/// `watch_window`'s poll resyncs it. It refits first, so a maximize within a poll of a move to a
/// smaller monitor does not meet the old minimum.
fn toggle_maximize(app: &App, fit: &FitState) {
    fit_to_monitor(app, fit);
    app.window()
        .with_winit_window(|window| window.set_maximized(!window.is_maximized()));
}

/// Default minimum logical window size from `app.slint` (matching `tauri.conf.json`).
const DEFAULT_MIN_WIDTH: f32 = 760.0;
const DEFAULT_MIN_HEIGHT: f32 = 520.0;

/// The smallest logical minimum size the clamp goes down to. A monitor smaller than this gets no
/// fit: winit's X11 backend reports a 1x1 dummy monitor when no output is on.
const FLOOR_MIN_WIDTH: f32 = 320.0;
const FLOOR_MIN_HEIGHT: f32 = 240.0;

/// Logical desktop chrome reserve (panels, taskbars, docks) subtracted from the full monitor
/// resolution, since winit 0.30 does not expose workarea (`_NET_WORKAREA` / `SPI_GETWORKAREA`).
/// A guess, not a measurement: it leaves 1366x768 at 1x and 1.25x and 1920x1080 at 1.25x on the
/// 760x520 minimum, and lowers it only where the monitor itself is barely larger than that.
const WORKAREA_MARGIN_X: f64 = 64.0;
const WORKAREA_MARGIN_Y: f64 = 64.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct MonitorFit {
    min_logical: (f32, f32),
    min_physical: (u32, u32),
    shrink_physical: Option<(u32, u32)>,
}

/// Computes the clamped minimum size and, if `current_physical` exceeds the monitor's usable area,
/// the physical size to shrink the window to; a zero-sized window (Windows while minimized) is not
/// shrunk. Returns `None` for a monitor smaller than the floor, or a non-finite or non-positive
/// scale.
fn monitor_fit(
    monitor_physical: (u32, u32),
    scale_factor: f64,
    current_physical: (u32, u32),
) -> Option<MonitorFit> {
    if !scale_factor.is_finite() || scale_factor <= 0.0 {
        return None;
    }
    let (mon_w, mon_h) = (
        f64::from(monitor_physical.0) / scale_factor,
        f64::from(monitor_physical.1) / scale_factor,
    );
    if mon_w < f64::from(FLOOR_MIN_WIDTH) || mon_h < f64::from(FLOOR_MIN_HEIGHT) {
        return None;
    }
    let usable =
        |mon: f64, margin: f64, floor: f32| (mon - margin).max(f64::from(floor)).floor() as f32;
    let usable_w = usable(mon_w, WORKAREA_MARGIN_X, FLOOR_MIN_WIDTH);
    let usable_h = usable(mon_h, WORKAREA_MARGIN_Y, FLOOR_MIN_HEIGHT);

    let min_w = DEFAULT_MIN_WIDTH.min(usable_w);
    let min_h = DEFAULT_MIN_HEIGHT.min(usable_h);

    let to_physical =
        |logical: f32| -> u32 { (f64::from(logical) * scale_factor).round().max(1.0) as u32 };
    let min_phys_w = to_physical(min_w).min(monitor_physical.0);
    let min_phys_h = to_physical(min_h).min(monitor_physical.1);

    let usable_phys_w = to_physical(usable_w).min(monitor_physical.0);
    let usable_phys_h = to_physical(usable_h).min(monitor_physical.1);
    let has_size = current_physical.0 > 0 && current_physical.1 > 0;
    let shrink_physical =
        if has_size && (current_physical.0 > usable_phys_w || current_physical.1 > usable_phys_h) {
            Some((
                current_physical.0.min(usable_phys_w).max(min_phys_w),
                current_physical.1.min(usable_phys_h).max(min_phys_h),
            ))
        } else {
            None
        };

    Some(MonitorFit {
        min_logical: (min_w, min_h),
        min_physical: (min_phys_w, min_phys_h),
        shrink_physical,
    })
}

/// What the monitor fit keeps between refits.
#[derive(Default)]
struct FitState {
    /// A fit has run on the unmaximized window, so its size is the user's: later fits never shrink
    /// it, and a window moved to a smaller monitor keeps its size. A window that starts maximized
    /// keeps the shrink for a later fit while unmaximized (the next maximize toggle or monitor
    /// change).
    fitted: Cell<bool>,
    /// The physical minimum last given to winit. Slint sends winit its minimum, in physical pixels,
    /// only when the logical one changes, so after a scale change that keeps the logical minimum
    /// the host must.
    min_physical: Cell<Option<(u32, u32)>>,
}

/// Applies [`monitor_fit`] for the window's monitor ([`monitor_of`]). Updates Slint's
/// `min-window-width`/`min-window-height`, and winit's `min_inner_size` at once, so a shrink right
/// afterwards is not clamped to the old hints. The first fit of the unmaximized window (winit's
/// state, as in [`toggle_maximize`]) also shrinks it when it is larger than the monitor's usable
/// area. Every fit recomputes the minimum, so a logically bigger monitor (or a lower scale) raises
/// it back towards the 760x520 the layout is made for, and Slint grows a smaller window to the
/// raised minimum, as Tauri's fixed minimum keeps it. Returns the window's physical size, the
/// requested one after a shrink (the frameless window's inner and outer sizes are the same), or
/// `None` when there is no monitor to fit.
fn fit_to_monitor(app: &App, state: &FitState) -> Option<(u32, u32)> {
    let (monitor_physical, current, maximized) = app.window().with_winit_window(|window| {
        let monitor = monitor_of(window)?.size();
        let inner = window.inner_size();
        Some((
            (monitor.width, monitor.height),
            (inner.width, inner.height),
            window.is_maximized(),
        ))
    })??;
    let scale = f64::from(app.window().scale_factor());
    let fit = monitor_fit(monitor_physical, scale, current)?;
    app.set_min_window_width(fit.min_logical.0);
    app.set_min_window_height(fit.min_logical.1);
    if state.min_physical.replace(Some(fit.min_physical)) != Some(fit.min_physical) {
        app.window().with_winit_window(|window| {
            window.set_min_inner_size(Some(slint::winit_030::winit::dpi::PhysicalSize::new(
                fit.min_physical.0,
                fit.min_physical.1,
            )));
        });
    }
    if !maximized && !state.fitted.replace(true) {
        if let Some((w, h)) = fit.shrink_physical {
            app.window().set_size(slint::PhysicalSize::new(w, h));
            return Some((w, h));
        }
    }
    Some(current)
}

/// The window's monitor, or the primary one before winit knows which it is on. Wayland has no
/// primary and tells the window's output, and its scale, only after the first frame; until then
/// there is nothing to fit, since a fit at the starting scale of 1 would spend the first shrink.
fn monitor_of(
    window: &slint::winit_030::winit::window::Window,
) -> Option<slint::winit_030::winit::monitor::MonitorHandle> {
    window
        .current_monitor()
        .or_else(|| window.primary_monitor())
}

/// Fits the window's minimum and initial size to its monitor, then centres it once winit has
/// created it (`center` in tauri.conf.json). Wayland lets no client place its window, and knows
/// its output only after the first frame: `watch_window`'s poll fits it then.
async fn fit_and_centre(app: &App, fit: &FitState) {
    let Ok(window) = app.window().winit_window().await else {
        return;
    };
    let size = fit_to_monitor(app, fit).unwrap_or_else(|| {
        let size = window.outer_size();
        (size.width, size.height)
    });
    if let Some(monitor) = monitor_of(&window) {
        let area = monitor.size();
        let origin = monitor.position();
        let offset =
            |area: u32, size: u32| i32::try_from(area.saturating_sub(size) / 2).unwrap_or(0);
        window.set_outer_position(slint::winit_030::winit::dpi::PhysicalPosition::new(
            origin.x + offset(area.width, size.0),
            origin.y + offset(area.height, size.1),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_drawer_skips_warm_up_when_the_notifier_is_refused() {
        i_slint_backend_testing::init_no_event_loop();
        let app = App::new().unwrap();
        let start = Rc::new(Cell::new(GpuStart::Pending));
        watch_start(&app, None, Rc::clone(&start));
        assert_eq!(start.get(), GpuStart::Unwatched);
        assert_eq!(app.global::<Surface>().get_epoch(), 1);
    }

    #[test]
    fn window_tip_event_decisions_match_winit_rules() {
        assert_eq!(
            window_tip_action(WindowTipEvent::MousePress { left: true }),
            WindowTipAction {
                clear_keyboard: true,
                tip: TipEffect::Press,
            }
        );
        assert_eq!(
            window_tip_action(WindowTipEvent::MousePress { left: false }),
            WindowTipAction {
                clear_keyboard: false,
                tip: TipEffect::Press,
            }
        );
        for event in [
            WindowTipEvent::CursorLeft,
            WindowTipEvent::MouseWheel,
            WindowTipEvent::FocusLost,
        ] {
            assert_eq!(
                window_tip_action(event),
                WindowTipAction {
                    clear_keyboard: false,
                    tip: TipEffect::Hide,
                },
                "{event:?} hides the tooltip without latching or clearing keyboard focus"
            );
        }
        assert_eq!(
            window_tip_action(WindowTipEvent::Release),
            WindowTipAction {
                clear_keyboard: false,
                tip: TipEffect::Release,
            }
        );
        assert_eq!(
            window_tip_action(WindowTipEvent::Other),
            WindowTipAction {
                clear_keyboard: false,
                tip: TipEffect::None,
            }
        );
        // `MouseInput`, `Touch`, `CursorLeft` and `MouseWheel` carry winit's `DeviceId`, whose only
        // constructor (`DeviceId::dummy`) is `unsafe` and forbidden workspace-wide.
        assert_eq!(
            WindowTipEvent::from_winit(&WindowEvent::Focused(false)),
            WindowTipEvent::FocusLost
        );
        assert_eq!(
            WindowTipEvent::from_winit(&WindowEvent::Focused(true)),
            WindowTipEvent::Other
        );
        assert_eq!(
            WindowTipEvent::from_winit(&WindowEvent::RedrawRequested),
            WindowTipEvent::Other
        );
    }

    #[test]
    fn window_tip_actions_update_the_ring_and_the_card() {
        i_slint_backend_testing::init_no_event_loop();
        let app = App::new().unwrap();
        let (focus, tip) = (app.global::<Focus>(), app.global::<Tip>());
        // (event, ring kept, press-serial after it, held after it, card kept)
        let cases = [
            (
                WindowTipEvent::MousePress { left: true },
                false,
                1,
                true,
                false,
            ),
            (WindowTipEvent::Release, true, 1, false, true),
            (
                WindowTipEvent::MousePress { left: false },
                true,
                2,
                true,
                false,
            ),
            (WindowTipEvent::CursorLeft, true, 2, true, false),
            (WindowTipEvent::MouseWheel, true, 2, true, false),
            (WindowTipEvent::FocusLost, true, 2, true, false),
            (WindowTipEvent::Other, true, 2, true, true),
        ];
        for (event, keyboard, serial, held, visible) in cases {
            focus.set_keyboard(true);
            tip.set_text("tip".into());
            tip.set_visible(true);
            apply_window_tip_action(&app, window_tip_action(event));
            assert_eq!(tip.get_visible(), visible, "{event:?} card");
            assert_eq!(focus.get_keyboard(), keyboard, "{event:?} ring");
            assert_eq!(tip.get_press_serial(), serial, "{event:?} press-serial");
            assert_eq!(tip.get_held(), held, "{event:?} held");
        }
    }

    #[test]
    fn desktop_entry_matches_app_id() {
        let rel = format!("packaging/{APP_ID}.desktop");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(&rel);
        assert!(
            path.is_file(),
            "expected desktop entry at {}",
            path.display()
        );
        let desktop = include_str!("../packaging/mkv-anime-batch-slint.desktop");
        let field = |key: &str| {
            desktop
                .lines()
                .find_map(|line| line.strip_prefix(&format!("{key}=")))
                .unwrap_or_else(|| panic!("missing {key}= in {rel}"))
        };
        assert_eq!(field("Exec"), APP_ID);
        assert_eq!(field("Icon"), APP_ID);
        assert_eq!(field("StartupWMClass"), APP_ID);
    }

    #[test]
    fn app_default_min_window_size_matches_host_constants() {
        i_slint_backend_testing::init_no_event_loop();
        let app = App::new().unwrap();
        assert_eq!(app.get_min_window_width(), DEFAULT_MIN_WIDTH);
        assert_eq!(app.get_min_window_height(), DEFAULT_MIN_HEIGHT);
    }

    #[test]
    fn monitor_fit_clamps_scaled_and_small_screens_without_affecting_normal_displays() {
        // An 11.6-inch 1366x768 laptop on Linux Mint 22.3 X11 runs at winit's 17/12 scale: xprop
        // showed the 760x520 minimum as 1077x737, and maximize failed until the scale was 1.
        let mint_laptop = monitor_fit((1366, 768), 17.0 / 12.0, (1303, 907)).unwrap();
        assert_eq!(mint_laptop.min_logical, (760.0, 478.0));
        assert_eq!(mint_laptop.min_physical, (1077, 677));
        assert_eq!(mint_laptop.shrink_physical, Some((1275, 677)));

        // 1366x768 at 1x and 1.25x, 1920x1080 at 1.25x keep the minimum. Only the 920x640 window
        // at 1.25x, 800 px tall on a 768 px screen, shrinks.
        for (monitor, scale, window, shrink) in [
            ((1366, 768), 1.0, (920, 640), None),
            ((1366, 768), 1.25, (1150, 800), Some((1150, 688))),
            ((1920, 1080), 1.25, (1150, 800), None),
        ] {
            let fit = monitor_fit(monitor, scale, window).unwrap();
            assert_eq!(fit.min_logical, (DEFAULT_MIN_WIDTH, DEFAULT_MIN_HEIGHT));
            assert_eq!(fit.shrink_physical, shrink, "{monitor:?} at {scale}");
        }

        // 1920x1080 at 2x (960x540 logical): the height clamps.
        let fhd_2x = monitor_fit((1920, 1080), 2.0, (1840, 1280)).unwrap();
        assert_eq!(fhd_2x.min_logical, (760.0, 476.0));
        assert_eq!(fhd_2x.min_physical, (1520, 952));
        assert_eq!(fhd_2x.shrink_physical, Some((1792, 952)));

        // 1024x768 at 17/12: the width clamps too.
        let xga_scaled = monitor_fit((1024, 768), 17.0 / 12.0, (1303, 907)).unwrap();
        assert_eq!(xga_scaled.min_logical, (658.0, 478.0));
        assert_eq!(xga_scaled.min_physical, (932, 677));
        assert_eq!(xga_scaled.shrink_physical, Some((932, 677)));

        // Only the width too wide: the width shrinks.
        let wide = monitor_fit((1024, 900), 1.0, (1000, 640)).unwrap();
        assert_eq!(wide.shrink_physical, Some((960, 640)));

        // A narrow window too tall shrinks in height and grows to the minimum width.
        let narrow = monitor_fit((1366, 768), 17.0 / 12.0, (500, 907)).unwrap();
        assert_eq!(narrow.shrink_physical, Some((1077, 677)));

        // A monitor within the margin of the floor: the minimum stops at the floor.
        let floor = monitor_fit((350, 260), 1.0, (920, 640)).unwrap();
        assert_eq!(floor.min_logical, (FLOOR_MIN_WIDTH, FLOOR_MIN_HEIGHT));
        assert_eq!(floor.shrink_physical, Some((320, 240)));

        // A zero-sized window (Windows while minimized) is not shrunk.
        let minimized = monitor_fit((1366, 768), 17.0 / 12.0, (0, 0)).unwrap();
        assert_eq!(minimized.shrink_physical, None);

        // A monitor smaller than the floor (X11's 1x1 dummy, a zero size) or an unusable scale
        // gives no fit.
        for (monitor, scale) in [
            ((1, 1), 1.0),
            ((319, 768), 1.0),
            ((1366, 239), 1.0),
            ((0, 768), 1.0),
            ((1366, 768), 0.0),
            ((1366, 768), -1.0),
            ((1366, 768), f64::NAN),
            ((1366, 768), f64::INFINITY),
        ] {
            assert_eq!(
                monitor_fit(monitor, scale, (920, 640)),
                None,
                "{monitor:?} at {scale}"
            );
        }
    }
}
