//! CLI integration tests use offline commands and a temporary home passed to child processes.
//! They avoid the user home, keyring, display and game process.
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// The directory standing in for `/proc`: empty, so no game is found and none is ever opened.
fn proc_root(home: &Path) -> std::path::PathBuf {
    let root = home.join("fake-proc");
    fs::create_dir_all(&root).unwrap();
    root
}

fn run(home: &Path, args: &[&str], stdin: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_voidview-cli"))
        .args(args)
        .env("VOIDVIEW_HOME", home)
        .env("VOIDVIEW_PROC_ROOT", proc_root(home))
        .env_remove("VOIDVIEW_LOG")
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(text) = stdin {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }
    child.wait_with_output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Everything under `home`, concatenated: logs, setup file, database names.
fn files_text(home: &Path) -> String {
    if !home.exists() {
        return String::new();
    }
    fn walk(dir: &Path, out: &mut String) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if let Ok(text) = fs::read_to_string(&path) {
                out.push_str(&text);
            }
        }
    }
    let mut text = String::new();
    walk(home, &mut text);
    text
}

#[test]
fn mode_full_persists_and_status_reports_memory_access_as_pending_until_a_game_runs() {
    let home = tempfile::tempdir().unwrap();

    let mode = run(home.path(), &["--offline", "mode", "full"], None);
    assert!(mode.status.success(), "{mode:?}");
    assert!(
        stdout(&mode).contains("setup: mode=full configured=yes"),
        "{mode:?}"
    );

    let status = run(home.path(), &["--offline", "status"], None);
    assert!(status.status.success(), "{status:?}");
    let out = stdout(&status);
    assert!(out.contains("setup: mode=full configured=yes"), "{out}");
    assert!(out.contains("game_reader: idle"), "{out}");
    // With no game running the preflight has nothing to open: pending, not failed.
    assert!(
        out.contains("  memory_access: idle - Memory access is checked when Warframe runs"),
        "{out}"
    );

    let back = run(home.path(), &["--offline", "mode", "companion"], None);
    assert!(back.status.success(), "{back:?}");
    assert!(stdout(&back).contains("mode=companion"), "{back:?}");
}

#[test]
fn another_process_cannot_change_a_running_profiles_access() {
    let home = tempfile::tempdir().unwrap();
    let initial = run(home.path(), &["--offline", "mode", "full"], None);
    assert!(initial.status.success(), "{initial:?}");

    let mut watch = Command::new(env!("CARGO_BIN_EXE_voidview-cli"))
        .args(["--offline", "watch", "--seconds", "3"])
        .env("VOIDVIEW_HOME", home.path())
        .env("VOIDVIEW_PROC_ROOT", proc_root(home.path()))
        .env_remove("VOIDVIEW_LOG")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = BufReader::new(watch.stdout.take().unwrap());
    let mut line = String::new();
    output.read_line(&mut line).unwrap();
    assert!(line.contains("mode=full"), "{line}");

    let blocked = run(home.path(), &["--offline", "mode", "companion"], None);
    assert_eq!(blocked.status.code(), Some(1), "{blocked:?}");
    assert!(
        stderr(&blocked).contains("profile storage is in use"),
        "{blocked:?}"
    );
    assert!(watch.wait().unwrap().success());
    let after = run(home.path(), &["--offline", "mode", "companion"], None);
    assert!(after.status.success(), "{after:?}");
}

#[test]
fn offline_sign_out_does_not_claim_to_clear_the_keyring() {
    let home = tempfile::tempdir().unwrap();
    let output = run(home.path(), &["--offline", "market", "sign-out"], None);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        stderr(&output).contains("retry without --offline"),
        "{output:?}"
    );
    assert!(!stdout(&output).contains("signed out"));
}

#[test]
fn refresh_inventory_outside_full_mode_fails_and_says_how_to_fix_it() {
    let home = tempfile::tempdir().unwrap();

    let output = run(home.path(), &["--offline", "refresh", "inventory"], None);

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let err = stderr(&output);
    assert!(err.contains("Full access"), "{err}");
    assert!(err.contains("voidview-cli mode full"), "{err}");
}

