//! Linux window-corner rounding policy (ADR-0017).
//!
//! Rounded, transparent window corners require a compositing manager so alpha-0 corners blend
//! against the desktop behind the window instead of rendering solid black on uncomposited X11.

/// Capture the session before winit consumes and unsets WAYLAND_SOCKET.
/// Defer the X11 connection until Slint has successfully initialized the display.
pub(crate) fn capture_session() -> impl FnOnce() -> bool {
    #[cfg(target_os = "linux")]
    {
        let display = std::env::var("WAYLAND_DISPLAY").ok();
        let socket = std::env::var("WAYLAND_SOCKET").ok();
        let wsl = is_wsl();
        move || {
            should_round_linux(
                display.as_deref(),
                socket.as_deref(),
                wsl,
                probe_x11_compositor,
            )
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        || false
    }
}

#[cfg(any(target_os = "linux", test))]
fn should_round_linux(
    wayland_display: Option<&str>,
    wayland_socket: Option<&str>,
    is_wsl: bool,
    probe_x11: impl FnOnce() -> Result<bool, String>,
) -> bool {
    let has_wayland = wayland_display.is_some_and(|v| !v.is_empty())
        || wayland_socket.is_some_and(|v| !v.is_empty());
    if has_wayland && !is_wsl {
        return true;
    }
    match probe_x11() {
        Ok(composited) => composited,
        Err(error) => {
            tracing::warn!(
                "Cannot probe X11 compositor ({error}); disabling rounded window corners"
            );
            false
        }
    }
}

/// Matches Slint's winit backend WSL X11 override (`i-slint-backend-winit`).
#[cfg(target_os = "linux")]
fn is_wsl() -> bool {
    std::fs::metadata("/proc/sys/fs/binfmt_misc/WSLInterop").is_ok()
        || std::fs::metadata("/run/WSL").is_ok()
}

/// Queries the EWMH `_NET_WM_CM_S<screen>` selection owner on the active X11 screen.
#[cfg(target_os = "linux")]
fn probe_x11_compositor() -> Result<bool, String> {
    use x11rb::protocol::xproto::ConnectionExt as _;

    let (conn, screen_num) = x11rb::connect(None).map_err(|e| e.to_string())?;
    let atom_name = format!("_NET_WM_CM_S{screen_num}");
    let atom = conn
        .intern_atom(true, atom_name.as_bytes())
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?
        .atom;
    if atom == x11rb::NONE {
        return Ok(false);
    }
    let owner = conn
        .get_selection_owner(atom)
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?
        .owner;
    Ok(owner != x11rb::NONE)
}

#[cfg(test)]
mod tests {
    use super::should_round_linux;

    #[test]
    fn native_wayland_display_rounds_without_probing_x11() {
        let mut probed = false;
        let rounded = should_round_linux(Some("wayland-0"), None, false, || {
            probed = true;
            Ok(false)
        });
        assert!(rounded);
        assert!(!probed);
    }

    #[test]
    fn native_wayland_socket_rounds_without_probing_x11() {
        let mut probed = false;
        let rounded = should_round_linux(None, Some("3"), false, || {
            probed = true;
            Ok(false)
        });
        assert!(rounded);
        assert!(!probed);
    }

    #[test]
    fn empty_wayland_env_vars_fall_through_to_x11_probe() {
        let mut probed = false;
        let rounded = should_round_linux(Some(""), Some(""), false, || {
            probed = true;
            Ok(false)
        });
        assert!(!rounded);
        assert!(probed);
    }

    #[test]
    fn wsl_overrides_wayland_and_respects_x11_probe() {
        let mut probed_composited = false;
        let composited = should_round_linux(Some("wayland-0"), None, true, || {
            probed_composited = true;
            Ok(true)
        });
        assert!(composited);
        assert!(probed_composited);

        let mut probed_uncomposited = false;
        let uncomposited = should_round_linux(Some("wayland-0"), Some("3"), true, || {
            probed_uncomposited = true;
            Ok(false)
        });
        assert!(!uncomposited);
        assert!(probed_uncomposited);
    }

    #[test]
    fn x11_rounding_follows_compositor_probe_result() {
        assert!(should_round_linux(None, None, false, || Ok(true)));
        assert!(!should_round_linux(None, None, false, || Ok(false)));
    }

    #[test]
    fn x11_probe_failure_falls_back_to_square_window() {
        assert!(!should_round_linux(None, None, false, || {
            Err("connection refused".into())
        }));
    }
}
