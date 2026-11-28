//! The maximized window's opaque region on Wayland (#250). Slint's winit backend creates every
//! Linux window transparent, whatever `Window.background` says (i-slint-backend-winit-1.19.0
//! winitwindowadapter.rs:958; only macOS follows the background), so winit sets no
//! `wl_surface` opaque region and KWin blends the whole window over the desktop every frame,
//! even maximized, when it is square and opaque. Following the window's state with winit's
//! transparency hint gives the maximized window an opaque region. winit's X11
//! `set_transparent` does nothing.

use mkv_anime_batch_slint_ui::App;
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::WinitWindowAccessor;
use slint::ComponentHandle;
use std::cell::Cell;

/// For `on_winit_window_event`: before each frame (the hook runs before Slint draws), marks the
/// window transparent only while it is rounded and Slint's `maximized` is false. Slint's state,
/// not winit's, is what the corners are drawn from, so a frame drawn rounded right after the
/// title bar's restore is never under an opaque region; and it needs no X round trip. `last`
/// holds the hint winit has, so it is set only on a change.
pub(crate) fn follow(app: &App, event: &WindowEvent, last: &Cell<Option<bool>>) {
    follow_with(app, event, last, |transparent| {
        let _ = app
            .window()
            .with_winit_window(|window| window.set_transparent(transparent));
    });
}

/// [`follow`] with the setter passed in, so a test can record what winit is told.
fn follow_with(
    app: &App,
    event: &WindowEvent,
    last: &Cell<Option<bool>>,
    set_transparent: impl FnOnce(bool),
) {
    if !matches!(event, WindowEvent::RedrawRequested) {
        return;
    }
    let transparent = app.get_rounded() && !app.window().is_maximized();
    if last.replace(Some(transparent)) != Some(transparent) {
        set_transparent(transparent);
    }
}

#[cfg(test)]
mod tests {
    use super::follow_with;
    use mkv_anime_batch_slint_ui::App;
    use slint::winit_030::winit::dpi::PhysicalSize;
    use slint::winit_030::winit::event::WindowEvent;
    use slint::ComponentHandle;
    use std::cell::{Cell, RefCell};

    /// Sends one event through `follow_with` and returns what it told winit, if anything.
    fn step(app: &App, last: &Cell<Option<bool>>, event: WindowEvent) -> Option<bool> {
        let sent = RefCell::new(None);
        follow_with(app, &event, last, |transparent| {
            *sent.borrow_mut() = Some(transparent)
        });
        sent.into_inner()
    }

    #[test]
    fn a_rounded_window_is_opaque_only_while_maximized_and_each_hint_is_sent_once() {
        i_slint_backend_testing::init_no_event_loop();
        let app = App::new().unwrap();
        let last = Cell::new(None);
        let redraw = || WindowEvent::RedrawRequested;
        assert_eq!(
            step(&app, &last, redraw()),
            Some(true),
            "first rounded frame"
        );
        app.window().set_maximized(true);
        assert_eq!(
            step(&app, &last, WindowEvent::Resized(PhysicalSize::new(9, 9))),
            None,
            "only before a frame"
        );
        assert_eq!(step(&app, &last, redraw()), Some(false), "maximized");
        assert_eq!(step(&app, &last, redraw()), None, "no duplicate");
        app.window().set_maximized(false);
        assert_eq!(step(&app, &last, redraw()), Some(true), "restored");
    }

    #[test]
    fn a_square_window_stays_opaque_through_maximize_and_restore() {
        i_slint_backend_testing::init_no_event_loop();
        let app = App::new().unwrap();
        app.set_rounded(false);
        let last = Cell::new(None);
        let mut sent = Vec::new();
        for maximized in [false, true, false] {
            app.window().set_maximized(maximized);
            sent.push(step(&app, &last, WindowEvent::RedrawRequested));
        }
        assert_eq!(sent, [Some(false), None, None]);
    }
}
