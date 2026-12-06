//! Pixel-backed filtering and retry geometry for a located Riven preview.

use super::{Located, complete_card, covers, ink_groups, purple_ink};
use crate::{ImageView, OcrLine, OcrOutput, PixelRect};

/// Remove short, weak OCR artifacts only when none of their boxes intersects a measured
/// printed band and the remaining confident detections account for every printed band.
/// Signed, decimal, or percent-looking text remains evidence of a possibly unread stat.
pub fn remove_off_band_noise(
    frame: &ImageView<'_>,
    located: &Located,
    output: OcrOutput,
) -> OcrOutput {
    let Some(groups) = ink_groups(frame, located) else {
        return output;
    };
    if groups.len() < 3 {
        return output;
    }
    let mut filtered = output.clone();
    filtered
        .lines
        .retain(|line| !weak_noise(line, located.regions.text, &groups));
    remove_leading_artifact(&mut filtered, located.regions.text, &groups);
    remove_wrapped_title_artifact(&mut filtered, located.regions.text);
    if filtered.lines.len() == output.lines.len()
        || !complete_card(frame, located, &filtered)
        || filtered.lines.iter().any(|line| {
            line.words.is_empty()
                || line
                    .words
                    .iter()
                    .any(|word| !(0.90..=1.0).contains(&word.confidence))
        })
    {
        output
    } else {
        filtered
    }
}

// A weak detector can graze the start of the first band where the
// artwork meets the title. Require the real title to cover that band and
// leave the full-card coverage and confidence checks to the caller.
fn remove_leading_artifact(output: &mut OcrOutput, area: PixelRect, groups: &[(u32, u32)]) {
    let ([artifact, title, ..], [first, ..]) = (output.lines.as_slice(), groups) else {
        return;
    };
    let [word] = artifact.words.as_slice() else {
        return;
    };
    if (0.0..0.80).contains(&artifact.confidence)
        && (0.0..0.80).contains(&word.confidence)
        && word.text.starts_with(['/', ':', '.'])
        && word
            .text
            .chars()
            .all(|c| c.is_ascii_alphabetic() || matches!(c, '/' | ':' | '.' | '-'))
        && [artifact.bbox, word.bbox].into_iter().all(|bbox| {
            valid_box(bbox, area) && bbox.y + bbox.height < first.0 + (first.1 - first.0) / 2
        })
        && title
            .words
            .first()
            .is_some_and(|word| word.text.chars().next().is_some_and(char::is_alphabetic))
        && covers(*first, title)
    {
        output.lines.remove(0);
    }
}

// Detectors can emit a weak overlapping fragment between the two strong rows
// of a hyphenated title. A signed or numeric fragment can be a stat and is
// never removed. The caller still requires every printed band and every other
// word to be covered confidently after the removal.
fn remove_wrapped_title_artifact(output: &mut OcrOutput, area: PixelRect) {
    let [first, artifact, continuation, body, ..] = output.lines.as_slice() else {
        return;
    };
    let ends_hyphen = first
        .words
        .last()
        .is_some_and(|word| word.text.ends_with('-'));
    let continuation = continuation.words.len() == 1
        && continuation.words[0]
            .text
            .chars()
            .all(|c| c.is_ascii_lowercase())
        && !continuation.words[0].text.is_empty();
    let signed_body = body
        .words
        .first()
        .is_some_and(|word| word.text.starts_with(['+', '-', 'x', 'X']));
    let weak_fragment = (0.0..0.80).contains(&artifact.confidence)
        && !artifact.words.is_empty()
        && artifact.words.iter().all(|word| {
            (0.0..0.80).contains(&word.confidence)
                && !word.text.is_empty()
                && word
                    .text
                    .chars()
                    .all(|c| c.is_ascii_alphabetic() || c == '.')
                && valid_box(word.bbox, area)
        })
        && valid_box(artifact.bbox, area);
    let overlaps = |a: PixelRect, b: PixelRect| {
        a.y < b.y.saturating_add(b.height) && b.y < a.y.saturating_add(a.height)
    };
    if ends_hyphen
        && continuation
        && signed_body
        && weak_fragment
        && (overlaps(first.bbox, artifact.bbox) || overlaps(artifact.bbox, output.lines[2].bbox))
    {
        output.lines.remove(1);
    }
}

