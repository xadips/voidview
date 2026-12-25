//! Reads kiosk slots independently against the candidate set, so an unreadable or occluded slot
//! does not discard other chips. The caller owns the OCR engine and lends it for one look.

use std::collections::HashMap;

use super::matching::{best_match, score_of, shortlist};
use super::prep::{FrameLuma, gray_floor};
use crate::candidates::{CandidateSet, Rescore, engine_pick};
use crate::engine::{Layout as TextLayout, OcrEngine, OcrError, OcrRequest};
use crate::image::prep::{CropPrep, PreparedCrop, prepare_gray_view, prepare_view};
use crate::image::{ImageView, PixelRect};
use crate::interface::Interface;
use hud_geometry::kiosk::{BASKET_ROWS, Layout};

/// Below this a slot's read is treated as absent rather than published as a guess; same floor as
/// the reward reader.
pub use crate::matching::MATCH_FLOOR;

/// Maximum luma range treated as an empty label band.
const BLANK_BAND_RANGE: u8 = 40;

/// OCR preparation and matching options. Defaults use binarized names and raw quantity pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadOptions {
    /// The name lanes (grid labels, basket names).
    pub names: CropPrep,
    /// The basket quantity lane.
    pub quantity: QuantityPrep,
    pub rescore: Rescore,
    /// Which interface mode the frame is drawn in; a mode without a measured layout reads
    /// nothing ([`Layout::new`]).
    pub interface: Interface,
    /// Retry failed slots with another preparation; bright item art can fool the row finder.
    pub retry: Option<CropPrep>,
}

