//! Recognizes the centered Full-interface Riven link preview from its card regions, excluding chat.

use crate::{Charset, ImageView, Interface, Layout, OcrEngine, OcrError, OcrOutput, OcrRequest};
use crate::{PixelFormat, PixelRect};

#[path = "riven_preview_ink.rs"]
mod ink;
pub use ink::{
    inline_icon_label_rect, missing_title_band, remove_off_band_noise, single_band_rect,
    tight_title_bands,
};

/// Measured preview regions at a supported resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Regions {
    /// Title and stat rows, excluding the card footer.
    pub text: PixelRect,
    /// The blue rank-pip row.
    pub rank: PixelRect,
}

/// Pixel identity for the printed card text and rank, excluding its animated artwork.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    pub text: Vec<u8>,
    pub rank: Option<u8>,
}

impl Fingerprint {
    /// Ignore a small amount of anti-aliasing noise while recognizing changed printed text.
    pub fn matches(&self, other: &Self) -> bool {
        self.rank == other.rank && self.same_text(other)
    }

    pub fn same_text(&self, other: &Self) -> bool {
        self.same_text_from(other, 0)
    }

    /// Compare a previously verified text panel, omitting bytes above its title.
    pub fn same_text_from(&self, other: &Self, start: usize) -> bool {
        if self.text.len() != other.text.len() {
            return false;
        }
        if start >= self.text.len() && start != 0 {
            return false;
        }
        let tolerance = (self.text.len() / 2500).max(2);
        self.text
            .iter()
            .zip(&other.text)
            .skip(start)
            .filter(|(a, b)| a != b)
            .take(tolerance + 1)
            .count()
            <= tolerance
    }
}

/// Byte offset before the first measured title band of a tall preview. Only
/// trust it after independent OCR and body coverage have proved the full card.
pub fn fingerprint_title_start(
    frame: &ImageView<'_>,
    located: &Located,
    output: &OcrOutput,
) -> Option<usize> {
    let ordinary = regions(frame.width(), frame.height(), Interface::Full)?;
    if located.regions.text.height <= ordinary.text.height {
        return None;
    }
    let title = output.lines.first()?;
    let (top, bottom) = *ink_groups(frame, located)?.first()?;
    if !covers((top, bottom), title) {
        return None;
    }
    let margin = (u64::from(frame.width()) * 5 / 2560) as u32;
    Some(top.saturating_sub(margin) as usize * located.regions.text.width as usize)
}

/// Evidence established from the card before OCR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Located {
    pub regions: Regions,
    pub fingerprint: Fingerprint,
    /// Eight separated pips establish the rank when lit pips precede unlit pips.
    pub rank: Option<u8>,
}

/// A recognized layout retains its raw OCR output even when text is unreadable.
#[derive(Clone, Debug, PartialEq)]
pub enum Observation {
    Absent,
    Cancelled,
    Present { located: Located, text: OcrOutput },
}

/// Optional labels measured on the same Full-interface frame as the centered card.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SideLabels {
    pub fits_in: Option<String>,
    pub card_type: Option<String>,
}

