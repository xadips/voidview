//! Conservative second reads of uncertain values on one measured printed row.

use recognize::{Charset, ImageView, Layout, OcrEngine, OcrOutput, OcrRequest, riven_preview};
use riven::{RivenExport, Unit, cycle, stat_name};

#[path = "riven_preview_label.rs"]
pub(super) mod label;
#[path = "riven_preview_weak_rows.rs"]
mod weak;

enum Retry {
    Multiplier(String, String),
    WeakRow,
}

/// A cancelled reread invalidates the whole observation; OCR errors leave its original text.
pub(super) fn repair_unless(
    frame: &ImageView<'_>,
    located: &riven_preview::Located,
    mut output: OcrOutput,
    engine: &mut dyn OcrEngine,
    export: Option<&RivenExport>,
    cancelled: impl Fn() -> bool,
) -> Option<OcrOutput> {
    let Some(data) = export else {
        return (!cancelled()).then_some(output);
    };
    output = retry_wrapped_title(frame, located, output, engine, &cancelled)?;
    // A Riven has at most four stats. Share that retry budget with the label-only pass.
    let mut attempts = 0;
    for (index, line) in output.lines.iter_mut().enumerate() {
        let target = if let Some((token, label)) = retry_candidate(line, data) {
            Retry::Multiplier(token, label)
        } else if weak::candidate(line) {
            Retry::WeakRow
        } else {
            continue;
        };
        let rect = match &target {
            Retry::Multiplier(..) => riven_preview::single_band_rect(frame, located, line),
            Retry::WeakRow => weak::crop(frame, located, line),
        };
        let Some(rect) = rect else { continue };
        if cancelled() {
            return None;
        }
        if index > 0
            && let Retry::Multiplier(token, _) = &target
            && let Some(number) = faction_zero_confusable(token)
        {
            line.words[0].text = number;
            line.words[0].symbols.clear();
            continue;
        }
        if attempts == 4 {
            continue;
        }
        let Ok(image) = frame.crop(rect) else {
            continue;
        };
        attempts += 1;
        let reread = engine.recognize_text(&OcrRequest {
            image,
            layout: Layout::SingleLine,
            charset: Charset::Any,
            max_choices: 0,
        });
        if cancelled() {
            return None;
        }
        if let Ok(ref reread) = reread
            && apply_retry(line, &target, reread, rect, data)
        {
            continue;
        }
        // A confident conflicting native read must not be superseded. A weak
        // alternative can only be promoted if the scaled read agrees with it.
        let native_text = reread
            .as_ref()
            .ok()
            .filter(|read| !read.is_empty())
            .map(OcrOutput::text);
        if let Ok(ref read) = reread
            && native_text
                .as_ref()
                .is_some_and(|text| compact(text) != compact(&line_text(line)))
            && read.lines.iter().all(|line| {
                (0.90..=1.0).contains(&line.confidence)
                    && line
                        .words
                        .iter()
                        .all(|word| (0.90..=1.0).contains(&word.confidence))
            })
        {
            continue;
        }
        let Some(scaled) = recognize::image::upscale::rgb_lanczos_2x(&image) else {
            continue;
        };
        if cancelled() {
            return None;
        }
        let reread = engine.recognize_text(&OcrRequest {
            image: scaled.view(),
            layout: Layout::SingleLine,
            charset: Charset::Any,
            max_choices: 0,
        });
        if cancelled() {
            return None;
        }
        if let Ok(reread) = reread {
            if let Some(native) = native_text
                && compact(&native) != compact(&line_text(line))
                && compact(&native) != compact(&reread.text())
            {
                continue;
            }
            let scaled_rect = recognize::PixelRect {
                x: 0,
                y: 0,
                width: rect.width * 2,
                height: rect.height * 2,
            };
            apply_retry(line, &target, &reread, scaled_rect, data);
        }
    }
    label::repair_lines(&mut output.lines, data);
    retry_inline_damage_labels(
        frame,
        located,
        &mut output.lines,
        engine,
        data,
        attempts,
        &cancelled,
    )?;
    (!cancelled()).then_some(output)
}