fn weak_noise(line: &OcrLine, text: PixelRect, groups: &[(u32, u32)]) -> bool {
    if !(0.0..0.80).contains(&line.confidence) || line.words.len() != 1 {
        return false;
    }
    let word = &line.words[0];
    if !(0.0..0.80).contains(&word.confidence)
        || word.text.is_empty()
        || word.text.chars().count() > 4
        || !word.text.chars().all(|c| c.is_ascii_alphanumeric())
        || word.text.starts_with(['x', 'X'])
        || !valid_box(line.bbox, text)
        || !valid_box(word.bbox, text)
    {
        return false;
    }
    groups.iter().all(|&(top, bottom)| {
        [line.bbox, word.bbox]
            .iter()
            .all(|rect| bottom <= rect.y || top >= rect.y + rect.height)
    })
}

fn valid_box(rect: PixelRect, area: PixelRect) -> bool {
    rect.width > 0
        && rect.height > 0
        && rect
            .x
            .checked_add(rect.width)
            .is_some_and(|x| x <= area.width)
        && rect
            .y
            .checked_add(rect.height)
            .is_some_and(|y| y <= area.height)
}

/// Bound a reread to the one ink band covered by this original OCR row. Use the original
/// row's full width and a tiny vertical margin, without admitting neighboring ink bands.
pub fn single_band_rect(
    frame: &ImageView<'_>,
    located: &Located,
    line: &OcrLine,
) -> Option<PixelRect> {
    let area = located.regions.text;
    if !valid_box(line.bbox, area) {
        return None;
    }
    let groups = ink_groups(frame, located)?;
    let matched = groups
        .iter()
        .filter(|&&group| covers(group, line))
        .collect::<Vec<_>>();
    if matched.len() != 1 {
        return None;
    }
    let padding = (frame.width() * 2 / 2560).max(1);
    let top = line.bbox.y.saturating_sub(padding);
    let bottom = (line.bbox.y + line.bbox.height + padding).min(area.height);
    if groups
        .iter()
        .filter(|&&(start, end)| end > top && start < bottom)
        .count()
        != 1
    {
        return None;
    }
    Some(PixelRect {
        x: area.x,
        y: area.y + top,
        width: area.width,
        height: bottom - top,
    })
}

/// Locate the text after an isolated icon-sized component on a measured stat band.
pub fn inline_icon_label_rect(
    frame: &ImageView<'_>,
    located: &Located,
    line: &OcrLine,
) -> Option<PixelRect> {
    let band = single_band_rect(frame, located, line)?;
    let number = line.words.first()?.bbox;
    if !valid_box(number, located.regions.text)
        || number.x < line.bbox.x
        || number.x + number.width > line.bbox.x + line.bbox.width
        || number.y < line.bbox.y
        || number.y + number.height > line.bbox.y + line.bbox.height
    {
        return None;
    }
    let pixels = frame.crop(band).ok()?;
    let bpp = pixels.format().bytes_per_pixel();
    if bpp < 3 {
        return None;
    }
    let gap = (frame.width() * 6 / 2560).max(3);
    let minimum_ink = (frame.width() * 2 / 2560).max(1) as usize;
    let number_end = number.x + number.width;
    let start = number_end.saturating_sub(gap);
    let columns = (start..band.width)
        .map(|x| {
            let i = x as usize * bpp;
            (0..band.height)
                .filter(|&y| pixels.row(y)[i..i + 3].iter().any(|&value| value >= 110))
                .take(minimum_ink)
                .count()
                == minimum_ink
        })
        .collect::<Vec<_>>();
    let gap = gap as usize;
    let blank = |xs: &[bool]| !xs.iter().any(|&ink| ink);
    // Find the word gap at the numeric box edge and the next word gap.
    let first_gap = columns.windows(gap).take(2 * gap).position(blank)?;
    let icon_start = first_gap + gap + columns[first_gap + gap..].iter().position(|&ink| ink)?;
    let icon_width = columns[icon_start..].windows(gap).position(blank)?;
    if !(gap / 2..=band.height as usize).contains(&icon_width) {
        return None;
    }
    let second_gap = icon_start + icon_width;
    let label_start = second_gap + gap + columns[second_gap + gap..].iter().position(|&ink| ink)?;
    let left = start + ((second_gap + label_start) / 2) as u32;
    Some(PixelRect {
        x: band.x + left,
        width: band.width - left,
        ..band
    })
}