/// Read only the calibrated item-details labels. The header must be confidently recognized
/// before the item name can be used. Neither crop includes chat or player information.
pub fn side_labels_unless(
    engine: &mut dyn OcrEngine,
    frame: ImageView<'_>,
    interface: Interface,
    cancelled: impl Fn() -> bool,
) -> Result<Option<SideLabels>, OcrError> {
    if cancelled() {
        return Ok(None);
    }
    if regions(frame.width(), frame.height(), interface).is_none() {
        return Ok(Some(SideLabels::default()));
    }
    let width = frame.width();
    let header = scaled_rect(width, 2235, 960, 145, 45);
    // Blank regions are common on older captures. Avoid needless OCR and avoid collecting
    // any unrelated text unless the measured header region contains light-colored ink.
    if share(&frame, header, |r, g, b| r > 105 && g > 105 && b > 105) < 0.01 {
        return Ok(Some(SideLabels::default()));
    }
    let mut read = |rect| -> Result<Option<String>, OcrError> {
        if cancelled() {
            return Ok(None);
        }
        let output = engine.recognize_text(&OcrRequest {
            image: frame.crop(rect)?,
            layout: Layout::SingleLine,
            charset: Charset::Any,
            max_choices: 0,
        })?;
        if cancelled() {
            return Ok(None);
        }
        if output.lines.len() != 1
            || !(0.90..=1.0).contains(&output.lines[0].confidence)
            || output.lines[0].words.is_empty()
            || output.lines[0]
                .words
                .iter()
                .any(|word| !(0.90..=1.0).contains(&word.confidence))
        {
            return Ok(None);
        }
        Ok(Some(output.text().trim().to_owned()))
    };
    let header = read(header)?;
    if cancelled() {
        return Ok(None);
    }
    if !header.is_some_and(|text| text.eq_ignore_ascii_case("fits in")) {
        return Ok(Some(SideLabels::default()));
    }
    let fits_in = read(scaled_rect(width, 2200, 1215, 215, 48))?;
    if cancelled() {
        return Ok(None);
    }
    let card_type = read(scaled_rect(width, 100, 175, 400, 60))?;
    if cancelled() {
        return Ok(None);
    }
    Ok(Some(SideLabels { fits_in, card_type }))
}

/// Calibrated for the Full interface at a 16:9 window with width at least 1280.
pub fn regions(width: u32, height: u32, interface: Interface) -> Option<Regions> {
    if interface != Interface::Full
        || width < 1280
        || u64::from(width) * 9 != u64::from(height) * 16
    {
        return None;
    }
    Some(Regions {
        text: scaled_rect(width, 1135, 680, 290, 195),
        rank: scaled_rect(width, 1205, 945, 150, 15),
    })
}

/// Locate the centered card without OCR or sampling any chat text.
pub fn locate(frame: &ImageView<'_>, interface: Interface) -> Option<Located> {
    let mut regions = regions(frame.width(), frame.height(), interface)?;
    if frame.format() == PixelFormat::Gray8 || !has_preview_marker(frame) {
        return None;
    }
    let rank = detected_rank(frame);
    // Dense cards place the title above the ordinary text inset. Extend only when
    // several measured purple rows and a dark text backing support a tall card.
    let tall = scaled_rect(frame.width(), 1135, 600, 290, 275);
    let candidate = Located {
        regions: Regions {
            text: tall,
            ..regions
        },
        fingerprint: Fingerprint {
            text: Vec::new(),
            rank,
        },
        rank,
    };
    let scale = |n: u32| (u64::from(n) * u64::from(frame.width()) / 2560) as u32;
    if ink_groups(frame, &candidate).is_some_and(|groups| {
        groups.len() >= 5
            && groups
                .first()
                .is_some_and(|&(top, bottom)| top < scale(70) && bottom - top >= scale(8).max(4))
    }) && share(
        frame,
        scaled_rect(frame.width(), 1135, 600, 290, 80),
        |r, g, b| r < 65 && g < 65 && b < 65,
    ) >= 0.72
    {
        regions.text = tall;
    }
    // Some intermediate-height cards put the first title band across the ordinary
    // crop edge. Require a continuous band crossing that edge, several body bands,
    // and a dark backing before extending just enough to include the title.
    if regions.text != tall {
        let intermediate = scaled_rect(frame.width(), 1135, 650, 290, 225);
        let candidate = Located {
            regions: Regions {
                text: intermediate,
                ..regions
            },
            fingerprint: Fingerprint {
                text: Vec::new(),
                rank,
            },
            rank,
        };
        let edge = regions.text.y - intermediate.y;
        if share(
            frame,
            scaled_rect(frame.width(), 1135, 650, 290, 30),
            |r, g, b| r < 65 && g < 65 && b < 65,
        ) >= 0.72
            && ink_groups(frame, &candidate).is_some_and(|groups| {
                groups.len() >= 5
                    && groups.first().is_some_and(|&(top, bottom)| {
                        top >= scale(5).max(2)
                            && top < edge
                            && bottom > edge
                            && bottom - top >= scale(8).max(4)
                    })
            })
        {
            regions.text = intermediate;
        }
    }
    let text = frame.crop(regions.text).ok()?;
    Some(Located {
        regions,
        fingerprint: Fingerprint {
            text: text_mask(&text),
            rank,
        },
        rank,
    })
}

