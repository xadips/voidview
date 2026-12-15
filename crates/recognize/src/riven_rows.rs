//! Physical text rows of a calibrated cycle card, measured from pixels, and single-line rereads of
//! one row at a time. The ink bands are the same ones `complete_card` accounts for, so a row
//! rectangle here always corresponds to a printed line, independent of how block OCR grouped text.

use super::rereads;
use crate::{ImageView, Layout, OcrEngine, OcrError, OcrLine, OcrOutput, OcrRequest, PixelRect};

/// Calibrated card widths and text insets at 2560x1440, in left, centre, right order.
const WIDTHS: [f64; 3] = [380.0, 450.0, 420.0];
const INSETS: [f64; 3] = [70.0, 50.0, 90.0];

/// One printed text row of a card slot, in the slot crop's pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowBand {
    pub top: u32,
    pub bottom: u32,
}

pub(super) fn slot_scale(crop: &ImageView<'_>, slot: usize) -> Option<f64> {
    let scale = crop.width() as f64 / WIDTHS.get(slot).copied()?;
    (scale.is_finite() && (0.5..=4.0).contains(&scale)).then_some(scale)
}

pub(super) fn inset(crop_width: u32, slot: usize) -> u32 {
    let scale = f64::from(crop_width) / WIDTHS[slot];
    (INSETS[slot] * scale).round() as u32
}

/// The card text ends at the footer on a side card; the centre card measures to its crop end.
pub(super) fn stop_row(crop: &ImageView<'_>, slot: usize, scale: f64) -> u32 {
    if slot == 1 {
        crop.height()
    } else {
        ((233.0 * scale).round() as u32).min(crop.height())
    }
}

