//! MKV Anime Batch native Slint desktop host (ADR-0017).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod appearance;
mod diagnostics;
mod inspector;
mod intents;
mod jobs;
mod languages;
mod preferences;
mod publisher;
mod queue;
mod renderer;
mod run_log;
mod settings;
mod telemetry;
#[cfg(test)]
mod ui_tests;
mod window_rounding;

use mkv_anime_batch_ui::{App, Surface, Theme};
use mkv_desktop_core::actor::{Core, Intent, Ports};
use mkv_desktop_core::control::{
    begin_shutdown, cancel_shutdown, cleanup_owned_processes, InspectCacheState, ScanState,
};
use mkv_desktop_core::job::JobState;
use publisher::SlintPublisher;
use renderer::Renderer;
use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
use slint::{CloseRequestResponse, ComponentHandle, RenderingState};
use std::error::Error;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const APP_ID: &str = "mkv-anime-batch";

fn main() -> std::process::ExitCode {
    let Err(error) = run() else {
        return std::process::ExitCode::SUCCESS;
    };
    // Started from a launcher, the app has no console to show a failed start (no usable OpenGL),
    // so it says so itself: a message box on Windows, zenity on Linux where it is installed. The
    // log keeps the error too.
    let text = format!(
        "{error}\n\nIf the window could not be drawn, start the app with the environment \
         variable {}=software.",
        renderer::RENDERER_ENV
    );
    tracing::error!("Startup failed: {text}");
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("MKV Anime Batch could not start")
        .set_description(text)
        .show();
    std::process::ExitCode::FAILURE
}

fn run() -> Result<(), Box<dyn Error>> {
    let log_failed = diagnostics::init(diagnostics::log_dir().as_deref());

    let renderer = Renderer::from_env();
    let selector = slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name(renderer.slint_name().into());
    // Windows 11 rounds and shadows a frameless window only when asked. The window is opaque
    // there (`rounded` is only enabled on composited Linux sessions), though Slint creates every
    // window transparent.
    #[cfg(target_os = "windows")]
    let selector = selector.with_winit_window_attributes_hook(|attributes| {
        use slint::winit_030::winit::platform::windows::{
            CornerPreference, WindowAttributesExtWindows,
        };
        attributes
            .with_transparent(false)
            .with_corner_preference(CornerPreference::Round)
            .with_undecorated_shadow(true)
    });
    let should_round = window_rounding::capture_session();
    selector.select()?;
    if let Err(error) = slint::set_xdg_app_id(APP_ID) {
        tracing::warn!("Cannot set the XDG app id: {error}");
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let job = JobState::new(runtime.handle().clone());
    let scan = Arc::new(ScanState::default());

    let app = App::new()?;
    app.global::<Theme>()
        .set_glass(renderer != Renderer::Software);
    appearance::wire(&app, renderer::config_dir());
    publisher::install_models(&app);

    let publisher = SlintPublisher::new(&app);
    let core = Core::spawn(
        runtime.handle().clone(),
        publisher.clone(),
        Ports::engine(
            Arc::clone(&scan),
            InspectCacheState::default(),
            job.clone(),
            preferences::LanguageFile(renderer::config_dir()),
        ),
    );
    run_log::wire(&app, &publisher, run_log::system_clipboard());
    let intents = intents::wire(
        &app,
        core.clone(),
        runtime.handle().clone(),
        publisher.clone(),
    );

    // Re-measure text-sized layouts once Skia has created its surface (`Surface` in theme.slint).
    // The software renderer keeps its text cache and refuses the notifier.
    let weak_app = app.as_weak();
    let mut bumped = false;
    let _ = app.window().set_rendering_notifier(move |state, _| {
        if bumped || !matches!(state, RenderingState::AfterRendering) {
            return;
        }
        bumped = true;
        if let Some(app) = weak_app.upgrade() {
            app.global::<Surface>().set_epoch(1);
        }
    });

    app.window().on_winit_window_event(move |_, event| {
        if let WindowEvent::Occluded(occluded) = event {
            intents.send("view_visible", Intent::ViewVisible { visible: !occluded });
        }
        EventResult::Propagate
    });

    if let Some(text) = log_failed.filter(|_| cfg!(target_os = "windows")) {
        app.invoke_notice(diagnostics::LOG_FAILED_TITLE.into(), text.into());
    }
    app.set_rounded(should_round());

    let boot = core.state();
    let boot_pub = publisher.clone();
    slint::spawn_local(async move {
        if let Ok(state) = boot.await {
            boot_pub.push_state(&state);
        }
    })?;

    wire_close(&app, job.clone(), Arc::clone(&scan));

    let window = app.as_weak();
    app.on_minimize_window(move || {
        if let Some(app) = window.upgrade() {
            app.window().with_winit_window(|w| w.set_minimized(true));
        }
    });

    let window = app.as_weak();
    app.on_toggle_maximize_window(move || {
        if let Some(app) = window.upgrade() {
            app.window()
                .with_winit_window(|w| w.set_maximized(!w.is_maximized()));
        }
    });

    let result = app.run();

    begin_shutdown(&job, &scan);
    let scan_state = Arc::clone(&scan);
    if let Ok(Err(error)) =
        std::thread::spawn(move || cleanup_owned_processes(&job, &scan_state)).join()
    {
        tracing::error!("Teardown after the event loop failed: {error}");
    }
    runtime.shutdown_background();
    result.map_err(Into::into)
}

fn wire_close(app: &App, job: JobState, scan: Arc<ScanState>) {
    let close = {
        let window = app.as_weak();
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
}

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
    std::thread::spawn(move || match cleanup_owned_processes(&job, &scan) {
        Ok(()) => {
            let _ = slint::quit_event_loop();
        }
        Err(error) => {
            cancel_shutdown(&job, &scan);
            tracing::error!("Close failed: {error}");
            let _ = window.upgrade_in_event_loop(move |app| {
                closing.store(false, Ordering::SeqCst);
                app.invoke_close_failed(error.into());
            });
        }
    });
}
