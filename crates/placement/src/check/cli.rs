//! Result path naming and interactive prompts for the placement check.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::Duration;

use capture::matching::Criteria;

use super::CHECK;

fn sanitize_label(label: &str) -> String {
    let clean: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let no_dots = clean.replace("..", "-");
    let trimmed = no_dots.trim_matches(['.', '-']);
    if trimmed.is_empty() {
        "run".into()
    } else {
        trimmed.to_string()
    }
}

/// The runtime live-checks directory's `placement-<label>-<unix>.json` (or `placement-<unix>.json`).
pub fn default_result_path(
    paths: &platform::paths::Paths,
    label: Option<&str>,
    unix_time: u64,
) -> PathBuf {
    let filename = match label.filter(|s| !s.is_empty()) {
        Some(l) => format!("{CHECK}-{}-{unix_time}.json", sanitize_label(l)),
        None => format!("{CHECK}-{unix_time}.json"),
    };
    paths.live_checks_dir().join(filename)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub label: Option<String>,
    pub prompt: bool,
    pub criteria: Criteria,
    pub settle: Duration,
    pub radius: i32,
    pub timeout: Duration,
    pub first_frame_timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            label: None,
            prompt: true,
            criteria: Criteria::default(),
            settle: Duration::from_millis(150),
            radius: 32,
            timeout: Duration::from_millis(2000),
            first_frame_timeout: Duration::from_secs(10),
        }
    }
}

pub trait Prompter {
    fn say(&mut self, message: &str);
    /// Waits for user confirmation to continue; returns `false` if the user skipped.
    fn wait_continue(&mut self, message: &str) -> bool;
}

pub struct Terminal;

impl Prompter for Terminal {
    fn say(&mut self, message: &str) {
        println!("{message}");
    }

    fn wait_continue(&mut self, message: &str) -> bool {
        print!("{message} ");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).is_err() {
            return false;
        }
        !matches!(
            line.trim().to_ascii_lowercase().as_str(),
            "s" | "skip" | "q"
        )
    }
}

pub struct Silent;

impl Prompter for Silent {
    fn say(&mut self, _: &str) {}
    fn wait_continue(&mut self, _: &str) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_result_path_includes_label_and_sanitizes() {
        let paths = platform::paths::Paths::under("/runtime-home");
        let p = default_result_path(&paths, Some("scale-1.6"), 1_700_000_000);
        assert_eq!(
            p,
            paths
                .live_checks_dir()
                .join("placement-scale-1.6-1700000000.json")
        );
        let unsafe_p = default_result_path(&paths, Some("../bad/label"), 10);
        assert_eq!(
            unsafe_p,
            paths.live_checks_dir().join("placement-bad-label-10.json")
        );
    }
}
