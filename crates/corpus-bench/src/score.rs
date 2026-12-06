//! Score OCR accuracy and latency over corpus samples.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use recognize::{
    CandidateId, Capabilities, Charset, EngineFactory, Layout, OcrEngine, OcrError, OcrOutput,
    OcrRequest, normalise,
};
use serde::{Deserialize, Serialize};

use crate::corpus::{Corpus, LoadedSample};
use crate::manifest::SampleKind;
use crate::prep::{Prep, prepare};
use crate::vocab::{Vocabulary, basket_quantity, edit_distance};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    Kind,
    KindSet,
    Theme,
    Resolution,
    Origin,
    Set,
}

impl GroupBy {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "kind" => Self::Kind,
            "kind-set" => Self::KindSet,
            "theme" => Self::Theme,
            "resolution" => Self::Resolution,
            "origin" => Self::Origin,
            "set" => Self::Set,
            _ => return None,
        })
    }

    pub fn key(self, s: &LoadedSample) -> String {
        match self {
            Self::Kind => s.sample.kind.name().to_owned(),
            Self::KindSet => format!("{}/{}", s.sample.kind.name(), s.set),
            Self::Theme => s.sample.theme.clone(),
            Self::Resolution => format!("{}p", s.sample.resolution[1]),
            Self::Origin => format!("{:?}", s.sample.origin).to_lowercase(),
            Self::Set => s.set.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub preps: Vec<Prep>,
    pub group_by: GroupBy,
    pub shortlist: usize,
    pub full_vocabulary: bool,
    pub limit: Option<usize>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            preps: Prep::ALL.to_vec(),
            group_by: GroupBy::Kind,
            shortlist: 32,
            full_vocabulary: false,
            limit: None,
        }
    }
}