fn purple_ink(r: u8, g: u8, b: u8) -> bool {
    r > 140 && r.saturating_sub(g) > 30 && b.saturating_sub(g) > 60
}

fn text_mask(text: &ImageView<'_>) -> Vec<u8> {
    let bpp = text.format().bytes_per_pixel();
    let mut mask = Vec::with_capacity((text.width() * text.height()) as usize);
    for y in 0..text.height() {
        let row = text.row(y);
        for x in 0..text.width() as usize {
            let i = x * bpp;
            let (r, g, b) = (row[i], row[i + 1], row[i + 2]);
            mask.push(u8::from(purple_ink(r, g, b)));
        }
    }
    mask
}

/// Sample a previously established text region after the current frame has
/// independently passed preview detection.
pub fn fingerprint_in_region(
    frame: &ImageView<'_>,
    region: PixelRect,
    rank: Option<u8>,
) -> Option<Fingerprint> {
    if frame.format() == PixelFormat::Gray8 {
        return None;
    }
    let text = frame.crop(region).ok()?;
    Some(Fingerprint {
        text: text_mask(&text),
        rank,
    })
}

/// Read only the preview's text region, stopping before and after OCR on cancellation.
pub fn read_unless(
    engine: &mut dyn OcrEngine,
    frame: ImageView<'_>,
    interface: Interface,
    cancelled: impl Fn() -> bool,
) -> Result<Observation, OcrError> {
    if cancelled() {
        return Ok(Observation::Cancelled);
    }
    let located = locate(&frame, interface);
    if cancelled() {
        return Ok(Observation::Cancelled);
    }
    let Some(located) = located else {
        return Ok(Observation::Absent);
    };
    let result = engine.recognize_text(&OcrRequest {
        image: frame.crop(located.regions.text)?,
        layout: Layout::Block,
        charset: Charset::Any,
        max_choices: 0,
    });
    if cancelled() {
        return Ok(Observation::Cancelled);
    }
    Ok(Observation::Present {
        located,
        text: result?,
    })
}

/// Verify that every printed text row has a confident matching OCR row.
///
/// This establishes row coverage only. Callers still validate the title and each stat.
pub fn complete_card(frame: &ImageView<'_>, located: &Located, output: &OcrOutput) -> bool {
    let Some(first) = output.lines.first() else {
        return false;
    };
    let title = first
        .words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if title.split_whitespace().count() < 2
        || title.starts_with(['+', '-'])
        || title
            .strip_prefix(['x', 'X'])
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        || !title.chars().any(char::is_alphabetic)
        || output.lines.len() < 3
        || output
            .lines
            .iter()
            .any(|line| !(0.90..=1.0).contains(&line.confidence))
    {
        return false;
    }
    let Some(groups) = ink_groups(frame, located) else {
        return false;
    };
    groups.len() == output.lines.len()
        && groups
            .iter()
            .zip(&output.lines)
            .all(|(&group, line)| covers(group, line))
}

