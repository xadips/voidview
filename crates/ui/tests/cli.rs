use std::process::Command;

#[test]
fn usage_errors_do_not_echo_terminal_controls() {
    let output = Command::new(env!("CARGO_BIN_EXE_voidview"))
        .args(["--page", "bad\u{1b}[2J\r\n"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(!text.contains('\u{1b}') && !text.contains('\r'), "{text:?}");
    assert!(text.contains("control characters omitted"));
}

#[cfg(all(target_os = "linux", feature = "live-checks"))]
#[test]
fn desktop_check_without_a_profile_fails_before_writing_user_paths() {
    let root = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_voidview"))
        .args(["--fake", "--live-check", "desktop"])
        .env_remove("VOIDVIEW_HOME")
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("XDG_DATA_HOME", root.path().join("data"))
        .env("XDG_CACHE_HOME", root.path().join("cache"))
        .env("XDG_STATE_HOME", root.path().join("state"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("explicit temporary VOIDVIEW_HOME"));
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn ordinary_launch_fails_before_live_runtime_on_unsafe_desktop_path() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let unsafe_runtime = root.path().join("unsafe-runtime");
    std::fs::create_dir(&unsafe_runtime).unwrap();
    std::fs::set_permissions(&unsafe_runtime, std::fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_voidview"))
        .env("VOIDVIEW_HOME", root.path())
        .env("XDG_RUNTIME_DIR", &unsafe_runtime)
        .env("WAYLAND_DISPLAY", "/private-test-session")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("desktop integration unavailable"));
    assert!(!root.path().join("data/voidview.sqlite3").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn fd_only_wayland_session_cannot_forward_to_an_x11_instance() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_voidview"))
        .env("VOIDVIEW_HOME", root.path())
        .env("XDG_RUNTIME_DIR", root.path())
        .env("WAYLAND_SOCKET", "99")
        .env_remove("WAYLAND_DISPLAY")
        .env("DISPLAY", ":private-test")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("WAYLAND_SOCKET"));
    assert!(!root.path().join("data/voidview.sqlite3").exists());
}