pub const fn layout_of(kind: SampleKind) -> Layout {
    match kind {
        SampleKind::KioskLabel | SampleKind::BasketName => Layout::Block,
        SampleKind::RewardTitle | SampleKind::Quantity | SampleKind::Blank => Layout::Sparse,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    pub exact: bool,
    pub edits: usize,
    pub expected_chars: usize,
    pub closed_text: Option<bool>,
    pub closed_engine: Option<bool>,
    pub closed_engine_full: Option<bool>,
    pub blank_raw_false: Option<bool>,
    pub blank_closed_false: Option<bool>,
    pub error: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupStats {
    pub samples: usize,
    pub blank: usize,
    pub reads: usize,
    pub exact: usize,
    pub edits: usize,
    pub expected_chars: usize,
    pub name_reads: usize,
    pub closed_text: usize,
    pub engine_reads: usize,
    pub closed_engine: usize,
    pub full_reads: usize,
    pub closed_engine_full: usize,
    pub blank_raw_false: usize,
    pub blank_closed_false: usize,
    pub errors: usize,
}

fn ratio(num: usize, den: usize) -> Option<f64> {
    (den > 0).then(|| num as f64 / den as f64)
}

impl GroupStats {
    pub fn add(&mut self, kind: SampleKind, outcome: &Outcome) {
        self.samples += 1;
        self.errors += usize::from(outcome.error);
        if kind == SampleKind::Blank {
            self.blank += 1;
            self.blank_raw_false += usize::from(outcome.blank_raw_false == Some(true));
            self.blank_closed_false += usize::from(outcome.blank_closed_false == Some(true));
            return;
        }
        self.reads += 1;
        self.exact += usize::from(outcome.exact);
        if kind.is_name() {
            self.edits += outcome.edits;
            self.expected_chars += outcome.expected_chars;
            self.name_reads += 1;
        }
        if let Some(ok) = outcome.closed_text {
            self.closed_text += usize::from(ok);
        }
        if let Some(ok) = outcome.closed_engine {
            self.engine_reads += 1;
            self.closed_engine += usize::from(ok);
        }
        if let Some(ok) = outcome.closed_engine_full {
            self.full_reads += 1;
            self.closed_engine_full += usize::from(ok);
        }
    }

    pub fn merge(&mut self, other: &Self) {
        self.samples += other.samples;
        self.blank += other.blank;
        self.reads += other.reads;
        self.exact += other.exact;
        self.edits += other.edits;
        self.expected_chars += other.expected_chars;
        self.name_reads += other.name_reads;
        self.closed_text += other.closed_text;
        self.engine_reads += other.engine_reads;
        self.closed_engine += other.closed_engine;
        self.full_reads += other.full_reads;
        self.closed_engine_full += other.closed_engine_full;
        self.blank_raw_false += other.blank_raw_false;
        self.blank_closed_false += other.blank_closed_false;
        self.errors += other.errors;
    }

    pub fn exact_rate(&self) -> Option<f64> {
        ratio(self.exact, self.reads)
    }

    pub fn cer(&self) -> Option<f64> {
        ratio(self.edits, self.expected_chars)
    }

    pub fn closed_text_rate(&self) -> Option<f64> {
        ratio(self.closed_text, self.name_reads)
    }

    pub fn closed_engine_rate(&self) -> Option<f64> {
        ratio(self.closed_engine, self.engine_reads)
    }

    pub fn blank_raw_false_rate(&self) -> Option<f64> {
        ratio(self.blank_raw_false, self.blank)
    }
}

pub fn judge(
    kind: SampleKind,
    expected: &str,
    quantity: Option<u32>,
    lines: &[String],
    vocab: &Vocabulary,
    engine_pick: Option<Option<CandidateId>>,
) -> Outcome {
    let text = lines.join("\n");
    let read = normalise(&text);
    let want = normalise(expected);
    let mut outcome = Outcome::default();
    match kind {
        SampleKind::Blank => {
            outcome.blank_raw_false = Some(!read.is_empty());
            outcome.blank_closed_false = Some(vocab.best_match(lines).is_some());
        }
        SampleKind::Quantity => {
            outcome.exact = Some(basket_quantity(&text)) == quantity;
        }
        _ => {
            outcome.exact = read == want;
            outcome.edits = edit_distance(read.as_bytes(), want.as_bytes());
            outcome.expected_chars = want.len();
            outcome.closed_text = Some(
                vocab
                    .best_match(lines)
                    .is_some_and(|(id, _)| vocab.set().normalised(id) == want),
            );
            outcome.closed_engine =
                engine_pick.map(|pick| pick.is_some_and(|id| vocab.set().normalised(id) == want));
        }
    }
    outcome
}

/// Linux per-thread CPU time in nanoseconds; `None` when unavailable.
pub fn process_cpu() -> Option<Duration> {
    let mut total = 0_u64;
    for task in std::fs::read_dir("/proc/self/task").ok()?.flatten() {
        let text = std::fs::read_to_string(task.path().join("schedstat")).ok()?;
        total += text.split_whitespace().next()?.parse::<u64>().ok()?;
    }
    Some(Duration::from_nanos(total))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Latency {
    pub n: usize,
    #[serde(default)]
    pub min_ms: f64,
    pub median_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

impl Latency {
    pub fn of(samples: &[Duration]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let mut ms: Vec<f64> = samples.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
        ms.sort_by(f64::total_cmp);
        let at = |p: f64| ms[((ms.len() - 1) as f64 * p).round() as usize];
        Self {
            n: ms.len(),
            min_ms: ms[0],
            median_ms: at(0.5),
            p95_ms: at(0.95),
            max_ms: ms[ms.len() - 1],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityRecord {
    pub layout: bool,
    pub charset: bool,
    pub word_boxes: bool,
    pub choices: bool,
    pub candidate_scoring: bool,
}

impl From<Capabilities> for CapabilityRecord {
    fn from(c: Capabilities) -> Self {
        Self {
            layout: c.layout,
            charset: c.charset,
            word_boxes: c.word_boxes,
            choices: c.choices,
            candidate_scoring: c.candidate_scoring,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampleRecord {
    pub id: String,
    pub kind: String,
    pub expected: String,
    pub read: String,
    pub ok: bool,
    pub closed_text: Option<String>,
    pub closed_engine: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrepRun {
    pub prep: String,
    pub create_ms: f64,
    pub first_read_ms: f64,
    pub read_latency: Latency,
    pub blank_latency: Latency,
    pub group_latency: BTreeMap<String, Latency>,
    pub kind_latency: BTreeMap<String, Latency>,
    pub scoring_latency: Latency,
    pub full_scoring_latency: Latency,
    pub groups: BTreeMap<String, GroupStats>,
    pub total: GroupStats,
    pub samples: Vec<SampleRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineReport {
    pub name: String,
    pub version: String,
    pub model: String,
    pub capabilities: CapabilityRecord,
    pub create_ms: f64,
    pub runs: Vec<PrepRun>,
}

fn lines_of(output: &OcrOutput) -> Vec<String> {
    output
        .lines
        .iter()
        .map(|line| {
            line.words
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|line| !line.trim().is_empty())
        .collect()
}

fn engine_pick(
    engine: &mut dyn OcrEngine,
    request: &OcrRequest<'_>,
    vocab: &Vocabulary,
    ids: &[CandidateId],
    timings: &mut Vec<Duration>,
) -> Option<Option<CandidateId>> {
    let started = Instant::now();
    let scores = engine.score_candidates(request, vocab.set(), ids);
    let took = started.elapsed();
    match scores {
        Ok(Some(scores)) => {
            timings.push(took);
            Some(
                scores
                    .iter()
                    .max_by(|a, b| a.score.total_cmp(&b.score))
                    .map(|s| s.id),
            )
        }
        // Unsupported after all: nothing to count.
        Ok(None) => None,
        Err(_) => Some(None),
    }
}

pub fn run_prep(
    engine: &mut dyn OcrEngine,
    corpus: &Corpus,
    vocab: &Vocabulary,
    prep: Prep,
    opts: &Options,
) -> PrepRun {
    run_samples(engine, &corpus.samples, vocab, prep, opts, |_| None)
}

pub fn run_samples<'a>(
    engine: &mut dyn OcrEngine,
    samples: impl IntoIterator<Item = &'a LoadedSample>,
    vocab: &Vocabulary,
    prep: Prep,
    opts: &Options,
    alter: impl Fn(&crate::pixels::Rgba) -> Option<crate::pixels::Rgba>,
) -> PrepRun {
    let scoring = engine.info().capabilities.candidate_scoring;
    let mut groups: BTreeMap<String, GroupStats> = BTreeMap::new();
    let mut group_reads: BTreeMap<String, Vec<Duration>> = BTreeMap::new();
    let mut kind_reads: BTreeMap<String, Vec<Duration>> = BTreeMap::new();
    let mut total = GroupStats::default();
    let mut reads = Vec::new();
    let mut blank_reads = Vec::new();
    let mut scorings = Vec::new();
    let mut full_scorings = Vec::new();
    let mut records = Vec::new();
    let mut first_read: Option<Duration> = None;
    let take = opts.limit.unwrap_or(usize::MAX);
    let every_id: Vec<CandidateId> = vocab.set().ids().collect();
    for loaded in samples.into_iter().take(take) {
        let sample = &loaded.sample;
        let altered = alter(&loaded.crop);
        let prepared = prepare(
            altered.as_ref().unwrap_or(&loaded.crop),
            prep,
            sample.prepared,
        );
        let request = OcrRequest {
            image: prepared.view(),
            layout: layout_of(sample.kind),
            charset: Charset::Any,
            max_choices: 0,
        };
        let started = Instant::now();
        let result = engine.recognize(&request);
        let elapsed = started.elapsed();
        let (lines, mut error) = match &result {
            Ok(output) => (lines_of(output), false),
            Err(_) => (Vec::new(), true),
        };
        let group = opts.group_by.key(loaded);
        if !error {
            if sample.kind == SampleKind::Blank {
                blank_reads.push(elapsed);
            } else if first_read.is_none() {
                // The first read of something legible pays lazy initialisation; a blank crop is
                // quick even on a cold engine, so it does not count as the first.
                first_read = Some(elapsed);
            } else {
                reads.push(elapsed);
                group_reads.entry(group.clone()).or_default().push(elapsed);
                kind_reads
                    .entry(sample.kind.name().to_owned())
                    .or_default()
                    .push(elapsed);
            }
        }
        let mut pick = None;
        let mut pick_full = None;
        if scoring && sample.kind.is_name() {
            let shortlist = vocab.shortlist(&lines, opts.shortlist);
            pick = engine_pick(engine, &request, vocab, &shortlist, &mut scorings);
            if opts.full_vocabulary {
                pick_full = engine_pick(engine, &request, vocab, &every_id, &mut full_scorings);
            }
            error |= matches!(pick, Some(None)) || matches!(pick_full, Some(None));
        }
        let mut outcome = judge(
            sample.kind,
            &sample.expected,
            sample.quantity,
            &lines,
            vocab,
            pick,
        );
        if sample.kind.is_name() {
            let want = normalise(&sample.expected);
            outcome.closed_engine_full =
                pick_full.map(|p| p.is_some_and(|id| vocab.set().normalised(id) == want));
        }
        outcome.error = error;
        let ok = !outcome.error
            && match sample.kind {
                SampleKind::Blank => outcome.blank_raw_false == Some(false),
                _ => outcome.exact,
            };
        records.push(SampleRecord {
            id: sample.id.clone(),
            kind: sample.kind.name().to_owned(),
            expected: sample.expected.clone(),
            read: lines.join(" / "),
            ok,
            closed_text: sample
                .kind
                .is_name()
                .then(|| vocab.best_match(&lines))
                .flatten()
                .map(|(id, _)| vocab.set().name(id).to_owned()),
            closed_engine: pick.flatten().map(|id| vocab.set().name(id).to_owned()),
        });
        groups.entry(group).or_default().add(sample.kind, &outcome);
        total.add(sample.kind, &outcome);
    }
    PrepRun {
        prep: prep.name().to_owned(),
        create_ms: 0.0,
        first_read_ms: first_read.unwrap_or_default().as_secs_f64() * 1000.0,
        read_latency: Latency::of(&reads),
        blank_latency: Latency::of(&blank_reads),
        group_latency: group_reads
            .iter()
            .map(|(group, times)| (group.clone(), Latency::of(times)))
            .collect(),
        kind_latency: kind_reads
            .iter()
            .map(|(kind, times)| (kind.clone(), Latency::of(times)))
            .collect(),
        scoring_latency: Latency::of(&scorings),
        full_scoring_latency: Latency::of(&full_scorings),
        groups,
        total,
        samples: records,
    }
}

pub fn score_engine(
    factory: &dyn EngineFactory,
    corpus: &Corpus,
    vocab: &Vocabulary,
    opts: &Options,
) -> Result<EngineReport, OcrError> {
    if opts.preps.is_empty() {
        let started = Instant::now();
        let engine = factory.create()?;
        let create = started.elapsed();
        let info = engine.info().clone();
        return Ok(EngineReport {
            name: info.name.to_owned(),
            version: info.version,
            model: info.model,
            capabilities: info.capabilities.into(),
            create_ms: create.as_secs_f64() * 1000.0,
            runs: Vec::new(),
        });
    }
    let mut info = None;
    let mut first_create_ms = 0.0;
    let mut runs = Vec::with_capacity(opts.preps.len());
    for (index, prep) in opts.preps.iter().enumerate() {
        let started = Instant::now();
        let mut engine = factory.create()?;
        let create_ms = started.elapsed().as_secs_f64() * 1000.0;
        if index == 0 {
            info = Some(engine.info().clone());
            first_create_ms = create_ms;
        }
        let mut run = run_prep(engine.as_mut(), corpus, vocab, *prep, opts);
        run.create_ms = create_ms;
        runs.push(run);
    }
    let info = info.expect("opts.preps is non-empty");
    Ok(EngineReport {
        name: info.name.to_owned(),
        version: info.version,
        model: info.model,
        capabilities: info.capabilities.into(),
        create_ms: first_create_ms,
        runs,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skipped {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub corpus_samples: usize,
    pub vocabulary: usize,
    pub group_by: String,
    pub engines: Vec<EngineReport>,
    pub skipped: Vec<Skipped>,
}

pub use crate::report::render_table;
