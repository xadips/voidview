//! Import reproducible captures through the corpus plan and ingest pipeline.
//!
//! Stage and validate the complete set before atomically replacing the prior data.

use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use thiserror::Error;

use crate::corpus::Corpus;
use recognize::Interface;

use crate::geometry::{BASKET_ROWS, MAX_CARDS, kiosk_grid, kiosk_panels, reward_title_rect_in};
use crate::ingest::{FramePlan, IngestError, Plan, run};
use crate::manifest::{
    FrameKind, InterfaceMode, MANIFEST_FILE, Manifest, ManifestError, Origin, SampleKind,
};
use crate::pixels::{PixelError, Rect, Rgba};

pub const REWARD_SET: &str = "own-reward";
pub const KIOSK_SET: &str = "own-kiosk";
const MAX_ID_LEN: usize = 64;

const OWN_LICENSE: &str = "GPL-3.0-only";
const REWARD_PROVENANCE: &str = "Own captures of the reward screen, taken by the Voidview maintainers (GPL-3.0-only). Everything outside the labelled title bands is blanked before commit, so no squad or player names appear. Labels read by eye.";
const KIOSK_PROVENANCE: &str = "Own captures of the Ducat Kiosk, taken by the Voidview maintainers (GPL-3.0-only); frames are kept whole and were checked for personal data by whoever added them. Labels read by eye.";

#[derive(Debug, Error)]
pub enum AddError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error(transparent)]
    Pixels(#[from] PixelError),
    #[error(transparent)]
    Ingest(#[from] IngestError),
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("the new set does not validate, nothing was written:\n  {}", .0.join("\n  "))]
    Problems(Vec<String>),
}

