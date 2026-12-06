//! CLI monitor tests use a temporary home, fixture log and synthetic procfs; they never inspect
//! the real home, procfs or a running game.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const EE_LOG: &str = "\
0.028 Sys [Diag]: Current time: Sat Aug 22 02:01:50 2026 [UTC: Sat Aug 22 02:01:50 2026]
1.500 Sys [Info]: nothing a monitor reacts to
";

fn proc_root(home: &Path) -> PathBuf {
    home.join("fake-proc")
}

/// The game, the way procfs shows it under Wine, and an `EE.log` where Steam's prefix keeps it.
fn install_game(home: &Path) {
    let process = proc_root(home).join("4242");
    fs::create_dir_all(&process).unwrap();
    fs::write(process.join("comm"), "Warframe.x64.ex\n").unwrap();
    fs::write(
        process.join("cmdline"),
        "Z:\\steam\\Warframe.x64.exe\0-silent\0",
    )
    .unwrap();
    fs::write(
        process.join("stat"),
        "4242 (Warframe.x64.ex) S 1 1 1 0 -1 4194560 0 0 0 0 0 0 0 0 20 0 1 0 777 0 0\n",
    )
    .unwrap();
    let log = home.join(
        ".local/share/Steam/steamapps/compatdata/230410/pfx/drive_c/users/steamuser/AppData/Local/Warframe/EE.log",
    );
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(log, EE_LOG).unwrap();
}

fn cli(home: &Path, args: &[&str]) -> Output {
    fs::create_dir_all(proc_root(home)).unwrap();
    Command::new(env!("CARGO_BIN_EXE_voidview-cli"))
        .args(args)
        .env("VOIDVIEW_HOME", home)
        .env("VOIDVIEW_PROC_ROOT", proc_root(home))
        .env_remove("VOIDVIEW_LOG")
        .env_remove("VOIDVIEW_EE_LOG")
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn set_mode(home: &Path, mode: &str) {
    let output = cli(home, &["--offline", "mode", mode]);
    assert!(output.status.success(), "{output:?}");
}

#[cfg(debug_assertions)]
#[test]
fn status_in_overlay_mode_reports_the_game_and_the_log_monitor() {
    let home = tempfile::tempdir().unwrap();
    install_game(home.path());
    set_mode(home.path(), "overlay");

    let output = cli(home.path(), &["--offline", "status"]);

    assert!(output.status.success(), "{output:?}");
    let out = stdout(&output);
    assert!(out.contains("game: running"), "{out}");
    assert!(
        out.contains("  log_monitor: ready - Reading EE.log"),
        "{out}"
    );
}

#[cfg(debug_assertions)]
#[test]
fn status_without_the_game_waits_for_it() {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(proc_root(home.path())).unwrap();
    set_mode(home.path(), "overlay");

    let output = cli(home.path(), &["--offline", "status"]);

    let out = stdout(&output);
    assert!(out.contains("game: not running"), "{out}");
    assert!(
        out.contains("  log_monitor: idle - Waiting for Warframe"),
        "{out}"
    );
}

#[cfg(debug_assertions)]
#[test]
fn watch_prints_the_game_and_the_log_monitor_as_they_appear() {
    let home = tempfile::tempdir().unwrap();
    install_game(home.path());
    set_mode(home.path(), "overlay");

    let output = cli(home.path(), &["--offline", "watch", "--seconds", "2"]);

    assert!(output.status.success(), "{output:?}");
    let out = stdout(&output);
    assert!(out.contains("game: running"), "{out}");
    assert!(out.contains("log_monitor: ready"), "{out}");
}

#[cfg(debug_assertions)]
#[test]
fn companion_mode_observes_nothing_even_with_the_game_and_its_log_present() {
    let home = tempfile::tempdir().unwrap();
    install_game(home.path());

    let output = cli(home.path(), &["--offline", "status"]);

    assert!(output.status.success(), "{output:?}");
    let out = stdout(&output);
    assert!(out.contains("setup: mode=companion"), "{out}");
    assert!(out.contains("game: not running"), "{out}");
    assert!(
        out.contains("  log_monitor: off - prohibited by the access mode"),
        "{out}"
    );
}

#[cfg(debug_assertions)]
#[test]
fn downgrading_to_companion_stops_what_overlay_observed() {
    let home = tempfile::tempdir().unwrap();
    install_game(home.path());
    set_mode(home.path(), "overlay");
    set_mode(home.path(), "companion");

    let out = stdout(&cli(home.path(), &["--offline", "status"]));

    assert!(out.contains("game: not running"), "{out}");
    assert!(out.contains("  log_monitor: off"), "{out}");
}

#[cfg(debug_assertions)]
#[test]
fn the_fake_session_is_unchanged_in_full_mode_with_a_game_present() {
    let home = tempfile::tempdir().unwrap();
    install_game(home.path());
    set_mode(home.path(), "full");

    let output = cli(home.path(), &["fake"]);

    assert!(output.status.success(), "{output:?}");
    let out = stdout(&output);
    assert!(out.contains("collection: 6 entries"), "{out}");
    assert!(
        out.contains("game_reader: ready - Deterministic fake inventory loaded"),
        "{out}"
    );
}