fn retry_inline_damage_labels(
    frame: &ImageView<'_>,
    located: &riven_preview::Located,
    lines: &mut [recognize::OcrLine],
    engine: &mut dyn OcrEngine,
    data: &RivenExport,
    mut attempts: usize,
    cancelled: &impl Fn() -> bool,
) -> Option<()> {
    for line in lines {
        if attempts == 4 {
            break;
        }
        let Some((observed, name)) = label::unresolved_inline_damage(line, data) else {
            continue;
        };
        let Some(rect) = riven_preview::inline_icon_label_rect(frame, located, line) else {
            continue;
        };
        let Ok(image) = frame.crop(rect) else {
            continue;
        };
        if cancelled() {
            return None;
        }
        attempts += 1;
        let reread = engine.recognize_text(&OcrRequest {
            image,
            layout: Layout::SingleLine,
            charset: Charset::Any,
            max_choices: 0,
        });
        if cancelled() {
            return None;
        }
        if let Ok(reread) = reread
            && let [fresh] = reread.lines.as_slice()
            && let [word] = fresh.words.as_slice()
            && (0.90..=1.0).contains(&fresh.confidence)
            && (0.90..=1.0).contains(&word.confidence)
            && in_crop(rect, fresh.bbox)
            && in_crop(rect, word.bbox)
            && (word.text.eq_ignore_ascii_case(&observed) || word.text.eq_ignore_ascii_case(&name))
        {
            let area = located.regions.text;
            line.words[1] = recognize::OcrWord {
                text: name,
                confidence: word.confidence,
                bbox: recognize::PixelRect {
                    x: rect.x - area.x + word.bbox.x,
                    y: rect.y - area.y + word.bbox.y,
                    ..word.bbox
                },
                symbols: Vec::new(),
            };
            line.words.truncate(2);
        }
    }
    Some(())
}

fn apply_retry(
    line: &mut recognize::OcrLine,
    target: &Retry,
    reread: &OcrOutput,
    rect: recognize::PixelRect,
    data: &RivenExport,
) -> bool {
    match target {
        Retry::Multiplier(token, label) => {
            if let Some((text, confidence)) = accepted_token(reread, token, label, rect) {
                line.words[0].text = text;
                line.words[0].confidence = confidence;
                line.words[0].symbols.clear();
                true
            } else {
                false
            }
        }
        Retry::WeakRow => weak::accept(line, reread, rect, data),
    }
}

