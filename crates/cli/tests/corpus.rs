//! `voidview-cli corpus add` end to end on a temp corpus: the binary, its exit codes and what it
//! prints and writes. Never touches crates/corpus/data, the user's directories or a game.

use std::path::Path;
use std::process::{Command, Output};

use corpus::pixels::Rgba;

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_voidview-cli"))
        .args(args)
        .env_remove("VOIDVIEW_HOME")
        .output()
        .expect("the binary runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn capture(dir: &Path) -> std::path::PathBuf {
    let mut image = Rgba::filled(1920, 1080, [12, 24, 36, 255]).unwrap();
    // Four title bands of the reward layout, and something outside them to blank.
    for slot in 0..4u32 {
        image.fill_rect(
            [478 + 242 * slot, 408, 240, 58],
            [200, 40 + 30 * slot as u8, 0, 255],
        );
    }
    image.fill_rect([100, 900, 300, 40], [255, 255, 0, 255]);
    let path = dir.join("shot.png");
    std::fs::write(&path, image.encode_png().unwrap()).unwrap();
    path
}

fn files(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.push(path.strip_prefix(root).unwrap().display().to_string());
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[test]
fn adding_a_reward_frame_dry_run_then_for_real_then_again() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let png = capture(root.path());
    let (png, data_arg) = (png.to_str().unwrap(), data.to_str().unwrap());
    let args = |extra: &[&'static str]| {
        let mut all = vec![
            "corpus",
            "add",
            png,
            "--kind",
            "reward",
            "--theme",
            "teal",
            "--id",
            "t1",
            "--corpus",
            data_arg,
            "--card",
            "A Prime Barrel",
            "--card",
            "B Prime Stock",
            "--card",
            "C Prime Blade",
            "--card",
            "2 X Forma Blueprint",
        ];
        all.extend_from_slice(extra);
        all.into_iter().map(str::to_owned).collect::<Vec<_>>()
    };
    let run_args = |extra: &[&'static str]| {
        let owned = args(extra);
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        run(&refs)
    };
    let before = files(root.path());

    let dry = run_args(&["--dry-run"]);
    assert!(dry.status.success(), "{}", text(&dry.stderr));
    let out = text(&dry.stdout);
    assert!(
        out.contains("would add frame t1 to own-reward (1920x1080)"),
        "{out}"
    );
    assert!(out.contains("t1-card3"), "{out}");
    assert!(out.contains("dry run: nothing was written"), "{out}");
    assert_eq!(files(root.path()), before, "a dry run writes nothing");

    let real = run_args(&[]);
    assert!(real.status.success(), "{}", text(&real.stderr));
    let out = text(&real.stdout);
    assert!(out.contains("added frame t1 to own-reward"), "{out}");
    assert!(!out.contains("warning"), "{out}");
    let after = files(root.path());
    for expected in [
        "data/own-reward/manifest.json",
        "data/own-reward/frames/t1.png",
        "data/own-reward/crops/t1-card0.png",
        "plans/own-reward.json",
    ] {
        assert!(
            after.iter().any(|f| f == expected),
            "{expected} in {after:?}"
        );
    }

    let again = run_args(&[]);
    assert_eq!(again.status.code(), Some(1));
    assert!(
        text(&again.stderr).contains("already in"),
        "{}",
        text(&again.stderr)
    );
    assert_eq!(files(root.path()), after);
}

#[test]
fn usage_mistakes_exit_2_and_help_prints() {
    let bad = run(&[
        "corpus", "add", "x.png", "--kind", "reward", "--theme", "teal",
    ]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(
        text(&bad.stderr).contains("--card"),
        "{}",
        text(&bad.stderr)
    );

    let help = run(&["corpus", "add", "--help"]);
    assert!(help.status.success());
    assert!(text(&help.stdout).contains("PRIVACY"));

    let missing = run(&[
        "corpus",
        "add",
        "/nonexistent/shot.png",
        "--kind",
        "kiosk",
        "--theme",
        "teal",
        "--tile",
        "0,0=Cedo Prime Barrel",
        "--dry-run",
        "--corpus",
        "/nonexistent/data",
    ]);
    assert_eq!(missing.status.code(), Some(1));
}
