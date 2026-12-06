//! Optional rereads and band accounting that keep a fully read Riven card complete despite card
//! frame ornaments and descender tails. Every acceptance rule here can only remove stray glyphs or
//! raise confidence of identical text; none can add, remove or reorder a row.

use super::signed_number;
use crate::{Charset, ImageView, Layout, OcrEngine, OcrError, OcrRequest, PixelRect};

fn row_text(line: &crate::OcrLine) -> String {
    line.words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Number of leading characters that look like a card-frame ornament read as a glyph: a bullet or
/// other symbol, a lone letter or digit glued to a sign or multiplier, or a capital stuck in front
/// of a capitalised word.
pub(super) fn stray_prefix(text: &str) -> usize {
    let mut chars = text.chars();
    let (Some(first), second, third) = (chars.next(), chars.next(), chars.next()) else {
        return 0;
    };
    let multiplier = |c: char, next: Option<char>| {
        matches!(c, 'x' | 'X') && next.is_some_and(|n| n.is_ascii_digit() || n == '.')
    };
    if !first.is_alphanumeric() {
        return if matches!(first, '+' | '-' | '.') {
            0
        } else {
            text.chars()
                .take_while(|c| !c.is_alphanumeric() && !matches!(c, '+' | '-'))
                .count()
        };
    }
    if multiplier(first, second) {
        return 0;
    }
    let Some(second) = second else { return 0 };
    let glued = matches!(second, '+' | '-') || multiplier(second, third);
    let capital = first.is_uppercase()
        && second.is_uppercase()
        && third.is_some_and(|c| c.is_lowercase())
        && first.is_alphabetic();
    usize::from((first.is_alphabetic() || first.is_ascii_digit()) && (glued || capital))
}

/// Number of trailing characters that look like an ornament read as a glyph beside the line's end.
pub(super) fn stray_suffix(text: &str) -> usize {
    let mut rev = text.chars().rev();
    let (Some(last), previous) = (rev.next(), rev.next()) else {
        return 0;
    };
    if !last.is_alphanumeric() {
        return text
            .chars()
            .rev()
            .take_while(|c| !c.is_alphanumeric() && !matches!(c, '%' | '.' | ')' | '-'))
            .count();
    }
    usize::from(last == '1' && previous.is_some_and(char::is_alphabetic))
}

fn without_space(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// A reread may only drop the glyphs detected at the line's ends; it must otherwise be identical.
fn safe_glyph_replacement(original: &str, candidate: &str, prefix: usize, suffix: usize) -> bool {
    let original = without_space(original);
    let candidate = without_space(candidate);
    let chars: Vec<char> = original.chars().collect();
    if candidate.is_empty() || prefix + suffix >= chars.len() {
        return false;
    }
    let collect = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
    let end = chars.len();
    let options = [
        (prefix > 0).then(|| collect(prefix, end)),
        (suffix > 0).then(|| collect(0, end - suffix)),
        (prefix > 0 && suffix > 0).then(|| collect(prefix, end - suffix)),
    ];
    options.iter().flatten().any(|option| *option == candidate)
        && signed_number(&original) == signed_number(&candidate)
}

/// A copy of `row` whose outermost `blank` columns on both sides are black.
pub(super) fn blanked_row(
    row: &ImageView<'_>,
    blank: u32,
) -> Option<(Vec<u8>, u32, u32, crate::PixelFormat)> {
    let bpp = row.format().bytes_per_pixel();
    let width = row.width() as usize;
    let blank = blank as usize;
    if blank * 2 >= width {
        return None;
    }
    let mut data = Vec::with_capacity(width * row.height() as usize * bpp);
    for y in 0..row.height() {
        let start = data.len();
        data.extend_from_slice(row.row(y));
        for x in (0..blank).chain(width - blank..width) {
            let at = start + x * bpp;
            data[at..at + bpp.min(3)].fill(0);
            if bpp == 4 {
                data[at + 3] = 255;
            }
        }
    }
    Some((data, row.width(), row.height(), row.format()))
}

// Card-frame ornaments at the lower corners are read as glyphs beside short last lines, and a
// stray glyph survives block OCR. Reread only the affected physical row with the side columns
// blanked and accept a single high-confidence line that equals the original minus those glyphs.
// A line below the confidence floor gets one reread inside the measured inset and is accepted
// only with identical text at or above the floor. Neither can add, remove or reorder a row.
pub(super) fn retry_ornaments_and_floor(
    engine: &mut dyn OcrEngine,
    crop: &ImageView<'_>,
    output: &mut crate::OcrOutput,
    slot: usize,
    cancelled: &impl Fn() -> bool,
) -> Result<(), OcrError> {
    let scale = crop.width() as f64 / [380.0, 450.0, 420.0][slot];
    let inset = ([70.0, 50.0, 90.0][slot] * scale).round() as u32;
    let row_rect = |line: &crate::OcrLine| {
        let y = line.bbox.y.saturating_sub(1);
        let height = line
            .bbox
            .height
            .saturating_add(2)
            .min(crop.height().saturating_sub(y));
        (height > 0).then_some((y, height))
    };
    for line in &mut output.lines {
        let original = row_text(line);
        if original.to_ascii_lowercase().contains("mr")
            && original.chars().any(|c| c.is_ascii_digit())
        {
            break;
        }
        if cancelled() {
            return Ok(());
        }
        let Some((y, height)) = row_rect(line) else {
            continue;
        };
        let (prefix, suffix) = (stray_prefix(&original), stray_suffix(&original));
        if prefix + suffix > 0 {
            let full = crop.crop(PixelRect {
                x: 0,
                y,
                width: crop.width(),
                height,
            })?;
            for blank in [15.0, 30.0] {
                let Some((data, width, rows, format)) =
                    blanked_row(&full, (blank * scale).round() as u32)
                else {
                    break;
                };
                let image = ImageView::new(
                    width,
                    rows,
                    width as usize * format.bytes_per_pixel(),
                    format,
                    &data,
                )?;
                let retry = engine.recognize_text(&OcrRequest {
                    image,
                    layout: Layout::SingleLine,
                    charset: Charset::Any,
                    max_choices: 0,
                })?;
                if cancelled() {
                    return Ok(());
                }
                if let [replacement] = retry.lines.as_slice()
                    && replacement.confidence >= 0.90
                    && safe_glyph_replacement(&original, &row_text(replacement), prefix, suffix)
                {
                    line.words = replacement.words.clone();
                    line.confidence = replacement.confidence;
                    break;
                }
            }
        }
        if line.confidence >= 0.90 || crop.width() <= inset.saturating_mul(2) {
            continue;
        }
        let current = row_text(line);
        if current.trim().is_empty() {
            continue;
        }
        let row = crop.crop(PixelRect {
            x: inset,
            y,
            width: crop.width() - inset * 2,
            height,
        })?;
        let retry = engine.recognize_text(&OcrRequest {
            image: row,
            layout: Layout::SingleLine,
            charset: Charset::Any,
            max_choices: 0,
        })?;
        if let [replacement] = retry.lines.as_slice()
            && replacement.confidence >= 0.90
            && row_text(replacement) == current
        {
            line.words = replacement.words.clone();
            line.confidence = replacement.confidence;
        }
    }
    Ok(())
}

/// Join a descender-tail sliver band to its nearest neighbour; a band too far from any line stays
/// unmatched and reports false. Leaves `groups` unchanged unless there are more bands than lines.
pub(super) fn merge_descender_slivers(
    groups: &mut Vec<(u32, u32)>,
    lines: usize,
    scale: f64,
) -> bool {
    // A descender tail can form its own short band when only a few ink pixels reach the row
    // minimum. Join such a sliver to its nearest neighbour across a small gap; every OCR line must
    // still own exactly one band, so a printed row without a line stays unmatched.
    if groups.len() > lines && groups.len() >= 2 {
        let mut heights: Vec<u32> = groups.iter().map(|&(top, bottom)| bottom - top).collect();
        heights.sort_unstable();
        let median = heights[heights.len() / 2];
        let max_gap = (8.0 * scale).round() as u32;
        let slivers = |g: &[(u32, u32)]| {
            g.iter()
                .position(|&(top, bottom)| f64::from(bottom - top) < f64::from(median) * 0.4)
        };
        while groups.len() > 1
            && let Some(i) = slivers(groups)
        {
            let before = (i > 0).then(|| groups[i].0 - groups[i - 1].1);
            let after = (i + 1 < groups.len()).then(|| groups[i + 1].0 - groups[i].1);
            let target = match (before, after) {
                (Some(b), Some(a)) if b <= a => i - 1,
                (Some(_), Some(_)) | (None, Some(_)) => i + 1,
                (Some(_), None) => i - 1,
                (None, None) => break,
            };
            let gap = before.into_iter().chain(after).min().unwrap_or(u32::MAX);
            if gap > max_gap {
                // Too far from either line: keep it as an unmatched band: the card is not complete.
                return false;
            }
            let merged = (
                groups[i].0.min(groups[target].0),
                groups[i].1.max(groups[target].1),
            );
            groups[target] = merged;
            groups.remove(i);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ornament_glyph_rereads_only_remove_the_detected_glyphs() {
        for (text, prefix, suffix) in [
            ("NDamage1", 1, 1),
            ("•Damage1", 1, 1),
            ("dx1.7 Damage", 1, 0),
            ("d+112.1%Finisher", 1, 0),
            ("1+80.7%*cold", 1, 0),
            ("x1.7 Damage to Grineer", 0, 0),
            ("+112.1% Finisher", 0, 0),
            ("Ether Daggers Exi-", 0, 0),
            ("...fortitor.", 0, 0),
            ("Damage", 0, 0),
        ] {
            assert_eq!(
                (stray_prefix(text), stray_suffix(text)),
                (prefix, suffix),
                "{text}"
            );
        }
        assert!(safe_glyph_replacement("NDamage1", "Damage", 1, 1));
        assert!(safe_glyph_replacement(
            "d+112.1%Finisher",
            "+112.1% Finisher",
            1,
            0
        ));
        assert!(!safe_glyph_replacement("NDamage1", "Damag", 1, 1));
        assert!(!safe_glyph_replacement("NDamage1", "Heat", 1, 1));
        assert!(!safe_glyph_replacement(
            "d+112.1%Finisher",
            "+112.2%Finisher",
            1,
            0
        ));
        assert!(!safe_glyph_replacement("Damage", "Damage", 0, 0));
    }
}