fn line_text(line: &recognize::OcrLine) -> String {
    line.words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn compact(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

// A weak detector fragment can overlap a confident wrapped suffix. Reread only
// that measured ink band and discard the fragment only if the suffix agrees.
fn retry_wrapped_title(
    frame: &ImageView<'_>,
    located: &riven_preview::Located,
    mut output: OcrOutput,
    engine: &mut dyn OcrEngine,
    cancelled: &impl Fn() -> bool,
) -> Option<OcrOutput> {
    let [first, artifact, suffix, ..] = output.lines.as_slice() else {
        return Some(output);
    };
    if !first
        .words
        .last()
        .is_some_and(|word| word.text.ends_with('-'))
        || !(0.0..0.80).contains(&artifact.confidence)
        || artifact.words.len() != 1
        || !(0.0..0.80).contains(&artifact.words[0].confidence)
        || artifact.words[0].text.is_empty()
        || artifact.words[0].text.len() > 3
        || !artifact.words[0]
            .text
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.')
        || suffix.words.len() != 1
        || !(0.90..=1.0).contains(&suffix.confidence)
        || !(0.90..=1.0).contains(&suffix.words[0].confidence)
        || suffix.words[0].text.is_empty()
        || !suffix.words[0].text.chars().all(|c| c.is_ascii_lowercase())
    {
        return Some(output);
    }
    let Some(rect) = riven_preview::single_band_rect(frame, located, suffix) else {
        return Some(output);
    };
    let Ok(image) = frame.crop(rect) else {
        return Some(output);
    };
    if cancelled() {
        return None;
    }
    let reread = engine.recognize_text(&OcrRequest {
        image,
        layout: Layout::SingleLine,
        charset: Charset::Any,
        max_choices: 0,
    });
    if cancelled() {
        return None;
    }
    if let Ok(reread) = reread
        && reread.lines.len() == 1
        && (0.90..=1.0).contains(&reread.lines[0].confidence)
        && reread
            .text()
            .trim()
            .eq_ignore_ascii_case(&suffix.words[0].text)
    {
        let mut candidate = output.clone();
        candidate.lines.remove(1);
        if riven_preview::complete_card(frame, located, &candidate)
            && candidate.lines.iter().skip(1).all(|line| {
                line.words
                    .iter()
                    .all(|word| (0.90..=1.0).contains(&word.confidence))
            })
        {
            output = candidate;
        }
    }
    Some(output)
}

fn retry_candidate(line: &recognize::OcrLine, data: &RivenExport) -> Option<(String, String)> {
    if !(0.90..=1.0).contains(&line.confidence) || line.words.len() < 2 {
        return None;
    }
    let number = &line.words[0];
    if !(0.0..=1.0).contains(&number.confidence)
        || line.words[1..]
            .iter()
            .any(|word| !(0.90..=1.0).contains(&word.confidence))
        || !malformed_token(&number.text)
    {
        return None;
    }
    let label = line.words[1..]
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let known = data.classes.iter().any(|(class, bases)| {
        bases.iter().any(|(tag, base)| {
            tag.contains("FactionDamage")
                && base.unit == Unit::Multiplier
                && stat_name(tag, class.is_melee()).eq_ignore_ascii_case(&label)
        })
    });
    known.then(|| (number.text.clone(), label))
}

// A faction multiplier below one uses an exact x0.dd shape. The OCR letter
// O can only occupy the leading integer digit in that printed format.
fn faction_zero_confusable(token: &str) -> Option<String> {
    let [prefix @ (b'x' | b'X'), b'O' | b'o', b'.', first, second] = token.as_bytes() else {
        return None;
    };
    (first.is_ascii_digit() && second.is_ascii_digit() && (*first != b'0' || *second != b'0')).then(
        || {
            format!(
                "{}0.{}{}",
                char::from(*prefix),
                char::from(*first),
                char::from(*second)
            )
        },
    )
}

fn malformed_token(token: &str) -> bool {
    let Some(rest) = token.strip_prefix(['x', 'X']) else {
        return false;
    };
    let mut unknown = 0;
    let mut digits = 0;
    let mut decimals = 0;
    for c in rest.chars() {
        if c.is_ascii_digit() {
            digits += 1;
        } else if c == '.' {
            decimals += 1;
        } else if c.is_ascii_alphabetic() {
            unknown += 1;
        } else {
            return false;
        }
    }
    unknown == 1 && digits >= 2 && decimals == 1 && !rest.ends_with('.')
}

fn accepted_token(
    reread: &OcrOutput,
    original: &str,
    label: &str,
    crop: recognize::PixelRect,
) -> Option<(String, f32)> {
    if reread.lines.len() != 1 {
        return None;
    }
    let line = &reread.lines[0];
    if !(0.90..=1.0).contains(&line.confidence)
        || !in_crop(crop, line.bbox)
        || line.words.len() < 2
        || line
            .words
            .iter()
            .any(|word| !(0.90..=1.0).contains(&word.confidence) || !in_crop(crop, word.bbox))
    {
        return None;
    }
    let number = &line.words[0];
    let actual_label = line.words[1..]
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if !actual_label.eq_ignore_ascii_case(label) {
        return None;
    }
    let before: Vec<_> = original.chars().collect();
    let after: Vec<_> = number.text.chars().collect();
    if before.len() != after.len()
        || before.first() != after.first()
        || !before.iter().zip(&after).enumerate().all(|(i, (&a, &b))| {
            i == 0
                || if a.is_ascii_alphabetic() {
                    b.is_ascii_digit()
                } else {
                    a == b
                }
        })
    {
        return None;
    }
    let parsed = cycle::parse_stats(&reread.text());
    if !matches!(parsed.as_slice(), [stat] if stat.unit == Unit::Multiplier && stat.name.eq_ignore_ascii_case(label))
        || cycle::has_unread_stat(&reread.text())
    {
        return None;
    }
    Some((number.text.clone(), number.confidence))
}

fn in_crop(crop: recognize::PixelRect, bbox: recognize::PixelRect) -> bool {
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
}
