//! Per-poll logging describes transitions rather than steady state.
mod common;

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use common::World;

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Self;

    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

/// Runs `body` with a capturing subscriber on this thread and returns the lines logged.
fn logged(body: impl FnOnce()) -> Vec<String> {
    let sink = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(sink.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    tracing::subscriber::with_default(subscriber, body);
    let text = String::from_utf8_lossy(&sink.0.lock().unwrap()).into_owned();
    text.lines().map(str::to_owned).collect()
}

fn count(lines: &[String], needle: &str) -> usize {
    lines.iter().filter(|line| line.contains(needle)).count()
}

#[test]
fn an_absent_game_is_not_an_event_when_it_was_never_running() {
    let lines = logged(|| {
        let mut world = World::new();
        for _ in 0..20 {
            world.after(1);
        }
    });
    assert_eq!(
        count(&lines, "game process"),
        0,
        "a monitor that never saw a process must not announce its absence: {lines:?}"
    );
}

#[test]
fn disappearance_logs_once_and_not_again_until_it_returns() {
    let lines = logged(|| {
        let mut world = World::new();
        world.start_game(7, 100);
        world.tick();
        world.stop_process(7);
        for _ in 0..10 {
            world.after(1);
        }
    });
    assert_eq!(
        count(&lines, "game process gone"),
        1,
        "the disappearance is one transition, not one line per poll: {lines:?}"
    );
    assert_eq!(count(&lines, "game process found"), 1);
}

#[test]
fn no_per_poll_chatter_while_following_a_log() {
    let lines = logged(|| {
        let mut world = World::new();
        let log = world.steam_log();
        world.write(&log, b"");
        world.start_game(7, 100);
        world.tick();
        for second in 0..60 {
            world.append(
                &log,
                format!("{second}.000 Sys [Info]: heartbeat\n").as_bytes(),
            );
            world.after(1);
        }
    });
    assert!(
        lines.len() <= 3,
        "a followed log is announced once, not per poll: {lines:?}"
    );
}

#[test]
fn an_unreadable_log_warns_once_not_per_poll() {
    let lines = logged(|| {
        let mut world = World::new();
        let log = world.steam_log();
        world.write(&log, b"");
        world.start_game(7, 100);
        world.tick();
        std::fs::remove_file(&log).unwrap();
        std::fs::create_dir_all(&log).unwrap();
        for _ in 0..30 {
            world.after(1);
        }
    });
    assert_eq!(count(&lines, "EE.log could not be read"), 1, "{lines:?}");
}

#[test]
fn an_unreadable_process_table_warns_once() {
    let lines = logged(|| {
        let mut world = World::new();
        std::fs::remove_dir_all(&world.proc_root).unwrap();
        for _ in 0..30 {
            world.after(1);
        }
    });
    assert_eq!(
        count(&lines, "process table could not be read"),
        1,
        "{lines:?}"
    );
}

#[test]
fn log_lines_never_carry_paths_or_player_keys() {
    let lines = logged(|| {
        let mut world = World::new();
        let log = world.steam_log();
        world.write(&log, b"");
        world.start_game(7, 100);
        world.tick();
        world.append(
            &log,
            b"1.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n\
              2.000 Sys [Info]: VoidProjections: Client got reward info from de1e7ed00000000000000005\n",
        );
        world.after(1);
        world.stop_process(7);
        world.after(1);
    });
    let all = lines.join("\n");
    assert!(!all.contains("de1e7ed0"), "{all}");
    assert!(!all.contains("compatdata"), "{all}");
}

#[test]
fn proton_confirmation_is_logged_once_without_payload() {
    let lines = logged(|| {
        let mut world = World::new();
        let ee = world.steam_log();
        let proton = world.home.join("steam-230410.log");
        world.write(&ee, b"");
        world.write(&proton, b"");
        world.start_game(7, 100);
        world.tick();
        for _ in 0..3 {
            world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI private-fixture-sentinel\"\n");
            world.after(1);
        }
    });
    assert_eq!(
        count(&lines, "Proton reward debug strings observed this session"),
        1
    );
    assert!(
        lines
            .iter()
            .all(|line| !line.contains("private-fixture-sentinel"))
    );
}
