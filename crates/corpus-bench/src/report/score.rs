use crate::score::{GroupStats, Report};

fn pct(value: Option<f64>) -> String {
    value.map_or_else(|| String::from("   -  "), |v| format!("{:5.1}%", v * 100.0))
}

fn frac(num: usize, den: usize) -> String {
    if den == 0 {
        String::from("  -  ")
    } else {
        format!("{num:>2}/{den:<2}")
    }
}

fn render(report: &Report) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "corpus: {} samples, vocabulary {} names, grouped by {}\n",
        report.corpus_samples, report.vocabulary, report.group_by
    ));
    for skipped in &report.skipped {
        out.push_str(&format!(
            "\n{}: skipped ({})\n",
            skipped.name, skipped.reason
        ));
    }
    for engine in &report.engines {
        out.push_str(&format!(
            "\n{} {} [{}]  create {:.1} ms{}\n",
            engine.name,
            engine.version,
            engine.model,
            engine.create_ms,
            if engine.capabilities.candidate_scoring {
                "  (scores candidates)"
            } else {
                ""
            }
        ));
        for run in &engine.runs {
            out.push_str(&format!(
                " prep={}  create {:.1} ms  first read {:.1} ms  warm read median {:.1} / p95 {:.1} ms (n={})",
                run.prep,
                run.create_ms,
                run.first_read_ms,
                run.read_latency.median_ms,
                run.read_latency.p95_ms,
                run.read_latency.n
            ));
            if run.scoring_latency.n > 0 {
                out.push_str(&format!(
                    "  scoring median {:.1} / p95 {:.1} ms",
                    run.scoring_latency.median_ms, run.scoring_latency.p95_ms
                ));
            }
            out.push('\n');
            out.push_str(&format!(
                "  {:<14}{:>5} {:>7} {:>7} {:>7} {:>7} {:>8} {:>8} {:>4}\n",
                "group", "n", "exact", "cer", "closed", "engine", "blank-raw", "blank-cl", "err"
            ));
            let row = |out: &mut String, name: &str, g: &GroupStats| {
                out.push_str(&format!(
                    "  {:<14}{:>5} {:>7} {:>7} {:>7} {:>7} {:>8} {:>8} {:>4}\n",
                    name,
                    g.samples,
                    pct(g.exact_rate()),
                    pct(g.cer()),
                    pct(g.closed_text_rate()),
                    pct(g.closed_engine_rate()),
                    frac(g.blank_raw_false, g.blank),
                    frac(g.blank_closed_false, g.blank),
                    g.errors
                ));
            };
            for (name, group) in &run.groups {
                row(&mut out, name, group);
            }
            row(&mut out, "ALL", &run.total);
        }
    }
    out
}

impl super::ReportTable for Report {
    fn render_table(&self) -> String {
        render(self)
    }
}
