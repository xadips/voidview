//! Report schema, judgement, atomic persistence, and summary output for the placement check.

use std::path::Path;

use capture::GameWindow;
use capture::matching::{self, AppIdMatch, Criteria};
use serde::{Deserialize, Serialize};

use super::Options;
use crate::markers::{MarkerKind, OffsetStats};

pub const CHECK: &str = "placement";
pub const SCHEMA: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Ok,
    Partial,
    Inconclusive,
    #[default]
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlacementReport {
    pub schema: u32,
    pub check: String,
    pub unix_time: u64,
    pub tool_version: String,
    pub label: Option<String>,
    pub outcome: Outcome,
    pub error: Option<String>,
    pub warnings: Vec<String>,
    pub game_class: Option<String>,
    pub title_is_warframe: Option<bool>,
    pub followed_across_monitors: Option<bool>,
    pub runs: Vec<RunReport>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunReport {
    pub run_index: u32,
    pub output: String,
    pub output_logical: [i64; 4],
    pub window_logical: [i64; 4],
    pub window_buffer: [u32; 2],
    pub output_buffer: [u32; 2],
    pub scale_120: u32,
    pub fullscreen: bool,
    pub tracker_matched: bool,
    pub offset_stats: Option<OffsetStats>,
    pub kiosk_offset_stats: Option<OffsetStats>,
    pub corner_offset_stats: Option<OffsetStats>,
    pub markers_expected: usize,
    pub markers_found: usize,
    pub markers: Vec<MarkerMeasurement>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarkerMeasurement {
    pub kind: MarkerKind,
    pub name: String,
    pub expected: [f64; 2],
    pub drawn: [i32; 2],
    pub measured: Option<[i32; 2]>,
    pub offset_px: Option<f64>,
    pub dx_px: Option<f64>,
    pub dy_px: Option<f64>,
    pub dx_drawn_px: Option<i32>,
    pub dy_drawn_px: Option<i32>,
}

pub(super) fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

pub(super) fn new_report(opts: &Options) -> PlacementReport {
    PlacementReport {
        schema: SCHEMA,
        check: CHECK.into(),
        unix_time: platform::unix_now().unwrap_or(0),
        tool_version: env!("CARGO_PKG_VERSION").into(),
        label: opts.label.clone(),
        ..PlacementReport::default()
    }
}

pub(super) fn sanitize_game_class(window: &GameWindow, criteria: &Criteria) -> String {
    match matching::app_id_match(&window.app_id, criteria) {
        AppIdMatch::Known | AppIdMatch::Override => window.app_id.clone(),
        AppIdMatch::ContainsWarframe => "warframe-like".into(),
        AppIdMatch::None => "other".into(),
    }
}

pub(super) fn judge(report: &mut PlacementReport) {
    if report.runs.is_empty() {
        report.outcome = Outcome::Failed;
        return;
    }
    let mut bad = report.followed_across_monitors == Some(false);
    let mut inconclusive = false;
    for run in &report.runs {
        if run.markers_expected == 0 || run.markers_found != run.markers_expected {
            report.warnings.push(format!(
                "run {} ({}): only {}/{} markers matched",
                run.run_index, run.output, run.markers_found, run.markers_expected
            ));
            inconclusive = true;
        }
        match run.offset_stats {
            Some(stats) if stats.max_px.is_finite() && stats.max_px >= 0.0 => {
                if stats.max_px > 1.0 {
                    report.warnings.push(format!(
                        "run {} ({}): max marker offset {} px exceeds 1.0 px",
                        run.run_index, run.output, stats.max_px
                    ));
                    bad = true;
                }
                if stats.count != run.markers_found {
                    report.warnings.push(format!(
                        "run {} ({}): marker statistics do not cover all matched markers",
                        run.run_index, run.output
                    ));
                    inconclusive = true;
                }
            }
            _ => {
                report.warnings.push(format!(
                    "run {} ({}): marker offsets could not be measured",
                    run.run_index, run.output
                ));
                inconclusive = true;
            }
        }
    }
    report.outcome = if bad {
        Outcome::Partial
    } else if inconclusive {
        Outcome::Inconclusive
    } else {
        Outcome::Ok
    };
}

/// Writes `report` atomically (sibling temp file then rename).
pub fn write_report_atomic(report: &PlacementReport, path: &Path) -> Result<(), String> {
    if path.file_name().is_none() {
        return Err(format!("invalid report path: {}", path.display()));
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let mut json = serde_json::to_string_pretty(report).map_err(|e| e.to_string())?;
    json.push('\n');
    atomicwrites::AtomicFile::new(path, atomicwrites::AllowOverwrite)
        .write(|file| std::io::Write::write_all(file, json.as_bytes()))
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

pub fn print_summary(report: &PlacementReport) {
    println!("outcome: {:?}", report.outcome);
    if let Some(err) = &report.error {
        println!("error: {err}");
    }
    for w in &report.warnings {
        println!("warning: {w}");
    }
    for run in &report.runs {
        let stats = run
            .offset_stats
            .map(|s| format!("max {} px, median {} px", s.max_px, s.median_px))
            .unwrap_or_else(|| "no markers measured".into());
        println!(
            "run {}: output {} scale_120 {} ({}x{}), {}/{} markers, {}",
            run.run_index,
            run.output,
            run.scale_120,
            run.output_buffer[0],
            run.output_buffer[1],
            run.markers_found,
            run.markers_expected,
            stats
        );
    }
    if let Some(followed) = report.followed_across_monitors {
        println!("followed across monitors: {followed}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markers::MarkerHit;

    fn run(found: usize, max_px: f64) -> RunReport {
        RunReport {
            run_index: 0,
            output: "fixture".into(),
            output_logical: [0; 4],
            window_logical: [0; 4],
            window_buffer: [0; 2],
            output_buffer: [0; 2],
            scale_120: 120,
            fullscreen: true,
            tracker_matched: true,
            offset_stats: (found > 0).then_some(OffsetStats {
                count: found,
                max_px,
                mean_px: max_px,
                median_px: max_px,
            }),
            kiosk_offset_stats: None,
            corner_offset_stats: None,
            markers_expected: 4,
            markers_found: found,
            markers: Vec::new(),
        }
    }

    #[test]
    fn rejected_markers_are_inconclusive_but_credible_offsets_still_fail() {
        let mut report = new_report(&Options::default());
        report.runs.push(run(3, 0.4));
        judge(&mut report);
        assert_eq!(report.outcome, Outcome::Inconclusive);
        assert!(report.warnings[0].contains("3/4"));

        let mut shifted = new_report(&Options::default());
        shifted.runs.push(run(3, 2.5));
        judge(&mut shifted);
        assert_eq!(shifted.outcome, Outcome::Partial);
        assert!(
            shifted
                .warnings
                .iter()
                .any(|warning| warning.contains("exceeds"))
        );

        let mut clean = new_report(&Options::default());
        clean.runs.push(run(4, 0.4));
        judge(&mut clean);
        assert_eq!(clean.outcome, Outcome::Ok);

        let mut no_valid_stats = new_report(&Options::default());
        no_valid_stats.runs.push(run(0, 0.0));
        judge(&mut no_valid_stats);
        assert_eq!(no_valid_stats.outcome, Outcome::Inconclusive);
    }

    #[test]
    fn atomic_write_creates_file_without_leaving_temp() {
        let dir = std::env::temp_dir().join(format!("voidview-place-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("nested/report.json");
        let report = new_report(&Options::default());
        write_report_atomic(&report, &path).unwrap();
        assert!(path.exists());
        let entries: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(entries.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_game_class_redacts_unknown_app_ids() {
        let win = GameWindow {
            handle: capture::WindowHandle::Fake(1),
            app_id: "warframe.x64.exe".into(),
            title: "Warframe".into(),
            pid: Some(100),
            logical_rect: capture::LogicalRect::new(0, 0, 1920, 1080),
            output: capture::OutputInfo {
                name: "DP-1".into(),
                logical_rect: capture::LogicalRect::new(0, 0, 1920, 1080),
                scale: capture::Scale120::ONE,
            },
            fullscreen: true,
        };
        assert_eq!(
            sanitize_game_class(&win, &Criteria::default()),
            "warframe.x64.exe"
        );
        let mut private_win = win;
        private_win.app_id = "org.example.SecretUserApp".into();
        private_win.title = "Secret User Title".into();
        assert_eq!(
            sanitize_game_class(&private_win, &Criteria::default()),
            "other"
        );
    }

    #[test]
    fn marker_measurement_distinguishes_ideal_and_drawn_offsets() {
        let hit = MarkerHit {
            measured_x: 100,
            measured_y: 201,
            dx_ideal: 0.4,
            dy_ideal: 0.6,
            offset_px: 0.4_f64.hypot(0.6),
            dx_drawn: 0,
            dy_drawn: 1,
            score: 2.0,
        };
        let m = MarkerMeasurement {
            kind: MarkerKind::KioskTotal,
            name: "kiosk_total".into(),
            expected: [99.6, 200.4],
            drawn: [100, 200],
            measured: Some([hit.measured_x, hit.measured_y]),
            offset_px: Some(round3(hit.offset_px)),
            dx_px: Some(round3(hit.dx_ideal)),
            dy_px: Some(round3(hit.dy_ideal)),
            dx_drawn_px: Some(hit.dx_drawn),
            dy_drawn_px: Some(hit.dy_drawn),
        };
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(v["dx_px"], 0.4);
        assert_eq!(v["dy_px"], 0.6);
        assert_eq!(v["dx_drawn_px"], 0);
        assert_eq!(v["dy_drawn_px"], 1);
    }
}