#[test]
fn merge_history_command_merges_a_copied_database_with_backup_and_dry_run() {
    use local_store::SqliteStore;

    let home = tempfile::tempdir().unwrap();
    let data_dir = home.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let target = data_dir.join("voidview.sqlite3");
    let source = home.path().join("other-pc.sqlite3");
    {
        let mut store = SqliteStore::open(&target).unwrap();
        store
            .insert_data_event("trade", "trade:200:1000", b"target-trade")
            .unwrap();
    }
    {
        let mut store = SqliteStore::open(&source).unwrap();
        store
            .insert_data_event("trade", "trade:200:1000", b"duplicate")
            .unwrap();
        store
            .insert_data_event("trade", "trade:100:1000", b"source-trade")
            .unwrap();
        store
            .insert_data_event("relic", "relic:100:1000", b"source-relic")
            .unwrap();
    }
    let has_backup = |dir: &Path| {
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().contains(".bak-"))
    };
    let source_arg = source.to_str().unwrap();

    let dry = run(
        home.path(),
        &[
            "--offline",
            "merge-history",
            "--from",
            source_arg,
            "--dry-run",
        ],
        None,
    );
    assert!(dry.status.success(), "{dry:?}");
    let out = stdout(&dry);
    assert!(out.contains("trades added: 1"), "{out}");
    assert!(out.contains("relics added: 1"), "{out}");
    assert!(out.contains("dry run"), "{out}");
    {
        let store = SqliteStore::open(&target).unwrap();
        assert_eq!(store.load_data_events("trade").unwrap().len(), 1);
    }
    assert!(!has_backup(&data_dir));

    let merged = run(
        home.path(),
        &["--offline", "merge-history", "--from", source_arg],
        None,
    );
    assert!(merged.status.success(), "{merged:?}");
    let out = stdout(&merged);
    assert!(out.contains("trades added: 1"), "{out}");
    assert!(out.contains("backup of the target database:"), "{out}");
    assert!(has_backup(&data_dir));
    {
        let store = SqliteStore::open(&target).unwrap();
        let trades: Vec<String> = store
            .load_data_events("trade")
            .unwrap()
            .iter()
            .map(|body| String::from_utf8_lossy(body).into_owned())
            .collect();
        assert_eq!(trades.len(), 2);
        assert!(trades.iter().any(|body| body == "source-trade"));
        assert_eq!(store.load_data_events("relic").unwrap().len(), 1);
    }

    let again = run(
        home.path(),
        &["--offline", "merge-history", "--from", source_arg],
        None,
    );
    assert!(again.status.success(), "{again:?}");
    assert!(stdout(&again).contains("trades added: 0"), "{again:?}");
}

#[cfg(feature = "live-checks")]
#[test]
fn the_inventory_check_needs_full_mode_and_writes_no_file_without_it() {
    let home = tempfile::tempdir().unwrap();
    let result = home.path().join("result.json");

    let output = run(
        home.path(),
        &[
            "--offline",
            "check",
            "inventory-sync",
            "--result",
            result.to_str().unwrap(),
        ],
        None,
    );

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        stderr(&output).contains("voidview-cli mode full"),
        "{output:?}"
    );
    assert!(!result.exists());
}

#[cfg(feature = "live-checks")]
#[test]
fn the_inventory_check_records_a_failure_without_personal_data() {
    let home = tempfile::tempdir().unwrap();
    assert!(
        run(home.path(), &["--offline", "mode", "full"], None)
            .status
            .success()
    );
    let result = home.path().join("result.json");

    let output = run(
        home.path(),
        &[
            "--offline",
            "check",
            "inventory-sync",
            "--result",
            result.to_str().unwrap(),
        ],
        None,
    );

    // Offline with no cached catalogue, the read cannot start: a recorded failure, exit 1.
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = fs::read_to_string(&result).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["check"], "inventory-sync");
    assert_eq!(json["outcome"], "failed");
    assert!(json["durations"]["total_ms"].is_u64());
    assert!(
        !text.contains(home.path().to_str().unwrap()),
        "the result holds a path: {text}"
    );
}

#[cfg(feature = "live-checks")]
#[test]
fn the_inventory_check_reads_ptrace_scope_from_proc_root() {
    let home = tempfile::tempdir().unwrap();
    let yama = proc_root(home.path()).join("sys/kernel/yama");
    fs::create_dir_all(&yama).unwrap();
    fs::write(yama.join("ptrace_scope"), "2\n").unwrap();
    assert!(
        run(home.path(), &["--offline", "mode", "full"], None)
            .status
            .success()
    );
    let result = home.path().join("result.json");

    let output = run(
        home.path(),
        &[
            "--offline",
            "check",
            "inventory-sync",
            "--result",
            result.to_str().unwrap(),
        ],
        None,
    );

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = fs::read_to_string(&result).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["ptrace_scope"], 2);
}