/// Find a single unrecognized title band when all remaining printed bands are independently read.
/// Return its crop and the number of weak preceding detections to discard.
pub fn missing_title_band(
    frame: &ImageView<'_>,
    located: &Located,
    output: &OcrOutput,
) -> Option<(PixelRect, usize)> {
    let groups = ink_groups(frame, located)?;
    if groups.len() < 3 {
        return None;
    }
    let body_count = groups.len() - 1;
    let prefix = output.lines.len().checked_sub(body_count)?;
    if !super::body_covered(&output.lines[prefix..], &groups[1..]) {
        return None;
    }
    let area = located.regions.text;
    for line in &output.lines[..prefix] {
        if !(0.0..0.90).contains(&line.confidence)
            || line.words.is_empty()
            || !valid_box(line.bbox, area)
            || line.bbox.y.saturating_add(line.bbox.height) > groups[1].0
            || line.words.iter().any(|word| {
                !(0.0..0.90).contains(&word.confidence)
                    || !valid_box(word.bbox, area)
                    || word.text.starts_with(['+', '-', 'x', 'X'])
                    || word.text.contains('%')
                    || word.text.chars().any(|c| c.is_ascii_digit())
            })
        {
            return None;
        }
    }
    let margin = (frame.width() * 5 / 2560).max(2);
    let top = groups[0].0.saturating_sub(margin);
    let bottom = groups[0]
        .1
        .saturating_add(margin)
        .min(groups[1].0)
        .min(area.height);
    (bottom > top).then_some((
        PixelRect {
            x: area.x,
            y: area.y + top,
            width: area.width,
            height: bottom - top,
        },
        prefix,
    ))
}

/// Tight original-pixel title crops and the first body line index. Only return
/// crops when every body band is independently aligned with an OCR line.
pub fn tight_title_bands(
    frame: &ImageView<'_>,
    located: &Located,
    output: &OcrOutput,
) -> Option<(Vec<PixelRect>, usize)> {
    let groups = ink_groups(frame, located)?;
    let (count, prefix) = title_boundary(&groups, output)?;
    let rects = (0..count)
        .map(|index| tight_band_rect(frame, located, &groups, index))
        .collect::<Option<Vec<_>>>()?;
    Some((rects, prefix))
}

