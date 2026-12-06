//! Game and launcher detection against a fake procfs root. Only `comm`, `cmdline` and `stat` are
//! ever written to these trees: detection must not need `maps`, `mem` or `environ`, which Overlay
//! mode may not read.

mod common;

use common::World;
use monitor::{Detection, GameProcess, ProcessProbe, Procfs};

fn probe(world: &World) -> Detection {
    Procfs::new(&world.proc_root).probe().unwrap()
}

#[test]
fn the_game_is_found_by_its_truncated_comm() {
    let world = World::new();
    world.fake_process(41, "bash", "bash\0", 'S', 1);
    world.start_game(42, 5_000);
    assert_eq!(
        probe(&world),
        Detection {
            game: Some(GameProcess {
                pid: 42,
                started: 5_000
            }),
            launcher: false,
        }
    );
}

#[test]
fn the_full_image_name_is_also_accepted() {
    let world = World::new();
    world.fake_process(5, "Warframe.x64.exe", "C:\\Warframe.x64.exe\0", 'S', 9);
    assert_eq!(probe(&world).game.map(|game| game.pid), Some(5));
}

#[test]
fn nothing_running_is_an_answer_not_an_error() {
    let world = World::new();
    assert_eq!(probe(&world), Detection::default());
}

#[test]
fn the_launcher_alone_is_not_the_game() {
    let world = World::new();
    world.start_launcher(11);
    assert_eq!(
        probe(&world),
        Detection {
            game: None,
            launcher: true
        }
    );
}

#[test]
fn the_launchers_chromium_subprocesses_count_as_the_launcher() {
    let world = World::new();
    world.fake_process(
        12,
        "CrRendererMain",
        "Z:\\steam\\Launcher.exe\0--type=renderer\0",
        'S',
        3,
    );
    assert!(probe(&world).launcher);
}

#[test]
fn another_chromium_app_is_not_the_launcher() {
    let world = World::new();
    world.fake_process(
        12,
        "CrRendererMain",
        "/usr/lib/chromium\0--type=renderer\0",
        'S',
        3,
    );
    assert!(!probe(&world).launcher);
}

#[test]
fn the_game_beside_the_launcher_is_the_game() {
    let world = World::new();
    world.start_launcher(11);
    world.start_game(42, 5_000);
    let detection = probe(&world);
    assert_eq!(detection.game.map(|game| game.pid), Some(42));
    assert!(detection.launcher);
}

#[test]
fn a_zombie_is_not_running() {
    let world = World::new();
    world.fake_process(42, "Warframe.x64.ex", "Warframe.x64.exe\0", 'Z', 5_000);
    assert_eq!(probe(&world).game, None);
}

#[test]
fn a_relaunch_prefers_the_newest_process() {
    let world = World::new();
    world.start_game(42, 5_000);
    world.start_game(77, 9_000);
    assert_eq!(probe(&world).game.map(|game| game.pid), Some(77));
}

#[test]
fn the_process_whose_command_line_names_the_game_beats_one_that_only_shares_its_comm() {
    let world = World::new();
    world.fake_process(
        42,
        "Warframe.x64.ex",
        "Z:\\steam\\Warframe.x64.exe\0",
        'S',
        5_000,
    );
    world.fake_process(77, "Warframe.x64.ex", "", 'S', 9_000);
    assert_eq!(probe(&world).game.map(|game| game.pid), Some(42));
}

#[test]
fn a_command_line_is_matched_without_case() {
    let world = World::new();
    world.fake_process(
        42,
        "Warframe.x64.ex",
        "z:\\steam\\WARFRAME.X64.EXE\0",
        'S',
        5_000,
    );
    world.fake_process(77, "Warframe.x64.ex", "", 'S', 9_000);
    assert_eq!(probe(&world).game.map(|game| game.pid), Some(42));
}

#[test]
fn a_process_that_vanishes_between_listing_and_reading_is_skipped() {
    let world = World::new();
    world.start_game(42, 5_000);
    // A directory with no files at all: what procfs looks like to a reader that lost the race.
    std::fs::create_dir_all(world.proc_root.join("43")).unwrap();
    std::fs::remove_file(world.proc_root.join("42/stat")).unwrap();
    assert_eq!(probe(&world).game, None);
}

#[test]
fn entries_that_are_not_pids_are_ignored() {
    let world = World::new();
    std::fs::create_dir_all(world.proc_root.join("self")).unwrap();
    std::fs::write(world.proc_root.join("cpuinfo"), b"x").unwrap();
    assert_eq!(probe(&world), Detection::default());
}

#[test]
fn an_unreadable_root_is_an_error_not_an_absence() {
    let world = World::new();
    let missing = Procfs::new(world.dir.path().join("no-such-proc"));
    assert!(missing.probe().is_err());
}

#[test]
fn a_comm_with_parentheses_does_not_confuse_the_start_time() {
    let world = World::new();
    world.fake_process(42, "Warframe.x64.ex", "Warframe.x64.exe\0", 'S', 5_000);
    let stat = world.proc_root.join("42/stat");
    let text = std::fs::read_to_string(&stat).unwrap();
    std::fs::write(
        &stat,
        text.replace("(Warframe.x64.ex)", "(Warframe) (x64.ex)"),
    )
    .unwrap();
    assert_eq!(probe(&world).game.map(|game| game.started), Some(5_000));
}