fn invalid(text: impl Into<String>) -> AddError {
    AddError::Invalid(text.into())
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> AddError + '_ {
    move |e| AddError::Io(path.to_path_buf(), e)
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Capture labels in display order.
pub enum Labels {
    /// Reward-card names from left to right.
    Reward { cards: Vec<String> },
    /// Kiosk tiles as `(column, row, name)` and basket rows as `(name, quantity)`, top to bottom.
    Kiosk {
        tiles: Vec<(usize, usize, String)>,
        basket: Vec<(String, u32)>,
        /// Tile-grid scroll phase in pixels of this frame.
        scroll_dy: i32,
    },
}

impl Labels {
    pub const fn kind(&self) -> FrameKind {
        match self {
            Self::Reward { .. } => FrameKind::Reward,
            Self::Kiosk { .. } => FrameKind::Kiosk,
        }
    }

    pub const fn set(&self) -> &'static str {
        match self {
            Self::Reward { .. } => REWARD_SET,
            Self::Kiosk { .. } => KIOSK_SET,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub png: PathBuf,
    pub id: Option<String>,
    pub labels: Labels,
    pub theme: String,
    pub interface: Interface,
    pub hdr: bool,
    pub notes: String,
    /// For reward captures, blank pixels outside labelled title bands before commit.
    pub blank_outside_titles: bool,
    /// For kiosk captures, blank pixels outside the grid and basket panels before commit.
    pub blank_outside_panels: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub corpus_dir: PathBuf,
    pub plans_dir: Option<PathBuf>,
    pub dry_run: bool,
}

impl Options {
    pub fn plans_dir(&self) -> PathBuf {
        self.plans_dir.clone().unwrap_or_else(|| {
            self.corpus_dir
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("plans")
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CropReport {
    pub id: String,
    pub kind: SampleKind,
    pub rect: Option<Rect>,
    pub expected: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub set: String,
    pub frame_id: String,
    pub dry_run: bool,
    pub frame_file: String,
    pub size: [u32; 2],
    pub masks: Vec<Rect>,
    pub crops: Vec<CropReport>,
    pub plan_path: PathBuf,
    pub manifest_path: PathBuf,
    pub rebuild: String,
    pub reminders: Vec<String>,
    pub corpus_problems: Vec<String>,
}

impl Report {
    pub fn render(&self) -> String {
        let mut out = String::new();
        let verb = if self.dry_run { "would add" } else { "added" };
        let _ = writeln!(
            out,
            "{verb} frame {} to {} ({}x{})",
            self.frame_id, self.set, self.size[0], self.size[1]
        );
        let _ = writeln!(out, "  frame      {}", self.frame_file);
        if self.masks.is_empty() {
            let _ = writeln!(out, "  masks      none (the frame is kept as captured)");
        } else {
            let _ = writeln!(
                out,
                "  masks      {} rectangles blank everything outside the labelled regions (title bands, grid strip and basket lanes)",
                self.masks.len()
            );
        }
        let _ = writeln!(out, "  crops      {}", self.crops.len());
        for crop in &self.crops {
            let rect = crop.rect.map_or_else(String::new, |r| {
                format!("  [{},{} {}x{}]", r[0], r[1], r[2], r[3])
            });
            let text = if crop.expected.is_empty() {
                String::new()
            } else {
                format!("  {:?}", crop.expected)
            };
            let _ = writeln!(
                out,
                "    {:<28} {:<12}{rect}{text}",
                crop.id,
                crop.kind.name()
            );
        }
        let _ = writeln!(out, "  manifest   {}", self.manifest_path.display());
        let _ = writeln!(out, "  plan       {}", self.plan_path.display());
        let _ = writeln!(out, "  rebuild    {}", self.rebuild);
        if self.dry_run {
            let _ = writeln!(out, "dry run: nothing was written");
        }
        for problem in &self.corpus_problems {
            let _ = writeln!(out, "warning: the corpus does not validate: {problem}");
        }
        for reminder in &self.reminders {
            let _ = writeln!(out, "reminder: {reminder}");
        }
        out
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new_in(parent: &Path, label: &str) -> Result<Self, AddError> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(parent).map_err(io(parent))?;
        loop {
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(".{label}-{}-{seq}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(AddError::Io(path, e)),
            }
        }
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn id_from_stem(stem: &str) -> String {
    let mut id = String::new();
    for c in stem.chars() {
        if c.is_ascii_alphanumeric() {
            id.push(c.to_ascii_lowercase());
        } else if !id.ends_with('-') {
            id.push('-');
        }
    }
    id.trim_matches('-').to_owned()
}

fn check_id(id: &str) -> Result<(), AddError> {
    let ok = !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(())
    } else {
        Err(invalid(format!(
            "frame id {id:?} must be 1 to {MAX_ID_LEN} letters, digits, `-` or `_`, not starting with `-` (give one with --id)"
        )))
    }
}

fn check_name(what: &str, name: &str) -> Result<(), AddError> {
    if name.trim().is_empty() || name.trim() != name {
        Err(invalid(format!(
            "{what}: the name {name:?} is empty or has spaces at its ends"
        )))
    } else {
        Ok(())
    }
}

fn check_request(request: &Request) -> Result<(), AddError> {
    if request.theme.trim().is_empty() {
        return Err(invalid(
            "the theme is empty (describe the colours seen, for example `teal`)",
        ));
    }
    match &request.labels {
        Labels::Reward { cards } => {
            if cards.is_empty() || cards.len() > MAX_CARDS {
                return Err(invalid(format!(
                    "a reward screen has 1 to {MAX_CARDS} cards, {} given",
                    cards.len()
                )));
            }
            for (slot, name) in cards.iter().enumerate() {
                check_name(&format!("card {slot}"), name)?;
            }
        }
        Labels::Kiosk { tiles, basket, .. } => {
            if tiles.is_empty() && basket.is_empty() {
                return Err(invalid("label at least one tile or basket row"));
            }
            if basket.len() > BASKET_ROWS {
                return Err(invalid(format!(
                    "the basket has at most {BASKET_ROWS} rows, {} given",
                    basket.len()
                )));
            }
            let mut seen = Vec::new();
            for (col, row, name) in tiles {
                if seen.contains(&(col, row)) {
                    return Err(invalid(format!("tile {col},{row} is labelled twice")));
                }
                seen.push((col, row));
                check_name(&format!("tile {col},{row}"), name)?;
            }
            for (index, (name, quantity)) in basket.iter().enumerate() {
                check_name(&format!("basket row {index}"), name)?;
                if *quantity == 0 {
                    return Err(invalid(format!("basket row {index}: quantity 0")));
                }
            }
        }
    }
    Ok(())
}

fn check_labels_fit(request: &Request, size: [u32; 2]) -> Result<(), AddError> {
    let Labels::Kiosk { tiles, .. } = &request.labels else {
        return Ok(());
    };
    let Some((cols, rows)) = kiosk_grid(request.interface, size[0], size[1]) else {
        return Err(invalid(format!(
            "no kiosk layout is measured for the {} interface at {}x{}",
            request.interface.name(),
            size[0],
            size[1]
        )));
    };
    for (col, row, _) in tiles {
        if *col >= cols || *row >= rows {
            return Err(invalid(format!(
                "tile {col},{row} is outside the {cols}x{rows} grid of the {} interface (columns 0..{}, rows 0..{})",
                request.interface.name(),
                cols - 1,
                rows - 1
            )));
        }
    }
    Ok(())
}

/// Return non-overlapping masks for pixels outside possibly overlapping keep regions.
pub fn outside_of(keep: &[Rect], width: u32, height: u32) -> Vec<Rect> {
    let mut ys: Vec<u32> = vec![0, height];
    for r in keep {
        ys.push(r[1].min(height));
        ys.push(r[1].saturating_add(r[3]).min(height));
    }
    ys.sort_unstable();
    ys.dedup();
    let mut out = Vec::new();
    for band in ys.windows(2) {
        let (top, bottom) = (band[0], band[1]);
        let mut covered: Vec<(u32, u32)> = keep
            .iter()
            .filter(|r| r[1] < bottom && r[1].saturating_add(r[3]) > top)
            .map(|r| (r[0].min(width), r[0].saturating_add(r[2]).min(width)))
            .collect();
        covered.sort_unstable();
        let mut at = 0;
        for (from, to) in covered {
            if from > at {
                out.push([at, top, from - at, bottom - top]);
            }
            at = at.max(to);
        }
        if at < width {
            out.push([at, top, width - at, bottom - top]);
        }
    }
    out.retain(|r| r[2] > 0 && r[3] > 0);
    out
}

/// Return masks outside bands that share a vertical extent.
pub fn outside_rects(bands: &[Rect], width: u32, height: u32) -> Vec<Rect> {
    let mut bands: Vec<Rect> = bands.to_vec();
    bands.sort_unstable();
    let Some(top) = bands.iter().map(|b| b[1]).min() else {
        return vec![[0, 0, width, height]];
    };
    let bottom = bands
        .iter()
        .map(|b| b[1].saturating_add(b[3]))
        .max()
        .unwrap_or(top)
        .min(height);
    let mut out = Vec::new();
    let mut push = |rect: Rect| {
        if rect[2] > 0 && rect[3] > 0 {
            out.push(rect);
        }
    };
    push([0, 0, width, top]);
    push([0, bottom, width, height - bottom]);
    let mut left = 0;
    for band in &bands {
        push([left, top, band[0].saturating_sub(left), bottom - top]);
        left = left.max(band[0].saturating_add(band[2]));
    }
    push([left, top, width.saturating_sub(left), bottom - top]);
    out
}

fn relative_source(source: &str) -> Result<&Path, AddError> {
    let path = Path::new(source);
    if path
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
    {
        Ok(path)
    } else {
        Err(invalid(format!(
            "the plan source {source:?} must be a plain relative path"
        )))
    }
}

fn copy_source(from_root: &Path, to_root: &Path, source: &str) -> Result<(), AddError> {
    let relative = relative_source(source)?;
    let from = from_root.join(relative);
    let to = to_root.join(relative);
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(io(parent))?;
    }
    std::fs::copy(&from, &to).map_err(io(&from))?;
    Ok(())
}

fn write_atomic(path: &Path, text: &str) -> Result<(), AddError> {
    path.file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid("invalid plan path"))?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(io(parent))?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".plan-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o666));
    }
    let mut temp = builder.tempfile_in(parent).map_err(io(parent))?;
    std::io::Write::write_all(&mut temp, text.as_bytes()).map_err(io(temp.path()))?;
    std::io::Write::flush(&mut temp).map_err(io(temp.path()))?;
    temp.as_file().sync_all().map_err(io(temp.path()))?;
    // Persist's rename is the commit point: later durability failures must not roll back the set.
    temp.persist(path)
        .map_err(|error| AddError::Io(path.to_path_buf(), error.error))?;
    let _ = std::fs::File::open(parent).and_then(|directory| directory.sync_all());
    Ok(())
}

fn plan_text(plan: &Plan) -> Result<String, AddError> {
    let mut text = serde_json::to_string_pretty(plan)
        .map_err(|e| IngestError::Json(PathBuf::from("plan"), e))?;
    text.push('\n');
    Ok(text)
}

fn new_plan(set: &str) -> Plan {
    Plan {
        set: set.to_owned(),
        license: OWN_LICENSE.to_owned(),
        provenance: match set {
            REWARD_SET => REWARD_PROVENANCE,
            _ => KIOSK_PROVENANCE,
        }
        .to_owned(),
        frames: Vec::new(),
        crops: Vec::new(),
    }
}

fn frame_plan(
    request: &Request,
    id: &str,
    source: &str,
    masks: Vec<Rect>,
    size: [u32; 2],
) -> FramePlan {
    let (interface, scale) = InterfaceMode::of(request.interface, size[1]);
    let (cards, tiles, basket, scroll_dy) = match &request.labels {
        Labels::Reward { cards } => (cards.clone(), Vec::new(), Vec::new(), 0),
        Labels::Kiosk {
            tiles,
            basket,
            scroll_dy,
        } => (Vec::new(), tiles.clone(), basket.clone(), *scroll_dy),
    };
    FramePlan {
        id: id.to_owned(),
        source: source.to_owned(),
        kind: request.labels.kind(),
        origin: Origin::Real,
        theme: request.theme.clone(),
        scale,
        interface,
        hdr: request.hdr,
        notes: request.notes.clone(),
        masks,
        keep_frame: true,
        scroll_dy,
        fill: None,
        size: None,
        relay: None,
        cards,
        card_rects: None,
        tiles,
        basket,
        blank_rects: Vec::new(),
        blank_cards: Vec::new(),
        blank_basket_rows: Vec::new(),
        variants: Vec::new(),
    }
}

fn title_bands(interface: Interface, cards: usize, size: [u32; 2]) -> Result<Vec<Rect>, AddError> {
    (0..cards)
        .map(|slot| {
            reward_title_rect_in(interface, cards, slot, size[0], size[1])
                .ok_or_else(|| invalid(format!("card {slot} has no title band")))
        })
        .collect()
}

pub fn add(request: &Request, options: &Options) -> Result<Report, AddError> {
    check_request(request)?;
    let id = match &request.id {
        Some(id) => id.clone(),
        None => id_from_stem(
            request
                .png
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_default(),
        ),
    };
    check_id(&id)?;

    let bytes = std::fs::read(&request.png).map_err(io(&request.png))?;
    let image = Rgba::decode_png(&bytes)?;
    let size = [image.width(), image.height()];
    check_labels_fit(request, size)?;

    let set = request.labels.set();
    let corpus_dir = options.corpus_dir.as_path();
    let set_dir = corpus_dir.join(set);
    let plan_path = options.plans_dir().join(format!("{set}.json"));
    let source = format!("{set}/frames/{id}.png");

    let mut plan = load_plan(set, &set_dir, &plan_path, &id)?;
    let masks = privacy_masks(request, size)?;

    // Stage a complete rebuild beside the data so committing uses a single rename.
    let scratch_parent = if options.dry_run {
        std::env::temp_dir()
    } else {
        corpus_dir.to_path_buf()
    };
    let scratch = Scratch::new_in(&scratch_parent, "corpus-add")?;
    let sources = scratch.path().join("sources");
    let built = scratch.path().join("built");
    for frame in &plan.frames {
        if frame.fill.is_none() && frame.relay.is_none() {
            copy_source(corpus_dir, &sources, &frame.source)?;
        }
    }
    for crop in &plan.crops {
        copy_source(corpus_dir, &sources, &crop.source)?;
    }
    let staged = sources.join(relative_source(&source)?);
    if let Some(parent) = staged.parent() {
        std::fs::create_dir_all(parent).map_err(io(parent))?;
    }
    std::fs::write(&staged, &bytes).map_err(io(&staged))?;

    plan.frames
        .push(frame_plan(request, &id, &source, masks.clone(), size));
    let manifest = run(&plan, &sources, &built)?;
    let built_set = built.join(set);
    let loaded = Corpus::load(&built)?;
    let problems = loaded.validate();
    if !problems.is_empty() {
        return Err(AddError::Problems(problems));
    }

    let crops = manifest
        .samples
        .iter()
        .filter(|sample| sample.frame.as_deref() == Some(id.as_str()))
        .map(|sample| CropReport {
            id: sample.id.clone(),
            kind: sample.kind,
            rect: sample.rect,
            expected: sample.expected.clone(),
        })
        .collect();
    let mut reminders = Vec::new();
    match request.labels {
        Labels::Reward { .. } if request.blank_outside_titles => reminders.push(format!(
            "only the title bands of {source} survive; open the frame once to see that nothing else shows"
        )),
        Labels::Reward { .. } => reminders.push(format!(
            "this reward frame was NOT blanked outside the title bands: check {source} for squad or player names before you commit it"
        )),
        Labels::Kiosk { .. } if request.blank_outside_panels => reminders.push(format!(
            "only the grid strip and the basket lanes of {source} survive; open the frame once to see that nothing else shows"
        )),
        Labels::Kiosk { .. } => reminders.push(format!(
            "kiosk frames are kept whole: check {source} for names or account details before you commit it"
        )),
    }
    let mut report = Report {
        set: set.to_owned(),
        frame_id: id.clone(),
        dry_run: options.dry_run,
        frame_file: source.clone(),
        size,
        masks,
        crops,
        plan_path: plan_path.clone(),
        manifest_path: set_dir.join(MANIFEST_FILE),
        rebuild: format!(
            "corpus-ingest --sources {0} --out {0} {1}",
            corpus_dir.display(),
            plan_path.display()
        ),
        reminders,
        corpus_problems: Vec::new(),
    };
    if options.dry_run {
        return Ok(report);
    }

    commit(
        &built_set,
        &set_dir,
        &plan_path,
        &plan_text(&plan)?,
        scratch.path(),
    )?;

    match Corpus::load(corpus_dir) {
        Ok(corpus) => report.corpus_problems = corpus.validate(),
        Err(e) => report.corpus_problems = vec![e.to_string()],
    }
    Ok(report)
}

fn load_plan(set: &str, set_dir: &Path, plan_path: &Path, id: &str) -> Result<Plan, AddError> {
    let plan = if plan_path.is_file() {
        let plan = Plan::read(plan_path)?;
        if plan.set != set {
            return Err(invalid(format!(
                "{} describes set {:?}, not {set:?}",
                plan_path.display(),
                plan.set
            )));
        }
        plan
    } else {
        if set_dir.join(MANIFEST_FILE).exists() {
            return Err(invalid(format!(
                "{} exists but {} does not: refusing to replace a set that has no plan",
                set_dir.display(),
                plan_path.display()
            )));
        }
        new_plan(set)
    };
    if plan.frames.iter().any(|frame| frame.id == id) {
        return Err(invalid(format!(
            "frame id {id:?} is already in {}; give another with --id",
            plan_path.display()
        )));
    }
    if let Ok(existing) = Manifest::read(set_dir)
        && existing.frame(id).is_some()
    {
        return Err(invalid(format!(
            "frame id {id:?} is already in {set}; give another with --id"
        )));
    }

    Ok(plan)
}

fn privacy_masks(request: &Request, size: [u32; 2]) -> Result<Vec<Rect>, AddError> {
    Ok(match (&request.labels, request.blank_outside_titles) {
        (Labels::Reward { cards }, true) => outside_rects(
            &title_bands(request.interface, cards.len(), size)?,
            size[0],
            size[1],
        ),
        (Labels::Kiosk { .. }, _) if request.blank_outside_panels => {
            let panels = kiosk_panels(request.interface, size[0], size[1])
                .ok_or_else(|| invalid("no kiosk panels are measured for this frame"))?;
            outside_of(&panels, size[0], size[1])
        }
        _ => Vec::new(),
    })
}

/// Replace the set and write the plan, restoring the old set if writing fails.
fn commit(
    built_set: &Path,
    set_dir: &Path,
    plan_path: &Path,
    plan_text: &str,
    scratch: &Path,
) -> Result<(), AddError> {
    let backup = scratch.join("previous");
    let had_previous = set_dir.exists();
    if had_previous {
        std::fs::rename(set_dir, &backup).map_err(io(set_dir))?;
    }
    let restore = |error: AddError| {
        let _ = std::fs::remove_dir_all(set_dir);
        if had_previous {
            let _ = std::fs::rename(&backup, set_dir);
        }
        error
    };
    if let Err(e) = std::fs::rename(built_set, set_dir) {
        return Err(restore(AddError::Io(set_dir.to_path_buf(), e)));
    }
    if let Err(e) = write_atomic(plan_path, plan_text) {
        return Err(restore(e));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use crate::manifest::sha256_hex;

    #[test]
    fn plan_rename_failure_restores_previous_set() {
        let root = tempfile::tempdir().unwrap();
        let set = root.path().join("set");
        let built = root.path().join("built");
        let scratch = root.path().join("scratch");
        let plan = root.path().join("plan");
        for dir in [&set, &built, &scratch, &plan] {
            std::fs::create_dir(dir).unwrap();
        }
        std::fs::write(set.join("old"), b"old").unwrap();
        std::fs::write(built.join("new"), b"new").unwrap();

        assert!(commit(&built, &set, &plan, "new plan", &scratch).is_err());
        assert_eq!(std::fs::read(set.join("old")).unwrap(), b"old");
        assert!(!set.join("new").exists());
        assert!(plan.is_dir());
        assert!(std::fs::read_dir(&scratch).unwrap().next().is_none());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 3);
    }

    fn tree(dir: &Path) -> BTreeMap<String, String> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    let name = path.strip_prefix(root).unwrap().display().to_string();
                    out.insert(name, sha256_hex(&std::fs::read(&path).unwrap()));
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(dir, dir, &mut out);
        out
    }

    struct Fixture {
        root: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let data = root.path().join("data");
            std::fs::create_dir_all(&data).unwrap();
            Self { root }
        }

        fn with_blank() -> Self {
            let fixture = Self::new();
            let blank = Plan::read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("plans/blank.json"))
                .unwrap();
            run(&blank, fixture.root.path(), &fixture.data()).unwrap();
            fixture
        }

        fn data(&self) -> PathBuf {
            self.root.path().join("data")
        }

        fn options(&self, dry_run: bool) -> Options {
            Options {
                corpus_dir: self.data(),
                plans_dir: None,
                dry_run,
            }
        }

        fn plans(&self) -> PathBuf {
            self.root.path().join("plans")
        }

        fn reward_capture(&self, name: &str, size: [u32; 2], cards: usize) -> PathBuf {
            let mut image = Rgba::filled(size[0], size[1], [10, 20, 30, 255]).unwrap();
            for slot in 0..cards {
                let band =
                    reward_title_rect_in(Interface::Full, cards, slot, size[0], size[1]).unwrap();
                image.fill_rect(band, [60 + 40 * slot as u8, 0, 0, 255]);
            }
            image.fill_rect(
                [size[0] / 2 - 100, size[1] / 2 + 200, 200, 30],
                [200, 200, 0, 255],
            );
            image.fill_rect([2, 2, 20, 20], [0, 255, 0, 255]);
            self.write(name, &image)
        }

        fn kiosk_capture(&self, name: &str) -> PathBuf {
            let mut image = Rgba::filled(1920, 1080, [20, 30, 40, 255]).unwrap();
            image.fill_rect([5, 5, 40, 40], [250, 250, 250, 255]);
            self.write(name, &image)
        }

        fn write(&self, name: &str, image: &Rgba) -> PathBuf {
            let path = self.root.path().join(name);
            std::fs::write(&path, image.encode_png().unwrap()).unwrap();
            path
        }
    }

    fn reward_request(png: PathBuf, id: &str, cards: &[&str]) -> Request {
        Request {
            png,
            id: Some(id.to_owned()),
            labels: Labels::Reward {
                cards: cards.iter().map(|c| (*c).to_owned()).collect(),
            },
            theme: String::from("teal"),
            interface: Interface::Full,
            hdr: false,
            notes: String::from("a test capture"),
            blank_outside_titles: true,
            blank_outside_panels: false,
        }
    }

    fn kiosk_request(png: PathBuf, id: &str) -> Request {
        Request {
            png,
            id: Some(id.to_owned()),
            labels: Labels::Kiosk {
                tiles: vec![
                    (0, 0, String::from("Titania Prime Systems Blueprint")),
                    (5, 2, String::from("Cedo Prime Receiver")),
                ],
                basket: vec![
                    (String::from("Braton Prime Receiver"), 1),
                    (String::from("Kompressa Prime Barrel"), 3),
                ],
                scroll_dy: 0,
            },
            theme: String::from("amber"),
            interface: Interface::Full,
            hdr: true,
            notes: String::new(),
            blank_outside_titles: false,
            blank_outside_panels: false,
        }
    }

    fn assert_rebuilds_byte_for_byte(fixture: &Fixture, set: &str) {
        let plan = Plan::read(&fixture.plans().join(format!("{set}.json"))).unwrap();
        let out = tempfile::tempdir().unwrap();
        run(&plan, &fixture.data(), out.path()).unwrap();
        assert_eq!(tree(&out.path().join(set)), tree(&fixture.data().join(set)));
    }

    #[test]
    fn a_reward_frame_is_blanked_outside_its_title_bands_cut_and_rebuildable() {
        let fixture = Fixture::with_blank();
        let png = fixture.reward_capture("capture.png", [1920, 1080], 4);
        let request = reward_request(
            png,
            "r4-hdr",
            &[
                "A Prime Barrel",
                "2 X Forma Blueprint",
                "C Prime Blade",
                "D Prime Handle",
            ],
        );
        let report = add(&request, &fixture.options(false)).unwrap();
        assert_eq!(report.set, REWARD_SET);
        assert_eq!(report.frame_file, "own-reward/frames/r4-hdr.png");
        assert_eq!(report.crops.len(), 4);
        assert!(
            report.corpus_problems.is_empty(),
            "{:?}",
            report.corpus_problems
        );

        let set_dir = fixture.data().join(REWARD_SET);
        let manifest = Manifest::read(&set_dir).unwrap();
        assert_eq!(manifest.set, REWARD_SET);
        assert_eq!(manifest.frames.len(), 1);
        let frame = &manifest.frames[0];
        assert_eq!(frame.source, "own-reward/frames/r4-hdr.png");
        assert_eq!(frame.cards[1].name, "2 X Forma Blueprint");
        assert_eq!(
            frame.cards[1].rect,
            reward_title_rect_in(Interface::Full, 4, 1, 1920, 1080).unwrap()
        );
        assert_eq!(manifest.samples.len(), 4);
        assert!(manifest.validate(&set_dir).is_empty());

        let stored =
            Rgba::decode_png(&std::fs::read(set_dir.join("frames/r4-hdr.png")).unwrap()).unwrap();
        let pixel = |x: u32, y: u32| {
            let at = ((y * 1920 + x) * 4) as usize;
            stored.data()[at..at + 4].to_vec()
        };
        assert_eq!(pixel(10, 10), [0, 0, 0, 255], "the corner mark is gone");
        assert_eq!(
            pixel(960, 540 + 210),
            [0, 0, 0, 255],
            "the squad-name strip is gone"
        );
        let band = reward_title_rect_in(Interface::Full, 4, 2, 1920, 1080).unwrap();
        assert_eq!(pixel(band[0] + 5, band[1] + 5), [140, 0, 0, 255]);
        let blanked: usize = stored
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| **p != [0, 0, 0, 255])
            .count();
        let bands_area: usize = (0..4)
            .map(|slot| {
                let r = reward_title_rect_in(Interface::Full, 4, slot, 1920, 1080).unwrap();
                (r[2] * r[3]) as usize
            })
            .sum();
        assert_eq!(blanked, bands_area);

        let plan = Plan::read(&fixture.plans().join("own-reward.json")).unwrap();
        assert_eq!(plan.frames[0].source, "own-reward/frames/r4-hdr.png");
        assert!(!plan.frames[0].masks.is_empty());
        assert_rebuilds_byte_for_byte(&fixture, REWARD_SET);
        let corpus = Corpus::load(&fixture.data()).unwrap();
        assert_eq!(corpus.manifests.len(), 2);
        assert!(corpus.validate().is_empty());
    }

    #[test]
    fn a_second_frame_joins_the_set_and_the_set_still_rebuilds() {
        let fixture = Fixture::new();
        let first = fixture.reward_capture("one.png", [1920, 1080], 4);
        add(
            &reward_request(
                first,
                "one",
                &[
                    "A Prime Barrel",
                    "B Prime Stock",
                    "C Prime Blade",
                    "D Prime Handle",
                ],
            ),
            &fixture.options(false),
        )
        .unwrap();
        let second = fixture.reward_capture("two.png", [2560, 1440], 2);
        let report = add(
            &reward_request(
                second,
                "two-1440p",
                &["E Prime Blueprint", "F Prime Barrel"],
            ),
            &fixture.options(false),
        )
        .unwrap();
        assert_eq!(report.size, [2560, 1440]);
        let manifest = Manifest::read(&fixture.data().join(REWARD_SET)).unwrap();
        assert_eq!(manifest.frames.len(), 2);
        assert_eq!(manifest.samples.len(), 6);
        assert_rebuilds_byte_for_byte(&fixture, REWARD_SET);
    }

    #[test]
    fn a_kiosk_frame_is_kept_whole_with_tiles_and_basket_rows() {
        let fixture = Fixture::new();
        let png = fixture.kiosk_capture("kiosk.png");
        let original = std::fs::read(&png).unwrap();
        let report = add(&kiosk_request(png, "k-hdr"), &fixture.options(false)).unwrap();
        assert_eq!(report.set, KIOSK_SET);
        assert!(report.masks.is_empty());
        assert!(
            report.reminders.iter().any(|r| r.contains("check")),
            "{:?}",
            report.reminders
        );
        assert!(
            report
                .render()
                .contains("reminder: kiosk frames are kept whole")
        );

        let set_dir = fixture.data().join(KIOSK_SET);
        let manifest = Manifest::read(&set_dir).unwrap();
        let frame = &manifest.frames[0];
        assert!(frame.hdr);
        assert_eq!(frame.scale, 100);
        assert_eq!(frame.interface, InterfaceMode::Full);
        assert_eq!(frame.theme, "amber");
        assert_eq!(frame.tiles.len(), 2);
        assert_eq!(frame.basket[1].quantity, 3);
        let by_id = |id: &str| manifest.samples.iter().find(|s| s.id == id).unwrap();
        assert_eq!(by_id("k-hdr-c0r0").rect, Some([76, 321, 190, 68]));
        assert_eq!(
            by_id("k-hdr-basket1-qty").expected,
            "3 X Kompressa Prime Barrel"
        );
        assert_eq!(
            by_id("k-hdr-basket1-name").expected,
            "Kompressa Prime Barrel"
        );
        // Not blanked: the pixels are the capture's.
        let stored =
            Rgba::decode_png(&std::fs::read(set_dir.join("frames/k-hdr.png")).unwrap()).unwrap();
        assert_eq!(stored, Rgba::decode_png(&original).unwrap());
        assert_rebuilds_byte_for_byte(&fixture, KIOSK_SET);
    }

    #[test]
    fn a_duplicate_id_is_refused_and_nothing_changes() {
        let fixture = Fixture::with_blank();
        let png = fixture.reward_capture("capture.png", [1920, 1080], 1);
        add(
            &reward_request(png.clone(), "dup", &["A Prime Barrel"]),
            &fixture.options(false),
        )
        .unwrap();
        let before = tree(fixture.root.path());
        let error = add(
            &reward_request(png, "dup", &["B Prime Barrel"]),
            &fixture.options(false),
        )
        .unwrap_err();
        assert!(error.to_string().contains("already in"), "{error}");
        assert_eq!(tree(fixture.root.path()), before);
    }

    #[test]
    fn a_dry_run_reports_and_writes_nothing() {
        let fixture = Fixture::with_blank();
        let png = fixture.reward_capture("capture.png", [1920, 1080], 3);
        let before = tree(fixture.root.path());
        let hidden_before = std::fs::read_dir(fixture.data()).unwrap().count();
        let report = add(
            &reward_request(
                png,
                "dry",
                &["A Prime Barrel", "B Prime Stock", "C Prime Blade"],
            ),
            &fixture.options(true),
        )
        .unwrap();
        assert!(report.dry_run);
        assert_eq!(report.crops.len(), 3);
        assert!(!report.masks.is_empty());
        assert!(report.render().contains("would add frame dry"));
        assert!(report.render().contains("nothing was written"));
        assert_eq!(tree(fixture.root.path()), before);
        assert_eq!(
            std::fs::read_dir(fixture.data()).unwrap().count(),
            hidden_before
        );
        assert!(!fixture.plans().join("own-reward.json").exists());
    }

    #[test]
    fn bad_labels_and_ids_are_refused_before_anything_is_written() {
        let fixture = Fixture::new();
        let reward = fixture.root.path().join("missing.png");
        let kiosk = fixture.kiosk_capture("kiosk.png");
        let before = tree(fixture.root.path());
        let options = fixture.options(false);

        let invalid = |request: &Request, expected: &str| {
            let error = add(request, &options).unwrap_err();
            assert!(
                matches!(&error, AddError::Invalid(message) if message.contains(expected)),
                "{error}"
            );
        };
        let too_many = reward_request(reward.clone(), "x", &["A", "B", "C", "D", "E"]);
        invalid(&too_many, "reward screen");
        let none = reward_request(reward.clone(), "x", &[]);
        invalid(&none, "reward screen");
        let spaced = reward_request(reward.clone(), "x", &[" A Prime Barrel"]);
        invalid(&spaced, "spaces at its ends");
        for id in ["", "-x", "a/b", "a b", "..", &"x".repeat(MAX_ID_LEN + 1)] {
            invalid(
                &reward_request(reward.clone(), id, &["A Prime Barrel"]),
                "frame id",
            );
        }
        let mut theme = reward_request(reward.clone(), "x", &["A Prime Barrel"]);
        theme.theme = String::from("  ");
        invalid(&theme, "theme is empty");

        let mut off_grid = kiosk_request(kiosk.clone(), "k");
        if let Labels::Kiosk { tiles, .. } = &mut off_grid.labels {
            tiles.push((6, 0, String::from("Cedo Prime Barrel")));
        }
        invalid(&off_grid, "outside");
        let mut twice = kiosk_request(kiosk.clone(), "k");
        if let Labels::Kiosk { tiles, .. } = &mut twice.labels {
            tiles.push((0, 0, String::from("Cedo Prime Barrel")));
        }
        invalid(&twice, "twice");
        let mut zero = kiosk_request(kiosk.clone(), "k");
        if let Labels::Kiosk { basket, .. } = &mut zero.labels {
            basket[0].1 = 0;
        }
        invalid(&zero, "quantity 0");
        let mut below = kiosk_request(kiosk, "k");
        if let Labels::Kiosk { tiles, .. } = &mut below.labels {
            tiles.push((0, 3, String::from("Cedo Prime Barrel")));
        }
        assert!(add(&below, &options).is_err());
        let junk = fixture.root.path().join("junk.png");
        std::fs::write(&junk, b"not a png").unwrap();
        let before = {
            let mut tree = before;
            tree.insert(String::from("junk.png"), sha256_hex(b"not a png"));
            tree
        };
        assert!(matches!(
            add(&reward_request(junk, "x", &["A Prime Barrel"]), &options),
            Err(AddError::Pixels(_))
        ));

        assert_eq!(tree(fixture.root.path()), before);
    }

    #[test]
    fn the_id_defaults_to_the_file_stem() {
        assert_eq!(
            id_from_stem("Warframe 2026-11-17 HDR (1)"),
            "warframe-2026-11-17-hdr-1"
        );
        assert_eq!(id_from_stem("---"), "");
        let fixture = Fixture::new();
        let png = fixture.reward_capture("My Capture 1.png", [1920, 1080], 1);
        let mut request = reward_request(png, "unused", &["A Prime Barrel"]);
        request.id = None;
        let report = add(&request, &fixture.options(false)).unwrap();
        assert_eq!(report.frame_id, "my-capture-1");
    }

    #[test]
    fn a_set_without_a_plan_is_not_replaced() {
        let fixture = Fixture::new();
        let set = fixture.data().join(REWARD_SET);
        std::fs::create_dir_all(&set).unwrap();
        std::fs::write(set.join(MANIFEST_FILE), "{}").unwrap();
        let png = fixture.reward_capture("capture.png", [1920, 1080], 1);
        let error = add(
            &reward_request(png, "x", &["A Prime Barrel"]),
            &fixture.options(false),
        )
        .unwrap_err();
        assert!(error.to_string().contains("no plan"), "{error}");
        assert_eq!(
            std::fs::read_to_string(set.join(MANIFEST_FILE)).unwrap(),
            "{}"
        );
    }

    #[test]
    fn the_masks_and_the_bands_tile_the_frame() {
        for (cards, w, h) in [(4, 1920, 1080), (1, 1280, 800), (3, 3840, 2160)] {
            let bands = title_bands(Interface::Full, cards, [w, h]).unwrap();
            let masks = outside_rects(&bands, w, h);
            let mut cover = vec![0u8; (w * h) as usize];
            for rect in bands.iter().chain(&masks) {
                for y in rect[1]..rect[1] + rect[3] {
                    for x in rect[0]..rect[0] + rect[2] {
                        cover[(y * w + x) as usize] += 1;
                    }
                }
            }
            assert!(cover.iter().all(|c| *c == 1), "{cards} cards at {w}x{h}");
        }
        assert_eq!(outside_rects(&[], 10, 5), vec![[0, 0, 10, 5]]);
    }

    #[test]
    fn outside_of_covers_exactly_what_the_keepers_do_not() {
        let keep = [[10, 10, 30, 20], [30, 20, 40, 30]];
        let masks = outside_of(&keep, 100, 80);
        let mut image = Rgba::filled(100, 80, [1, 1, 1, 255]).unwrap();
        for mask in &masks {
            image.fill_rect(*mask, [0, 0, 0, 255]);
        }
        for y in 0..80 {
            for x in 0..100 {
                let kept = keep
                    .iter()
                    .any(|k| x >= k[0] && x < k[0] + k[2] && y >= k[1] && y < k[1] + k[3]);
                let pixel = image.crop([x, y, 1, 1]).unwrap().data()[0];
                assert_eq!(pixel == 1, kept, "({x}, {y})");
            }
        }
        assert_eq!(outside_of(&[[0, 0, 100, 80]], 100, 80), Vec::<Rect>::new());
        assert_eq!(outside_of(&[], 100, 80), vec![[0, 0, 100, 80]]);
    }

    fn legacy_kiosk_request(png: PathBuf) -> Request {
        Request {
            png,
            id: Some(String::from("legacy")),
            labels: Labels::Kiosk {
                tiles: vec![
                    (0, 0, String::from("Ballistica Prime Blueprint")),
                    (10, 2, String::from("Trumna Prime Stock")),
                ],
                basket: vec![(String::from("Pangolin Prime Blade"), 1)],
                scroll_dy: 0,
            },
            theme: String::from("purple-dark"),
            interface: Interface::Legacy,
            hdr: false,
            notes: String::from("native 1440p, Legacy interface; test"),
            blank_outside_titles: false,
            blank_outside_panels: true,
        }
    }

    #[test]
    fn a_legacy_kiosk_frame_is_cut_at_its_own_geometry_and_blanked_outside_the_panels() {
        let fixture = Fixture::new();
        let mut image = Rgba::filled(2560, 1440, [20, 30, 40, 255]).unwrap();
        image.fill_rect([5, 5, 40, 40], [250, 250, 250, 255]);
        image.fill_rect([100, 600, 50, 50], [250, 250, 250, 255]);
        let png = fixture.write("legacy.png", &image);
        let report = add(&legacy_kiosk_request(png), &fixture.options(false)).unwrap();
        assert!(!report.masks.is_empty());
        let manifest = Manifest::read(&fixture.data().join(KIOSK_SET)).unwrap();
        let frame = &manifest.frames[0];
        assert_eq!(frame.interface, InterfaceMode::Legacy);
        assert_eq!(frame.interface(), Interface::Legacy);
        assert_eq!(frame.scale, 63);
        assert_eq!(frame.tiles[1].rect, [1883, 904, 158, 60]);
        assert_eq!(frame.basket[0].name_rect, [2090, 456, 310, 26]);
        // The corner mark is outside both panels; the mark inside the grid strip stays.
        let stored = Rgba::decode_png(
            &std::fs::read(fixture.data().join(KIOSK_SET).join("frames/legacy.png")).unwrap(),
        )
        .unwrap();
        assert_eq!(stored.crop([5, 5, 1, 1]).unwrap().data()[0], 0);
        assert_ne!(stored.crop([100, 600, 1, 1]).unwrap().data()[0], 0);
        assert_rebuilds_byte_for_byte(&fixture, KIOSK_SET);
    }

    #[test]
    fn a_legacy_frame_of_an_unmeasured_size_or_a_tile_past_its_grid_is_refused() {
        let fixture = Fixture::new();
        let png = fixture.kiosk_capture("small.png");
        let error = add(&legacy_kiosk_request(png), &fixture.options(true)).unwrap_err();
        assert!(
            error.to_string().contains("no kiosk layout is measured"),
            "{error}"
        );
        // Column 6 exists in the Legacy grid, column 11 does not; and Full has only six.
        let mut image = Rgba::filled(2560, 1440, [20, 30, 40, 255]).unwrap();
        image.fill_rect([5, 5, 40, 40], [250, 250, 250, 255]);
        let png = fixture.write("big.png", &image);
        let mut request = legacy_kiosk_request(png.clone());
        request.labels = Labels::Kiosk {
            tiles: vec![(11, 0, String::from("Trumna Prime Stock"))],
            basket: Vec::new(),
            scroll_dy: 0,
        };
        let error = add(&request, &fixture.options(true)).unwrap_err();
        assert!(
            error.to_string().contains("outside the 11x4 grid"),
            "{error}"
        );
        let mut full = kiosk_request(png, "full-wide");
        full.labels = Labels::Kiosk {
            tiles: vec![(6, 0, String::from("Trumna Prime Stock"))],
            basket: Vec::new(),
            scroll_dy: 0,
        };
        assert!(add(&full, &fixture.options(true)).is_err());
    }

    #[test]
    fn a_legacy_reward_frame_is_blanked_to_the_legacy_title_bands() {
        let fixture = Fixture::new();
        let mut image = Rgba::filled(2560, 1440, [10, 20, 30, 255]).unwrap();
        for slot in 0..4 {
            let band = reward_title_rect_in(Interface::Legacy, 4, slot, 2560, 1440).unwrap();
            image.fill_rect(band, [60 + 40 * slot as u8, 0, 0, 255]);
        }
        image.fill_rect([1000, 900, 300, 30], [200, 200, 0, 255]);
        let png = fixture.write("legacy-reward.png", &image);
        let mut request = reward_request(png, "legacy-r", &["A", "B", "C", "D"]);
        request.interface = Interface::Legacy;
        let report = add(&request, &fixture.options(false)).unwrap();
        assert_eq!(report.crops.len(), 4);
        assert_eq!(report.crops[0].rect, Some([875, 609, 200, 48]));
        let stored = Rgba::decode_png(
            &std::fs::read(fixture.data().join(REWARD_SET).join("frames/legacy-r.png")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            stored.crop([1100, 910, 1, 1]).unwrap().data()[0],
            0,
            "the name strip is gone"
        );
        assert_ne!(stored.crop([900, 620, 1, 1]).unwrap().data()[0], 0);
        assert_rebuilds_byte_for_byte(&fixture, REWARD_SET);
    }
}
