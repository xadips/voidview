use super::*;

/// Apply the same evidence checks to a measured cycle slot. All retry rectangles stay inside
/// that slot, and its independent cycle coverage remains authoritative.
#[cfg(test)]
pub(crate) fn repair_cycle_slot_unless(
    frame: &ImageView<'_>,
    observation: recognize::riven::SlotObservation,
    engine: &mut dyn OcrEngine,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    slot: usize,
    cancelled: impl Fn() -> bool,
) -> Option<recognize::riven::Current> {
    repair_cycle_slot_output_unless(frame, observation, engine, export, catalog, slot, cancelled)
        .map(|(card, _)| card)
}

/// As [`repair_cycle_slot_unless`], also returning the repaired OCR lines with their boxes so a
/// caller can account for each printed row.
pub(crate) fn repair_cycle_slot_output_unless(
    frame: &ImageView<'_>,
    observation: recognize::riven::SlotObservation,
    engine: &mut dyn OcrEngine,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    slot: usize,
    cancelled: impl Fn() -> bool,
) -> Option<(recognize::riven::Current, recognize::OcrOutput)> {
    let region = observation.region;
    let located = riven_preview::Located {
        regions: riven_preview::Regions {
            text: region,
            rank: region,
        },
        fingerprint: riven_preview::Fingerprint {
            text: Vec::new(),
            rank: observation.rank,
        },
        rank: observation.rank,
    };
    let side = riven_preview::SideLabels::default();
    let original = observation.output;
    let repaired = retry_cycle_wrapped_stat(
        frame,
        &located,
        original.clone(),
        engine,
        export,
        slot,
        &cancelled,
    )?;
    let text = retry::repair_unless(frame, &located, repaired, engine, export, &cancelled)?;
    let text = retry_cycle_stat_edge(frame, &located, text, engine, export, slot, &cancelled)?;
    let text = cycle_title_bands(
        frame,
        &located,
        text,
        engine,
        (export, catalog),
        slot,
        &cancelled,
    )?;
    let text = tight_title::repair_unless(
        frame,
        &located,
        text,
        engine,
        export,
        (&side, catalog),
        &cancelled,
    )?;
    let text = digit_retry::repair_unless(
        frame,
        &located,
        text,
        engine,
        export,
        (&side, catalog),
        &cancelled,
    )?;
    // Never let a cleaner reread remove a visible signed row from the initial observation.
    let signed_count = |output: &recognize::OcrOutput| {
        output
            .text()
            .lines()
            .filter(|line| signed_row(line))
            .count()
    };
    let lost_row = signed_count(&text) < signed_count(&original);
    let text = if lost_row { original } else { text };
    let crop = frame.crop(region).ok()?;
    Some((
        recognize::riven::Current {
            complete: !lost_row && recognize::riven::complete_card(&crop, &text, slot),
            text: text.text(),
            rank: observation.rank,
        },
        text,
    ))
}

fn signed_row(text: &str) -> bool {
    let text = text.trim_start();
    if text.starts_with(['+', '-']) {
        return true;
    }
    let Some(number) = text.strip_prefix(['x', 'X']) else {
        return false;
    };
    let number = number
        .trim_start()
        .strip_prefix('.')
        .unwrap_or(number.trim_start());
    number.starts_with(|character: char| character.is_ascii_digit())
}

fn cycle_body_start(output: &recognize::OcrOutput) -> Option<usize> {
    output
        .lines
        .iter()
        .position(|line| signed_row(&line_text(line)))
}

