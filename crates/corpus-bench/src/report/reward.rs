use crate::pipelines::reward::RewardReport;

fn rate(num: usize, den: usize) -> String {
    if den == 0 {
        String::from("-")
    } else {
        format!("{num}/{den} ({:.1}%)", num as f64 * 100.0 / den as f64)
    }
}

fn render(report: &RewardReport) -> String {
    let mut out = format!("reward frames: {} in the corpus\n", report.frames);
    for skipped in &report.skipped {
        out.push_str(&format!(
            "\n{}: skipped ({})\n",
            skipped.name, skipped.reason
        ));
    }
    for engine in &report.engines {
        let t = &engine.totals;
        out.push_str(&format!(
            "\n{} {} [{}] prep={} rescore={}  create {:.1} ms\n",
            engine.name,
            engine.version,
            engine.model,
            engine.prep,
            engine.rescore,
            engine.create_ms
        ));
        out.push_str(&format!(
            "  cards read exactly          {}\n",
            rate(t.exact, t.cards)
        ));
        out.push_str(&format!(
            "  cards matched (true layout) {}\n",
            rate(t.matched, t.cards)
        ));
        out.push_str(&format!(
            "  cards named in the pipeline {}\n",
            rate(t.pipeline_matched, t.pipeline_cards)
        ));
        out.push_str(&format!(
            "  frames fully correct        {}\n",
            rate(t.frames_correct, t.frames)
        ));
        out.push_str(&format!(
            "  wrong publications          blank {}  off-screen {}  solo {}\n",
            rate(t.blank_wrong, t.blank_frames),
            t.off_screen_wrong,
            t.solo_wrong
        ));
        out.push_str(&format!(
            "  latency per frame           cold {:.1} ms; warm min {:.1} / median {:.1} / p95 {:.1} ms (n={}){}; \
             no-publication frames median {:.1} / p95 {:.1} ms (n={})\n",
            engine.cold_ms,
            engine.warm.min_ms,
            engine.warm.median_ms,
            engine.warm.p95_ms,
            engine.warm.n,
            engine
                .warm_cpu_ms
                .map_or_else(String::new, |cpu| format!(", {cpu:.1} ms CPU per frame")),
            engine.negative.median_ms,
            engine.negative.p95_ms,
            engine.negative.n
        ));
        if t.errors > 0 {
            out.push_str(&format!("  engine errors               {}\n", t.errors));
        }
        for frame in engine.failed_frames() {
            out.push_str(&format!(
                "  wrong: {} ({:?}) expected {:?} published {:?} ({}) raw {:?}\n",
                frame.id,
                frame.kind,
                frame.expected,
                frame.published,
                frame.failure.as_deref().unwrap_or("-"),
                frame.raw
            ));
        }
    }
    out
}

impl super::ReportTable for RewardReport {
    fn render_table(&self) -> String {
        render(self)
    }
}
