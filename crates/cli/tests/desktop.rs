#![cfg(target_os = "linux")]
//! CLI actions use only a private profile and a synthetic session identity.
use platform::desktop::{
    action_channel,
    instance::{self, Action, Start},
};
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

#[test]
fn action_commands_forward_only_valid_actions_to_the_profile() {
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let (sender, mut received) = action_channel(8);
    let identity = "wayland:/private-test-session";
    let Start::Primary(_instance) = instance::start_for_session_in(
        &root.path().join("state"),
        identity,
        root.path(),
        Action::Show,
        sender,
    )
    .unwrap() else {
        panic!()
    };
    for (name, expected) in [
        ("show", Action::Show),
        ("notify", Action::Notify),
        ("shortcuts", Action::Shortcuts),
        ("quit", Action::Quit),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_voidview-cli"))
            .args(["desktop", "action", name])
            .env_remove("WAYLAND_SOCKET")
            .env("XDG_RUNTIME_DIR", root.path())
            .env("VOIDVIEW_HOME", root.path())
            .env("WAYLAND_DISPLAY", "/private-test-session")
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/private-test-session",
            )
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(received.try_recv().unwrap(), expected);
    }
    let output = Command::new(env!("CARGO_BIN_EXE_voidview-cli"))
        .args(["desktop", "action", "bogus"])
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", root.path())
        .env("VOIDVIEW_HOME", root.path())
        .env("WAYLAND_DISPLAY", "/private-test-session")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/private-test-session",
        )
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(received.try_recv().is_err());
}

#[test]
fn relative_parent_profile_forwards_to_the_same_instance() {
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let work = root.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let (sender, mut received) = action_channel(2);
    let Start::Primary(_instance) = instance::start_for_session_in(
        &root.path().join("profile/state"),
        "wayland:/private-test-session",
        root.path(),
        Action::Show,
        sender,
    )
    .unwrap() else {
        panic!()
    };
    let output = Command::new(env!("CARGO_BIN_EXE_voidview-cli"))
        .current_dir(work)
        .args(["desktop", "action", "show"])
        .env("XDG_RUNTIME_DIR", root.path())
        .env("VOIDVIEW_HOME", "../profile")
        .env("WAYLAND_DISPLAY", "/private-test-session")
        .env_remove("WAYLAND_SOCKET")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/private-test-session",
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(received.try_recv().unwrap(), Action::Show);
}

#[test]
fn symlinked_xdg_state_forwards_to_the_same_instance() {
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let local = root.path().join(".local");
    let actual = root.path().join("actual-state");
    std::fs::create_dir(&local).unwrap();
    std::fs::create_dir(&actual).unwrap();
    std::os::unix::fs::symlink("../actual-state", local.join("state")).unwrap();
    let (sender, mut received) = action_channel(2);
    let Start::Primary(_instance) = instance::start_for_session_in(
        &actual.join("voidview"),
        "wayland:/private-test-session",
        root.path(),
        Action::Show,
        sender,
    )
    .unwrap() else {
        panic!()
    };
    let output = Command::new(env!("CARGO_BIN_EXE_voidview-cli"))
        .args(["desktop", "action", "show"])
        .env_remove("VOIDVIEW_HOME")
        .env("HOME", root.path())
        .env("XDG_STATE_HOME", local.join("state"))
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("XDG_DATA_HOME", root.path().join("data"))
        .env("XDG_CACHE_HOME", root.path().join("cache"))
        .env("XDG_RUNTIME_DIR", root.path())
        .env("WAYLAND_DISPLAY", "/private-test-session")
        .env_remove("WAYLAND_SOCKET")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/private-test-session",
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(received.try_recv().unwrap(), Action::Show);
}