/// Locate a weak title or centered wrapped continuation without weakening body evidence.
/// Return the number of title detections to remove, leaving all body rows intact.
pub fn uncertain_title_rows(
    frame: &ImageView<'_>,
    located: &Located,
    output: &OcrOutput,
) -> Option<usize> {
    let groups = ink_groups(frame, located)?;
    let first = output.lines.first()?;
    let title = first
        .words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if groups.len() < 3 || !covers(groups[0], first) {
        return None;
    }
    if !title.ends_with('-') {
        // PP-OCR can emit two overlapping detections for one physical title row.
        // Drop the uncertain duplicate only when it cannot cover the next ink row
        // and every subsequent body row remains independently accounted for.
        let minimum = (frame.width() * 5 / 2560).max(3);
        if let Some(duplicate) = output.lines.get(1)
            && (0.50..=1.0).contains(&duplicate.confidence)
            && duplicate.words.first().is_some_and(|word| {
                word.text.chars().next().is_some_and(char::is_alphabetic)
                    && !word.text.contains('%')
                    && !(word.text.starts_with(['x', 'X'])
                        && word.text.chars().nth(1).is_some_and(|c| c.is_ascii_digit()))
            })
            && overlaps(groups[0], duplicate, minimum)
            && !overlaps(groups[1], duplicate, minimum)
            && body_covered(&output.lines[2..], &groups[1..])
        {
            return Some(2);
        }
        let body = &output.lines[1..];
        let title_weak = !(0.90..=1.0).contains(&first.confidence)
            || first
                .words
                .iter()
                .any(|word| !(0.90..=1.0).contains(&word.confidence));
        return (title_weak && body_covered(body, &groups[1..])).then_some(1);
    }
    // If there is no printed continuation band, still verify every body band.
    // The caller must independently verify the weapon and withhold the affix.
    if body_covered(&output.lines[1..], &groups[1..]) {
        return Some(1);
    }
    // A hyphenated title followed by an unread band and four independently
    // covered signed rows has no room for another stat in a valid roll. Never
    // make this inference for shorter rolls or a detection overlapping the band.
    if output.lines.len() == 5
        && groups.len() == 6
        && output.lines[1..].iter().all(|line| {
            line.words
                .first()
                .is_some_and(|word| word.text.starts_with(['+', '-', 'x', 'X']))
        })
        && output.lines[1..]
            .iter()
            .all(|line| !overlaps(groups[1], line, 1))
        && body_covered(&output.lines[1..], &groups[2..])
    {
        return Some(1);
    }
    if groups.len() < 4 {
        return None;
    }
    let body_index = output.lines.len().checked_sub(groups.len() - 2)?;
    let candidates = output.lines.get(1..body_index)?;
    if !body_covered(&output.lines[body_index..], &groups[2..]) {
        return None;
    }
    let continuation = |line: &crate::OcrLine| {
        let [word] = line.words.as_slice() else {
            return false;
        };
        (0.50..=1.0).contains(&line.confidence)
            && overlaps(groups[1], line, (frame.width() * 5 / 2560).max(3))
            && word.text.chars().any(|c| c.is_ascii_alphabetic())
            && word
                .text
                .chars()
                .all(|c| c.is_ascii_alphabetic() || matches!(c, '.' | ':' | '/'))
            && word.bbox.x > located.regions.text.width / 4
            && word.bbox.x.saturating_add(word.bbox.width) < located.regions.text.width * 3 / 4
    };
    if !candidates
        .iter()
        .any(|line| covers(groups[1], line) && continuation(line))
    {
        return None;
    }
    // A weak fragment between the measured centers can be discarded only
    // when it cannot be a signed stat, and a separate detection covers the
    // continuation center. Keep any line that could cover a real body band.
    let midpoint = |(top, bottom)| top + (bottom - top) / 2;
    candidates
        .iter()
        .all(|line| {
            continuation(line)
                || ((0.0..0.80).contains(&line.confidence)
                    && line.bbox.y > midpoint(groups[0])
                    && line.bbox.y.saturating_add(line.bbox.height) < midpoint(groups[1])
                    && !groups[2..].iter().any(|&group| overlaps(group, line, 1))
                    && !line.words.is_empty()
                    && line.words.iter().all(|word| {
                        (0.0..0.80).contains(&word.confidence)
                            && !word.text.starts_with(['+', '-'])
                            && !word.text.contains('%')
                            && !(word.text.starts_with(['x', 'X'])
                                && word.text.chars().nth(1).is_some_and(|c| c.is_ascii_digit()))
                    }))
        })
        .then_some(body_index)
}

