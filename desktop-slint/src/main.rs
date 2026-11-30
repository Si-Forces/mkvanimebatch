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
    // Kept until the end: it polls whether the window is minimized.
    let _visibility = watch_window(&app, save, send);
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
    let window = app.as_weak();
    slint::spawn_local(async move {
        if let Some(app) = window.upgrade() {
            centre(&app).await;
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

/// How often the window asks winit whether it is minimized (X11 and Windows), which no event says.
/// On X11 each ask is one synchronous `_NET_WM_STATE` round-trip to the X server on the UI
/// thread, once a second; on Wayland winit answers `None` at once, so the poll costs
/// nothing there and is not skipped. A minimize is seen up to this late.
const MINIMIZED_POLL: std::time::Duration = std::time::Duration::from_secs(1);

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
fn watch_window(app: &App, save: Option<PathBuf>, send: intents::Intents) -> Timer {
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
    poll.start(slint::TimerMode::Repeated, MINIMIZED_POLL, move || {
        let minimized = window
            .upgrade()
            .and_then(|app| {
                app.window()
                    .with_winit_window(|window| window.is_minimized())
            })
            .flatten();
        let change = visibility.borrow_mut().minimized(minimized);
        tell(change);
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

/// Centres the window on its monitor once winit has created it (`center` in tauri.conf.json).
/// Wayland lets no client place its window, so there the compositor decides.
async fn centre(app: &App) {
    let Ok(window) = app.window().winit_window().await else {
        return;
    };
    if let Some(monitor) = window.current_monitor() {
        let (area, size) = (monitor.size(), window.outer_size());
        let origin = monitor.position();
        let offset =
            |area: u32, size: u32| i32::try_from(area.saturating_sub(size) / 2).unwrap_or(0);
        window.set_outer_position(slint::winit_030::winit::dpi::PhysicalPosition::new(
            origin.x + offset(area.width, size.width),
            origin.y + offset(area.height, size.height),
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
}
