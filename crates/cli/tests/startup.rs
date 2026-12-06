use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn cli(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_voidview-cli"))
        .args(args)
        .env("VOIDVIEW_HOME", home)
        .env_remove("VOIDVIEW_LOG")
        .output()
        .unwrap()
}

fn log_text(home: &Path) -> String {
    let dir = home.join("state/logs");
    let mut text = String::new();
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("voidview.") && name.ends_with(".log"),
            "{name}"
        );
        text.push_str(&fs::read_to_string(path).unwrap());
    }
    text
}

#[test]
fn a_plain_run_prints_the_version_without_initializing() {
    let home = tempfile::tempdir().unwrap();
    let output = cli(home.path(), &[]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("voidview-cli {}\n", build_info::BUILD_ID)
    );
    let explicit = cli(home.path(), &["--version"]);
    assert!(explicit.status.success());
    assert_eq!(explicit.stdout, output.stdout);
    assert!(!home.path().join("state").exists());
    assert!(output.stderr.is_empty());
}

#[test]
fn the_paths_subcommand_prints_paths_under_the_home() {
    let home = tempfile::tempdir().unwrap();
    let output = cli(home.path(), &["paths"]);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let root = home.path().to_str().unwrap();
    let lines: Vec<_> = stdout.lines().collect();
    assert_eq!(lines.len(), 9, "{stdout}");
    for line in &lines {
        let (_, path) = line.split_once(": ").unwrap();
        assert!(path.starts_with(root), "{line}");
    }
    assert!(stdout.contains(&format!("logs: {root}/state/logs")) || cfg!(windows));
    let log = log_text(home.path());
    assert!(log.contains("voidview-cli starting"));
    assert!(log.contains(build_info::BUILD_ID));
}

#[test]
fn unknown_arguments_fail_before_touching_the_disk() {
    let home = tempfile::tempdir().unwrap();
    let output = cli(home.path(), &["bogus"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(!home.path().join("state").exists());
}

#[test]
fn an_unusable_home_fails_with_a_message() {
    let home = tempfile::tempdir().unwrap();
    let blocker = home.path().join("file");
    fs::write(&blocker, "x").unwrap();
    let output = cli(&blocker, &["paths"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("cannot create directories"),
        "{output:?}"
    );
}