/// Verify the physical rows selected by an independently corroborated title.
pub fn corroborated_title_covers_body(
    frame: &ImageView<'_>,
    located: &Located,
    output: &OcrOutput,
    title_index: usize,
    title_bands: usize,
) -> bool {
    let Some(groups) = ink_groups(frame, located) else {
        return false;
    };
    let Some((title, body)) = output
        .lines
        .get(title_index..)
        .and_then(|lines| Some((lines.get(..title_bands)?, lines.get(title_bands..)?)))
    else {
        return false;
    };
    let Some((title_groups, body_groups)) =
        groups.get(..title_bands).zip(groups.get(title_bands..))
    else {
        return false;
    };
    let Some(&(top, bottom)) = title_groups.first() else {
        return false;
    };
    let fringe = top + (bottom - top) / 2 + (frame.width() * 2 / 2560).max(1);
    let at_fringe = |rect: PixelRect| {
        rect.height > 0 && rect.y < top && rect.y.saturating_add(rect.height) <= fringe
    };
    output.lines[..title_index].iter().all(|line| {
        (0.0..0.90).contains(&line.confidence)
            && at_fringe(line.bbox)
            && !line.words.is_empty()
            && line.words.iter().all(|word| {
                (0.0..0.90).contains(&word.confidence)
                    && at_fringe(word.bbox)
                    && word.text.chars().all(|ch| ch.is_ascii_alphabetic())
            })
    }) && title.iter().zip(title_groups).all(|(line, &group)| {
        (0.90..=1.0).contains(&line.confidence)
            && covers(group, line)
            && !line.words.is_empty()
            && line
                .words
                .iter()
                .all(|word| (0.90..=1.0).contains(&word.confidence))
    }) && body_covered(body, body_groups)
}

fn body_covered(body: &[crate::OcrLine], groups: &[(u32, u32)]) -> bool {
    body.len() >= 2
        && body.len() == groups.len()
        && body.iter().zip(groups).all(|(line, &group)| {
            (0.90..=1.0).contains(&line.confidence)
                && line
                    .words
                    .iter()
                    .all(|word| (0.90..=1.0).contains(&word.confidence))
                && covers(group, line)
        })
        && body
            .first()
            .and_then(|line| line.words.first())
            .is_some_and(|word| word.text.starts_with(['+', '-', 'x', 'X']))
}

fn overlaps((top, bottom): (u32, u32), line: &crate::OcrLine, minimum: u32) -> bool {
    bottom
        .min(line.bbox.y.saturating_add(line.bbox.height))
        .saturating_sub(top.max(line.bbox.y))
        >= minimum
}

fn covers((top, bottom): (u32, u32), line: &crate::OcrLine) -> bool {
    let mid = top + (bottom - top) / 2;
    mid >= line.bbox.y && mid <= line.bbox.y.saturating_add(line.bbox.height)
}

fn ink_groups(frame: &ImageView<'_>, located: &Located) -> Option<Vec<(u32, u32)>> {
    let text = frame.crop(located.regions.text).ok()?;
    let scale = |n: u32| (u64::from(n) * u64::from(frame.width()) / 2560) as u32;
    let inset = scale(15);
    let minimum = scale(8).max(4) as usize;
    let bpp = frame.format().bytes_per_pixel();
    if bpp < 3 || text.width() <= inset * 2 {
        return None;
    }
    let mut ink = Vec::with_capacity(text.height() as usize);
    for y in 0..text.height() {
        let row = text.row(y);
        let count = (inset..text.width() - inset)
            .filter(|x| {
                let i = *x as usize * bpp;
                purple_ink(row[i], row[i + 1], row[i + 2])
            })
            .count();
        ink.push(count >= minimum);
    }
    for i in 1..ink.len().saturating_sub(1) {
        if !ink[i] && ink[i - 1] && ink[i + 1] {
            ink[i] = true;
        }
    }
    let mut groups = Vec::new();
    let mut begin = None;
    for i in 0..=ink.len() {
        let on = i < ink.len() && ink[i];
        if on && begin.is_none() {
            begin = Some(i);
        }
        if !on
            && let Some(start) = begin.take()
            && i - start >= scale(5).max(3) as usize
        {
            groups.push((start as u32, i as u32));
        }
    }
    Some(groups)
}

fn scaled_rect(width: u32, x: u32, y: u32, w: u32, h: u32) -> PixelRect {
    let scale = |n: u32| (u64::from(n) * u64::from(width) / 2560) as u32;
    let left = scale(x);
    let top = scale(y);
    PixelRect {
        x: left,
        y: top,
        width: scale(x + w) - left,
        height: scale(y + h) - top,
    }
}