#[cfg(feature = "live-checks")]
#[test]
fn the_market_order_check_refuses_to_run_offline() {
    let home = tempfile::tempdir().unwrap();

    let output = run(home.path(), &["--offline", "check", "market-orders"], None);

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(stderr(&output).contains("without --offline"), "{output:?}");
}

#[test]
fn market_orders_without_an_account_fails_before_asking_the_network() {
    let home = tempfile::tempdir().unwrap();

    let output = run(home.path(), &["--offline", "market", "orders"], None);

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(stderr(&output).contains("market sign-in"), "{output:?}");
}

#[test]
fn sign_in_reads_the_password_from_stdin_and_never_prints_or_logs_it() {
    let home = tempfile::tempdir().unwrap();
    let email = "private.person@example.invalid";
    let password = "correct-horse-battery-staple";

    let output = run(
        home.path(),
        &["--offline", "market", "sign-in", email],
        Some(&format!("{password}\n")),
    );

    // Offline, the sign-in cannot reach warframe.market: it fails, and says only that.
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    for text in [stdout(&output), stderr(&output), files_text(home.path())] {
        assert!(!text.contains(password), "the password leaked: {text}");
        assert!(!text.contains(email), "the email leaked: {text}");
    }
}

#[test]
fn sign_in_with_no_password_fails_before_starting_anything() {
    let home = tempfile::tempdir().unwrap();

    let output = run(
        home.path(),
        &["--offline", "market", "sign-in", "someone@example.invalid"],
        None,
    );

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(stderr(&output).contains("password is empty"), "{output:?}");
}

/// A game process as discovery wants it, under the fake proc root.
fn fake_game(home: &Path, scope: &str) -> std::path::PathBuf {
    let root = proc_root(home);
    let game = root.join("4242");
    fs::create_dir_all(&game).unwrap();
    fs::write(game.join("comm"), "Warframe.x64.exe\n").unwrap();
    let mut fields = vec!["0".to_owned(); 18];
    fields.push("777".to_owned());
    fs::write(
        game.join("stat"),
        format!("4242 (Warframe.x64.exe) S {}\n", fields.join(" ")),
    )
    .unwrap();
    fs::write(
        game.join("maps"),
        "140000000-140001000 r--p 00000000 08:01 1 /games/Warframe/Warframe.x64.exe\n",
    )
    .unwrap();
    fs::write(game.join("mem"), "memory").unwrap();
    fs::create_dir_all(root.join("sys/kernel/yama")).unwrap();
    fs::write(root.join("sys/kernel/yama/ptrace_scope"), scope).unwrap();
    game
}

#[test]
fn a_game_whose_memory_opens_reads_ready_at_scope_one() {
    let home = tempfile::tempdir().unwrap();
    fake_game(home.path(), "1\n");
    assert!(
        run(home.path(), &["--offline", "mode", "full"], None)
            .status
            .success()
    );

    let output = run(home.path(), &["--offline", "status"], None);

    let out = stdout(&output);
    assert!(
        out.contains(
            "  memory_access: ready - Warframe's memory can be opened (kernel.yama.ptrace_scope=1)"
        ),
        "{out}"
    );
    assert!(!out.contains("memory fix"), "{out}");
}

#[cfg(unix)]
#[test]
fn a_refused_open_prints_the_steam_and_drop_in_fixes() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let game = fake_game(home.path(), "1\n");
    fs::set_permissions(game.join("mem"), fs::Permissions::from_mode(0o000)).unwrap();
    if fs::File::open(game.join("mem")).is_ok() {
        return; // running as root: a refusal cannot be staged
    }
    assert!(
        run(home.path(), &["--offline", "mode", "full"], None)
            .status
            .success()
    );

    let output = run(home.path(), &["--offline", "status"], None);

    let out = stdout(&output);
    assert!(
        out.contains("  memory_access: failed - The kernel refused access"),
        "{out}"
    );
    assert!(
        out.contains("memory fix (kernel.yama.ptrace_scope=1):"),
        "{out}"
    );
    assert!(out.contains("Launch Warframe through Steam"), "{out}");
    assert!(out.contains("sudo sysctl --system"), "{out}");
    assert!(!out.contains("voidview-launch"), "{out}");
}

#[cfg(target_os = "linux")]
#[cfg(feature = "live-checks")]
#[test]
fn the_wayland_check_rejects_bad_options_with_a_usage_error_before_connecting() {
    let home = tempfile::tempdir().unwrap();

    let output = run(home.path(), &["check", "wayland", "--frames", "0"], None);

    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(stderr(&output).contains("--frames"));
}

