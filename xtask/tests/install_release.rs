#![cfg(target_os = "linux")]

#[path = "support/installer.rs"]
mod installer;

use std::fs;
use std::os::unix::fs::symlink;
use std::thread;
use std::time::{Duration, Instant};

use installer::{DESKTOP, Fixture, absent, fails, link, succeeds, tool_available};

fn legacy_entry(fixture: &Fixture) -> String {
    let entry = fs::read_to_string(fixture.entry()).unwrap();
    assert!(entry.contains("Exec=/usr/bin/env -- "));
    let legacy = entry.replace("Exec=/usr/bin/env -- ", "Exec=");
    fs::write(fixture.entry(), &legacy).unwrap();
    legacy
}

#[test]
fn install_upgrade_and_rollback_update_links_and_autostart() {
    let fixture = Fixture::new();
    let root = fixture.root();
    succeeds(&mut fixture.installer());
    link(&root.join("current"), "releases/1.0");
    assert_eq!(
        fs::read_to_string(root.join("current/share/voidview/models/model")).unwrap(),
        "model"
    );
    absent(&fixture.unit());
    assert!(
        fs::read_to_string(fixture.entry())
            .unwrap()
            .contains(&format!("Exec=\"{}/current/bin/voidview\"", root.display()))
    );
    assert_eq!(
        fs::read_link(fixture.icon()).unwrap(),
        root.join(format!(
            "current/share/icons/hicolor/scalable/apps/{DESKTOP}.svg"
        ))
    );
    succeeds(
        fixture
            .installer()
            .args(["--version", "2.0", "--autostart"]),
    );
    link(&root.join("current"), "releases/2.0");
    link(&root.join("previous"), "releases/1.0");
    assert!(
        fs::read_to_string(fixture.unit())
            .unwrap()
            .contains(&root.join("current/bin/voidview").display().to_string())
    );
    succeeds(fixture.installer().arg("rollback"));
    link(&root.join("current"), "releases/1.0");
    link(&root.join("previous"), "releases/2.0");
}

fn verify_failed_upgrade(fixture: &Fixture) {
    link(&fixture.root().join("current"), "releases/1.0");
    link(&fixture.root().join("previous"), "releases/2.0");
    absent(&fixture.root().join("releases/3.0"));
}

#[test]
fn interrupted_upgrade_restores_previous_release() {
    let fixture = Fixture::new();
    fixture.install_pair();
    fails(
        fixture
            .installer()
            .args(["--version", "3.0", "--autostart"])
            .env("SIGNAL_INSTALL", "yes"),
        143,
        "",
    );
    assert_eq!(
        fs::read_to_string(fixture.temp.path().join("launch.log.autostart")).unwrap(),
        "signal"
    );
    verify_failed_upgrade(&fixture);
}

#[test]
fn failed_autostart_restores_previous_release() {
    let fixture = Fixture::new();
    fixture.install_pair();
    fails(
        fixture
            .installer()
            .args(["--version", "3.0", "--autostart"])
            .env("FAIL_AUTOSTART", "yes"),
        1,
        "",
    );
    assert_eq!(
        fs::read_to_string(fixture.temp.path().join("launch.log.autostart")).unwrap(),
        "failure"
    );
    verify_failed_upgrade(&fixture);
}

#[test]
fn duplicate_version_is_rejected() {
    let fixture = Fixture::new();
    succeeds(&mut fixture.installer());
    fails(
        fixture.installer().args(["--version", "1.0"]),
        1,
        "Release version already exists",
    );
    link(&fixture.root().join("current"), "releases/1.0");
}

#[test]
fn verified_update_can_reinstall_the_previous_release_after_rollback() {
    let fixture = Fixture::new();
    fixture.install_pair();
    succeeds(
        fixture
            .installer()
            .args(["--version", "2.0", "--expected-current", "1.0"]),
    );
    link(&fixture.root().join("current"), "releases/2.0");
    link(&fixture.root().join("previous"), "releases/1.0");
}