fn cycle_title_bands(
    frame: &ImageView<'_>,
    located: &riven_preview::Located,
    mut output: recognize::OcrOutput,
    engine: &mut dyn OcrEngine,
    context: (
        Option<&RivenExport>,
        Option<&warframe_acquisition::CatalogIndex>,
    ),
    slot: usize,
    cancelled: &impl Fn() -> bool,
) -> Option<recognize::OcrOutput> {
    let (export, catalog) = context;
    let Some(data) = export.filter(|data| data.is_usable() && !data.affixes.is_empty()) else {
        return Some(output);
    };
    let Some(body) = cycle_body_start(&output) else {
        return Some(output);
    };
    if !(1..=2).contains(&body) || output.lines.len() < body + 2 {
        return Some(output);
    }
    let side = riven_preview::SideLabels::default();
    let read_title = |lines: &[recognize::OcrLine]| {
        lines
            .iter()
            .map(line_text)
            .collect::<Vec<_>>()
            .join("\n")
            .replace("-\n", "-")
            .replace('\n', " ")
    };
    let original_title = read_title(&output.lines[..body]);
    if let Some((_, weapon, count)) = identity::preview_weapon_prefix(data, &original_title, &side)
    {
        let suffix = original_title
            .split_whitespace()
            .skip(count)
            .collect::<Vec<_>>()
            .join(" ");
        if identity::known_affix_with_class(data, &suffix, &weapon.category, None) {
            return Some(output);
        }
    }
    let area = located.regions.text;
    let mut lines = Vec::new();
    for old in &output.lines[..body] {
        if cancelled() {
            return None;
        }
        let line = reread_cycle_band(frame, area, old, slot, engine);
        if cancelled() {
            return None;
        }
        let Some(line) = line else {
            return Some(output);
        };
        lines.push(line);
    }
    let title = read_title(&lines);
    let Some((path, weapon, count)) = identity::preview_weapon_prefix(data, &title, &side) else {
        return Some(output);
    };
    let Some((_, class)) = identity::find_with_side(data, &title, catalog, &side) else {
        return Some(output);
    };
    let name = title
        .split_whitespace()
        .take(count)
        .collect::<Vec<_>>()
        .join(" ");
    let suffix = title
        .split_whitespace()
        .skip(count)
        .collect::<Vec<_>>()
        .join(" ");
    if !name.eq_ignore_ascii_case(&weapon.name)
        || !identity::known_affix_with_class(data, &suffix, &weapon.category, Some(class))
    {
        return Some(output);
    }
    if identity::preview_weapon_prefix(data, &original_title, &side)
        .is_some_and(|(existing, _, _)| existing != path)
    {
        return Some(output);
    }
    output.lines.splice(..body, lines);
    Some(output)
}

