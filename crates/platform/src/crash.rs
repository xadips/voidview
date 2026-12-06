//! A panic hook that leaves a local crash report. Nothing is sent anywhere.

use std::backtrace::Backtrace;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::paths::{Paths, create_private_dir};

pub const MAX_MESSAGE_BYTES: usize = 4096;
pub const KEEP_REPORTS: usize = 20;
const REPORT_PREFIX: &str = "crash-";
const REPORT_SUFFIX: &str = ".txt";

/// Everything a report contains. No environment, arguments, hostname or log content.
#[derive(Debug, Clone)]
pub struct ReportInput {
    pub version: String,
    pub os: String,
    pub arch: String,
    pub timestamp: String,
    pub thread: String,
    pub message: String,
    pub location: Option<String>,
    pub backtrace: String,
    /// Replaced by `~` wherever it occurs.
    pub home: Option<String>,
}

/// Formats the report, replacing the home directory and any `/home/<user>`, `/Users/<user>` or
/// `X:\Users\<user>` prefix with `~`, then capping the message at `MAX_MESSAGE_BYTES`.
pub fn render_report(input: &ReportInput) -> String {
    let scrub = |text: &str| scrub_home(text, input.home.as_deref());
    let message = cap(&scrub(&input.message), MAX_MESSAGE_BYTES);
    let mut out = String::new();
    let _ = writeln!(out, "Voidview crash report");
    let _ = writeln!(out, "version: {}", input.version);
    let _ = writeln!(out, "os: {} {}", input.os, input.arch);
    let _ = writeln!(out, "time: {}", input.timestamp);
    let _ = writeln!(out, "thread: {}", scrub(&input.thread));
    let _ = writeln!(
        out,
        "location: {}",
        input
            .location
            .as_deref()
            .map_or_else(|| "unknown".into(), scrub)
    );
    let _ = writeln!(out, "\nmessage:\n{message}");
    let _ = writeln!(out, "\nbacktrace:\n{}", scrub(&input.backtrace));
    out
}

fn cap(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}... [truncated]", &text[..end])
}

fn scrub_home(text: &str, home: Option<&str>) -> String {
    let mut text = text.to_owned();
    if let Some(home) = home
        .map(|home| home.trim_end_matches(['/', '\\']))
        .filter(|home| !home.is_empty())
    {
        let escaped = home.replace('\\', "\\\\");
        let forward = home.replace('\\', "/");
        for variant in [escaped.as_str(), home, forward.as_str()] {
            text = replace_at_boundary(&text, variant, "~");
        }
    }
    for marker in ["/home/", "/Users/", "\\Users\\"] {
        text = replace_user_dirs(&text, marker);
    }
    text
}

fn replace_at_boundary(text: &str, needle: &str, with: &str) -> String {
    if needle.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(needle) {
        let (before, after) = rest.split_at(at);
        out.push_str(before);
        let tail = &after[needle.len()..];
        let at_boundary = tail
            .chars()
            .next()
            .is_none_or(|c| matches!(c, '/' | '\\' | '"' | '\'' | ':' | ')') || c.is_whitespace());
        if at_boundary {
            out.push_str(with);
        } else {
            out.push_str(needle);
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// Replaces `<drive:>marker<user>` with `~`, where the user name ends at a separator, whitespace
/// or a quote.
fn replace_user_dirs(text: &str, marker: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(marker) {
        let (before, after) = rest.split_at(at);
        let drive = marker.starts_with('\\') && {
            let bytes = before.as_bytes();
            bytes.len() >= 2
                && bytes[bytes.len() - 1] == b':'
                && bytes[bytes.len() - 2].is_ascii_alphabetic()
        };
        out.push_str(if drive {
            &before[..before.len() - 2]
        } else {
            before
        });
        let user = &after[marker.len()..];
        let end = user
            .find(|c: char| matches!(c, '/' | '\\' | '"' | '\'') || c.is_whitespace())
            .unwrap_or(user.len());
        out.push('~');
        rest = &user[end..];
    }
    out.push_str(rest);
    out
}

/// `YYYYMMDDTHHMMSSZ` in UTC.
fn format_timestamp(since_epoch_secs: u64) -> String {
    let Ok(seconds) = i64::try_from(since_epoch_secs) else {
        return "invalid-time".into();
    };
    let Ok(date) = time::OffsetDateTime::from_unix_timestamp(seconds) else {
        return "invalid-time".into();
    };
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        date.year(),
        u8::from(date.month()),
        date.day(),
        date.hour(),
        date.minute(),
        date.second()
    )
}

/// Deletes all but the newest `keep` reports; names sort by their UTC timestamp.
fn prune_reports(dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut reports: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with(REPORT_PREFIX) && name.ends_with(REPORT_SUFFIX)
        })
        .map(|entry| entry.path())
        .collect();
    reports.sort();
    let excess = reports.len().saturating_sub(keep);
    for path in &reports[..excess] {
        let _ = fs::remove_file(path);
    }
}