#[test]
fn interrupted_reinstall_restores_the_retained_release() {
    let fixture = Fixture::new();
    fixture.install_pair();
    fails(
        fixture
            .installer()
            .args([
                "--version",
                "2.0",
                "--expected-current",
                "1.0",
                "--autostart",
            ])
            .env("SIGNAL_INSTALL", "yes"),
        143,
        "",
    );
    link(&fixture.root().join("current"), "releases/1.0");
    link(&fixture.root().join("previous"), "releases/2.0");
    assert!(fixture.root().join("releases/2.0/bin/voidview").is_file());
}

#[test]
fn update_preserves_a_modified_previous_release() {
    let fixture = Fixture::new();
    fixture.install_pair();
    let file = fixture
        .root()
        .join("releases/2.0/share/voidview/models/model");
    fs::write(&file, "changed").unwrap();
    fails(
        fixture
            .installer()
            .args(["--version", "2.0", "--expected-current", "1.0"]),
        1,
        "Existing release differs from the verified archive",
    );
    assert_eq!(fs::read_to_string(file).unwrap(), "changed");
    link(&fixture.root().join("current"), "releases/1.0");
    link(&fixture.root().join("previous"), "releases/2.0");
}

#[test]
fn reinstall_replaces_changed_modes_but_refuses_symlinks() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    fixture.install_pair();
    let bin = fixture.root().join("releases/2.0/bin/voidview");
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o600)).unwrap();
    succeeds(fixture.installer().args(["--version", "2.0"]));
    assert_ne!(fs::metadata(&bin).unwrap().permissions().mode() & 0o100, 0);
    succeeds(fixture.installer().arg("rollback"));
    fs::remove_file(&bin).unwrap();
    symlink(fixture.source.join("bin/voidview"), &bin).unwrap();
    fails(
        fixture
            .installer()
            .args(["--version", "2.0", "--expected-current", "1.0"]),
        1,
        "Existing release contains an unexpected file type",
    );
    assert!(fs::symlink_metadata(bin).unwrap().file_type().is_symlink());
    link(&fixture.root().join("current"), "releases/1.0");
}

#[test]
fn update_refuses_a_changed_current_release_under_the_lock() {
    let fixture = Fixture::new();
    fixture.install_pair();
    fails(
        fixture
            .installer()
            .args(["--version", "3.0", "--expected-current", "2.0"]),
        1,
        "Current release changed during the update",
    );
    link(&fixture.root().join("current"), "releases/1.0");
    absent(&fixture.root().join("releases/3.0"));
}

#[test]
fn uninstall_preserves_profile_and_unmanaged_releases() {
    let fixture = Fixture::new();
    let root = fixture.root();
    fixture.install_pair();
    for name in ["unrelated", "mismatched", "linked"] {
        let dir = root.join("releases").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("file"), "keep").unwrap();
    }
    fs::write(
        root.join("releases/mismatched/.voidview-release"),
        "not-mismatched\n",
    )
    .unwrap();
    symlink(
        root.join("releases/1.0/.voidview-release"),
        root.join("releases/linked/.voidview-release"),
    )
    .unwrap();
    succeeds(fixture.installer().arg("uninstall"));
    absent(&root.join("releases/1.0"));
    absent(&root.join("releases/2.0"));
    for name in ["unrelated", "mismatched", "linked"] {
        assert_eq!(
            fs::read_to_string(root.join("releases").join(name).join("file")).unwrap(),
            "keep"
        );
    }
    fixture.removed(&root);
}

#[test]
fn unrelated_desktop_entry_is_preserved() {
    let fixture = Fixture::new();
    fs::create_dir_all(fixture.entry().parent().unwrap()).unwrap();
    fs::write(fixture.entry(), "unrelated").unwrap();
    fails(
        fixture.installer().args(["--version", "4.0"]),
        1,
        "Desktop entry belongs to another installation",
    );
    assert_eq!(fs::read_to_string(fixture.entry()).unwrap(), "unrelated");
}

fn copy_icon(fixture: &Fixture, contents: &str) {
    fs::create_dir_all(fixture.icon().parent().unwrap()).unwrap();
    fs::write(fixture.icon(), contents).unwrap();
}

