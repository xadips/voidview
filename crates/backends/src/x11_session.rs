//! Keep capture, tracking and portal authorization on the same display backend.

use std::ffi::OsStr;

pub(crate) fn gamescope() -> bool {
    gamescope_env(
        std::env::var_os("VOIDVIEW_BACKEND").as_deref(),
        std::env::var_os("XDG_CURRENT_DESKTOP").as_deref(),
        std::env::var_os("GAMESCOPE_WAYLAND_DISPLAY").as_deref(),
    )
}

fn gamescope_env(backend: Option<&OsStr>, desktop: Option<&OsStr>, socket: Option<&OsStr>) -> bool {
    if backend == Some(OsStr::new("x11")) {
        return false;
    }
    backend == Some(OsStr::new("gamescope"))
        || desktop == Some(OsStr::new("gamescope"))
        || socket.is_some_and(|s| !s.is_empty())
}

pub(crate) fn selected() -> bool {
    use std::env::var_os;
    gamescope()
        || use_x11(
            var_os("VOIDVIEW_BACKEND").as_deref(),
            var_os("XDG_SESSION_TYPE").as_deref(),
            var_os("DISPLAY").as_deref(),
            var_os("WAYLAND_DISPLAY").as_deref(),
            var_os("WAYLAND_SOCKET").as_deref(),
        )
}

fn use_x11(
    override_backend: Option<&OsStr>,
    session: Option<&OsStr>,
    x_display: Option<&OsStr>,
    wayland_display: Option<&OsStr>,
    wayland_socket: Option<&OsStr>,
) -> bool {
    let present = |value: &OsStr| !value.is_empty();
    override_backend == Some(OsStr::new("x11"))
        || session == Some(OsStr::new("x11"))
        || (session != Some(OsStr::new("wayland"))
            && x_display.is_some_and(present)
            && !wayland_display.is_some_and(present)
            && !wayland_socket.is_some_and(present))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamescope_selection_respects_explicit_backend() {
        let game = Some(OsStr::new("gamescope"));
        let x11 = Some(OsStr::new("x11"));
        let socket = Some(OsStr::new("gamescope-0"));
        assert!(gamescope_env(None, game, None));
        assert!(gamescope_env(None, None, socket));
        assert!(gamescope_env(game, None, None));
        assert!(!gamescope_env(x11, game, socket));
        assert!(!gamescope_env(None, None, None));
    }

    #[test]
    fn native_x11_and_explicit_xwayland_share_one_route() {
        let display = Some(OsStr::new(":0"));
        let wayland = Some(OsStr::new("wayland-0"));
        let x11 = Some(OsStr::new("x11"));
        let wl = Some(OsStr::new("wayland"));
        assert!(use_x11(None, x11, display, wayland, None));
        assert!(use_x11(x11, wl, display, wayland, None));
        assert!(use_x11(None, None, display, None, None));
        assert!(!use_x11(None, wl, display, None, None));
        assert!(!use_x11(None, None, display, wayland, None));
        assert!(!use_x11(None, None, display, None, Some(OsStr::new("3"))));
        assert!(!use_x11(None, None, None, None, None));
    }
}
