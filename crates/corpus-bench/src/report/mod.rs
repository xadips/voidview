//! Human-readable tables for the benchmark reports.

mod kiosk;
mod reward;
mod score;

pub trait ReportTable {
    fn render_table(&self) -> String;
}

pub fn render_table(report: &impl ReportTable) -> String {
    report.render_table()
}