fn has_preview_marker(frame: &ImageView<'_>) -> bool {
    let width = frame.width();
    // The white Riven emblem tapers towards its bottom, with darker gaps alongside it.
    let bright = |x, y, w, h| {
        share(frame, scaled_rect(width, x, y, w, h), |r, g, b| {
            r >= 190 && g >= 190 && b >= 190
        })
    };
    let dark = share(frame, scaled_rect(width, 1130, 730, 300, 150), |r, g, b| {
        r < 65 && g < 65 && b < 65
    });
    let top = bright(1263, 511, 34, 6);
    let middle = bright(1268, 520, 25, 6);
    let tip = bright(1276, 534, 9, 6);
    let left_clear = bright(1250, 520, 10, 20) < 0.30;
    let right_clear = bright(1300, 520, 10, 20) < 0.30;
    let clear_flanks = left_clear && right_clear;
    // A bright card-animation highlight can cover one flank. Require a much stronger
    // three-part marker and the other dark flank before accepting that evidence.
    let one_obscured = (left_clear || right_clear) && top >= 0.75 && middle >= 0.80 && tip >= 0.65;
    top >= 0.45
        && middle >= 0.55
        && tip >= 0.40
        && (clear_flanks || one_obscured)
        && bright(1122, 725, 6, 175) >= 0.03
        && bright(1432, 725, 6, 175) >= 0.03
        && dark >= 0.45
}

fn share(frame: &ImageView<'_>, rect: PixelRect, predicate: impl Fn(u8, u8, u8) -> bool) -> f32 {
    let bpp = frame.format().bytes_per_pixel();
    let mut matches = 0_u32;
    for y in rect.y..rect.y + rect.height {
        let row = frame.row(y);
        for x in rect.x..rect.x + rect.width {
            let i = x as usize * bpp;
            matches += u32::from(predicate(row[i], row[i + 1], row[i + 2]));
        }
    }
    matches as f32 / (rect.width * rect.height) as f32
}

fn detected_rank(frame: &ImageView<'_>) -> Option<u8> {
    let scale = |n: u32| (u64::from(n) * u64::from(frame.width()) / 2560) as usize;
    let bpp = frame.format().bytes_per_pixel();
    let sample = |x, y| {
        let row = frame.row(scale(y) as u32);
        let index = scale(x) * bpp;
        (row[index], row[index + 1], row[index + 2])
    };
    let illuminated = (0..8).all(|i| {
        let (r, g, b) = sample(1220 + i * 17, 952);
        let bright = g >= 170 && b >= 200 && g.saturating_sub(r) >= 20 && b.saturating_sub(g) >= 15;
        let gap = i == 7 || {
            let (_, gg, gb) = sample(1228 + i * 17, 952);
            g.saturating_sub(gg) >= 35 && b.saturating_sub(gb) >= 30
        };
        bright && gap
    });
    if illuminated {
        return Some(8);
    }
    // Require both scanlines to independently establish the same prefix of lit
    // pips and suffix of grey pips, with a dark gap after every pip but the last.
    let mut rank = None;
    for y in [952, 954] {
        let mut lit_count = 0;
        let mut saw_unlit = false;
        for i in 0..8 {
            let (r, g, b) = sample(1220 + i * 17, y);
            let bright =
                g >= 170 && b >= 200 && g.saturating_sub(r) >= 20 && b.saturating_sub(g) >= 15;
            let grey = (90..190).contains(&r)
                && (90..190).contains(&g)
                && (90..190).contains(&b)
                && r.abs_diff(g) <= 18
                && b.abs_diff(g) <= 20;
            if bright && !saw_unlit {
                lit_count += 1;
            } else if grey {
                saw_unlit = true;
            } else {
                return None;
            }
            if i != 7 {
                let (_, gg, gb) = sample(1228 + i * 17, y);
                let threshold = if bright { (35, 30) } else { (45, 45) };
                if g.saturating_sub(gg) < threshold.0 || b.saturating_sub(gb) < threshold.1 {
                    return None;
                }
            }
        }
        if rank.is_some_and(|previous| previous != lit_count) {
            return None;
        }
        rank = Some(lit_count);
    }
    rank
}
