//! Independently reread a weak signed row without inferring its printed number.

use std::collections::BTreeSet;

use super::label;
use recognize::{ImageView, OcrLine, OcrOutput, PixelRect, riven_preview};
use riven::{RivenExport, cycle, cycle::PrintedStat, stat_name};

pub(super) fn candidate(line: &OcrLine) -> bool {
    let weak = !(0.90..=1.0).contains(&line.confidence)
        || line
            .words
            .iter()
            .any(|word| !(0.90..=1.0).contains(&word.confidence));
    weak && (0.50..=1.0).contains(&line.confidence)
        && line
            .words
            .iter()
            .all(|word| (0.50..=1.0).contains(&word.confidence))
        && parsed(&line_text(line)).is_some()
}

pub(super) fn crop(
    frame: &ImageView<'_>,
    located: &riven_preview::Located,
    line: &OcrLine,
) -> Option<PixelRect> {
    let band = riven_preview::single_band_rect(frame, located, line)?;
    let width = located.regions.text.width;
    let mut left = width;
    let mut right = 0;
    let row_bottom = line.bbox.y.checked_add(line.bbox.height)?;
    for word in &line.words {
        if word.bbox.width == 0 || word.bbox.height == 0 {
            return None;
        }
        let end = word.bbox.x.checked_add(word.bbox.width)?;
        if end > width
            || word.bbox.y < line.bbox.y
            || word.bbox.y.checked_add(word.bbox.height)? > row_bottom
            || row_bottom > located.regions.text.height
        {
            return None;
        }
        left = left.min(word.bbox.x);
        right = right.max(end);
    }
    if right <= left {
        return None;
    }
    let padding = (frame.width() * 8 / 2560).max(1);
    left = left.saturating_sub(padding);
    right = right.saturating_add(padding).min(width);
    Some(PixelRect {
        x: band.x + left,
        y: band.y,
        width: right - left,
        height: band.height,
    })
}

pub(super) fn accept(
    line: &mut OcrLine,
    reread: &OcrOutput,
    crop: PixelRect,
    data: &RivenExport,
) -> bool {
    let [fresh] = reread.lines.as_slice() else {
        return false;
    };
    let within = |bbox: PixelRect| {
        bbox.width > 0
            && bbox.height > 0
            && bbox
                .x
                .checked_add(bbox.width)
                .is_some_and(|right| right <= crop.width)
            && bbox
                .y
                .checked_add(bbox.height)
                .is_some_and(|bottom| bottom <= crop.height)
    };
    if !(0.90..=1.0).contains(&fresh.confidence)
        || fresh.words.is_empty()
        || !within(fresh.bbox)
        || fresh
            .words
            .iter()
            .any(|word| !(0.90..=1.0).contains(&word.confidence) || !within(word.bbox))
    {
        return false;
    }
    let original = line_text(line);
    let replacement = line_text(fresh);
    let Some((before, old_prefix)) = parsed(&original) else {
        return false;
    };
    let Some((after, new_prefix)) = parsed(&replacement) else {
        return false;
    };
    if old_prefix != new_prefix
        || before.unit != after.unit
        || !near_label(&before.name, &after.name)
        || !known_unique(data, &after)
    {
        return false;
    }
    // Keep the original image geometry. Only the independently reread row text
    // and confidence are promoted; the exact numeric prefix has not changed.
    let confidence = fresh
        .words
        .iter()
        .fold(fresh.confidence, |confidence, word| {
            confidence.min(word.confidence)
        });
    line.words[0].text = replacement;
    line.words[0].confidence = confidence;
    line.words[0].symbols.clear();
    line.words.truncate(1);
    line.confidence = confidence;
    true
}

fn line_text(line: &OcrLine) -> String {
    line.words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn parsed(text: &str) -> Option<(PrintedStat, String)> {
    if !text.starts_with(['+', '-', 'x', 'X']) || text.lines().count() != 1 {
        return None;
    }
    // A weak label can contain a misread digit, but the original numeric
    // prefix must parse and agree exactly with a reread of a known label.
    let stats = cycle::parse_stats(text);
    let stat = match stats.as_slice() {
        [stat] => stat.clone(),
        _ => label::stat_with_leading_confusable(text)?,
    };
    let prefix = text.strip_suffix(&stat.name)?.trim().to_owned();
    Some((stat, prefix))
}

fn compact(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

fn known_unique(data: &RivenExport, stat: &PrintedStat) -> bool {
    let target = compact(&stat.name);
    let matches: BTreeSet<_> = data
        .classes
        .iter()
        .flat_map(|(class, bases)| {
            bases
                .iter()
                .filter(|(_, base)| base.unit == stat.unit)
                .map(|(tag, _)| stat_name(tag, class.is_melee()))
        })
        .filter(|name| compact(name) == target)
        .collect();
    matches.len() == 1
}

// Only accept a consistent label or one character of disagreement. A short
// confident reread must identify a unique exported stat, not a guessed name.
fn near_label(before: &str, after: &str) -> bool {
    let a = compact(before);
    let b = compact(after);
    a == b || label::one_letter_edit(&a, &b)
}