fn line_text(line: &recognize::OcrLine) -> String {
    line.words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

// A border glyph can be recognized with high confidence even though the row is otherwise
// correct. Only a clipped reread that independently preserves the exact printed value and
// exported label can remove the additional glyph.
fn retry_cycle_stat_edge(
    frame: &ImageView<'_>,
    located: &riven_preview::Located,
    mut output: recognize::OcrOutput,
    engine: &mut dyn OcrEngine,
    export: Option<&RivenExport>,
    slot: usize,
    cancelled: &impl Fn() -> bool,
) -> Option<recognize::OcrOutput> {
    let Some(data) = export else {
        return Some(output);
    };
    let area = located.regions.text;
    for line in &mut output.lines {
        let text = line_text(line);
        let Some(edge) = text
            .chars()
            .last()
            .filter(|c| (!c.is_ascii() && c.is_alphabetic()) || c.is_ascii_digit())
        else {
            continue;
        };
        let expected = text[..text.len() - edge.len_utf8()].trim_end();
        if !signed_row(expected) {
            continue;
        }
        let stats = riven::cycle::parse_stats(expected);
        let [stat] = stats.as_slice() else { continue };
        let known_label = data.classes.iter().any(|(class, bases)| {
            bases.iter().any(|(tag, base)| {
                base.unit == stat.unit
                    && riven::stat_name(tag, class.is_melee()).eq_ignore_ascii_case(&stat.name)
            })
        });
        if !known_label {
            continue;
        }
        if cancelled() {
            return None;
        }
        let reread = reread_cycle_band(frame, area, line, slot, engine);
        if cancelled() {
            return None;
        }
        if let Some(fresh) = reread
            && same_cycle_row(&line_text(&fresh), expected)
        {
            line.words = fresh.words;
            line.confidence = fresh.confidence;
        }
        break;
    }
    Some(output)
}

fn same_cycle_row(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    let (Some((left_number, left_label)), Some((right_number, right_label))) =
        (left.split_once('%'), right.split_once('%'))
    else {
        return false;
    };
    left_number == right_number && left_label.trim_start() == right_label.trim_start()
}

fn reread_cycle_band(
    frame: &ImageView<'_>,
    area: recognize::PixelRect,
    old: &recognize::OcrLine,
    slot: usize,
    engine: &mut dyn OcrEngine,
) -> Option<recognize::OcrLine> {
    let rect = cycle_measured_row_rect(frame, area, old, slot)?;
    let image = frame.crop(rect).ok()?;
    let result = engine
        .recognize_text(&recognize::OcrRequest {
            image,
            layout: recognize::Layout::SingleLine,
            charset: recognize::Charset::Any,
            max_choices: 0,
        })
        .ok()?;
    let [line] = result.lines.as_slice() else {
        return None;
    };
    if !(0.90..=1.0).contains(&line.confidence)
        || line.words.is_empty()
        || line
            .words
            .iter()
            .any(|w| !(0.90..=1.0).contains(&w.confidence))
    {
        return None;
    }
    let top = rect.y - area.y;
    let left = rect.x - area.x;
    let mut line = line.clone();
    line.bbox.x += left;
    line.bbox.y += top;
    for word in &mut line.words {
        word.bbox.x += left;
        word.bbox.y += top;
    }
    Some(line)
}

fn cycle_measured_row_rect(
    frame: &ImageView<'_>,
    area: recognize::PixelRect,
    line: &recognize::OcrLine,
    slot: usize,
) -> Option<recognize::PixelRect> {
    let inset = (u64::from(frame.width()) * [40_u64, 50, 90][slot] / 2560) as u32;
    let crop = frame.crop(area).ok()?;
    let bpp = frame.format().bytes_per_pixel();
    if bpp < 3 || line.bbox.height == 0 || area.width <= inset * 2 {
        return None;
    }
    let scale = frame.width() as f64 / 2560.0;
    let min_row = (8.0 * scale).round().max(4.0) as usize;
    let (red, rg, bg) = if slot == 1 {
        (140, 30, 60)
    } else {
        (60, 15, 30)
    };
    let ink = |x: u32, y: u32| {
        let row = crop.row(y);
        let at = x as usize * bpp;
        let (r, g, b) = (row[at], row[at + 1], row[at + 2]);
        r > red && r.saturating_sub(g) > rg && b.saturating_sub(g) > bg
    };
    let mut groups = Vec::new();
    let mut begin = None;
    for y in 0..=area.height {
        let active = y < area.height
            && (inset..area.width - inset)
                .filter(|x| ink(*x, y))
                .take(min_row)
                .count()
                >= min_row;
        if active && begin.is_none() {
            begin = Some(y);
        }
        if !active
            && let Some(start) = begin.take()
            && y - start >= (5.0 * scale).round().max(3.0) as u32
        {
            groups.push((start, y));
        }
    }
    let mid = line.bbox.y + line.bbox.height / 2;
    let (top, bottom) = groups
        .into_iter()
        .find(|(top, bottom)| *top <= mid && mid <= *bottom)?;
    let columns = (inset..area.width - inset)
        .filter(|&x| (top..bottom).filter(|&y| ink(x, y)).take(2).count() >= 2)
        .collect::<Vec<_>>();
    let pad = (6.0 * scale).round().max(1.0) as u32;
    let left = columns.first()?.saturating_sub(pad).max(inset);
    let right = columns
        .last()?
        .saturating_add(1 + pad)
        .min(area.width - inset);
    let top = top.saturating_sub(pad);
    let bottom = bottom.saturating_add(pad).min(area.height);
    Some(recognize::PixelRect {
        x: area.x + left,
        y: area.y + top,
        width: right - left,
        height: bottom - top,
    })
}

// A card edge can corrupt both halves of a wrapped label. Reread their
// measured band together, and retain the original value and all other rows.
fn retry_cycle_wrapped_stat(
    frame: &ImageView<'_>,
    located: &riven_preview::Located,
    mut output: recognize::OcrOutput,
    engine: &mut dyn OcrEngine,
    export: Option<&RivenExport>,
    slot: usize,
    cancelled: &impl Fn() -> bool,
) -> Option<recognize::OcrOutput> {
    let Some(data) = export else {
        return Some(output);
    };
    let area = located.regions.text;
    let inset_base = *[70u32, 50, 90].get(slot)?;
    let base_width = *[380u32, 450, 420].get(slot)?;
    let inset = (u64::from(inset_base) * u64::from(area.width) / u64::from(base_width)) as u32;
    if area.width <= inset * 2 {
        return Some(output);
    }
    let mut attempts = 0;
    for i in 0..output.lines.len().saturating_sub(1) {
        if attempts == 2 {
            break;
        }
        let first = &output.lines[i];
        let next = &output.lines[i + 1];
        let first_text = first
            .words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let next_text = next
            .words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let Some((number, label)) = first_text.split_once('%') else {
            continue;
        };
        let suffix = next_text.strip_suffix('1').unwrap_or(&next_text);
        if !number.starts_with(['+', '-'])
            || first
                .words
                .first()
                .is_none_or(|word| !(0.90..=1.0).contains(&word.confidence))
            || (next_text != suffix && next.confidence >= 0.90)
            || !(0.0..=1.0).contains(&first.confidence)
            || !(0.0..=1.0).contains(&next.confidence)
            || first
                .words
                .iter()
                .chain(&next.words)
                .any(|word| !(0.0..=1.0).contains(&word.confidence))
            || suffix.is_empty()
            || !suffix.chars().all(|c| c.is_alphabetic() || c == ' ')
            || label.trim().is_empty()
            || first.bbox.y >= next.bbox.y
            || first.bbox.y.saturating_add(first.bbox.height) < next.bbox.y.saturating_sub(4)
        {
            continue;
        }
        let observed = format!("{} {}", label.trim(), suffix);
        if !plausible_wrapped_label(data, &observed, next_text != suffix) {
            continue;
        }
        let y = first.bbox.y.saturating_sub(3);
        let bottom = next
            .bbox
            .y
            .saturating_add(next.bbox.height)
            .saturating_add(1)
            .min(area.height);
        if bottom <= y || first.bbox.y >= area.height {
            continue;
        }
        let rect = recognize::PixelRect {
            x: area.x + inset,
            y: area.y + y,
            width: area.width - 2 * inset,
            height: bottom - y,
        };
        let Ok(image) = frame.crop(rect) else {
            continue;
        };
        if cancelled() {
            return None;
        }
        attempts += 1;
        let reread = engine.recognize_text(&recognize::OcrRequest {
            image,
            layout: recognize::Layout::Block,
            charset: recognize::Charset::Any,
            max_choices: 0,
        });
        if cancelled() {
            return None;
        }
        let Ok(read) = reread else { continue };
        if !accept_wrapped_stat(&first_text, &next_text, &read, rect, data) {
            continue;
        }
        for (original, fresh) in output.lines[i..=i + 1].iter_mut().zip(read.lines) {
            original.words = fresh
                .words
                .into_iter()
                .map(|mut word| {
                    word.bbox.x += rect.x - area.x;
                    word.bbox.y += rect.y - area.y;
                    word
                })
                .collect();
            original.confidence = fresh.confidence;
        }
        break;
    }
    Some(output)
}

fn plausible_wrapped_label(data: &RivenExport, observed: &str, trailing_artifact: bool) -> bool {
    let names: std::collections::BTreeSet<_> = data
        .classes
        .iter()
        .flat_map(|(class, bases)| {
            bases
                .iter()
                .filter(|(_, base)| base.unit == riven::Unit::Percent)
                .map(|(tag, _)| riven::stat_name(tag, class.is_melee()))
        })
        .filter(|name| {
            observed.eq_ignore_ascii_case(name)
                || retry::label::one_letter_edit(observed, name)
                || retry::label::non_ascii_letter_edit(observed, name)
        })
        .collect();
    names.len() == 1
        && (trailing_artifact || !names.iter().any(|name| name.eq_ignore_ascii_case(observed)))
}

fn accept_wrapped_stat(
    first: &str,
    continuation: &str,
    read: &recognize::OcrOutput,
    rect: recognize::PixelRect,
    data: &RivenExport,
) -> bool {
    let [a, b] = read.lines.as_slice() else {
        return false;
    };
    let valid_box = |bbox: recognize::PixelRect| {
        bbox.width > 0
            && bbox.height > 0
            && bbox
                .x
                .checked_add(bbox.width)
                .is_some_and(|x| x <= rect.width)
            && bbox
                .y
                .checked_add(bbox.height)
                .is_some_and(|y| y <= rect.height)
    };
    if a.bbox.y >= b.bbox.y
        || [a, b].iter().any(|line| {
            !(0.90..=1.0).contains(&line.confidence)
                || !valid_box(line.bbox)
                || line.words.is_empty()
                || line
                    .words
                    .iter()
                    .any(|word| !(0.90..=1.0).contains(&word.confidence) || !valid_box(word.bbox))
        })
    {
        return false;
    }
    let fresh_first = a
        .words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let fresh_next = b
        .words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let (Some((old_num, old_label)), Some((new_num, new_label))) =
        (first.split_once('%'), fresh_first.split_once('%'))
    else {
        return false;
    };
    if old_num != new_num {
        return false;
    }
    let continuation = continuation.strip_suffix('1').unwrap_or(continuation);
    let observed = format!("{} {}", old_label.trim(), continuation);
    let expected = format!("{} {}", new_label.trim(), fresh_next);
    if !observed.eq_ignore_ascii_case(&expected)
        && !retry::label::one_letter_edit(&observed, &expected)
        && !retry::label::non_ascii_letter_edit(&observed, &expected)
    {
        return false;
    }
    let stats = riven::cycle::parse_stats(&read.text());
    let [stat] = stats.as_slice() else {
        return false;
    };
    if stat.unit != riven::Unit::Percent || riven::cycle::has_unread_stat(&read.text()) {
        return false;
    }
    let names: std::collections::BTreeSet<_> = data
        .classes
        .iter()
        .flat_map(|(class, bases)| {
            bases
                .iter()
                .filter(|(_, base)| base.unit == stat.unit)
                .map(|(tag, _)| riven::stat_name(tag, class.is_melee()))
        })
        .filter(|name| name.eq_ignore_ascii_case(&stat.name))
        .collect();
    names.len() == 1
}

#[cfg(test)]
mod tests {
    use super::signed_row;

    #[test]
    fn edge_reread_requires_exact_numeric_and_label_evidence() {
        assert!(super::same_cycle_row("+77.8%Zoom", "+77.8% Zoom"));
        assert!(!super::same_cycle_row("+77.9%Zoom", "+77.8% Zoom"));
        assert!(!super::same_cycle_row("+77.80% Zoom", "+77.8% Zoom"));
        assert!(!super::same_cycle_row("-77.8% Zoom", "+77.8% Zoom"));
        assert!(!super::same_cycle_row("+77.8%Zoom1", "+77.8% Zoom"));
        assert!(!super::same_cycle_row("+7 7.8% Zoom", "+77.8% Zoom"));
        assert!(!super::same_cycle_row("+77.8% Zoo m", "+77.8% Zoom"));
        assert!(!super::same_cycle_row("+77.8% Zoom", "+77.8 % Zoom"));
    }

    #[test]
    fn row_prefix_distinguishes_xoris_title_from_multiplier() {
        for title in ["Xoris", "Xoris Visi", "Xhaka", "x"] {
            assert!(!signed_row(title), "{title}");
        }
        for row in [
            "+100% Damage",
            "-10% Zoom",
            "x1.7 Damage",
            "X 0.71 Damage",
            "x.7 Damage",
        ] {
            assert!(signed_row(row), "{row}");
        }
    }
    #[test]
    fn wrapped_reread_requires_conserved_value_and_unique_label() {
        use recognize::{OcrLine, OcrOutput, OcrWord, PixelRect};
        use riven::{Base, RivenClass, RivenExport, Unit};
        use std::{collections::BTreeMap, time::Duration};
        let bbox = PixelRect {
            x: 1,
            y: 1,
            width: 20,
            height: 10,
        };
        let row = |text: &str| OcrLine {
            words: text
                .split(' ')
                .map(|text| OcrWord {
                    text: text.into(),
                    confidence: 0.98,
                    bbox,
                    symbols: vec![],
                })
                .collect(),
            confidence: 0.98,
            bbox,
        };
        let mut read = OcrOutput {
            lines: vec![row("+63% Heavy Attack"), row("Efficiency")],
            elapsed: Duration::ZERO,
        };
        read.lines[1].bbox.y = 20;
        let data = RivenExport {
            classes: BTreeMap::from([(
                RivenClass::Melee,
                BTreeMap::from([(
                    "WeaponMeleeComboEfficiencyMod".into(),
                    Base {
                        value: 1.0,
                        unit: Unit::Percent,
                        reverse: false,
                    },
                )]),
            )]),
            ..Default::default()
        };
        let mut ambiguous = data.clone();
        ambiguous
            .classes
            .get_mut(&RivenClass::Melee)
            .unwrap()
            .insert(
                "HeavyAttacksEfficiency".into(),
                Base {
                    value: 1.0,
                    unit: Unit::Percent,
                    reverse: false,
                },
            );
        assert!(!super::plausible_wrapped_label(
            &ambiguous,
            "Heavy AttackA Efficiency",
            false
        ));
        let crop = PixelRect {
            x: 0,
            y: 0,
            width: 350,
            height: 78,
        };
        assert!(super::accept_wrapped_stat(
            "+63% Heavy Áttack",
            "Efficiency1",
            &read,
            crop,
            &data
        ));
        assert!(super::accept_wrapped_stat(
            "+63%Heavy AttackA",
            "Efficiency",
            &read,
            crop,
            &data
        ));
        assert!(!super::accept_wrapped_stat(
            "+68% Heavy Áttack",
            "Efficiency1",
            &read,
            crop,
            &data
        ));
        assert!(!super::accept_wrapped_stat(
            "+63% Heavy Áttack",
            "Efficiencx1",
            &read,
            crop,
            &data
        ));
        read.lines[1].confidence = 0.89;
        assert!(!super::accept_wrapped_stat(
            "+63% Heavy Áttack",
            "Efficiency1",
            &read,
            crop,
            &data
        ));
    }
}