#[test]
fn identical_icon_copy_is_replaced_by_the_managed_link() {
    let fixture = Fixture::new();
    copy_icon(&fixture, "icon");
    succeeds(&mut fixture.installer());
    assert_eq!(
        fs::read_link(fixture.icon()).unwrap(),
        fixture.root().join(format!(
            "current/share/icons/hicolor/scalable/apps/{DESKTOP}.svg"
        ))
    );
    let apps = fs::read_dir(fixture.icon().parent().unwrap()).unwrap();
    assert_eq!(apps.count(), 1, "the icon backup was left behind");
}

#[test]
fn different_icon_is_preserved() {
    let fixture = Fixture::new();
    copy_icon(&fixture, "other");
    fails(
        &mut fixture.installer(),
        1,
        &format!(
            "Icon belongs to another installation: {}",
            fixture.icon().display()
        ),
    );
    assert_eq!(fs::read_to_string(fixture.icon()).unwrap(), "other");
    absent(&fixture.root().join("current"));
}

#[test]
fn failed_install_restores_an_identical_icon_copy() {
    let fixture = Fixture::new();
    copy_icon(&fixture, "icon");
    fails(
        fixture
            .installer()
            .arg("--autostart")
            .env("FAIL_AUTOSTART", "yes"),
        1,
        "",
    );
    assert!(!fs::symlink_metadata(fixture.icon()).unwrap().is_symlink());
    assert_eq!(fs::read_to_string(fixture.icon()).unwrap(), "icon");
    let apps = fs::read_dir(fixture.icon().parent().unwrap()).unwrap();
    assert_eq!(apps.count(), 1, "the icon backup was left behind");
    absent(&fixture.root().join("current"));
}

#[test]
fn interruption_during_icon_replacement_restores_the_original() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    copy_icon(&fixture, "icon");
    let bin = fixture.temp.path().join("intercept");
    fs::create_dir(&bin).unwrap();
    let wrapper = bin.join("mv");
    fs::write(
        &wrapper,
        r##"#!/bin/sh
/usr/bin/mv "$@" || exit $?
for arg do
    if [ "$arg" = "$TEST_ICON" ] && [ ! -e "$TEST_MARKER" ]; then
        : > "$TEST_MARKER"
        kill -TERM "$PPID"
    fi
done
"##,
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let marker = fixture.temp.path().join("interrupted");
    fails(
        fixture
            .installer()
            .env("PATH", path)
            .env("TEST_ICON", fixture.icon())
            .env("TEST_MARKER", &marker),
        143,
        "",
    );
    assert!(marker.exists());
    assert!(!fs::symlink_metadata(fixture.icon()).unwrap().is_symlink());
    assert_eq!(fs::read_to_string(fixture.icon()).unwrap(), "icon");
    assert_eq!(
        fs::read_dir(fixture.icon().parent().unwrap())
            .unwrap()
            .count(),
        1
    );
    absent(&fixture.root().join("current"));
}

#[test]
fn custom_prefix_supports_installed_rollback_and_uninstall_after_extract_is_removed() {
    let fixture = Fixture::new();
    let custom = fixture.temp.path().join("custom install");
    succeeds(fixture.at(&custom).args(["--version", "5.0"]));
    link(&custom.join("current"), "releases/5.0");
    assert!(
        fs::read_to_string(fixture.entry())
            .unwrap()
            .contains(&format!(
                "Exec=\"{}/current/bin/voidview\"",
                custom.display()
            ))
    );
    succeeds(
        fixture
            .at(&custom)
            .args(["--version", "5.1", "--autostart"]),
    );
    fs::rename(&fixture.source, fixture.temp.path().join("saved-extract")).unwrap();
    let installed = custom.join("current/install-release.sh");
    succeeds(fixture.command(&installed).arg("rollback"));
    link(&custom.join("current"), "releases/5.0");
    succeeds(fixture.command(&installed).arg("uninstall"));
    fixture.removed(&custom);
}

#[test]
fn installation_inside_source_is_rejected() {
    let fixture = Fixture::new();
    let nested = fixture.source.join("nested");
    fails(
        fixture.at(&nested).args(["--version", "7"]),
        1,
        "Installation prefix must not be inside the source archive",
    );
}

