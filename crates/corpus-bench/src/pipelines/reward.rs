//! Reward pipeline scoring on shared corpus frames.

use crate::score::{CapabilityRecord, Latency, process_cpu};
pub use corpus::pipelines::reward::{
    CaseKind, FrameCase, load_cases, load_cases_from, load_default_cases,
};
use recognize::reward::{
    MATCH_FLOOR, ReadFailure, ReadOptions, best_card_match, read_cards_in, read_slot,
};
use recognize::{EngineFactory, Interface, OcrEngine, OcrError, normalise};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameRecord {
    pub id: String,
    pub kind: CaseKind,
    pub expected: Vec<String>,
    pub published: Vec<String>,
    pub failure: Option<String>,
    pub raw: Vec<String>,
    pub scores: Vec<f32>,
    pub ok: bool,
    pub ms: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RewardTotals {
    pub cards: usize,
    pub exact: usize,
    pub matched: usize,
    pub frames: usize,
    pub frames_correct: usize,
    pub pipeline_cards: usize,
    pub pipeline_matched: usize,
    pub negatives: usize,
    pub blank_frames: usize,
    pub blank_wrong: usize,
    pub off_screen_wrong: usize,
    pub solo_wrong: usize,
    pub errors: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RewardEngineReport {
    pub name: String,
    pub version: String,
    pub model: String,
    pub capabilities: CapabilityRecord,
    pub prep: String,
    pub rescore: String,
    pub create_ms: f64,
    pub cold_ms: f64,
    pub warm: Latency,
    #[serde(default)]
    pub warm_cpu_ms: Option<f64>,
    pub negative: Latency,
    pub totals: RewardTotals,
    pub frames: Vec<FrameRecord>,
}

impl RewardEngineReport {
    pub fn failed_frames(&self) -> Vec<&FrameRecord> {
        self.frames.iter().filter(|f| !f.ok).collect()
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

pub fn score_cases(
    factory: &dyn EngineFactory,
    cases: &[FrameCase],
    options: ReadOptions,
) -> Result<RewardEngineReport, OcrError> {
    let started = Instant::now();
    let mut engine = factory.create()?;
    let create_ms = ms(started.elapsed());
    let info = engine.info().clone();
    let mut totals = RewardTotals::default();
    let mut records = Vec::with_capacity(cases.len());
    let mut cold_ms = 0.0;
    let mut warm = Vec::new();
    let mut negative = Vec::new();
    let mut first_reward = true;
    let mut warm_cpu = Duration::ZERO;

    // Pass one: the whole pipeline, timed. The first reward frame is the cold read.
    for case in cases {
        let view = case.view();
        let interfaces: &[Interface] = if case.kind.publishes_nothing() {
            &[Interface::Full, Interface::Legacy]
        } else {
            std::slice::from_ref(&case.interface)
        };
        let cpu_before = process_cpu();
        let started = Instant::now();
        let (mut published, mut scores, mut failure) = (Vec::new(), Vec::new(), None);
        for &interface in interfaces {
            let options = ReadOptions {
                interface,
                ..options
            };
            match read_cards_in(engine.as_mut(), &view, case.candidates(), options) {
                Ok(cards) if published.is_empty() => {
                    published = cards.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
                    scores = cards.iter().map(|c| c.confidence).collect();
                    failure = None;
                }
                Ok(_) => {}
                Err(f) => {
                    if !f.is_routine() {
                        totals.errors += 1;
                    }
                    if published.is_empty() {
                        failure = Some(describe(&f));
                    }
                }
            }
        }
        let elapsed = started.elapsed();
        match case.kind {
            CaseKind::Reward => {
                if first_reward {
                    cold_ms = ms(elapsed);
                    first_reward = false;
                } else {
                    warm.push(elapsed);
                    if let (Some(before), Some(after)) = (cpu_before, process_cpu()) {
                        warm_cpu += after.saturating_sub(before);
                    }
                }
            }
            _ => negative.push(elapsed),
        }
        let ok = if case.kind.publishes_nothing() {
            published.is_empty()
        } else {
            same_names(&published, &case.expected)
        };
        match case.kind {
            CaseKind::Reward => {
                totals.frames += 1;
                totals.frames_correct += usize::from(ok);
                totals.pipeline_cards += case.expected.len();
                totals.pipeline_matched += case
                    .expected
                    .iter()
                    .zip(&published)
                    .filter(|(want, got)| normalise(want) == normalise(got))
                    .count();
            }
            CaseKind::Blank => {
                totals.negatives += 1;
                totals.blank_frames += 1;
                totals.blank_wrong += usize::from(!ok);
            }
            CaseKind::OffScreen => {
                totals.negatives += 1;
                totals.off_screen_wrong += usize::from(!ok);
            }
            CaseKind::Solo => {
                totals.negatives += 1;
                totals.solo_wrong += usize::from(!ok);
            }
        }
        records.push(FrameRecord {
            id: case.id.clone(),
            kind: case.kind,
            expected: case.expected.clone(),
            published,
            failure,
            raw: Vec::new(),
            scores,
            ok,
            ms: ms(elapsed),
        });
    }

    score_slots(engine.as_mut(), cases, options, &mut totals, &mut records);

    Ok(RewardEngineReport {
        name: info.name.to_owned(),
        version: info.version,
        model: info.model,
        capabilities: info.capabilities.into(),
        prep: options.prep.name().to_owned(),
        rescore: options.rescore.label(),
        create_ms,
        cold_ms,
        warm: Latency::of(&warm),
        warm_cpu_ms: (process_cpu().is_some() && !warm.is_empty())
            .then(|| warm_cpu.as_secs_f64() * 1000.0 / warm.len() as f64),
        negative: Latency::of(&negative),
        totals,
        frames: records,
    })
}

fn same_names(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| normalise(x) == normalise(y))
}

fn score_slots(
    engine: &mut dyn OcrEngine,
    cases: &[FrameCase],
    options: ReadOptions,
    totals: &mut RewardTotals,
    records: &mut [FrameRecord],
) {
    // Pass two: each card at its true layout, so a card the layout search lost still counts for
    // what the engine read of it.
    for (case, record) in cases.iter().zip(records.iter_mut()) {
        if !matches!(case.kind, CaseKind::Reward | CaseKind::Solo) {
            continue;
        }
        let view = case.view();
        let count = case.expected.len();
        for (slot, want) in case.expected.iter().enumerate() {
            let options = ReadOptions {
                interface: case.interface,
                ..options
            };
            let text = read_slot(engine, &view, count, slot, options).unwrap_or_default();
            totals.cards += 1;
            totals.exact += usize::from(normalise(&text) == normalise(want));
            let named = best_card_match(&text, case.candidates())
                .filter(|(_, score)| *score >= MATCH_FLOOR)
                .is_some_and(|(name, _)| normalise(&name) == normalise(want));
            totals.matched += usize::from(named);
            record.raw.push(text.replace('\n', " / "));
        }
    }
}

fn describe(failure: &ReadFailure) -> String {
    match failure {
        ReadFailure::Blank { slot } => format!("slot {slot} read as blank"),
        ReadFailure::NoMatch { slot } => format!("slot {slot} matched nothing"),
        other => other.reason().to_owned(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skipped {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RewardReport {
    pub frames: usize,
    pub engines: Vec<RewardEngineReport>,
    pub skipped: Vec<Skipped>,
}

pub use crate::report::render_table;
