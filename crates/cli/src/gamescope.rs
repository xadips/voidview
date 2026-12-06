//! User-run capture check for a Gamescope session.

use std::path::PathBuf;
use std::time::Duration;

use platform::paths::Paths;
use runtime::Capability;
use runtime::access::AccessBackend;
use serde::Serialize;

use crate::check::{default_result_path, write_check_report};

pub const HELP: &str = "voidview-cli check gamescope [--result PATH] [--timeout SECONDS]\n\nSet Overlay or Full mode, launch this command inside the Gamescope session and open Warframe.\nThe check waits for a verified game window, captures it and records its dimensions and capture time.\nThe captured frame remains in memory.\n";

#[derive(Default, Serialize)]
struct Report {
    check: &'static str,
    schema: u32,
    unix: u64,
    outcome: &'static str,
    reason: Option<&'static str>,
    buffer_size: Option<[u32; 2]>,
    capture_ms: Option<u64>,
}

pub fn run(
    paths: &Paths,
    result: Option<PathBuf>,
    timeout: Option<Duration>,
) -> Result<(), String> {
    let unix = platform::unix_now().unwrap_or(0);
    let path = result.unwrap_or_else(|| default_result_path(paths, "gamescope", unix));
    let mut report = Report {
        check: "gamescope",
        schema: 1,
        unix,
        ..Report::default()
    };
    let setup = backends::setup::SetupFile::new(paths.setup_file());
    let permits_capture = || {
        setup
            .load_setup()
            .ok()
            .flatten()
            .is_some_and(|setup| setup.mode.policy().allows(Capability::Capture))
    };
    let lease = std::fs::canonicalize(&paths.config)
        .and_then(|config| backends::exclusive_storage_lease(&config));
    report.reason = match lease {
        Ok(_lease) if permits_capture() => measure(
            &mut report,
            timeout.unwrap_or(Duration::from_secs(120)),
            &permits_capture,
        )
        .err(),
        Ok(_) => Some("access_mode"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some("access_mode"),
        Err(_) => Some("profile_unavailable"),
    };
    report.outcome = if report.reason.is_none() {
        "ok"
    } else {
        "failed"
    };
    write_check_report(&path, &report)?;
    println!("gamescope: {}; wrote {}", report.outcome, path.display());
    if report.reason.is_none() {
        Ok(())
    } else {
        Err("gamescope check did not pass; see the result file".into())
    }
}

#[cfg(not(target_os = "linux"))]
fn measure(_: &mut Report, _: Duration, _: &impl Fn() -> bool) -> Result<(), &'static str> {
    Err("unsupported")
}

#[cfg(target_os = "linux")]
fn measure(
    report: &mut Report,
    timeout: Duration,
    permits_capture: &impl Fn() -> bool,
) -> Result<(), &'static str> {
    use backends::screen::Screen;
    use capture::CaptureError;
    use std::time::Instant;

    if !Screen::gamescope_selected() {
        return Err("not_gamescope");
    }
    if !Screen::gamescope_display_verified() {
        return Err("display_unverified");
    }
    let screen = Screen::production();
    let now = Instant::now();
    let deadline = now
        .checked_add(timeout)
        .unwrap_or(now + Duration::from_secs(u32::MAX.into()));
    let (frame, elapsed) = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("no_game_window");
        }
        if !permits_capture() {
            return Err("access_mode");
        }
        let start = Instant::now();
        match screen.grab(remaining.min(Duration::from_secs(3))) {
            Ok(frame) => break (frame, start.elapsed()),
            Err(CaptureError::NoGameWindow | CaptureError::SourceLost) => {
                std::thread::sleep(remaining.min(Duration::from_millis(250)));
            }
            Err(_) => return Err("capture"),
        }
    };
    let size = frame.geometry().buffer_px();
    report.buffer_size = Some([size.width, size.height]);
    report.capture_ms = Some(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX));
    screen.release();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_refuses_capture_while_another_runtime_owns_the_config() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(&paths.config).unwrap();
        std::fs::write(paths.setup_file(), b"{\"access_mode\":\"overlay\"}").unwrap();
        let config = std::fs::canonicalize(&paths.config).unwrap();
        let lease = backends::exclusive_storage_lease(&config).unwrap();
        let result = dir.path().join("check.json");
        assert!(run(&paths, Some(result.clone()), Some(Duration::from_secs(1))).is_err());
        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(result).unwrap()).unwrap();
        assert_eq!(report["reason"], "profile_unavailable");
        assert_eq!(report["buffer_size"], serde_json::Value::Null);
        drop(lease);
        assert!(backends::exclusive_storage_lease(&config).is_ok());
    }

    #[test]
    fn check_refuses_unconfigured_and_companion_modes_before_capture() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        let result = dir.path().join("check.json");
        assert!(run(&paths, Some(result.clone()), Some(Duration::from_secs(1))).is_err());
        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&result).unwrap()).unwrap();
        assert_eq!(report["reason"], "access_mode");
        std::fs::create_dir_all(&paths.config).unwrap();
        std::fs::write(paths.setup_file(), b"{\"access_mode\":\"companion\"}").unwrap();
        assert!(run(&paths, Some(result.clone()), Some(Duration::from_secs(1))).is_err());
        let report: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&result).unwrap()).unwrap();
        assert_eq!(report["reason"], "access_mode");
    }
}
