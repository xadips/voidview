//! Relaunch after a failed installation and cleanup of staging directories an interrupted
//! update left behind. Everything lives in a temporary prefix.

use std::time::{Duration, SystemTime};

use super::*;

fn age(path: &Path, by: Duration) {
    let file = File::open(path).unwrap();
    file.set_modified(SystemTime::now() - by).unwrap();
}

#[test]
fn failed_installation_relaunches_the_old_release_with_a_notice_flag() {
    const CHILD: &str = "VOIDVIEW_TEST_EXEC_CHILD";
    const PREFIX: &str = "VOIDVIEW_TEST_EXEC_PREFIX";
    if let Some(mode) = std::env::var_os(CHILD) {
        let prefix = PathBuf::from(std::env::var_os(PREFIX).unwrap());
        let exe = prefix.join("releases").join(OLD).join("bin/voidview");
        let install = Installation::at(
            &exe,
            OLD,
            process_uid().unwrap(),
            InstallerEnv::from_process().unwrap(),
        )
        .unwrap();
        if mode == "failure" {
            install.restart_after_failure().unwrap();
        } else {
            install.restart().unwrap();
        }
        panic!("exec returned");
    }
    let fixture = Fixture::new();
    fixture.install(OLD);
    let exe = fixture.exe(OLD);
    fs::write(
        &exe,
        "#!/bin/sh\nprintf '%s\\n' \"$$:${VOIDVIEW_UPDATE_FAILED-unset}:$*\"\n",
    )
    .unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    let test_name = concat!(
        module_path!(),
        "::failed_installation_relaunches_the_old_release_with_a_notice_flag"
    );
    let test_name = test_name.split_once("::").unwrap().1;
    for (mode, expected) in [("failure", "1"), ("normal", "unset")] {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                test_name,
                "--nocapture",
                "--skip",
                "unused-filter",
            ])
            .env(CHILD, mode)
            .env(PREFIX, &fixture.prefix)
            .env("VOIDVIEW_UPDATE_FAILED", "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains(&format!(
                "{pid}:{expected}:--exact {test_name} --nocapture --skip unused-filter"
            )),
            "{stdout}"
        );
    }
    assert_eq!(
        failure_notice(OLD),
        "The requested update did not finish. Running 0.1.0."
    );
}

#[test]
fn stale_staging_directories_are_removed_on_check() {
    let fixture = Fixture::new();
    let install = fixture.install(OLD);
    let hour = Duration::from_secs(3600);
    let make = |name: &str| {
        let path = fixture.prefix.join(name);
        fs::create_dir(&path).unwrap();
        fs::write(path.join("release.tar.gz"), b"partial").unwrap();
        path
    };
    let stale = make(".voidview-update-stale");
    let fresh = make(".voidview-update-fresh");
    let unrelated = make("unrelated");
    for path in [&stale, &unrelated] {
        age(path, hour * 2);
    }
    // A link into a stale directory elsewhere is neither followed nor removed.
    let outside = fixture.root.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), b"x").unwrap();
    age(&outside, hour * 2);
    let link = fixture.prefix.join(".voidview-update-link");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let file = fixture.prefix.join(".voidview-update-file");
    fs::write(&file, b"x").unwrap();
    age(&file, hour * 2);

    // The check runs the cleanup before it reaches for the feed, which here only answers 404.
    let feed = serve(&Arc::new(Mutex::new(BTreeMap::new())));
    assert!(
        AvailableUpdate::check_feeds(&[feed], &install, false, &[Signer::new().key()]).is_err()
    );

    assert!(!stale.exists());
    assert!(fresh.exists());
    assert!(unrelated.exists());
    assert!(outside.join("keep").exists());
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    assert!(file.exists());
    assert!(fixture.prefix.join("current").exists());
}
