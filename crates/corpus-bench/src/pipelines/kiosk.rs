//! Whole-frame kiosk metrics, including false positives on blank and foreign screens.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use recognize::kiosk::{
    self, BasketRow, GridCell, ReadOptions, SlotCache, read_basket_in, read_grid_in,
};
use recognize::{
    CandidateSet, EngineFactory, ImageView, Interface, OcrEngine, OcrError, PixelFormat,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::manifest::{BasketLabel, FrameKind, MANIFEST_FILE, Manifest, ManifestError, TileLabel};
use crate::pixels::Rgba;
use crate::score::{CapabilityRecord, Latency, Skipped, process_cpu};

pub const EXACT_SCORE: f32 = 0.999;

#[derive(Debug, Error)]
pub enum KioskError {
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error(transparent)]
    Pixels(#[from] crate::pixels::PixelError),
    #[error("{frame}: expected {expected:?}, the file is {got:?}")]
    Size {
        frame: String,
        expected: (u32, u32),
        got: (u32, u32),
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Kiosk,
    Blank,
    Foreign,
}

pub struct KioskFrame {
    pub set: String,
    pub id: String,
    pub role: Role,
    pub interface: Interface,
    pub pixels: Rgba,
    pub tiles: Vec<TileLabel>,
    pub basket: Vec<BasketLabel>,
}

impl KioskFrame {
    pub fn view(&self) -> ImageView<'_> {
        ImageView::new(
            self.pixels.width(),
            self.pixels.height(),
            self.pixels.width() as usize * 4,
            PixelFormat::Rgba8,
            self.pixels.data(),
        )
        .expect("decoded frames are tightly packed RGBA")
    }
}

pub struct Loaded {
    pub frames: Vec<KioskFrame>,
    pub missing: Vec<String>,
    pub names: Vec<String>,
}

pub fn load(data: &Path, extra: Option<&Path>) -> Result<Loaded, KioskError> {
    let mut set_dirs: Vec<PathBuf> = std::fs::read_dir(data)
        .map_err(|e| KioskError::Io(data.to_path_buf(), e))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.join(MANIFEST_FILE).is_file())
        .collect();
    set_dirs.sort();
    let mut loaded = Loaded {
        frames: Vec::new(),
        missing: Vec::new(),
        names: Vec::new(),
    };
    for dir in set_dirs {
        let manifest = Manifest::read(&dir)?;
        loaded.names.extend(
            manifest
                .samples
                .iter()
                .filter(|s| s.kind.is_name())
                .map(|s| s.expected.clone()),
        );
        for frame in &manifest.frames {
            loaded
                .names
                .extend(frame.tiles.iter().map(|t| t.name.clone()));
            loaded
                .names
                .extend(frame.basket.iter().map(|b| b.name.clone()));
            loaded
                .names
                .extend(frame.cards.iter().map(|c| c.name.clone()));
            let role = match frame.kind {
                FrameKind::Kiosk => Role::Kiosk,
                FrameKind::Blank => Role::Blank,
                FrameKind::Reward => Role::Foreign,
            };
            let path = match &frame.file {
                Some(file) => dir.join(file),
                None if role == Role::Kiosk => match extra {
                    Some(extra) => extra.join(format!("{}.png", frame.id)),
                    None => {
                        loaded.missing.push(frame.id.clone());
                        continue;
                    }
                },
                None => continue,
            };
            if !path.is_file() {
                loaded.missing.push(frame.id.clone());
                continue;
            }
            let bytes = std::fs::read(&path).map_err(|e| KioskError::Io(path.clone(), e))?;
            let pixels = Rgba::decode_png(&bytes)?;
            if (pixels.width(), pixels.height()) != (frame.width, frame.height) {
                return Err(KioskError::Size {
                    frame: frame.id.clone(),
                    expected: (frame.width, frame.height),
                    got: (pixels.width(), pixels.height()),
                });
            }
            loaded.frames.push(KioskFrame {
                set: manifest.set.clone(),
                id: frame.id.clone(),
                role,
                interface: frame.interface(),
                pixels,
                tiles: frame.tiles.clone(),
                basket: frame.basket.clone(),
            });
        }
    }
    Ok(loaded)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tally {
    pub grid_expected: usize,
    pub grid_exact: usize,
    pub grid_matched: usize,
    pub grid_wrong: usize,
    pub grid_missed: usize,
    pub grid_extra: usize,
    pub basket_expected: usize,
    pub basket_names: usize,
    pub basket_wrong: usize,
    pub basket_missed: usize,
    pub basket_extra: usize,
    pub basket_quantities: usize,
}

impl Tally {
    fn add(&mut self, other: &Self) {
        self.grid_expected += other.grid_expected;
        self.grid_exact += other.grid_exact;
        self.grid_matched += other.grid_matched;
        self.grid_wrong += other.grid_wrong;
        self.grid_missed += other.grid_missed;
        self.grid_extra += other.grid_extra;
        self.basket_expected += other.basket_expected;
        self.basket_names += other.basket_names;
        self.basket_wrong += other.basket_wrong;
        self.basket_missed += other.basket_missed;
        self.basket_extra += other.basket_extra;
        self.basket_quantities += other.basket_quantities;
    }

    pub const fn wrong_chips(&self) -> usize {
        self.grid_wrong + self.grid_extra + self.basket_wrong + self.basket_extra
    }
}

pub fn tally(
    cells: &[GridCell],
    basket: &[BasketRow],
    tiles: &[TileLabel],
    labelled: &[BasketLabel],
) -> Tally {
    let mut t = Tally {
        grid_expected: tiles.len(),
        basket_expected: labelled.len(),
        ..Tally::default()
    };
    for tile in tiles {
        match cells
            .iter()
            .find(|cell| cell.col == tile.col && cell.row == tile.row)
        {
            None => t.grid_missed += 1,
            Some(cell) if same_name(&cell.name, &tile.name) => {
                t.grid_matched += 1;
                if cell.score >= EXACT_SCORE {
                    t.grid_exact += 1;
                }
            }
            Some(_) => t.grid_wrong += 1,
        }
    }
    t.grid_extra = cells
        .iter()
        .filter(|cell| {
            !tiles
                .iter()
                .any(|tile| tile.col == cell.col && tile.row == cell.row)
        })
        .count();
    for row in labelled {
        match basket.iter().find(|r| r.index == row.index) {
            None => t.basket_missed += 1,
            Some(read) => {
                if same_name(&read.name, &row.name) {
                    t.basket_names += 1;
                } else {
                    t.basket_wrong += 1;
                }
                if read.quantity == row.quantity {
                    t.basket_quantities += 1;
                }
            }
        }
    }
    t.basket_extra = basket
        .iter()
        .filter(|read| !labelled.iter().any(|row| row.index == read.index))
        .count();
    t
}

pub fn problems(
    cells: &[GridCell],
    basket: &[BasketRow],
    tiles: &[TileLabel],
    labelled: &[BasketLabel],
) -> Vec<String> {
    let mut out = Vec::new();
    for tile in tiles {
        match cells
            .iter()
            .find(|cell| cell.col == tile.col && cell.row == tile.row)
        {
            None => out.push(format!(
                "tile c{}r{} {:?} not read",
                tile.col, tile.row, tile.name
            )),
            Some(cell) if !same_name(&cell.name, &tile.name) => out.push(format!(
                "tile c{}r{} {:?} read as {:?} ({:.2})",
                tile.col, tile.row, tile.name, cell.name, cell.score
            )),
            Some(_) => {}
        }
    }
    for cell in cells {
        if !tiles
            .iter()
            .any(|tile| tile.col == cell.col && tile.row == cell.row)
        {
            out.push(format!(
                "tile c{}r{} unlabelled, read as {:?}",
                cell.col, cell.row, cell.name
            ));
        }
    }
    for row in labelled {
        match basket.iter().find(|r| r.index == row.index) {
            None => out.push(format!("basket {} {:?} not read", row.index, row.name)),
            Some(read) => {
                if !same_name(&read.name, &row.name) {
                    out.push(format!(
                        "basket {} {:?} read as {:?} ({:.2})",
                        row.index, row.name, read.name, read.score
                    ));
                }
                if read.quantity != row.quantity {
                    out.push(format!(
                        "basket {} {:?} quantity {} read as {}",
                        row.index, row.name, row.quantity, read.quantity
                    ));
                }
            }
        }
    }
    for read in basket {
        if !labelled.iter().any(|row| row.index == read.index) {
            out.push(format!(
                "basket {} unlabelled, read as {:?}",
                read.index, read.name
            ));
        }
    }
    out
}

fn same_name(read: &str, expected: &str) -> bool {
    recognize::normalise(read) == recognize::normalise(expected)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameRecord {
    pub id: String,
    pub role: Role,
    pub resolution: [u32; 2],
    pub located: Option<(i32, usize)>,
    pub tally: Tally,
    pub chips: usize,
    #[serde(default)]
    pub cross_chips: usize,
    pub ungated_chips: Option<usize>,
    pub first_look_ms: f64,
    pub error: Option<String>,
    #[serde(default)]
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Totals {
    pub kiosk_frames: usize,
    pub frames_located: usize,
    pub tally: Tally,
    pub blank_frames: usize,
    pub blank_chips: usize,
    pub blank_ungated_chips: usize,
    pub foreign_frames: usize,
    pub foreign_chips: usize,
    #[serde(default)]
    pub cross_interface_chips: usize,
    pub errors: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineKioskReport {
    pub name: String,
    pub version: String,
    pub model: String,
    pub capabilities: CapabilityRecord,
    pub prep: String,
    pub quantity_prep: String,
    pub rescore: String,
    pub create_ms: f64,
    pub cold_look: Latency,
    pub warm_look: Latency,
    #[serde(default)]
    pub warm_cpu_ms: Option<f64>,
    pub totals: Totals,
    pub frames: Vec<FrameRecord>,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub warm_runs: usize,
    pub read: ReadOptions,
    pub threads: usize,
    pub cache: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            warm_runs: 2,
            read: ReadOptions::default(),
            threads: 1,
            cache: false,
        }
    }
}

struct LookOutcome {
    located: Option<(i32, usize)>,
    cells: Vec<GridCell>,
    basket: Vec<BasketRow>,
}

fn interfaces(frame: &KioskFrame) -> Vec<Interface> {
    match frame.role {
        Role::Kiosk => vec![frame.interface],
        Role::Blank | Role::Foreign => vec![Interface::Full, Interface::Legacy],
    }
}

struct Reader<'a> {
    factory: &'a dyn EngineFactory,
    threads: usize,
    cache: Option<&'a SlotCache>,
}

fn look_once(
    engine: &mut dyn OcrEngine,
    reader: &Reader<'_>,
    frame: &KioskFrame,
    candidates: &CandidateSet,
    read: ReadOptions,
) -> Result<(LookOutcome, Duration), OcrError> {
    let mut outcome = LookOutcome {
        located: None,
        cells: Vec::new(),
        basket: Vec::new(),
    };
    let mut elapsed = Duration::ZERO;
    for interface in interfaces(frame) {
        let started = Instant::now();
        let read = ReadOptions { interface, ..read };
        let seen = if reader.threads > 1 {
            kiosk::look_parallel(
                reader.factory,
                &frame.view(),
                candidates,
                read,
                reader.threads,
                reader.cache,
            )?
        } else if let Some(cache) = reader.cache {
            kiosk::look_cached(engine, &frame.view(), candidates, read, cache)?
        } else {
            kiosk::look_in(engine, &frame.view(), candidates, read)?
        };
        elapsed += started.elapsed();
        if let Some(seen) = seen {
            outcome.located = outcome
                .located
                .or(Some((seen.located.dy, seen.located.bands)));
            outcome.cells.extend(seen.cells);
            outcome.basket.extend(seen.basket);
        }
    }
    Ok((outcome, elapsed))
}

pub fn score_engine(
    factory: &dyn EngineFactory,
    frames: &[KioskFrame],
    candidates: &CandidateSet,
    options: &Options,
) -> Result<EngineKioskReport, OcrError> {
    let started = Instant::now();
    let probe = factory.create()?;
    let create_ms = started.elapsed().as_secs_f64() * 1000.0;
    let info = probe.info().clone();
    drop(probe);

    let mut cold = Vec::new();
    let mut warm = Vec::new();
    let mut warm_cpu = Duration::ZERO;
    let mut records = Vec::new();
    let mut totals = Totals::default();
    for frame in frames {
        let mut record = FrameRecord {
            id: frame.id.clone(),
            role: frame.role,
            resolution: [frame.pixels.width(), frame.pixels.height()],
            located: None,
            tally: Tally::default(),
            chips: 0,
            cross_chips: 0,
            ungated_chips: None,
            first_look_ms: 0.0,
            error: None,
            problems: Vec::new(),
        };
        let mut cold_time = Duration::ZERO;
        let mut warm_times: Vec<Duration> = Vec::new();
        let cache = options.cache.then(SlotCache::new);
        let reader = Reader {
            factory,
            threads: options.threads,
            cache: cache.as_ref(),
        };
        let outcome = factory.create().and_then(|mut engine| {
            let (first, took) = look_once(&mut *engine, &reader, frame, candidates, options.read)?;
            cold_time = took;
            let cpu_before = process_cpu();
            for _ in 0..options.warm_runs {
                warm_times
                    .push(look_once(&mut *engine, &reader, frame, candidates, options.read)?.1);
            }
            if let (Some(before), Some(after)) = (cpu_before, process_cpu())
                && frame.role == Role::Kiosk
            {
                warm_cpu += after.saturating_sub(before);
            }
            if frame.role == Role::Kiosk {
                for other in [Interface::Full, Interface::Legacy] {
                    if other != frame.interface {
                        let read = ReadOptions {
                            interface: other,
                            ..options.read
                        };
                        let seen = kiosk::look_in(&mut *engine, &frame.view(), candidates, read)?;
                        record.cross_chips +=
                            seen.map_or(0, |seen| seen.cells.len() + seen.basket.len());
                    }
                }
            }
            let ungated = if frame.role == Role::Blank {
                Some(ungated_chips(
                    &mut *engine,
                    frame,
                    candidates,
                    options.read,
                )?)
            } else {
                None
            };
            Ok((first, ungated))
        });
        record.first_look_ms = cold_time.as_secs_f64() * 1000.0;
        if frame.role == Role::Kiosk && outcome.is_ok() {
            cold.push(cold_time);
            warm.extend(warm_times);
        }
        record_outcome(frame, &mut record, &mut totals, outcome);
        records.push(record);
    }
    Ok(EngineKioskReport {
        name: info.name.to_owned(),
        version: info.version,
        model: info.model,
        capabilities: info.capabilities.into(),
        prep: match options.read.retry {
            Some(retry) if retry != options.read.names => {
                format!("{}+{}", options.read.names.name(), retry.name())
            }
            _ => options.read.names.name().to_owned(),
        },
        quantity_prep: match options.read.quantity {
            kiosk::QuantityPrep::Raw => String::from("raw"),
            kiosk::QuantityPrep::SameAsNames => options.read.names.name().to_owned(),
            kiosk::QuantityPrep::FromName => String::from("from-name"),
        },
        rescore: options.read.rescore.label(),
        create_ms,
        cold_look: Latency::of(&cold),
        warm_look: Latency::of(&warm),
        // Worker threads exit with their time, so only a one-engine run can be summed.
        warm_cpu_ms: (options.threads <= 1 && process_cpu().is_some() && !warm.is_empty())
            .then(|| warm_cpu.as_secs_f64() * 1000.0 / warm.len() as f64),
        totals,
        frames: records,
    })
}

fn record_outcome(
    frame: &KioskFrame,
    record: &mut FrameRecord,
    totals: &mut Totals,
    outcome: Result<(LookOutcome, Option<usize>), OcrError>,
) {
    match outcome {
        Err(e) => {
            record.error = Some(e.to_string());
            totals.errors += 1;
        }
        Ok((first, ungated)) => {
            record.located = first.located;
            record.chips = first.cells.len() + first.basket.len();
            record.ungated_chips = ungated;
            match frame.role {
                Role::Kiosk => {
                    record.tally = tally(&first.cells, &first.basket, &frame.tiles, &frame.basket);
                    record.problems =
                        problems(&first.cells, &first.basket, &frame.tiles, &frame.basket);
                    totals.kiosk_frames += 1;
                    totals.cross_interface_chips += record.cross_chips;
                    totals.frames_located += usize::from(first.located.is_some());
                    totals.tally.add(&record.tally);
                }
                Role::Blank => {
                    totals.blank_frames += 1;
                    totals.blank_chips += record.chips;
                    totals.blank_ungated_chips += ungated.unwrap_or(0);
                }
                Role::Foreign => {
                    totals.foreign_frames += 1;
                    totals.foreign_chips += record.chips;
                }
            }
        }
    }
}

/// Chips from reading the grid at phase 0 and the basket with no locator in front.
fn ungated_chips(
    engine: &mut dyn OcrEngine,
    frame: &KioskFrame,
    candidates: &CandidateSet,
    read: ReadOptions,
) -> Result<usize, OcrError> {
    let view = frame.view();
    let mut chips = 0;
    for interface in interfaces(frame) {
        let read = ReadOptions { interface, ..read };
        chips += read_grid_in(engine, &view, candidates, 0, read)?.len()
            + read_basket_in(engine, &view, candidates, read)?.len();
    }
    Ok(chips)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KioskReport {
    pub frames: usize,
    pub vocabulary: usize,
    /// Kiosk frames the corpus keeps only as crops and no extra directory supplied.
    pub missing_frames: Vec<String>,
    pub engines: Vec<EngineKioskReport>,
    pub skipped: Vec<Skipped>,
}

pub use crate::report::render_table;
