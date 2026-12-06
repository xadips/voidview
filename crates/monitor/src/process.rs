//! Is Warframe running, and is it the game or only the launcher?
//!
//! On Linux this reads `comm`, `cmdline` and `stat` of every process: world-readable files that
//! need no ptrace permission. It never opens `maps`, `mem` or `environ`, because Overlay mode has
//! no memory access and presence must not depend on it.

use std::cmp::Reverse;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The game's executable name. Under Wine, `comm` uses its first 15 characters.
pub const GAME_IMAGE: &str = "Warframe.x64.exe";
const GAME_COMM: &str = "Warframe.x64.ex";
/// The launcher is a CEF app: its own process is `Launcher.exe`, and every subprocess carries a
/// `Cr*`-prefixed `comm` (Chromium's convention) and the launcher in its command line.
pub const LAUNCHER_IMAGE: &str = "Launcher.exe";
const LAUNCHER_COMM: &str = "Launcher.exe";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct GameProcess {
    pub pid: u32,
    /// Start time as the platform reports it (clock ticks since boot on Linux, seconds since the
    /// epoch on Windows): with the pid, it tells a relaunch from the same process.
    pub started: u64,
}

/// What one look at the process table found.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Detection {
    pub game: Option<GameProcess>,
    /// Only the launcher is open.
    pub launcher: bool,
}

/// The process table could not be read. That is not evidence that the game exited.
#[derive(Debug)]
pub struct ProbeError(pub io::Error);

pub trait ProcessProbe: Send + Sync {
    fn probe(&self) -> Result<Detection, ProbeError>;
}

/// The probe for this platform, looking at the real process table.
pub fn system_probe() -> Box<dyn ProcessProbe> {
    #[cfg(windows)]
    {
        Box::new(windows::Sysinfo)
    }
    #[cfg(not(windows))]
    {
        Box::new(Procfs::new("/proc"))
    }
}

/// Detection over a procfs-shaped directory; tests point it at a fake root.
#[derive(Clone, Debug)]
pub struct Procfs {
    root: PathBuf,
}

impl Procfs {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

impl ProcessProbe for Procfs {
    fn probe(&self) -> Result<Detection, ProbeError> {
        let entries = fs::read_dir(&self.root).map_err(ProbeError)?;
        let mut games = Vec::new();
        let mut launcher = false;
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            let dir = entry.path();
            let Ok(comm) = fs::read_to_string(dir.join("comm")) else {
                continue;
            };
            let comm = comm.trim_end();
            if comm == GAME_COMM || comm == GAME_IMAGE {
                let Some(started) = live_start_time(&dir) else {
                    continue;
                };
                let confirmed = command_line_names(&dir, GAME_IMAGE);
                games.push((confirmed, comm == GAME_IMAGE, started, pid));
            } else if !launcher
                && (comm == LAUNCHER_COMM
                    || (comm.starts_with("Cr") && command_line_names(&dir, LAUNCHER_IMAGE)))
            {
                launcher = live_start_time(&dir).is_some();
            }
        }
        // A relaunch leaves the dying instance visible beside the new one: prefer the process
        // whose command line says it is the game, then the full image name, then the newest.
        games.sort_unstable_by_key(|&(confirmed, full, started, pid)| {
            (Reverse(confirmed), Reverse(full), Reverse(started), pid)
        });
        let game = games
            .first()
            .map(|&(_, _, started, pid)| GameProcess { pid, started });
        Ok(Detection { game, launcher })
    }
}

/// The start time of a process that is still alive: a zombie is not running.
fn live_start_time(dir: &Path) -> Option<u64> {
    let stat = fs::read_to_string(dir.join("stat")).ok()?;
    // `pid (comm) state ppid ...`: the name may hold spaces and parentheses, so split after the
    // last closing one.
    let mut fields = stat.rsplit_once(") ")?.1.split_ascii_whitespace();
    let state = fields.next()?;
    if matches!(state, "Z" | "X" | "x") {
        return None;
    }
    // `starttime` is field 22 of `stat`; `state` was field 3.
    fields.nth(18)?.parse().ok()
}

/// Whether the command line mentions `image`, compared without case: Wine rewrites it to a
/// Windows path.
fn command_line_names(dir: &Path, image: &str) -> bool {
    let Ok(bytes) = fs::read(dir.join("cmdline")) else {
        return false;
    };
    let image = image.to_ascii_lowercase();
    String::from_utf8_lossy(&bytes)
        .to_ascii_lowercase()
        .contains(&image)
}

#[cfg(windows)]
mod windows {
    use std::ffi::OsStr;

    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

    use super::{Detection, GAME_IMAGE, GameProcess, LAUNCHER_IMAGE, ProbeError, ProcessProbe};

    pub struct Sysinfo;

    impl ProcessProbe for Sysinfo {
        fn probe(&self) -> Result<Detection, ProbeError> {
            let mut system = System::new();
            system.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing(),
            );
            let game = system
                .processes_by_exact_name(OsStr::new(GAME_IMAGE))
                .map(|process| GameProcess {
                    pid: process.pid().as_u32(),
                    started: process.start_time(),
                })
                .min_by_key(|game| (std::cmp::Reverse(game.started), game.pid));
            let launcher = system
                .processes_by_exact_name(OsStr::new(LAUNCHER_IMAGE))
                .next()
                .is_some();
            Ok(Detection { game, launcher })
        }
    }
}
