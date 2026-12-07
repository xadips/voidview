//! Relaunch after a failed installation and cleanup of staging directories an interrupted
//! update left behind. Everything lives in a temporary prefix.

use std::time::{Duration, SystemTime};

use super::*;

fn age(path: &Path, by: Duration) {
    let file = File::open(path).unwrap();
    file.set_modified(SystemTime::now() - by).unwrap();
}

/// Replaces the installed binary with a script that records how it was started.
fn recording_binary(fixture: &Fixture, record: &Path) {
    let exe = fixture.exe(OLD);
    let script = format!(
        "#!/bin/sh\necho \"${{VOIDVIEW_UPDATE_FAILED-unset}}\" >> '{}'\n",
        record.display()
    );
    fs::write(&exe, script).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
}

fn recorded(record: &Path, lines: usize) -> Vec<String> {
    for _ in 0..200 {
        if let Ok(text) = fs::read_to_string(record)
            && text.lines().count() >= lines
        {
            return text.lines().map(str::to_owned).collect();
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("the relaunched binary did not run");
}

#[test]
fn failed_installation_relaunches_the_old_release_with_a_notice_flag() {
    let fixture = Fixture::new();
    let install = fixture.install(OLD);
    let record = fixture.root.join("record");
    recording_binary(&fixture, &record);

    install.restart_after_failure().unwrap();
    assert_eq!(recorded(&record, 1), ["1"]);
    // A normal restart never carries the flag forward.
    install.restart().unwrap();
    assert_eq!(recorded(&record, 2), ["1", "unset"]);
    assert_eq!(
        fixture.link("current"),
        Some(Path::new("releases").join(OLD))
    );
    assert_eq!(
        failure_notice(OLD),
        "The update could not be installed; still on 0.1.0."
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
