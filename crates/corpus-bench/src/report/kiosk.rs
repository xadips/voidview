use crate::pipelines::kiosk::{KioskReport, Role};

fn pct(num: usize, den: usize) -> String {
    if den == 0 {
        String::from("    -")
    } else {
        format!("{:4.0}%", num as f64 * 100.0 / den as f64)
    }
}

fn render(report: &KioskReport) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "kiosk frames: {} (vocabulary {} names)",
        report.frames, report.vocabulary
    );
    if !report.missing_frames.is_empty() {
        let _ = writeln!(
            out,
            "not scored, only crops in the corpus: {}",
            report.missing_frames.join(", ")
        );
    }
    for skipped in &report.skipped {
        let _ = writeln!(out, "\n{}: skipped ({})", skipped.name, skipped.reason);
    }
    for engine in &report.engines {
        let t = &engine.totals;
        let g = &t.tally;
        let _ = writeln!(
            out,
            "\n{} {} [{}] prep={} quantity={} rescore={}  create {:.1} ms",
            engine.name,
            engine.version,
            engine.model,
            engine.prep,
            engine.quantity_prep,
            engine.rescore,
            engine.create_ms
        );
        let _ = writeln!(
            out,
            "  look latency: cold median {:.0} / max {:.0} ms (n={}), warm min {:.0} / median {:.0} / p95 {:.0} ms (n={}){}",
            engine.cold_look.median_ms,
            engine.cold_look.max_ms,
            engine.cold_look.n,
            engine.warm_look.min_ms,
            engine.warm_look.median_ms,
            engine.warm_look.p95_ms,
            engine.warm_look.n,
            engine
                .warm_cpu_ms
                .map_or_else(String::new, |cpu| format!(", {cpu:.0} ms CPU per look"))
        );
        let _ = writeln!(
            out,
            "  kiosk frames {} (located {}, errors {})",
            t.kiosk_frames, t.frames_located, t.errors
        );
        let _ = writeln!(
            out,
            "  grid labels: exact {}/{} ({}), matched {}/{} ({}), wrong {}, missed {}, extra {}",
            g.grid_exact,
            g.grid_expected,
            pct(g.grid_exact, g.grid_expected),
            g.grid_matched,
            g.grid_expected,
            pct(g.grid_matched, g.grid_expected),
            g.grid_wrong,
            g.grid_missed,
            g.grid_extra
        );
        let _ = writeln!(
            out,
            "  basket: names {}/{} ({}), quantities {}/{} ({}), wrong {}, missed {}, extra {}",
            g.basket_names,
            g.basket_expected,
            pct(g.basket_names, g.basket_expected),
            g.basket_quantities,
            g.basket_expected,
            pct(g.basket_quantities, g.basket_expected),
            g.basket_wrong,
            g.basket_missed,
            g.basket_extra
        );
        let _ = writeln!(
            out,
            "  blank frames {}: chips {} (ungated {}); foreign frames {}: chips {}; kiosk frames under another interface: chips {}",
            t.blank_frames,
            t.blank_chips,
            t.blank_ungated_chips,
            t.foreign_frames,
            t.foreign_chips,
            t.cross_interface_chips
        );
        for frame in engine.frames.iter().filter(|f| f.role == Role::Kiosk) {
            let t = &frame.tally;
            let _ = writeln!(
                out,
                "    {:<22} {:>9}  grid {}/{} wrong {} extra {} | basket {}/{} qty {} wrong {} extra {} | {:.0} ms{}",
                frame.id,
                format!("{}x{}", frame.resolution[0], frame.resolution[1]),
                t.grid_matched,
                t.grid_expected,
                t.grid_wrong,
                t.grid_extra,
                t.basket_names,
                t.basket_expected,
                t.basket_quantities,
                t.basket_wrong,
                t.basket_extra,
                frame.first_look_ms,
                frame
                    .error
                    .as_deref()
                    .map_or_else(String::new, |e| format!("  ERROR {e}"))
            );
            for problem in &frame.problems {
                let _ = writeln!(out, "      {problem}");
            }
        }
    }
    out
}

impl super::ReportTable for KioskReport {
    fn render_table(&self) -> String {
        render(self)
    }
}