fn line_text(line: &OcrLine) -> String {
    line.words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The first line shaped like a card title: two or more words, not a signed stat or multiplier.
pub(super) fn title_line(output: &OcrOutput) -> Option<usize> {
    output.lines.iter().position(|line| {
        let text = line_text(line);
        let multiplier = text
            .strip_prefix(['x', 'X'])
            .and_then(|rest| rest.chars().next())
            .is_some_and(|character| character.is_ascii_digit() || character == '.');
        text.split_whitespace().count() >= 2
            && !text.starts_with(['+', '-'])
            && !multiplier
            && text.chars().any(char::is_alphabetic)
    })
}

/// The OCR lines from the title through the last stat, before the mastery footer or the end of
/// the card text; every printed row of the card is one of them or has no line at all.
pub fn body_lines(
    crop: &ImageView<'_>,
    slot: usize,
    output: &OcrOutput,
) -> Option<std::ops::Range<usize>> {
    let scale = slot_scale(crop, slot)?;
    let stop = stop_row(crop, slot, scale);
    let first = title_line(output)?;
    let len = output.lines[first..]
        .iter()
        .take_while(|line| {
            let text = line_text(line).to_ascii_lowercase();
            !(text.contains("mr") && text.chars().any(|c| c.is_ascii_digit())) && line.bbox.y < stop
        })
        .count();
    Some(first..first + len)
}

/// Where block OCR placed the top of the card title; band measurement starts there.
pub fn scan_top(output: &OcrOutput) -> Option<u32> {
    title_line(output).map(|index| output.lines[index].bbox.y)
}

fn thresholds(slot: usize) -> (u8, u8, u8) {
    if slot == 1 {
        (140, 30, 60)
    } else {
        (60, 15, 30)
    }
}

// Only the selected card has measured locked-trait ink. Side cards remain purple-only until
// captures establish their locked-trait colors against their dimmed backgrounds.
pub(super) fn neutral_ink(r: u8, g: u8, b: u8) -> bool {
    r > 140 && r.abs_diff(g) < 20 && r.abs_diff(b) < 20
}

fn is_text_ink(slot: usize, r: u8, g: u8, b: u8) -> bool {
    let (red, rg, bg) = thresholds(slot);
    (r > red && r.saturating_sub(g) > rg && b.saturating_sub(g) > bg)
        || (slot == 1 && neutral_ink(r, g, b))
}

/// The columns, inside `blank` pixels from each side, where the band holds measured text
/// ink, as an inclusive-exclusive range.
fn ink_extent(crop: &ImageView<'_>, slot: usize, band: RowBand, blank: u32) -> Option<(u32, u32)> {
    if crop.format() == crate::PixelFormat::Gray8 {
        return None;
    }
    let bpp = crop.format().bytes_per_pixel();
    let end = crop.width().checked_sub(blank)?;
    let mut first = None;
    let mut last = 0;
    for x in blank..end {
        let at = x as usize * bpp;
        let count = (band.top..band.bottom.min(crop.height()))
            .filter(|&y| {
                let row = crop.row(y);
                let (r, g, b) = (row[at], row[at + 1], row[at + 2]);
                is_text_ink(slot, r, g, b)
            })
            .take(2)
            .count();
        if count >= 2 {
            first.get_or_insert(x);
            last = x + 1;
        }
    }
    first.map(|first| (first, last))
}

/// Raw ink groups of the card text between `start` and `stop`. The selected card may also
/// have a bright neutral locked trait; side cards retain their measured purple-only thresholds.
pub(super) fn ink_groups(
    crop: &ImageView<'_>,
    slot: usize,
    start: u32,
    stop: u32,
    scale: f64,
) -> Option<Vec<(u32, u32)>> {
    if crop.format() == crate::PixelFormat::Gray8 {
        return None;
    }
    let bpp = crop.format().bytes_per_pixel();
    let inset = inset(crop.width(), slot);
    if crop.width() <= inset.saturating_mul(2) {
        return None;
    }
    let minimum = (8.0 * scale).round().max(4.0) as usize;
    let mut ink = Vec::new();
    for y in start..stop {
        let row = crop.row(y);
        let count = (inset..crop.width() - inset)
            .filter(|x| {
                let pos = *x as usize * bpp;
                let (r, g, b) = (row[pos], row[pos + 1], row[pos + 2]);
                is_text_ink(slot, r, g, b)
            })
            .count();
        ink.push(count >= minimum);
    }
    // Close one-pixel antialias gaps without joining neighbouring text lines.
    for i in 1..ink.len().saturating_sub(1) {
        if !ink[i] && ink[i - 1] && ink[i + 1] {
            ink[i] = true;
        }
    }
    let min_height = (5.0 * scale).round().max(3.0) as usize;
    let mut groups = Vec::new();
    let mut begin = None;
    for i in 0..=ink.len() {
        let on = i < ink.len() && ink[i];
        if on && begin.is_none() {
            begin = Some(i);
        }
        if !on
            && let Some(a) = begin.take()
            && i - a >= min_height
        {
            groups.push((start + a as u32, start + i as u32));
        }
    }
    Some(groups)
}

/// The printed text rows of a slot crop, top to bottom, from the title's top. A descender tail
/// too far from any row leaves the layout unknown (`None`), as does an unmeasurable crop.
pub fn row_bands(crop: &ImageView<'_>, slot: usize, scan_top: u32) -> Option<Vec<RowBand>> {
    let scale = slot_scale(crop, slot)?;
    let stop = stop_row(crop, slot, scale);
    let mut groups = ink_groups(crop, slot, scan_top.min(stop), stop, scale)?;
    if !rereads::merge_descender_slivers(&mut groups, 0, scale) {
        return None;
    }
    (!groups.is_empty()).then(|| {
        groups
            .into_iter()
            .map(|(top, bottom)| RowBand { top, bottom })
            .collect()
    })
}

/// The same layout within a couple of pixels of measurement noise.
pub fn same_layout(left: &[RowBand], right: &[RowBand], width: u32) -> bool {
    let tolerance = (3.0 * f64::from(width) / WIDTHS[1]).round() as u32;
    left.len() == right.len()
        && left.iter().zip(right).all(|(a, b)| {
            a.top.abs_diff(b.top) <= tolerance && a.bottom.abs_diff(b.bottom) <= tolerance
        })
}

/// For each band, the OCR line whose box contains the band's middle. A line that would own
/// several bands cannot say which one it read, so those bands own no line.
pub fn band_lines(bands: &[RowBand], output: &OcrOutput) -> Vec<Option<usize>> {
    let mut owners: Vec<Option<usize>> = bands
        .iter()
        .map(|band| {
            let mid = band.top + (band.bottom - band.top) / 2;
            output
                .lines
                .iter()
                .enumerate()
                .filter(|(_, line)| {
                    mid >= line.bbox.y && mid <= line.bbox.y.saturating_add(line.bbox.height)
                })
                .min_by_key(|(_, line)| (line.bbox.y + line.bbox.height / 2).abs_diff(mid))
                .map(|(index, _)| index)
        })
        .collect();
    for line in 0..output.lines.len() {
        if owners.iter().filter(|owner| **owner == Some(line)).count() > 1 {
            for owner in &mut owners {
                if *owner == Some(line) {
                    *owner = None;
                }
            }
        }
    }
    owners
}

/// The crop rectangle (inside the slot crop) for a single-line reread of one band.
pub fn band_rect(width: u32, height: u32, slot: usize, band: RowBand) -> Option<PixelRect> {
    let scale = f64::from(width) / WIDTHS.get(slot).copied()?;
    let inset = inset(width, slot);
    let pad = (5.0 * scale).round().max(2.0) as u32;
    let top = band.top.saturating_sub(pad);
    let bottom = band.bottom.saturating_add(pad).min(height);
    (width > inset.saturating_mul(2) && bottom > top).then_some(PixelRect {
        x: inset,
        y: top,
        width: width - inset * 2,
        height: bottom - top,
    })
}

fn single_line(
    engine: &mut dyn OcrEngine,
    image: ImageView<'_>,
) -> Result<Option<OcrLine>, OcrError> {
    let output = engine.recognize_text(&OcrRequest::text(image, Layout::SingleLine))?;
    Ok(match <[OcrLine; 1]>::try_from(output.lines) {
        Ok([line]) => Some(line),
        Err(_) => None,
    })
}

/// Reread one printed row as a single line. The first request is the whole slot width with the
/// outer ornament columns blanked; a result that still shows a glyph at either end or is below
/// the confidence floor is retried on the measured ink extent, with wider blanking and then
/// inside the measured text inset.
/// The first clean line wins; otherwise the most confident reading is returned. Stops quietly
/// when `cancelled`.
pub fn read_band(
    engine: &mut dyn OcrEngine,
    crop: &ImageView<'_>,
    slot: usize,
    band: RowBand,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<OcrLine>, OcrError> {
    let Some(rect) = band_rect(crop.width(), crop.height(), slot, band) else {
        return Ok(None);
    };
    let clean = |line: &OcrLine| {
        let text = line_text(line);
        // A printed row never starts with a bare digit: that is a lost sign or an ornament.
        line.confidence >= 0.90
            && !text.starts_with(|c: char| c.is_ascii_digit())
            && rereads::stray_prefix(&text) + rereads::stray_suffix(&text) == 0
    };
    let scale = f64::from(crop.width()) / WIDTHS[slot];
    let full = crop.crop(PixelRect {
        x: 0,
        y: rect.y,
        width: crop.width(),
        height: rect.height,
    })?;
    let mut best: Option<OcrLine> = None;
    let pad = (6.0 * scale).round().max(2.0) as u32;
    for attempt in 0..4 {
        if cancelled() {
            break;
        }
        let line = if attempt == 1 {
            let blank = (15.0 * scale).round() as u32;
            let Some((left, right)) = ink_extent(crop, slot, band, blank) else {
                continue;
            };
            let left = left.saturating_sub(pad);
            let right = (right + pad).min(crop.width());
            single_line(
                engine,
                crop.crop(PixelRect {
                    x: left,
                    y: rect.y,
                    width: right - left,
                    height: rect.height,
                })?,
            )?
        } else if attempt != 3 {
            let blank = (if attempt == 0 { 15.0 } else { 30.0 } * scale).round() as u32;
            let Some((data, width, rows, format)) = rereads::blanked_row(&full, blank) else {
                continue;
            };
            let image = ImageView::new(
                width,
                rows,
                width as usize * format.bytes_per_pixel(),
                format,
                &data,
            )?;
            single_line(engine, image)?
        } else {
            single_line(engine, crop.crop(rect)?)?
        };
        let Some(line) = line else { continue };
        let done = clean(&line);
        if done || best.as_ref().is_none_or(|b| line.confidence > b.confidence) {
            best = Some(line);
        }
        if done {
            break;
        }
    }
    Ok(best)
}

/// The text with card-frame ornament glyphs removed from both ends, for classifying a row
/// (sign, label) without trusting it as a read value.
pub fn without_stray_glyphs(text: &str) -> String {
    let prefix = rereads::stray_prefix(text);
    let suffix = rereads::stray_suffix(text);
    let chars: Vec<char> = text.chars().collect();
    if prefix + suffix >= chars.len() {
        return text.trim().to_owned();
    }
    chars[prefix..chars.len() - suffix]
        .iter()
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_neutral_ink_is_used_for_bands_and_extents() {
        let mut pixels = vec![0; 450 * 40 * 3];
        for y in 10..20 {
            for x in 180..200 {
                let at = (y * 450 + x) * 3;
                pixels[at..at + 3].copy_from_slice(&[180, 180, 180]);
            }
        }
        let crop = ImageView::new(450, 40, 450 * 3, crate::PixelFormat::Rgb8, &pixels).unwrap();
        let band = RowBand {
            top: 10,
            bottom: 20,
        };
        assert_eq!(ink_groups(&crop, 1, 0, 40, 1.0), Some(vec![(10, 20)]));
        assert_eq!(ink_extent(&crop, 1, band, 15), Some((180, 200)));
        assert_eq!(ink_groups(&crop, 0, 0, 40, 1.0), Some(vec![]));
        assert_eq!(ink_extent(&crop, 0, band, 15), None);
        assert!(is_text_ink(0, 100, 50, 100));
        assert!(is_text_ink(1, 180, 100, 180));
        assert!(!is_text_ink(1, 100, 100, 100));
    }
}