fn title_boundary(groups: &[(u32, u32)], output: &OcrOutput) -> Option<(usize, usize)> {
    let mut found = None;
    for count in 1..=2 {
        if groups.len() < count + 2 {
            continue;
        }
        let body_count = groups.len() - count;
        let Some(prefix) = output.lines.len().checked_sub(body_count) else {
            continue;
        };
        if !title_body_aligned(&output.lines[prefix..], &groups[count..]) {
            continue;
        }
        let title = &output.lines[..prefix];
        let boundary = groups[count].0;
        let safe_title = |line: &crate::OcrLine| {
            !line.words.is_empty()
                && line.bbox.height > 0
                && line.bbox.y.saturating_add(line.bbox.height) <= boundary
                && line.words.iter().all(|word| {
                    let t = word.text.trim();
                    !t.starts_with(['+', '-'])
                        && !t.contains('%')
                        && !(t.starts_with(['x', 'X'])
                            && t.chars().nth(1).is_some_and(|c| c.is_ascii_digit()))
                })
        };
        if !title.iter().all(safe_title) || !title.iter().any(|line| covers(groups[0], line)) {
            continue;
        }
        if count == 2 {
            // Require distinct, independently located text observations: a title
            // and affix can occupy separate bands with or without a hyphen.
            let distinct = title.iter().enumerate().any(|(i, first)| {
                covers(groups[0], first)
                    && !covers(groups[1], first)
                    && first
                        .words
                        .iter()
                        .any(|w| w.text.chars().any(|c| c.is_ascii_alphabetic()))
                    && title.iter().enumerate().any(|(j, second)| {
                        i != j
                            && covers(groups[1], second)
                            && !covers(groups[0], second)
                            && second
                                .words
                                .iter()
                                .any(|w| w.text.chars().any(|c| c.is_ascii_alphabetic()))
                    })
            });
            if !distinct {
                continue;
            }
        }
        if found.is_some() {
            return None;
        }
        found = Some((count, prefix));
    }
    found
}

// Crop eligibility needs physical row alignment, not an accepted OCR reading.
// The caller still applies the ordinary confidence and stat-validation gates.
fn title_body_aligned(body: &[OcrLine], groups: &[(u32, u32)]) -> bool {
    body.len() >= 2
        && body.len() == groups.len()
        && body.first().is_some_and(|line| {
            line.words
                .first()
                .is_some_and(|word| word.text.trim_start().starts_with(['+', '-', 'x', 'X']))
                && line.words.iter().enumerate().any(|(i, word)| {
                    word.text
                        .chars()
                        .skip(usize::from(i == 0))
                        .any(|ch| ch.is_ascii_alphabetic())
                })
        })
        && body.iter().enumerate().all(|(index, line)| {
            !line.words.is_empty()
                && line.bbox.height > 0
                && covers(groups[index], line)
                && groups
                    .iter()
                    .enumerate()
                    .all(|(other, &group)| other == index || !covers(group, line))
        })
}

fn tight_band_rect(
    frame: &ImageView<'_>,
    located: &Located,
    groups: &[(u32, u32)],
    index: usize,
) -> Option<PixelRect> {
    let area = located.regions.text;
    let panel = frame.crop(area).ok()?;
    let bpp = frame.format().bytes_per_pixel();
    if bpp < 3 {
        return None;
    }
    let scale = |n: u32| (u64::from(n) * u64::from(frame.width()) / 2560) as u32;
    let pad = scale(8).max(1);
    let min_column = scale(2).max(1) as usize;
    let (top, bottom) = groups[index];
    let has_ink = |x: u32| {
        (top..bottom)
            .filter(|&y| {
                let row = panel.row(y);
                let i = x as usize * bpp;
                purple_ink(row[i], row[i + 1], row[i + 2])
            })
            .count()
            >= min_column
    };
    let left = (0..panel.width()).find(|&x| has_ink(x))?;
    let right = (0..panel.width()).rev().find(|&x| has_ink(x))?;
    let x = left.saturating_sub(pad);
    let x2 = right
        .saturating_add(1)
        .saturating_add(pad)
        .min(panel.width());
    let lower = if index == 0 {
        0
    } else {
        (groups[index - 1].1 + top) / 2
    };
    let upper = (bottom + groups[index + 1].0) / 2;
    let y = top.saturating_sub(pad).max(lower);
    let y2 = bottom.saturating_add(pad).min(upper).min(panel.height());
    if x2 <= x || y2 <= y {
        return None;
    }
    Some(PixelRect {
        x: area.x + x,
        y: area.y + y,
        width: x2 - x,
        height: y2 - y,
    })
}