/// How the basket's `N X` lane reaches the engine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum QuantityPrep {
    /// The frame's own pixels: thresholding eats thin stack digits.
    #[default]
    Raw,
    /// The name lane's preparation.
    SameAsNames,
    /// No second read: the stack marker is parsed from the name lane's own text. The marker sits
    /// inside the name lane (it starts at the pane's left edge), so a raw name lane carries it.
    FromName,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GridCell {
    pub col: usize,
    pub row: usize,
    pub name: String,
    pub score: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BasketRow {
    pub index: usize,
    pub name: String,
    pub score: f32,
    pub quantity: u32,
}

/// Bounded FIFO cache of OCR text keyed by crop pixels and preparation. Shared across workers;
/// candidate names are re-matched, so use a separate cache per engine.
#[derive(Debug, Default)]
pub struct SlotCache {
    inner: std::sync::Mutex<CacheEntries>,
}

#[derive(Debug, Default)]
struct CacheEntries {
    texts: HashMap<u64, String>,
    order: std::collections::VecDeque<u64>,
}

impl SlotCache {
    /// Holds several looks of roughly sixty slots each.
    const CAPACITY: usize = 512;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries().texts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, CacheEntries> {
        // Each operation completes its map update before returning.
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn get(&self, key: u64) -> Option<String> {
        self.entries().texts.get(&key).cloned()
    }

    fn put(&self, key: u64, text: String) {
        let mut entries = self.entries();
        if entries.texts.insert(key, text).is_none() {
            entries.order.push_back(key);
            while entries.order.len() > Self::CAPACITY {
                if let Some(old) = entries.order.pop_front() {
                    entries.texts.remove(&old);
                }
            }
        }
    }
}

/// Reads visible grid slots in row-major order at frame-pixel offset `dy`.
#[cfg(test)]
fn read_grid(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    candidates: &CandidateSet,
    dy: i32,
) -> Result<Vec<GridCell>, OcrError> {
    read_grid_in(engine, frame, candidates, dy, ReadOptions::default())
}

/// Reads grid slots with explicit options; engine errors abort the look.
///
/// # Errors
///
/// The engine's own failure ends the look.
pub fn read_grid_in(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    candidates: &CandidateSet,
    dy: i32,
    options: ReadOptions,
) -> Result<Vec<GridCell>, OcrError> {
    let luma = FrameLuma::new(frame);
    let luma = luma.view();
    let Some(layout) = super::grid::resolve(&luma, options.interface) else {
        return Ok(Vec::new());
    };
    let context = LookContext {
        frame,
        luma: &luma,
        layout: &layout,
        candidates,
        options,
        cache: None,
        tooltip: tooltip_rect(&luma, &layout),
    };
    read_grid_with(engine, &context, dy)
}

pub(super) struct LookContext<'a, 'f> {
    pub frame: &'a ImageView<'f>,
    pub luma: &'a ImageView<'f>,
    pub layout: &'a Layout,
    pub candidates: &'a CandidateSet,
    pub options: ReadOptions,
    pub cache: Option<&'a SlotCache>,
    pub tooltip: Option<PixelRect>,
}

pub(super) fn read_grid_with(
    engine: &mut dyn OcrEngine,
    context: &LookContext<'_, '_>,
    dy: i32,
) -> Result<Vec<GridCell>, OcrError> {
    let mut cells = Vec::new();
    for row in 0..context.layout.grid_rows() {
        for col in 0..context.layout.grid_cols() {
            if let Some(cell) = read_grid_cell(engine, context, (col, row), dy)? {
                cells.push(cell);
            }
        }
    }
    Ok(cells)
}

pub(super) fn read_grid_cell(
    engine: &mut dyn OcrEngine,
    context: &LookContext<'_, '_>,
    (col, row): (usize, usize),
    dy: i32,
) -> Result<Option<GridCell>, OcrError> {
    let rect = context.layout.grid_label_rect(col, row, dy);
    if tooltip_covers(rect, context.tooltip) {
        return Ok(None);
    }
    let slot = Slot {
        frame: context.frame,
        luma: context.luma,
        rect,
        candidates: context.candidates,
        options: context.options,
    };
    Ok(
        read_slot(engine, &slot, context.cache)?.map(|read| GridCell {
            col,
            row,
            name: read.name,
            score: read.score,
        }),
    )
}

fn tooltip_covers(rect: Option<PixelRect>, tooltip: Option<PixelRect>) -> bool {
    let (
        Some(PixelRect {
            x,
            y,
            width,
            height,
        }),
        Some(panel),
    ) = (rect, tooltip)
    else {
        return false;
    };
    let overlap_x = (x + width)
        .min(panel.x + panel.width)
        .saturating_sub(x.max(panel.x));
    let overlap_y = (y + height)
        .min(panel.y + panel.height)
        .saturating_sub(y.max(panel.y));
    // Ignore a shared antialiased border; reject substantial overlap in both dimensions.
    overlap_x * 10 >= width && overlap_y * 10 >= height
}

/// Finds the bordered item tooltip so its text is not read as tile labels. Full 1440p captures
/// measured a 557 px (418 design px) panel; its top and first 110 design px of each side have
/// continuous >30-luma edges. Search only where it can overlap readable grid or basket rows.
pub(super) fn tooltip_rect(frame: &ImageView<'_>, layout: &Layout) -> Option<PixelRect> {
    const PANEL_WIDTH: f32 = 418.0;
    const BORDER_OFFSET: f32 = 3.0;
    const SIDE_PROBE: f32 = 110.0;
    const EDGE_DELTA: i32 = 30;
    const TOP_PERCENT: usize = 70;
    const SIDE_NUMERATOR: usize = 3;
    const SIDE_DENOMINATOR: usize = 4;
    let scale = layout.hud_height() as f32 / 1080.0;
    let panel_width = (PANEL_WIDTH * scale).round() as usize;
    let offset = ((BORDER_OFFSET * scale).round() as usize).max(2);
    let probe = (SIDE_PROBE * scale).round() as usize;
    let PixelRect {
        x: grid_x,
        y: grid_y,
        width: grid_w,
        height: grid_h,
    } = layout.grid_strip();
    let basket_right = layout.basket_label_rect(0).map_or(0, |r| r.x + r.width);
    let origin_x = grid_x.saturating_sub(panel_width as u32);
    let max_origin = (grid_x + grid_w).max(basket_right);
    let right = max_origin
        .saturating_add(panel_width as u32)
        .saturating_add(offset as u32)
        .min(frame.width());
    let bottom = grid_y.saturating_add(grid_h).min(frame.height());
    let region = frame
        .crop(PixelRect {
            x: origin_x,
            y: 0,
            width: right.saturating_sub(origin_x),
            height: bottom,
        })
        .ok()?;
    let (width, height) = (region.width() as usize, region.height() as usize);
    if panel_width == 0
        || probe <= offset
        || width <= panel_width + 2 * offset
        || height <= probe + offset
    {
        return None;
    }
    let gray = gray_floor(&region);
    let vertical = |x: usize, y: usize, right: bool| {
        let inside = if right { x - offset } else { x + offset };
        let mut count = 0;
        let mut contrast = 0_i64;
        for row in y + offset..y + probe {
            let delta = i32::from(gray[row * width + x]) - i32::from(gray[row * width + inside]);
            if delta > EDGE_DELTA {
                count += 1;
                contrast += i64::from(delta);
            }
        }
        (count * SIDE_DENOMINATOR >= (probe - offset) * SIDE_NUMERATOR).then_some(contrast)
    };
    for y in 0..height - probe {
        let top = &gray[y * width..(y + 1) * width];
        let below = &gray[(y + offset) * width..(y + offset + 1) * width];
        let bright = |x: usize| i32::from(top[x]) > i32::from(below[x]) + EDGE_DELTA;
        let mut count = (0..panel_width).filter(|&x| bright(x)).count();
        let origin_limit = (max_origin.saturating_sub(origin_x) as usize).min(width - panel_width);
        for x in 0..origin_limit {
            if x > 0 {
                count += usize::from(bright(x + panel_width - 1));
                count -= usize::from(bright(x - 1));
            }
            if count * 100 < panel_width * TOP_PERCENT {
                continue;
            }
            let radius = (BORDER_OFFSET * scale).ceil() as usize;
            for left in
                x.saturating_sub(radius)..=(x + radius).min(width - panel_width - offset - 1)
            {
                if left < offset || vertical(left, y, false).is_none() {
                    continue;
                }
                // Reacquire the strongest edge: a neighboring card border can pass the side gate.
                let Some(left) = (left.saturating_sub(radius).max(offset)
                    ..=(left + radius).min(width - panel_width - offset - 1))
                    .filter_map(|at| vertical(at, y, false).map(|score| (score, at)))
                    .max_by_key(|&(score, _)| score)
                    .map(|(_, at)| at)
                else {
                    continue;
                };
                let target = left + panel_width;
                let Some(right) = (target.saturating_sub(radius).max(offset + 1)
                    ..=(target + radius).min(width - offset - 1))
                    .filter_map(|at| vertical(at, y, true).map(|score| (score, at)))
                    .max_by_key(|&(score, _)| score)
                    .map(|(_, at)| at)
                else {
                    continue;
                };
                if adjacent_card_borders(layout, origin_x, (left, right), radius, |at, right| {
                    vertical(at, y, right).is_some()
                }) {
                    continue;
                }
                let last_both = trace_tooltip_sides(
                    &gray,
                    (width, height),
                    offset,
                    probe,
                    scale,
                    (left, right, y),
                );
                return Some(PixelRect {
                    x: origin_x + left as u32,
                    y: y as u32,
                    width: (right + 1 - left) as u32,
                    height: (last_both + 1 - y) as u32,
                });
            }
        }
    }
    None
}

/// Selected adjacent cards can imitate a panel, but their facing inner borders remain visible.
fn adjacent_card_borders(
    layout: &Layout,
    origin_x: u32,
    (left, right): (usize, usize),
    radius: usize,
    vertical: impl Fn(usize, bool) -> bool,
) -> bool {
    (0..layout.grid_cols().saturating_sub(1)).any(|col| {
        let (Some(card), Some(next)) = (
            layout.grid_label_rect(col, 0, 0),
            layout.grid_label_rect(col + 1, 0, 0),
        ) else {
            return false;
        };
        let card_right = (card.x + card.width).saturating_sub(origin_x) as usize;
        let next_left = next.x.saturating_sub(origin_x) as usize;
        if card_right <= left + radius || next_left + radius >= right {
            return false;
        }
        let inner_right =
            (card_right.saturating_sub(radius)..=card_right + radius).any(|at| vertical(at, true));
        let inner_left =
            (next_left.saturating_sub(radius)..=next_left + radius).any(|at| vertical(at, false));
        inner_right && inner_left
    })
}

fn trace_tooltip_sides(
    gray: &[u8],
    (width, height): (usize, usize),
    offset: usize,
    probe: usize,
    scale: f32,
    (left, right, y): (usize, usize, usize),
) -> usize {
    const EDGE_DELTA: i32 = 30;
    const MAX_GAP: f32 = 12.0;
    const MAX_SINGLE: f32 = 40.0;
    let edge = |x: usize, y: usize, inside: usize| {
        i32::from(gray[y * width + x]) > i32::from(gray[y * width + inside]) + EDGE_DELTA
    };
    // Chips can mask a side briefly; extend only when both edges reappear, excluding card borders.
    let max_gap = ((MAX_GAP * scale).round() as usize).max(2);
    let max_single = ((MAX_SINGLE * scale).round() as usize).max(max_gap);
    let mut last_both = y + probe - 1;
    let (mut gap, mut single) = (0, 0);
    for row in y + probe..height {
        let left_edge = edge(left, row, left + offset);
        let right_edge = edge(right, row, right - offset);
        if left_edge && right_edge {
            last_both = row;
            gap = 0;
            single = 0;
        } else {
            single += 1;
            gap = if left_edge || right_edge { 0 } else { gap + 1 };
            if gap >= max_gap || single >= max_single {
                break;
            }
        }
    }
    last_both
}

/// Reads visible basket rows independently; blank rows past the list end are omitted.
#[cfg(test)]
fn read_basket(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    candidates: &CandidateSet,
) -> Result<Vec<BasketRow>, OcrError> {
    read_basket_in(engine, frame, candidates, ReadOptions::default())
}

/// Reads basket rows with explicit options; engine errors abort the look.
pub fn read_basket_in(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    candidates: &CandidateSet,
    options: ReadOptions,
) -> Result<Vec<BasketRow>, OcrError> {
    let luma = FrameLuma::new(frame);
    let luma = luma.view();
    let Some(layout) = super::grid::resolve(&luma, options.interface) else {
        return Ok(Vec::new());
    };
    let context = LookContext {
        frame,
        luma: &luma,
        layout: &layout,
        candidates,
        options,
        cache: None,
        tooltip: tooltip_rect(&luma, &layout),
    };
    read_basket_with(engine, &context)
}

pub(super) fn read_basket_with(
    engine: &mut dyn OcrEngine,
    context: &LookContext<'_, '_>,
) -> Result<Vec<BasketRow>, OcrError> {
    let mut rows = Vec::new();
    for index in 0..BASKET_ROWS {
        if let Some(row) = read_basket_row(engine, context, index)? {
            rows.push(row);
        }
    }
    Ok(rows)
}

pub(super) fn read_basket_row(
    engine: &mut dyn OcrEngine,
    context: &LookContext<'_, '_>,
    index: usize,
) -> Result<Option<BasketRow>, OcrError> {
    let LookContext {
        frame,
        luma,
        layout,
        candidates,
        options,
        cache,
        tooltip,
    } = *context;
    if tooltip_covers(layout.basket_label_rect(index), tooltip)
        || tooltip_covers(layout.basket_ducat_rect(index), tooltip)
    {
        return Ok(None);
    }
    if let Some(rect) = layout.basket_ducat_rect(index)
        && !ducat_text(luma, rect, layout.hud_height())
    {
        return Ok(None);
    }
    let slot = Slot {
        frame,
        luma,
        rect: layout.basket_label_rect(index),
        candidates,
        options,
    };
    let Some(read) = read_slot(engine, &slot, cache)? else {
        return Ok(None);
    };
    let quantity = match options.quantity {
        QuantityPrep::FromName => Some(basket_quantity(&read.text)).filter(|&q| q > 1),
        QuantityPrep::Raw | QuantityPrep::SameAsNames => read_quantity(
            engine,
            frame,
            layout.basket_quantity_rect(index),
            options,
            cache,
        )?,
    };
    Ok(Some(BasketRow {
        index,
        name: read.name,
        score: read.score,
        quantity: quantity.unwrap_or(1),
    }))
}

fn ducat_text(frame: &ImageView<'_>, rect: PixelRect, hud_height: u32) -> bool {
    let Some(crop) = crop_of(frame, rect) else {
        return false;
    };
    let gray = gray_floor(&crop);
    let width = crop.width() as usize;
    let span = ((hud_height as f32 / 1080.0 * 2.0).round() as usize).max(2);
    if width <= span * 2 {
        return false;
    }
    let edges = gray
        .chunks_exact(width)
        .map(|line| {
            (span..width - span)
                .filter(|&x| {
                    i32::from(line[x]) > i32::from(line[x - span]) + 45
                        && i32::from(line[x]) > i32::from(line[x + span]) + 45
                })
                .count()
        })
        .sum::<usize>();
    edges as f32 >= 15.0 * hud_height as f32 / 1080.0
}

/// Reads the game's optional `N X` marker in full-charset band text, avoiding name initials
/// being misread as counts by a digit-only whitelist.
fn read_quantity(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    rect: Option<PixelRect>,
    options: ReadOptions,
    cache: Option<&SlotCache>,
) -> Result<Option<u32>, OcrError> {
    let Some(crop) = rect.and_then(|rect| crop_of(frame, rect)) else {
        return Ok(None);
    };
    // Thresholding erases thin stack digits; the marker and name are sparse within this band.
    let prep = match options.quantity {
        QuantityPrep::SameAsNames => options.names,
        QuantityPrep::Raw | QuantityPrep::FromName => CropPrep::Raw,
    };
    let text = read_text(
        engine,
        &crop,
        prep,
        TextLayout::Sparse,
        Lane::Quantity,
        Rescore::Text,
        cache,
    )?;
    Ok(Some(basket_quantity(&text)).filter(|&quantity| quantity > 1))
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum Lane {
    Name,
    Quantity,
}

/// The engine's text for `crop` prepared with `prep`, or the cached text of the same pixels.
fn read_text(
    engine: &mut dyn OcrEngine,
    crop: &ImageView<'_>,
    prep: CropPrep,
    layout: TextLayout,
    lane: Lane,
    rescore: Rescore,
    cache: Option<&SlotCache>,
) -> Result<String, OcrError> {
    let salt = (lane as u64) << 16 | (prep as u64) << 8 | layout as u64;
    let key = crop.pixel_hash(salt);
    if let Some(text) = cache.and_then(|cache| cache.get(key)) {
        return Ok(text);
    }
    let prepared = prepared(crop, prep);
    let request = OcrRequest::text(prepared.as_ref().map_or(*crop, |p| p.view()), layout);
    let text = match lane {
        Lane::Name if matches!(rescore, Rescore::Engine { .. }) => engine.recognize(&request)?,
        Lane::Name => engine.recognize_text(&request)?,
        Lane::Quantity => engine.recognize_text(&request)?,
    }
    .text();
    if let Some(cache) = cache {
        cache.put(key, text.clone());
    }
    Ok(text)
}

struct SlotRead {
    name: String,
    score: f32,
    /// The text the name was matched from.
    text: String,
}

/// One slot to read: where, and what to name it from.
struct Slot<'a, 'f> {
    frame: &'a ImageView<'f>,
    luma: &'a ImageView<'f>,
    rect: Option<PixelRect>,
    candidates: &'a CandidateSet,
    options: ReadOptions,
}

/// The sub-view for `(x, y, w, h)`, or `None` when it is empty or leaves the frame: a window
/// smaller than the 1080p calibration cannot contain these fractions at pixel fidelity, and
/// clipping to the frame beats panicking on an out-of-bounds view.
fn crop_of<'a>(frame: &ImageView<'a>, rect: PixelRect) -> Option<ImageView<'a>> {
    frame.crop(rect).ok()
}

/// True when the band holds glyphs worth reading.
fn band_has_text(band: &ImageView<'_>) -> bool {
    let values = (0..band.height()).flat_map(|y| band.row(y).iter().copied());
    let min = values.clone().min().unwrap_or(u8::MAX);
    let max = values.max().unwrap_or(u8::MIN);
    max.saturating_sub(min) >= BLANK_BAND_RANGE
}

/// The prepared pixels of `crop` for `prep`; `None` when the engine reads the crop itself.
fn prepared(crop: &ImageView<'_>, prep: CropPrep) -> Option<PreparedCrop> {
    match prep {
        CropPrep::Binarised => Some(prepare_view(crop)),
        CropPrep::Gray => Some(prepare_gray_view(crop)),
        CropPrep::Raw => None,
    }
}

fn read_slot(
    engine: &mut dyn OcrEngine,
    slot: &Slot<'_, '_>,
    cache: Option<&SlotCache>,
) -> Result<Option<SlotRead>, OcrError> {
    let Some(crop) = slot.rect.and_then(|rect| crop_of(slot.frame, rect)) else {
        return Ok(None);
    };
    if !slot
        .rect
        .and_then(|rect| crop_of(slot.luma, rect))
        .is_some_and(|band| band_has_text(&band))
    {
        return Ok(None);
    }
    let options = slot.options;
    let first = read_crop(
        engine,
        &crop,
        options.names,
        slot.candidates,
        options,
        cache,
    )?;
    if first.is_some() {
        return Ok(first);
    }
    let Some(retry) = options.retry.filter(|&prep| prep != options.names) else {
        return Ok(None);
    };
    let second = read_crop(engine, &crop, retry, slot.candidates, options, cache)?;
    if second.is_some() {
        return Ok(second);
    }
    // Bright card art behind the label can defeat both raw top-hat segmentation and the hard
    // 74 % binarisation cutoff; contrast-normalised grayscale preserves anti-aliased strokes.
    if retry == CropPrep::Binarised && options.names != CropPrep::Gray {
        return read_crop(
            engine,
            &crop,
            CropPrep::Gray,
            slot.candidates,
            options,
            cache,
        );
    }
    Ok(None)
}

/// One crop prepared with `prep`, read and named from the candidates.
fn read_crop(
    engine: &mut dyn OcrEngine,
    crop: &ImageView<'_>,
    prep: CropPrep,
    candidates: &CandidateSet,
    options: ReadOptions,
    cache: Option<&SlotCache>,
) -> Result<Option<SlotRead>, OcrError> {
    // Label slots read as one ordered block: the card art above the label is a large bright
    // mass, and sparse-text segmentation lets it eat any glyphs touching it. The basket
    // quantity lane deliberately stays on sparse text.
    let text = read_text(
        engine,
        crop,
        prep,
        TextLayout::Block,
        Lane::Name,
        options.rescore,
        cache,
    )?;
    let Some(found) = best_match(&text, candidates) else {
        return Ok(None);
    };
    if found.score < MATCH_FLOOR {
        return Ok(None);
    }
    let mut pick = found;
    if let Rescore::Engine { shortlist: n } = options.rescore {
        let mut near = shortlist(&text, candidates, n);
        if !near.contains(&found.id) {
            near.push(found.id);
        }
        // The engine scores the crop it read; a cached text has no read behind it, so the crop
        // goes through once more.
        let prepared = prepared(crop, prep);
        let request = OcrRequest::text(
            prepared.as_ref().map_or(*crop, |p| p.view()),
            TextLayout::Block,
        );
        if let Some(id) = engine_pick(engine, &request, candidates, &near)?
            && id != found.id
            && let Some(score) = score_of(&text, candidates, id)
            && score >= MATCH_FLOOR
        {
            pick = super::matching::Match { id, score };
        }
    }
    Ok(Some(SlotRead {
        name: candidates.name(pick.id).to_owned(),
        score: pick.score,
        text,
    }))
}

/// Splits the optional `N X` marker from band text. Accepts observed `K`/`X` confusion and
/// missing spaces, but rejects a marker glued to a lowercase name continuation.
pub fn basket_quantity(text: &str) -> u32 {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let mut k = j;
            // The band text wraps across lines, so the marker gap is any ASCII whitespace,
            // not just spaces.
            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < bytes.len() && matches!(bytes[k], b'X' | b'x' | b'K' | b'k') {
                let after = k + 1;
                if (after >= bytes.len() || !bytes[after].is_ascii_lowercase())
                    && let Ok(count) = text[i..j].parse::<u32>()
                {
                    return count;
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::Charset;
    use crate::engine::{Layout, OcrLine, OcrOutput, OcrWord};
    use crate::fake::{FakeEngine, FakeScript};
    use crate::kiosk::testing::{TestFrame, corpus_frame, fixture_frame};

    /// The catalog subset visible in the fixture, plus near-miss decoys that a garbled read
    /// could plausibly land on if the closed set were doing less work than it should.
    fn candidates() -> CandidateSet {
        CandidateSet::new([
            "Afentis Prime Blade",
            "Alternox Prime Stock",
            "Athodai Prime Barrel",
            "Atlas Prime Chassis Blueprint",
            "Caliban Prime Systems Blueprint",
            "Epitaph Prime Receiver",
            "Fulmin Prime Receiver",
            "Hystrix Prime Receiver",
            "Euphona Prime Receiver",
            "Titania Prime Systems Blueprint",
            "Tiberon Prime Barrel",
            "Kompressa Prime Barrel",
            "Tiberon Prime Stock",
            "Titania Prime Chassis Blueprint",
        ])
    }

    fn text_output(text: &str) -> OcrOutput {
        let bbox = PixelRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        OcrOutput {
            lines: text
                .lines()
                .map(|line| OcrLine {
                    words: line
                        .split_whitespace()
                        .map(|word| OcrWord {
                            text: word.to_owned(),
                            confidence: 1.0,
                            bbox,
                            symbols: Vec::new(),
                        })
                        .collect(),
                    bbox,
                    confidence: 1.0,
                })
                .collect(),
            elapsed: Duration::ZERO,
        }
    }

    /// Reads a fixed text and finds `prefer` the likeliest of any candidates it is asked about.
    struct Prefers {
        text: &'static str,
        prefer: &'static str,
        info: crate::engine::EngineInfo,
    }

    impl OcrEngine for Prefers {
        fn info(&self) -> &crate::engine::EngineInfo {
            &self.info
        }

        fn recognize(&mut self, _request: &OcrRequest<'_>) -> Result<OcrOutput, OcrError> {
            Ok(text_output(self.text))
        }

        fn score_candidates(
            &mut self,
            _request: &OcrRequest<'_>,
            candidates: &CandidateSet,
            subset: &[crate::candidates::CandidateId],
        ) -> Result<Option<Vec<crate::candidates::CandidateScore>>, OcrError> {
            Ok(Some(
                subset
                    .iter()
                    .map(|&id| crate::candidates::CandidateScore {
                        id,
                        score: if candidates.name(id) == self.prefer {
                            0.0
                        } else {
                            -10.0
                        },
                        source: crate::candidates::ScoreSource::EngineLikelihood,
                    })
                    .collect(),
            ))
        }
    }

    #[test]
    fn engine_rescoring_renames_a_near_read_and_options_reach_every_lane() {
        let frame = corpus_frame("kiosk-open.png");
        let candidates = candidates();
        let mut engine = Prefers {
            text: "Tiberon Prime Barel",
            prefer: "Tiberon Prime Stock",
            info: crate::engine::EngineInfo {
                name: "prefers",
                version: String::from("0"),
                model: String::from("test"),
                capabilities: crate::engine::Capabilities {
                    layout: true,
                    charset: true,
                    word_boxes: true,
                    choices: false,
                    candidate_scoring: true,
                },
            },
        };
        let text = read_grid(&mut engine, &frame.view(), &candidates, 0).unwrap();
        assert!(!text.is_empty());
        assert!(text.iter().all(|c| c.name == "Tiberon Prime Barrel"));
        let options = ReadOptions {
            rescore: Rescore::Engine { shortlist: 4 },
            ..ReadOptions::default()
        };
        let rescored = read_grid_in(&mut engine, &frame.view(), &candidates, 0, options).unwrap();
        assert_eq!(rescored.len(), text.len());
        assert!(rescored.iter().all(|c| c.name == "Tiberon Prime Stock"));
        // Far from the text: the engine's favourite is not taken.
        engine.prefer = "Atlas Prime Chassis Blueprint";
        let kept = read_grid_in(&mut engine, &frame.view(), &candidates, 0, options).unwrap();
        assert!(kept.iter().all(|c| c.name == "Tiberon Prime Barrel"));
    }

    #[test]
    fn the_name_prep_knob_reaches_the_engine() {
        let frame = corpus_frame("kiosk-open.png");
        let candidates = candidates();
        for (prep, format) in [
            (CropPrep::Binarised, crate::image::PixelFormat::Gray8),
            (CropPrep::Gray, crate::image::PixelFormat::Gray8),
            (CropPrep::Raw, crate::image::PixelFormat::Rgba8),
        ] {
            let mut engine = FakeEngine::always(Ok(text_output("Tiberon Prime Barrel")));
            let options = ReadOptions {
                names: prep,
                ..ReadOptions::default()
            };
            read_grid_in(&mut engine, &frame.view(), &candidates, 0, options).unwrap();
            let requests = engine.requests();
            assert!(!requests.is_empty());
            assert!(requests.iter().all(|r| r.format == format), "{prep:?}");
        }
    }

    // The stack-marker parser.

    #[test]
    fn parses_stacked_basket_quantity_prefix() {
        assert_eq!(basket_quantity("2 X Kompressa Prime Barrel"), 2);
        assert_eq!(basket_quantity("2 x Kompressa Prime Barrel"), 2);
        // The production threshold pipeline reads the live separator as K/k; retain the
        // deliberately narrow confusion set rather than accepting any token after a number.
        assert_eq!(basket_quantity("2 K Kompressa Prime Barrel"), 2);
        assert_eq!(basket_quantity("2X Kompressa Prime Barrel"), 2);
        assert_eq!(basket_quantity("2k Kompressa Prime Barrel"), 2);
        assert_eq!(basket_quantity("2XK"), 2);
        assert_eq!(basket_quantity("2 k Kompressa Prime Barrel"), 2);
        // Sparse band text wraps mid-marker; the gap accepts any whitespace.
        assert_eq!(basket_quantity("2\nX Kompressa Prime Barrel"), 2);
        assert_eq!(basket_quantity("2\tX Kompressa Prime Barrel"), 2);
        assert_eq!(basket_quantity("2 \n X Kompressa Prime Barrel"), 2);
        assert_eq!(basket_quantity("3XBraton Prime Receiver"), 3);
        // Full-charset text can carry junk before a real marker; the marker is still the
        // marker, and junk alone can no longer fabricate one (no whitelist mangling).
        assert_eq!(basket_quantity("kxk 2XK"), 2);
        assert_eq!(basket_quantity("xkx 2XK"), 2);
        assert_eq!(basket_quantity("kxk xkx 2XK"), 2);
        assert_eq!(basket_quantity("Kompressa Prime Barrel"), 1);
        assert_eq!(basket_quantity("2 Kompressa Prime Barrel"), 1);
        assert_eq!(basket_quantity("2 Z Kompressa Prime Barrel"), 1);
        // A name initial glued to a surviving letter is not a stack, and neither are
        // ducat counts or chip prices.
        assert_eq!(basket_quantity("Aksomati Prime Barrel"), 1);
        assert_eq!(basket_quantity("Afuris Prime Link"), 1);
        assert_eq!(basket_quantity("Nekros Prime Systems Blueprint"), 1);
        assert_eq!(basket_quantity("45"), 1);
        assert_eq!(basket_quantity("100"), 1);
        assert_eq!(basket_quantity("135"), 1);
        assert_eq!(basket_quantity("30p"), 1);
        assert_eq!(basket_quantity("4p"), 1);
    }

    #[test]
    fn a_count_too_large_for_u32_is_not_a_stack() {
        assert_eq!(basket_quantity("99999999999999999999 X Braton"), 1);
    }

    // Slot handling, on any platform: a scripted engine and real pixels.

    #[test]
    fn a_flat_frame_never_reaches_the_engine() {
        let frame = TestFrame {
            width: 1920,
            height: 1080,
            rgba: [12, 12, 12, 255].repeat(1920 * 1080),
        };
        let mut engine = FakeEngine::always(Ok(text_output("Tiberon Prime Barrel")));
        assert_eq!(
            read_grid(&mut engine, &frame.view(), &candidates(), 0).unwrap(),
            vec![]
        );
        assert_eq!(
            read_basket(&mut engine, &frame.view(), &candidates()).unwrap(),
            vec![]
        );
        assert!(engine.requests().is_empty(), "blank bands cost nothing");
    }

    #[test]
    fn grid_slots_are_read_as_blocks_in_row_major_order_and_dropped_below_the_floor() {
        let frame = corpus_frame("kiosk-open.png");
        let script = FakeScript::new();
        script.push(Ok(text_output("Tiberon Prime Barrel")));
        script.push(Ok(text_output("zzzz")));
        script.set_default(Ok(text_output("Atlas Prime Chassis Blueprint")));
        let mut engine = FakeEngine::with_script(script);
        let cells = read_grid(&mut engine, &frame.view(), &candidates(), 0).unwrap();
        assert_eq!(
            (cells[0].col, cells[0].row, cells[0].name.as_str()),
            (0, 0, "Tiberon Prime Barrel")
        );
        assert!(
            cells.iter().all(|cell| !(cell.col == 1 && cell.row == 0)),
            "the garbled slot is dropped"
        );
        assert_eq!(cells.iter().map(|c| (c.row, c.col)).collect::<Vec<_>>(), {
            let mut sorted: Vec<_> = cells.iter().map(|c| (c.row, c.col)).collect();
            sorted.sort_unstable();
            sorted
        });
        let requests = engine.requests();
        assert!(!requests.is_empty());
        for request in &requests {
            assert_eq!(request.layout, Layout::Block);
            assert_eq!(request.charset, Charset::Any);
            // 190x68 crops at 1080p, tripled.
            assert_eq!((request.width, request.height), (570, 204));
        }
    }

    #[test]
    fn a_fourth_row_that_does_not_fit_the_frame_is_not_read() {
        let frame = corpus_frame("kiosk-open.png");
        let mut engine = FakeEngine::always(Ok(text_output("Tiberon Prime Barrel")));
        let cells = read_grid(&mut engine, &frame.view(), &candidates(), 0).unwrap();
        assert!(cells.iter().all(|cell| cell.row < 3), "{cells:?}");
    }

    #[test]
    fn a_failing_engine_ends_the_look() {
        let frame = corpus_frame("kiosk-open.png");
        let mut engine = FakeEngine::always(Err(OcrError::Engine("boom")));
        assert_eq!(
            read_grid(&mut engine, &frame.view(), &candidates(), 0),
            Err(OcrError::Engine("boom"))
        );
    }

    #[test]
    fn selected_card_borders_are_not_a_tooltip_but_an_overlaid_tooltip_is() {
        for file in ["ducats-1440-full-1.png", "ducats-1440-full-2.png"] {
            let path = corpus_test_data::corpus_data_dir()
                .join("own-kiosk/frames")
                .join(file);
            let mut frame = super::super::testing::decode_png(&std::fs::read(path).unwrap());
            let layout =
                hud_geometry::kiosk::Layout::new(Interface::Full, frame.width, frame.height)
                    .unwrap();
            assert_eq!(tooltip_rect(&frame.view(), &layout), None, "{file}");

            // An actual panel at the same position paints over the internal card edges.
            for y in 264..800_u32 {
                for x in 377..935_u32 {
                    let value = if x == 377 || x == 934 || y == 264 {
                        100
                    } else {
                        8
                    };
                    let pos = (y as usize * frame.width as usize + x as usize) * 4;
                    frame.rgba[pos..pos + 4].copy_from_slice(&[value, value, value, 255]);
                }
            }
            let panel =
                tooltip_rect(&frame.view(), &layout).expect("the overlaid panel remains detected");
            assert!(panel.x <= 377 && panel.x + panel.width >= 934, "{panel:?}");
        }
    }

    #[test]
    fn a_bordered_tooltip_does_not_turn_its_title_into_a_grid_chip() {
        let original = corpus_frame("kiosk-open.png");
        let mut frame = corpus_frame("kiosk-open.png");
        // A synthetic dark, bordered panel crosses two columns and multiple label rows.
        for y in 300..800_u32 {
            for x in 700..1119_u32 {
                let value = if x == 700 || x == 1118 || y == 300 {
                    100
                } else {
                    8
                };
                let pos = (y as usize * frame.width as usize + x as usize) * 4;
                frame.rgba[pos..pos + 4].copy_from_slice(&[value, value, value, 255]);
            }
        }
        // A published price chip can mask part of the tooltip's top border on capture.
        for y in 300..326_u32 {
            for x in 850..950_u32 {
                let pos = (y as usize * frame.width as usize + x as usize) * 4;
                frame.rgba[pos..pos + 4].copy_from_slice(&[0, 0, 0, 255]);
            }
        }
        let title = original.crop(76, 321, 190, 68);
        frame.paste(&title, 705, 321);
        let layout =
            hud_geometry::kiosk::Layout::new(Interface::Full, frame.width, frame.height).unwrap();
        let panel = tooltip_rect(&frame.view(), &layout).expect("the panel has three borders");
        assert!(panel.x <= 700 && panel.x + panel.width >= 1118);
        let mut engine = FakeEngine::always(Ok(text_output("Tiberon Prime Barrel")));
        let cells = read_grid(&mut engine, &frame.view(), &candidates(), 0).unwrap();
        assert!(cells.iter().any(|cell| cell.col == 0 && cell.row == 0));
        assert!(cells.iter().all(|cell| !(cell.col == 3 && cell.row == 0)));
        let restored = read_grid(&mut engine, &original.view(), &candidates(), 0).unwrap();
        assert!(restored.iter().any(|cell| cell.col == 3 && cell.row == 0));
    }

    #[test]
    fn a_published_chip_mask_cannot_truncate_the_tooltip_side() {
        use crate::kiosk::view::{CellChip, KioskView, mask_published_chips};

        let original = corpus_frame("kiosk-open.png");
        let mut frame = corpus_frame("kiosk-open.png");
        for y in 300..800_u32 {
            for x in 885..1304_u32 {
                let value = if x == 885 || x == 1303 || y == 300 {
                    100
                } else {
                    8
                };
                let pos = (y as usize * frame.width as usize + x as usize) * 4;
                frame.rgba[pos..pos + 4].copy_from_slice(&[value, value, value, 255]);
            }
        }
        let title = original.crop(76, 321, 190, 68);
        frame.paste(&title, 906, 543);
        let published = KioskView {
            cells: vec![CellChip {
                col: 3,
                row: 1,
                name: "Tiberon Prime Barrel".into(),
                platinum: Some(7),
                mastery: None,
            }],
            ..KioskView::default()
        };
        mask_published_chips(&mut frame.rgba, frame.width, frame.height, &published, 0).unwrap();
        let layout =
            hud_geometry::kiosk::Layout::new(Interface::Full, frame.width, frame.height).unwrap();
        let panel = tooltip_rect(&frame.view(), &layout).expect("panel survives the chip mask");
        assert!(
            panel.y + panel.height >= 611,
            "the border after the mask remains covered: {panel:?}"
        );
        let mut engine = FakeEngine::always(Ok(text_output("Tiberon Prime Barrel")));
        let cells = read_grid(&mut engine, &frame.view(), &candidates(), 0).unwrap();
        assert!(cells.iter().any(|cell| cell.col == 0 && cell.row == 0));
        assert!(cells.iter().all(|cell| !(cell.col == 4 && cell.row == 1)));
    }

    #[test]
    fn one_card_border_below_a_tooltip_does_not_extend_the_panel() {
        let original = corpus_frame("kiosk-open.png");
        let mut frame = corpus_frame("kiosk-open.png");
        for y in 300..700_u32 {
            for x in 885..1304_u32 {
                let value = if x == 1303 || (y < 500 && (x == 885 || y == 300)) {
                    100
                } else {
                    8
                };
                let pos = (y as usize * frame.width as usize + x as usize) * 4;
                frame.rgba[pos..pos + 4].copy_from_slice(&[value, value, value, 255]);
            }
        }
        let title = original.crop(76, 321, 190, 68);
        frame.paste(&title, 906, 543);
        let layout =
            hud_geometry::kiosk::Layout::new(Interface::Full, frame.width, frame.height).unwrap();
        let panel = tooltip_rect(&frame.view(), &layout).expect("a bordered panel");
        assert!(
            panel.y + panel.height <= 501,
            "a lone card edge cannot extend the panel: {panel:?}"
        );
        let mut engine = FakeEngine::always(Ok(text_output("Tiberon Prime Barrel")));
        let cells = read_grid(&mut engine, &frame.view(), &candidates(), 0).unwrap();
        assert!(cells.iter().any(|cell| cell.col == 4 && cell.row == 1));
    }

    #[test]
    fn a_tooltip_covering_a_basket_name_cannot_reuse_visible_ducat_digits() {
        let mut frame = corpus_frame("kiosk-quantity.png");
        for y in 250..700_u32 {
            for x in 1300..1719_u32 {
                let value = if x == 1300 || x == 1718 || y == 250 {
                    100
                } else {
                    8
                };
                let pos = (y as usize * frame.width as usize + x as usize) * 4;
                frame.rgba[pos..pos + 4].copy_from_slice(&[value, value, value, 255]);
            }
        }
        let mut engine = FakeEngine::always(Ok(text_output("Afentis Prime Blade")));
        let rows = read_basket(&mut engine, &frame.view(), &candidates()).unwrap();
        assert!(rows.iter().any(|row| row.index == 0));
        assert!(rows.iter().all(|row| row.index != 1 && row.index != 2));
    }

    #[test]
    fn basket_requires_game_ducat_digits_even_if_a_tooltip_says_an_item_name() {
        let mut frame = corpus_frame("kiosk-quantity.png");
        let layout = hud_geometry::kiosk::Layout::new(
            crate::interface::Interface::Full,
            frame.width,
            frame.height,
        )
        .unwrap();
        let PixelRect {
            x,
            y,
            width: w,
            height: h,
        } = layout.basket_label_rect(0).unwrap();
        let text = frame.crop(x, y, w, h);
        let PixelRect { x, y, .. } = layout.basket_label_rect(8).unwrap();
        frame.paste(&text, x, y);
        let mut engine = FakeEngine::always(Ok(text_output("Afentis Prime Blade")));
        let rows = read_basket(&mut engine, &frame.view(), &candidates()).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().any(|row| row.index == 0));
        let view = crate::kiosk::view::build_view(
            0,
            &[],
            &rows,
            |_| Some(7),
            |_| None,
            crate::kiosk::view::MasteryStatus::Off,
        );
        assert_eq!(view.total_plat, 21, "tooltip text adds no value");
        assert!(
            rows.iter().all(|row| row.index != 8),
            "tooltip text is not a row"
        );
        assert!(ducat_text(
            &frame.view(),
            layout.basket_ducat_rect(2).unwrap(),
            layout.hud_height()
        ));
        assert!(!ducat_text(
            &frame.view(),
            layout.basket_ducat_rect(8).unwrap(),
            layout.hud_height()
        ));
    }

    #[test]
    fn a_basket_row_reads_its_name_on_blocks_and_its_stack_marker_on_sparse_text() {
        let frame = corpus_frame("kiosk-quantity.png");
        let script = FakeScript::new();
        // Row 0: name, then its wide quantity band.
        script.push(Ok(text_output("Afentis Prime Blade")));
        script.push(Ok(text_output("Afentis Prime Blade")));
        // Row 1: name, then a stack.
        script.push(Ok(text_output("Fulmin Prime Receiver")));
        script.push(Ok(text_output("3 X Fulmin Prime Receiver")));
        script.set_default(Ok(text_output("")));
        let mut engine = FakeEngine::with_script(script);
        let rows = read_basket(&mut engine, &frame.view(), &candidates()).unwrap();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!((rows[0].index, rows[0].quantity), (0, 1));
        assert_eq!((rows[1].index, rows[1].quantity), (1, 3));
        let requests = engine.requests();
        assert_eq!(requests[0].layout, Layout::Block);
        assert_eq!(requests[1].layout, Layout::Sparse);
        // The quantity lane is the raw frame's pixels: 668x26 at 1080p, not upscaled.
        assert_eq!((requests[1].width, requests[1].height), (668, 26));
        assert_eq!(requests[1].format, crate::image::PixelFormat::Rgba8);
    }

    #[test]
    fn a_frame_smaller_than_the_calibration_clips_instead_of_panicking() {
        let frame = TestFrame {
            width: 64,
            height: 48,
            rgba: [200, 10, 10, 255].repeat(64 * 48),
        };
        let mut engine = FakeEngine::always(Ok(text_output("Tiberon Prime Barrel")));
        assert!(
            read_grid(&mut engine, &frame.view(), &candidates(), 0)
                .unwrap()
                .is_empty()
        );
        assert!(
            read_basket(&mut engine, &frame.view(), &candidates())
                .unwrap()
                .is_empty()
        );
    }

    // Accuracy on the fixtures, with the production reader (the first KIOSK row).

    mod requires_models_production_reader {
        use super::*;
        use crate::kiosk::scroll::{label_offset, row_profiles, to_design_px};
        use crate::kiosk::testing::Reader;
        use crate::kiosk::view::{
            BasketChip, CellChip, KioskMastery, KioskView, MasteryStatus, mask_published_chips,
        };
        use hud_geometry::kiosk::{grid_strip, label_anchors};

        fn open() -> TestFrame {
            corpus_frame("kiosk-open.png")
        }

        fn quantity() -> TestFrame {
            corpus_frame("kiosk-quantity.png")
        }

        #[test]
        fn reads_known_grid_cells_from_the_fixture() {
            let Some(mut reader) = Reader::production() else {
                return;
            };
            let frame = open();
            let cells = reader.grid(&frame, &candidates(), 0);
            for (expected, col, row) in [
                ("Titania Prime Systems Blueprint", 0usize, 0usize),
                ("Tiberon Prime Barrel", 0, 1),
                ("Atlas Prime Chassis Blueprint", 0, 2),
            ] {
                let hit = cells
                    .iter()
                    .find(|c| c.col == col && c.row == row)
                    .unwrap_or_else(|| panic!("cell ({col},{row}) missing; got {cells:?}"));
                assert_eq!(hit.name, expected, "cell ({col},{row})");
                assert!(hit.score >= 0.85, "cell ({col},{row}) score {}", hit.score);
            }
        }

        /// A one-pitch scroll shifts row 0's band onto row 1's labels, matching the observed -142 px phase.
        #[test]
        fn a_scrolled_grid_is_read_at_the_shifted_bands() {
            let Some(mut reader) = Reader::production() else {
                return;
            };
            let frame = open();
            let cells = reader.grid(&frame, &candidates(), 222);
            let hit = cells
                .iter()
                .find(|c| c.col == 0 && c.row == 0)
                .expect("row 0 col 0 read through the shifted band");
            assert_eq!(hit.name, "Tiberon Prime Barrel");
        }

        /// At -142 px the pane exposes a fourth row, which must also be enumerated.
        #[test]
        fn a_scrolled_grid_reads_the_fourth_visible_row() {
            let Some(mut reader) = Reader::production() else {
                return;
            };
            let source = open();
            let mut frame = open();
            let known_label = source.crop(76, 765, 190, 68);
            frame.paste(&known_label, 76, 845);

            let cells = reader.grid(&frame, &candidates(), -142);
            let hit = cells
                .iter()
                .find(|cell| cell.col == 0 && cell.row == 3)
                .unwrap_or_else(|| panic!("fourth visible row missing; got {cells:?}"));
            assert_eq!(hit.name, "Atlas Prime Chassis Blueprint");
        }

        #[test]
        fn reads_stacked_quantity_through_production_basket_geometry() {
            let Some(mut reader) = Reader::production() else {
                return;
            };
            let frame = quantity();
            let rows = reader.basket(&frame, &candidates());
            let stacked = rows
                .iter()
                .find(|row| row.name == "Kompressa Prime Barrel")
                .unwrap_or_else(|| panic!("stacked basket row missing; got {rows:?}"));

            assert_eq!(stacked.index, 2);
            assert_eq!(stacked.quantity, 2);
        }

        #[test]
        fn reads_basket_rows_from_the_fixture() {
            let Some(mut reader) = Reader::production() else {
                return;
            };
            let frame = open();
            let rows = reader.basket(&frame, &candidates());
            for (expected, index) in [
                ("Afentis Prime Blade", 0usize),
                ("Hystrix Prime Receiver", 6usize),
            ] {
                let hit = rows
                    .iter()
                    .find(|r| r.index == index)
                    .unwrap_or_else(|| panic!("basket row {index} missing; got {rows:?}"));
                assert_eq!(hit.name, expected);
                assert!(hit.score >= 0.85);
            }
        }

        /// A widened live basket crop can read grid text as an orphan row. Masking the chip must
        /// still preserve the game's separate `2 X` stack prefix.
        #[test]
        fn masking_the_published_chips_does_not_hide_a_stacked_quantity() {
            let Some(mut reader) = Reader::production() else {
                return;
            };
            let mut frame = quantity();
            let view = KioskView {
                session: 0,
                epoch: 0,
                cells: vec![],
                basket: (0..3)
                    .map(|index| BasketChip {
                        index,
                        name: format!("row {index}"),
                        platinum: Some(10),
                    })
                    .collect(),
                total_plat: 40,
                scroll_dy: 0,
                mastery_status: MasteryStatus::Off,
            };
            mask_published_chips(&mut frame.rgba, frame.width, frame.height, &view, 0).unwrap();
            let rows = reader.basket(&frame, &candidates());
            let stacked = rows
                .iter()
                .find(|row| row.name == "Kompressa Prime Barrel")
                .unwrap_or_else(|| panic!("stacked basket row missing post-mask; got {rows:?}"));
            assert_eq!(stacked.index, 2);
            assert_eq!(
                stacked.quantity, 2,
                "the game's own stack marker survives the chip mask: {rows:?}"
            );
        }

        /// Every label the fixture's grid renders in full, one per tile across its three rows.
        const GRID_NAMES: [&str; 18] = [
            "Titania Prime Systems Blueprint",
            "Trumna Prime Barrel",
            "Trumna Prime Receiver",
            "Vadarya Prime Blueprint",
            "Venato Prime Blade",
            "Fragor Prime Handle",
            "Tiberon Prime Barrel",
            "Wisp Prime Chassis Blueprint",
            "Afuris Prime Link",
            "Akbronco Prime Link",
            "Aksomati Prime Barrel",
            "Alternox Prime Barrel",
            "Atlas Prime Chassis Blueprint",
            "Braton Prime Receiver",
            "Bronco Prime Barrel",
            "Burston Prime Barrel",
            "Caliban Prime Blueprint",
            "Cedo Prime Receiver",
        ];

        /// Masking at either strip width must leave the locator and grid read unchanged.
        #[test]
        fn strip_masks_leave_the_locator_and_the_grid_read_unchanged() {
            let frame = open();
            let candidates = CandidateSet::new(GRID_NAMES);
            let profile = |frame: &TestFrame| {
                let PixelRect {
                    x,
                    y,
                    width: w,
                    height: h,
                } = grid_strip(frame.width, frame.height);
                row_profiles(&frame.view(), x, y, w, h)
            };
            let locate = |strip: &[f32]| {
                let at = label_anchors(strip.len());
                label_offset(strip, at.strip_top, at.first_top, at.pitch, at.band)
            };
            let unmasked_strip = profile(&frame);
            let located = locate(&unmasked_strip).expect("the fixture's labels locate");
            let Some(mut reader) = Reader::production() else {
                return;
            };
            let mut read = |frame: &TestFrame| -> Vec<(usize, usize, String, f32)> {
                reader
                    .grid(frame, &candidates, located.dy)
                    .into_iter()
                    .map(|cell| (cell.col, cell.row, cell.name, cell.score))
                    .collect()
            };
            let unmasked = read(&frame);

            let view = KioskView {
                cells: unmasked
                    .iter()
                    .map(|(col, row, name, _)| CellChip {
                        col: *col as u32,
                        row: *row as u32,
                        name: name.clone(),
                        platinum: Some(10),
                        // A checkerboard of one- and two-digit badges paints both strip widths.
                        mastery: Some(KioskMastery {
                            held: if (col + row) % 2 == 0 { 1 } else { 12 },
                            uses: 2,
                        }),
                    })
                    .collect(),
                scroll_dy: to_design_px(located.dy, unmasked_strip.len()),
                mastery_status: MasteryStatus::Live,
                ..KioskView::default()
            };
            let mut masked = open();
            mask_published_chips(
                &mut masked.rgba,
                masked.width,
                masked.height,
                &view,
                view.scroll_dy,
            )
            .unwrap();
            assert!(
                masked.rgba != frame.rgba,
                "the strip masks must paint over the frame"
            );

            assert_eq!(
                locate(&profile(&masked)),
                Some(located),
                "the locator must name the same phase and bands"
            );
            assert_eq!(
                read(&masked),
                unmasked,
                "every tile must read the same name at the same score"
            );
        }

        #[test]
        fn a_sixteen_row_live_basket_reads_through_its_last_row() {
            let Some(mut reader) = Reader::production() else {
                return;
            };
            let frame = fixture_frame("kiosk-basket16.png");
            let names = [
                "Afuris Prime Link",
                "Atlas Prime Chassis Blueprint",
                "Tiberon Prime Barrel",
                "Vadarya Prime Blueprint",
                "Nekros Prime Systems Blueprint",
                "Panthera Prime Barrel",
                "Titania Prime Systems Blueprint",
                "Trumna Prime Barrel",
                "Trumna Prime Receiver",
                "Wisp Prime Chassis Blueprint",
                "Fragor Prime Handle",
                "Venato Prime Blade",
                "Aksomati Prime Barrel",
                "Alternox Prime Barrel",
                "Akbronco Prime Link",
                "Braton Prime Receiver",
            ];
            let candidates = CandidateSet::new(names);
            let rows = reader.basket(&frame, &candidates);
            assert_eq!(rows.len(), 16, "all sixteen basket rows read: {rows:?}");
            for (index, name) in names.iter().enumerate() {
                let hit = rows
                    .iter()
                    .find(|row| row.index == index)
                    .unwrap_or_else(|| panic!("basket row {index} missing; got {rows:?}"));
                assert_eq!(&hit.name, name, "basket row {index}");
            }
            for row in &rows {
                let want = if row.index == 15 { 3 } else { 1 };
                assert_eq!(
                    row.quantity, want,
                    "row {} ({}): no phantom stacks, real marker kept: {rows:?}",
                    row.index, row.name
                );
            }
        }

        #[test]
        fn live_basket_does_not_match_adjacent_grid_text_as_a_fourth_row() {
            let Some(mut reader) = Reader::production() else {
                return;
            };
            let frame = quantity();
            let rows = reader.basket(&frame, &candidates());

            assert!(
                rows.iter().all(|row| row.index < 3),
                "basket recognition must stay inside the game basket pane: {rows:?}"
            );
        }
    }

    #[test]
    fn a_slot_that_fails_raw_and_binarised_falls_back_to_gray() {
        let frame = corpus_frame("kiosk-open.png");
        let candidates = candidates();
        let options = ReadOptions {
            names: CropPrep::Raw,
            retry: Some(CropPrep::Binarised),
            ..ReadOptions::default()
        };
        // Returns a match only on non-binarised grayscale crops (i.e. CropPrep::Gray, which has
        // intermediate luma values rather than only 0/255).
        struct OnlyAntiAliasedGray(FakeEngine);
        impl OcrEngine for OnlyAntiAliasedGray {
            fn info(&self) -> &crate::engine::EngineInfo {
                self.0.info()
            }
            fn recognize(&mut self, request: &OcrRequest<'_>) -> Result<OcrOutput, OcrError> {
                let is_gray = request.image.format() == crate::image::PixelFormat::Gray8;
                let has_midtones = is_gray
                    && (0..request.image.height())
                        .flat_map(|y| request.image.row(y).iter().copied())
                        .any(|v| (20..=235).contains(&v));
                if has_midtones {
                    self.0.recognize(request)
                } else {
                    Ok(text_output(""))
                }
            }
        }
        let mut engine = OnlyAntiAliasedGray(silent_then("Tiberon Prime Barrel"));
        let cells = read_grid_in(&mut engine, &frame.view(), &candidates, 0, options).unwrap();
        assert!(!cells.is_empty());
        assert!(cells.iter().all(|c| c.name == "Tiberon Prime Barrel"));
    }

    /// Reads the first crop as nothing and every later one as `then`.
    fn silent_then(then: &str) -> FakeEngine {
        let script = FakeScript::new();
        script.set_default(Ok(text_output(then)));
        FakeEngine::with_script(script)
    }

    #[test]
    fn a_slot_that_read_nothing_is_read_again_with_the_retry_prep() {
        let frame = corpus_frame("kiosk-open.png");
        let candidates = candidates();
        let options = ReadOptions {
            names: CropPrep::Raw,
            retry: Some(CropPrep::Binarised),
            ..ReadOptions::default()
        };
        // An engine that reads text only from a binarised (gray) crop.
        struct OnlyGray(FakeEngine);
        impl OcrEngine for OnlyGray {
            fn info(&self) -> &crate::engine::EngineInfo {
                self.0.info()
            }
            fn recognize(&mut self, request: &OcrRequest<'_>) -> Result<OcrOutput, OcrError> {
                let out = self.0.recognize(request)?;
                Ok(
                    if request.image.format() == crate::image::PixelFormat::Gray8 {
                        out
                    } else {
                        text_output("")
                    },
                )
            }
        }
        let mut engine = OnlyGray(silent_then("Tiberon Prime Barrel"));
        let without = ReadOptions {
            retry: None,
            ..options
        };
        let none = read_grid_in(&mut engine, &frame.view(), &candidates, 0, without).unwrap();
        assert!(none.is_empty(), "raw crops read nothing");
        let cells = read_grid_in(&mut engine, &frame.view(), &candidates, 0, options).unwrap();
        assert!(!cells.is_empty());
        assert!(cells.iter().all(|c| c.name == "Tiberon Prime Barrel"));
        // The same prep as the first read is not tried twice.
        let mut engine = FakeEngine::always(Ok(text_output("")));
        let same = ReadOptions {
            retry: Some(CropPrep::Raw),
            ..options
        };
        read_grid_in(&mut engine, &frame.view(), &candidates, 0, same).unwrap();
        let slots = engine.requests().len();
        let mut engine = FakeEngine::always(Ok(text_output("")));
        read_grid_in(&mut engine, &frame.view(), &candidates, 0, without).unwrap();
        assert_eq!(slots, engine.requests().len());
    }

    #[test]
    fn the_stack_count_comes_from_the_name_read_when_asked() {
        let frame = corpus_frame("kiosk-quantity.png");
        let candidates = candidates();
        let mut engine = FakeEngine::always(Ok(text_output("3 X Kompressa Prime Barrel")));
        let from_name = ReadOptions {
            quantity: QuantityPrep::FromName,
            names: CropPrep::Raw,
            ..ReadOptions::default()
        };
        let rows = read_basket_in(&mut engine, &frame.view(), &candidates, from_name).unwrap();
        assert!(!rows.is_empty());
        assert!(
            rows.iter()
                .all(|r| r.quantity == 3 && r.name == "Kompressa Prime Barrel")
        );
        // One engine run per row: no second read for the count.
        assert_eq!(engine.requests().len(), rows.len());
        let mut engine = FakeEngine::always(Ok(text_output("3 X Kompressa Prime Barrel")));
        let separate = ReadOptions {
            quantity: QuantityPrep::Raw,
            ..from_name
        };
        let again = read_basket_in(&mut engine, &frame.view(), &candidates, separate).unwrap();
        assert_eq!(again, rows);
        assert_eq!(engine.requests().len(), rows.len() * 2);
    }

    #[test]
    fn crops_with_equal_pixels_hash_alike_and_different_ones_do_not() {
        let frame = corpus_frame("kiosk-open.png");
        let view = frame.view();
        let crop = |x: u32| {
            view.crop(PixelRect {
                x,
                y: 300,
                width: 190,
                height: 68,
            })
            .unwrap()
        };
        assert_eq!(crop(76).pixel_hash(1), crop(76).pixel_hash(1));
        assert_ne!(crop(76).pixel_hash(1), crop(76).pixel_hash(2));
        assert_ne!(crop(76).pixel_hash(1), crop(284).pixel_hash(1));
    }
}