#[cfg(feature = "live-checks")]
#[test]
fn the_wayland_check_writes_denial_before_opening_the_desktop() {
    let home = tempfile::tempdir().unwrap();
    let result = home.path().join("result.json");
    let output = Command::new(env!("CARGO_BIN_EXE_voidview-cli"))
        .args(["check", "wayland", "--result"])
        .arg(&result)
        .current_dir(home.path())
        .env("VOIDVIEW_HOME", home.path())
        .env("VOIDVIEW_PROC_ROOT", proc_root(home.path()))
        .env("WAYLAND_DISPLAY", "voidview-no-display")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
        .env_remove("VOIDVIEW_LOG")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let json: serde_json::Value = serde_json::from_slice(&fs::read(result).unwrap()).unwrap();
    assert_eq!(json["outcome"], "failed");
    assert_eq!(json["reason"], "access_mode");
    assert_eq!(json["capture"], "unverified");
    assert_eq!(json["focus"], "unverified");
}

#[cfg(feature = "live-checks")]
#[test]
fn rivens_and_the_riven_check_refuse_to_run_outside_full_mode_and_say_how_to_fix_it() {
    let home = tempfile::tempdir().unwrap();

    for args in [
        &["--offline", "rivens"][..],
        &["--offline", "check", "riven-compat"][..],
    ] {
        let output = run(home.path(), args, None);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        let err = stderr(&output);
        assert!(err.contains("needs Full access mode"), "{err}");
        assert!(err.contains("voidview-cli mode full"), "{err}");
        assert!(stdout(&output).trim().is_empty(), "{}", stdout(&output));
    }
    // No result file for a check that never ran.
    assert!(
        !files_text(home.path()).contains("riven-compat"),
        "nothing about the check is stored"
    );
}

#[cfg(feature = "live-checks")]
#[test]
fn market_signin_check_refuses_offline_without_a_result() {
    let home = tempfile::tempdir().unwrap();
    let result = home.path().join("result.json");
    let output = run(
        home.path(),
        &[
            "--offline",
            "check",
            "market-signin",
            "--result",
            result.to_str().unwrap(),
        ],
        None,
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(stderr(&output).contains("needs the network"));
    assert!(!result.exists());
}

#[test]
fn usage_errors_do_not_echo_terminal_controls() {
    let home = tempfile::tempdir().unwrap();
    let output = run(
        home.path(),
        &["market", "sign-in", "--bad\u{1b}[2J\r\n"],
        None,
    );
    assert_eq!(output.status.code(), Some(2));
    let text = stderr(&output);
    assert!(!text.contains('\u{1b}') && !text.contains('\r'), "{text:?}");
    assert!(text.contains("control characters omitted"));
    assert!(!home.path().join("state").exists());
}

#[cfg(all(feature = "live-checks", unix))]
#[test]
fn riven_overlay_check_launches_the_desktop_check_with_the_result_path() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("voidview-cli");
    fs::copy(env!("CARGO_BIN_EXE_voidview-cli"), &cli).unwrap();
    let desktop = dir.path().join("voidview");
    fs::write(&desktop, "#!/bin/sh\n[ \"$1\" = \"--live-check\" ] && [ \"$2\" = \"riven-overlay\" ] && [ \"$3\" = \"--result\" ] || exit 2\nprintf '%s' \"$2\" > \"$4\"\n").unwrap();
    fs::set_permissions(&desktop, fs::Permissions::from_mode(0o755)).unwrap();
    let result = dir.path().join("result.json");
    let output = Command::new(cli)
        .args(["check", "riven-overlay", "--result"])
        .arg(&result)
        .env("VOIDVIEW_HOME", dir.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read_to_string(result).unwrap(), "riven-overlay");
}

#[cfg(all(target_os = "linux", feature = "live-checks"))]
#[test]
fn placement_check_sanitizes_errors_and_exposes_help() {
    let binary = env!("CARGO_BIN_EXE_voidview-cli");
    let output = std::process::Command::new(binary)
        .args(["check", "placement", "--radius", "bad\u{1b}[2J\r\n"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(!error.contains('\u{1b}') && !error.contains('\r'));
    assert!(error.contains("control characters omitted"), "{error}");
    let help = std::process::Command::new(binary)
        .args(["check", "placement", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let text = String::from_utf8(help.stdout).unwrap();
    for option in [
        "--app-id",
        "--title",
        "--settle-ms",
        "--radius",
        "--timeout-ms",
        "--first-frame-timeout-ms",
        "--result",
        "--no-prompt",
        "--label",
    ] {
        assert!(text.contains(option), "missing {option}: {text}");
    }
}