fn write_report(dir: &Path, timestamp: &str, report: &str) -> Option<PathBuf> {
    let _ = create_private_dir(dir);
    let pid = std::process::id();
    for attempt in 0..100 {
        let name = if attempt == 0 {
            format!("{REPORT_PREFIX}{timestamp}-{pid}{REPORT_SUFFIX}")
        } else {
            format!("{REPORT_PREFIX}{timestamp}-{pid}-{attempt}{REPORT_SUFFIX}")
        };
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let _ = file.write_all(report.as_bytes());
                prune_reports(dir, KEEP_REPORTS);
                return Some(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
    }
    None
}

fn panic_message(info: &PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "<non-string panic payload>".to_owned())
}

/// Chains the existing panic hook and, before it runs, writes a report to `Paths::crash_dir()`,
/// keeping the newest `KEEP_REPORTS`.
///
/// The report is written with plain `std::fs` and never through the logger, so a panic raised
/// inside logging cannot deadlock on it; the closing `tracing::error!` is dropped by `tracing`
/// when the panic happened inside a subscriber callback. Write errors are ignored.
pub fn install_panic_hook(paths: &Paths) {
    let dir = paths.crash_dir();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        let timestamp = format_timestamp(elapsed);
        let current = std::thread::current();
        let input = ReportInput {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            timestamp: timestamp.clone(),
            thread: current.name().unwrap_or("<unnamed>").to_owned(),
            message: panic_message(info),
            location: info.location().map(ToString::to_string),
            backtrace: Backtrace::force_capture().to_string(),
            home: dirs::home_dir().map(|home| home.to_string_lossy().into_owned()),
        };
        if let Some(path) = write_report(&dir, &timestamp, &render_report(&input)) {
            tracing::error!(
                report = %scrub_home(
                    &path.to_string_lossy(),
                    input.home.as_deref(),
                ),
                "the application panicked; a crash report was written"
            );
        }
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> ReportInput {
        ReportInput {
            version: "1.2.3".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            timestamp: "20261117T120000Z".into(),
            thread: "main".into(),
            message: "boom".into(),
            location: Some("src/lib.rs:1:2".into()),
            backtrace: "   0: f\n             at src/lib.rs:1".into(),
            home: Some("/home/alice".into()),
        }
    }

    #[test]
    fn report_has_the_documented_fields() {
        let report = render_report(&input());
        for expected in [
            "version: 1.2.3",
            "os: linux x86_64",
            "time: 20261117T120000Z",
            "thread: main",
            "location: src/lib.rs:1:2",
            "boom",
            "at src/lib.rs:1",
        ] {
            assert!(report.contains(expected), "{expected}\n{report}");
        }
    }

    #[test]
    fn home_prefix_becomes_a_tilde_everywhere() {
        let mut input = input();
        input.message = "cannot open /home/alice/.config/x".into();
        input.location = Some("/home/alice/proj/src/main.rs:3:4".into());
        input.backtrace =
            "at /home/alice/.cargo/registry/src/foo.rs:9\nat /home/alice/proj/a.rs:1".into();
        let report = render_report(&input);
        assert!(!report.contains("alice"), "{report}");
        assert!(report.contains("~/.config/x"));
        assert!(report.contains("~/.cargo/registry/src/foo.rs:9"));
    }

    #[test]
    fn user_names_in_other_home_layouts_are_scrubbed() {
        let mut input = input();
        input.home = None;
        input.backtrace = [
            "at /home/bob/.cargo/x.rs:1",
            "at /Users/carol/src/y.rs:2",
            r"at C:\Users\dave\.cargo\z.rs:3",
            r#"path "/home/erin" ended"#,
        ]
        .join("\n");
        let report = render_report(&input);
        for name in ["bob", "carol", "dave", "erin", "C:"] {
            assert!(!report.contains(name), "{name}\n{report}");
        }
        assert!(report.contains("~/.cargo/x.rs:1"));
        assert!(report.contains(r"~\.cargo\z.rs:3"));
    }

    #[test]
    fn windows_home_in_either_slash_style_is_scrubbed() {
        let mut input = input();
        input.home = Some(r"D:\Profiles\frank".into());
        input.backtrace = r"at D:\Profiles\frank\a.rs and D:/Profiles/frank/b.rs".into();
        let report = render_report(&input);
        assert!(!report.contains("frank"), "{report}");
    }

    #[test]
    fn long_messages_are_capped_on_a_char_boundary() {
        let mut input = input();
        input.message = "é".repeat(MAX_MESSAGE_BYTES);
        let report = render_report(&input);
        let message = report
            .split("message:\n")
            .nth(1)
            .unwrap()
            .split("\n\nbacktrace:")
            .next()
            .unwrap();
        assert!(message.ends_with("... [truncated]"));
        assert!(message.len() <= MAX_MESSAGE_BYTES + "... [truncated]".len());
    }

    #[test]
    fn timestamps_are_utc() {
        assert_eq!(format_timestamp(0), "19700101T000000Z");
        assert_eq!(format_timestamp(951_782_400), "20000229T000000Z");
        assert_eq!(format_timestamp(1_794_052_245), "20261107T115045Z");
        assert_eq!(format_timestamp(4_102_444_799), "20991231T235959Z");
    }

    #[test]
    fn only_the_newest_reports_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        for day in 1..=25 {
            let name = format!("crash-202611{day:02}T000000Z-1.txt");
            fs::write(dir.path().join(name), "x").unwrap();
        }
        fs::write(dir.path().join("unrelated.txt"), "x").unwrap();
        prune_reports(dir.path(), KEEP_REPORTS);
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names.len(), KEEP_REPORTS + 1);
        assert!(names.contains(&"unrelated.txt".to_owned()));
        assert!(names.contains(&"crash-20261106T000000Z-1.txt".to_owned()));
        assert!(!names.contains(&"crash-20261105T000000Z-1.txt".to_owned()));
    }

    #[test]
    fn report_names_do_not_collide() {
        let dir = tempfile::tempdir().unwrap();
        let first = write_report(dir.path(), "20261117T000000Z", "a").unwrap();
        let second = write_report(dir.path(), "20261117T000000Z", "b").unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read_to_string(first).unwrap(), "a");
    }

    #[test]
    fn the_hook_writes_a_report_and_chains_the_previous_hook() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        let chained = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&chained);
        std::panic::set_hook(Box::new(move |_| flag.store(true, Ordering::SeqCst)));
        install_panic_hook(&paths);

        let result = std::panic::catch_unwind(|| panic!("hook test panic"));
        let _ = std::panic::take_hook();
        assert!(result.is_err());
        assert!(chained.load(Ordering::SeqCst));

        let reports: Vec<_> = fs::read_dir(paths.crash_dir()).unwrap().collect();
        assert_eq!(reports.len(), 1);
        let path = reports[0].as_ref().unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("crash-") && name.ends_with(".txt"),
            "{name}"
        );
        assert!(name.contains(&std::process::id().to_string()));
        let report = fs::read_to_string(path).unwrap();
        assert!(report.contains("hook test panic"), "{report}");
        assert!(report.contains("backtrace:"), "{report}");
    }

    #[test]
    fn home_replacement_respects_path_boundaries() {
        let home_alice = scrub_home("at /home/aliceville/src/x.rs:1", Some("/home/alice"));
        assert_eq!(home_alice, "at ~/src/x.rs:1");
        assert!(!home_alice.contains("ville"), "{home_alice}");

        assert_eq!(
            scrub_home("/opt/alice/a.rs and /opt/alicex/b.rs", Some("/opt/alice")),
            "~/a.rs and /opt/alicex/b.rs"
        );
        assert_eq!(scrub_home("cwd /opt/alice", Some("/opt/alice")), "cwd ~");
    }

    #[cfg(unix)]
    #[test]
    fn write_report_creates_an_owner_only_crash_dir() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("nested/crashes");
        let path = write_report(&dir, "20261117T000000Z", "boom").unwrap();
        assert!(path.is_file());
        let mode = dir.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
}