#[test]
fn desktop_file_validator_accepts_mixed_character_prefix() {
    if !tool_available("desktop-file-validate") {
        return;
    }
    let fixture = Fixture::new();
    let mixed = fixture.temp.path().join("mixed \\ $ % path");
    succeeds(fixture.at(&mixed).args(["--version", "8"]));
    assert!(
        fs::read_to_string(fixture.entry())
            .unwrap()
            .contains("Exec=/usr/bin/env -- ")
    );
    succeeds(
        fixture
            .command("desktop-file-validate")
            .arg(fixture.entry()),
    );
}

#[test]
fn gio_launches_mixed_character_prefix_in_private_session() {
    if !tool_available("gio") || !tool_available("dbus-run-session") {
        return;
    }
    let fixture = Fixture::new();
    let mixed = fixture.temp.path().join("mixed \\ $ % path");
    succeeds(fixture.at(&mixed).args(["--version", "8"]));
    succeeds(
        fixture
            .command("dbus-run-session")
            .args(["--", "gio", "launch"])
            .arg(fixture.entry()),
    );
    let log = fixture.temp.path().join("launch.log");
    let deadline = Instant::now() + Duration::from_secs(30);
    while !log.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(fs::read_to_string(log).unwrap(), "launched");
}

#[test]
fn failed_legacy_upgrade_restores_entry_before_successful_retry() {
    let fixture = Fixture::new();
    let mixed = fixture.temp.path().join("mixed \\ $ % path");
    succeeds(fixture.at(&mixed).args(["--version", "8"]));
    let legacy = legacy_entry(&fixture);
    fails(
        fixture
            .at(&mixed)
            .args(["--version", "9", "--autostart"])
            .env("FAIL_AUTOSTART", "yes"),
        1,
        "",
    );
    assert_eq!(
        fs::read_to_string(fixture.temp.path().join("launch.log.autostart")).unwrap(),
        "failure"
    );
    assert_eq!(fs::read_to_string(fixture.entry()).unwrap(), legacy);
    link(&mixed.join("current"), "releases/8");
    succeeds(fixture.at(&mixed).args(["--version", "9"]));
    assert!(
        fs::read_to_string(fixture.entry())
            .unwrap()
            .contains("Exec=/usr/bin/env -- ")
    );
    succeeds(
        fixture
            .installer()
            .arg("uninstall")
            .arg("--prefix")
            .arg(&mixed),
    );
    fixture.removed(&mixed);
}

#[test]
fn uninstall_removes_unmodified_legacy_launcher() {
    let fixture = Fixture::new();
    let mixed = fixture.temp.path().join("mixed \\ $ % path");
    succeeds(fixture.at(&mixed).args(["--version", "10"]));
    legacy_entry(&fixture);
    succeeds(
        fixture
            .installer()
            .arg("uninstall")
            .arg("--prefix")
            .arg(&mixed),
    );
    fixture.removed(&mixed);
}

#[test]
fn lock_and_release_symlinks_do_not_modify_their_targets() {
    let fixture = Fixture::new();
    let collision = fixture.temp.path().join("collision");
    let outside = fixture.temp.path().join("outside");
    fs::create_dir_all(&collision).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("lock"), "untouched").unwrap();
    symlink(outside.join("lock"), collision.join(".install.lock")).unwrap();
    fails(
        fixture.at(&collision).args(["--version", "6"]),
        1,
        "Install lock is a symlink",
    );
    assert_eq!(
        fs::read_to_string(outside.join("lock")).unwrap(),
        "untouched"
    );
    fs::remove_file(collision.join(".install.lock")).unwrap();
    fs::write(collision.join(".install.lock"), "existing lock").unwrap();
    symlink(&outside, collision.join("releases")).unwrap();
    fails(
        fixture.at(&collision).args(["--version", "6"]),
        1,
        "releases is a symlink",
    );
    assert_eq!(
        fs::read_to_string(collision.join(".install.lock")).unwrap(),
        "existing lock"
    );
    absent(&outside.join("6"));
}

#[path = "support/packaged_desktop.rs"]
mod packaged_desktop;

#[test]
#[ignore = "requires an extracted Linux release or built desktop executable"]
fn packaged_desktop_installer() {
    packaged_desktop::run();
}
