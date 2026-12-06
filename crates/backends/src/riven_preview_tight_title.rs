//! Reread an uncertain preview title using the visible text's tighter bounds.

use super::identity;
use recognize::{Charset, ImageView, Layout, OcrEngine, OcrOutput, OcrRequest, riven_preview};
use riven::RivenExport;

pub(super) fn repair_unless(
    frame: &ImageView<'_>,
    located: &riven_preview::Located,
    output: OcrOutput,
    engine: &mut dyn OcrEngine,
    export: Option<&RivenExport>,
    context: (
        &riven_preview::SideLabels,
        Option<&warframe_acquisition::CatalogIndex>,
    ),
    cancelled: impl Fn() -> bool,
) -> Option<OcrOutput> {
    if cancelled() {
        return None;
    }
    let Some(data) = export.filter(|data| data.is_usable() && !data.affixes.is_empty()) else {
        return Some(output);
    };
    let (side, catalog) = context;
    let mut observed_title = output
        .lines
        .first()
        .map(|line| {
            line.words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    for boundary in identity::joined_title_boundaries(data, &observed_title, side)
        .into_iter()
        .rev()
    {
        observed_title.insert(boundary, ' ');
    }
    let original = identity::preview_weapon_prefix(data, &observed_title, side);
    let mut protected_suffix = None;
    if let Some((_, weapon, count)) = original {
        let mut suffix = observed_title
            .split_whitespace()
            .skip(count)
            .collect::<Vec<_>>()
            .join(" ");
        if suffix.ends_with('-')
            && let Some(line) = output.lines.get(1)
            && let [word] = line.words.as_slice()
            && word.text.chars().all(|c| c.is_ascii_alphabetic())
        {
            suffix.push_str(&word.text.to_ascii_lowercase());
        }
        if identity::known_affix_with_class(
            data,
            &suffix,
            affix_category(weapon, side),
            identity::card_type(side),
        ) {
            let title_rows = if observed_title.ends_with('-') { 2 } else { 1 };
            if output.lines.iter().take(title_rows).all(|line| {
                (0.90..=1.0).contains(&line.confidence)
                    && line
                        .words
                        .iter()
                        .all(|word| (0.90..=1.0).contains(&word.confidence))
            }) {
                return Some(output);
            }
            protected_suffix = Some(suffix);
        }
    }
    let Some((rects, prefix)) = riven_preview::tight_title_bands(frame, located, &output) else {
        return Some(output);
    };
    if !(1..=2).contains(&rects.len()) || prefix > output.lines.len() {
        return Some(output);
    }
    let Some(mut lines) = read_title_bands(frame, located, rects, engine, &cancelled)? else {
        return Some(output);
    };
    let Some(title) = join_title_lines(&mut lines) else {
        return Some(output);
    };
    let Some((path, weapon, count)) = identity::preview_weapon_prefix(data, &title, side) else {
        return Some(output);
    };
    let weapon_name = title
        .split_whitespace()
        .take(count)
        .collect::<Vec<_>>()
        .join(" ");
    let suffix = title
        .split_whitespace()
        .skip(count)
        .collect::<Vec<_>>()
        .join(" ");
    if protected_suffix
        .as_ref()
        .is_some_and(|existing| !existing.eq_ignore_ascii_case(&suffix))
    {
        return Some(output);
    }
    let Some((_, resolved_class)) = identity::find_with_side(data, &title, catalog, side) else {
        return Some(output);
    };
    if !weapon_name.eq_ignore_ascii_case(&weapon.name)
        || !identity::known_affix_with_class(
            data,
            &suffix,
            affix_category(weapon, side),
            Some(resolved_class),
        )
        || !identity::side_agrees(data, &title, side)
    {
        return Some(output);
    }
    if original.is_some_and(|(original_path, _, _)| original_path != path) {
        return Some(output);
    }
    if conflicts_with_observed(
        data,
        side,
        (&output, &observed_title, prefix),
        (&lines, weapon, count, &suffix, resolved_class),
    ) {
        return Some(output);
    }
    let mut repaired = output;
    repaired.lines.splice(..prefix, lines);
    Some(repaired)
}

fn join_title_lines(lines: &mut [recognize::OcrLine]) -> Option<String> {
    let mut title = lines[0]
        .words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(continuation) = lines.get_mut(1) {
        let [word] = continuation.words.as_mut_slice() else {
            return None;
        };
        if word.text.is_empty()
            || !word
                .text
                .chars()
                .all(|c| c.is_ascii_alphabetic() || c == '-')
        {
            return None;
        }
        if title.ends_with('-') {
            word.text.make_ascii_lowercase();
        } else {
            title.push(' ');
        }
        title.push_str(&word.text);
    }
    Some(title)
}

fn read_title_bands(
    frame: &ImageView<'_>,
    located: &riven_preview::Located,
    rects: Vec<recognize::PixelRect>,
    engine: &mut dyn OcrEngine,
    cancelled: &impl Fn() -> bool,
) -> Option<Option<Vec<recognize::OcrLine>>> {
    let mut lines = Vec::with_capacity(rects.len());
    for rect in rects {
        let Ok(image) = frame.crop(rect) else {
            return Some(None);
        };
        let read = engine.recognize_text(&OcrRequest {
            image,
            layout: Layout::SingleLine,
            charset: Charset::Any,
            max_choices: 0,
        });
        if cancelled() {
            return None;
        }
        let Ok(read) = read else { return Some(None) };
        let mut results = read.lines.into_iter();
        let Some(mut line) = results.next() else {
            return Some(None);
        };
        if results.next().is_some() {
            return Some(None);
        }
        if !(0.90..=1.0).contains(&line.confidence)
            || line.words.is_empty()
            || line
                .words
                .iter()
                .any(|word| !(0.90..=1.0).contains(&word.confidence))
        {
            return Some(None);
        }
        let dx = rect.x - located.regions.text.x;
        let dy = rect.y - located.regions.text.y;
        line.bbox.x += dx;
        line.bbox.y += dy;
        for word in &mut line.words {
            word.bbox.x += dx;
            word.bbox.y += dy;
        }
        lines.push(line);
    }
    Some(Some(lines))
}

fn conflicts_with_observed(
    data: &RivenExport,
    side: &riven_preview::SideLabels,
    observed: (&OcrOutput, &str, usize),
    candidate: (
        &[recognize::OcrLine],
        &riven::Weapon,
        usize,
        &str,
        riven::RivenClass,
    ),
) -> bool {
    let (output, observed_title, prefix) = observed;
    let (lines, weapon, count, suffix, resolved_class) = candidate;
    if prefix == 2
        && let Some(old) = output.lines.get(1)
        && let [word] = old.words.as_slice()
        && (0.90..=1.0).contains(&word.confidence)
        && lines
            .get(1)
            .is_none_or(|line| !line.words[0].text.eq_ignore_ascii_case(&word.text))
    {
        let old_first_suffix = observed_title
            .split_whitespace()
            .skip(count)
            .collect::<Vec<_>>()
            .join(" ");
        let old_full = format!("{}{}", old_first_suffix, word.text.to_ascii_lowercase());
        if !old_first_suffix.ends_with('-')
            || identity::known_affix_with_class(
                data,
                &old_full,
                affix_category(weapon, side),
                Some(resolved_class),
            )
            || !unique_confusable_affix(
                data,
                &old_full.to_ascii_lowercase(),
                suffix,
                affix_category(weapon, side),
                Some(resolved_class),
            )
        {
            return true;
        }
    }
    // A confident previously read title fragment constrains the new affix. For a wrapped
    // title the first physical row contains only its leading portion.
    if let Some(first) = output.lines.first()
        && let Some((_, _, original_count)) = identity::preview_weapon_prefix(
            data,
            &first
                .words
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            side,
        )
    {
        let observed = first
            .words
            .iter()
            .skip(original_count)
            .filter(|word| (0.90..=1.0).contains(&word.confidence))
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join("");
        if !observed.is_empty() {
            let observed = observed.to_ascii_lowercase();
            let candidate = suffix.to_ascii_lowercase();
            let compared = candidate
                .chars()
                .take(observed.chars().count())
                .collect::<String>();
            if !agrees_with_read(&observed, &compared)
                || (recognize::matching::edit_distance(&observed, &compared) > 1
                    && (observed.len() != candidate.len()
                        || !unique_confusable_affix(
                            data,
                            &observed,
                            suffix,
                            affix_category(weapon, side),
                            Some(resolved_class),
                        )))
            {
                return true;
            }
        }
    }
    false
}

// A complete weapon-only or invalid-affix observation may retry at the
// existing bounded cadence once naming data arrives.
pub(super) fn unresolved_affix(
    best: &super::Preview,
    data: &RivenExport,
    side: &riven_preview::SideLabels,
) -> bool {
    if !data.is_usable() || data.affixes.is_empty() {
        return false;
    }
    let Some((_, weapon, count)) = identity::preview_weapon_prefix(data, &best.title, side) else {
        return false;
    };
    let suffix = best
        .title
        .split_whitespace()
        .skip(count)
        .collect::<Vec<_>>()
        .join(" ");
    !identity::known_affix_with_class(
        data,
        &suffix,
        affix_category(weapon, side),
        identity::card_type(side),
    )
}

// A verified full title may improve a cached weapon-only result only when the
// complete card's rank and every stat remain identical.
pub(super) fn improves_cached(
    best: &super::Preview,
    candidate: &super::Preview,
    export: Option<&RivenExport>,
    side: &riven_preview::SideLabels,
    title_repaired: bool,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> bool {
    let Some(data) = export else { return false };
    let unchanged = best
        .stats
        .iter()
        .map(|stat| &stat.text)
        .eq(candidate.stats.iter().map(|stat| &stat.text));
    let mut new_rows = candidate.stats.iter();
    let strict_superset = !best.complete
        && candidate.stats.len() > best.stats.len()
        && best
            .stats
            .iter()
            .all(|old| new_rows.by_ref().any(|new| old.text == new.text));
    if !candidate.complete || best.rank != candidate.rank || !(unchanged || strict_superset) {
        return false;
    }
    let Some((old_path, weapon, count)) = identity::preview_weapon_prefix(data, &best.title, side)
    else {
        return false;
    };
    let old_name = best
        .title
        .split_whitespace()
        .take(count)
        .collect::<Vec<_>>()
        .join(" ");
    let old_suffix = best
        .title
        .split_whitespace()
        .skip(count)
        .collect::<Vec<_>>()
        .join(" ");
    if !old_name.eq_ignore_ascii_case(&weapon.name) {
        return false;
    }
    let Some((new_path, _, _)) = identity::preview_weapon_prefix(data, &candidate.title, side)
    else {
        return false;
    };
    let suffix = candidate
        .title
        .split_whitespace()
        .skip(count)
        .collect::<Vec<_>>()
        .join(" ");
    let Some((_, resolved_class)) = identity::find_with_side(data, &candidate.title, catalog, side)
    else {
        return false;
    };
    let candidate_name = candidate
        .title
        .split_whitespace()
        .take(count)
        .collect::<Vec<_>>()
        .join(" ");
    let old_lower = old_suffix.to_ascii_lowercase();
    let candidate_lower = suffix.to_ascii_lowercase();
    let compared = candidate_lower
        .chars()
        .take(old_lower.chars().count())
        .collect::<String>();
    let compatible = agrees_with_read(&old_lower, &compared)
        && (old_lower.ends_with('-')
            || recognize::matching::edit_distance(&old_lower, &compared) <= 1
            || unique_confusable_affix(
                data,
                &old_lower,
                &suffix,
                affix_category(weapon, side),
                Some(resolved_class),
            ));
    let old_is_weak = old_suffix.is_empty()
        || (title_repaired
            && !identity::known_affix_with_class(
                data,
                &old_suffix,
                affix_category(weapon, side),
                Some(resolved_class),
            )
            && compatible);
    old_is_weak
        && candidate_name.eq_ignore_ascii_case(&weapon.name)
        && old_path == new_path
        && identity::side_agrees(data, &candidate.title, side)
        && identity::known_affix_with_class(
            data,
            &suffix,
            affix_category(weapon, side),
            Some(resolved_class),
        )
}

// Confusable letter pairs are accepted only alongside the exact exported
// affix and a fresh, confident title read. Never use these to replace a
// previously valid exported affix.
fn agrees_with_read(observed: &str, candidate: &str) -> bool {
    if recognize::matching::edit_distance(observed, candidate) <= 1 {
        return true;
    }
    let normalize = |text: &str| {
        text.chars()
            .map(|c| match c {
                'l' => 'i',
                'q' => 'g',
                _ => c,
            })
            .collect::<String>()
    };
    normalize(observed) == normalize(candidate)
}

// The public export labels some Zaw strikes as Pistols. Every caller gets
// this weapon from preview_weapon_prefix, which requires an exact same-frame
// strike and Zaw label before it resolves a modular component.
fn affix_category<'a>(weapon: &'a riven::Weapon, side: &riven_preview::SideLabels) -> &'a str {
    if identity::card_type(side) == Some(riven::RivenClass::Zaw) {
        "Melee"
    } else {
        &weapon.category
    }
}

// Enumerate only the small set of possible OCR confusions. A replacement is
// safe only if exactly one candidate is present in the relevant export class.
fn unique_confusable_affix(
    data: &RivenExport,
    observed: &str,
    candidate: &str,
    category: &str,
    class: Option<riven::RivenClass>,
) -> bool {
    let mut variants = vec![String::new()];
    for c in observed.chars() {
        let choices: &[char] = match c {
            'i' | 'l' => &['i', 'l'],
            'g' | 'q' => &['g', 'q'],
            _ => std::slice::from_ref(&c),
        };
        if variants.len() * choices.len() > 256 {
            return false;
        }
        variants = variants
            .into_iter()
            .flat_map(|prefix| {
                choices.iter().map(move |choice| {
                    let mut s = prefix.clone();
                    s.push(*choice);
                    s
                })
            })
            .collect();
    }
    let mut matched = variants.into_iter().filter_map(|mut value| {
        value.get_mut(..1)?.make_ascii_uppercase();
        identity::known_affix_with_class(data, &value, category, class).then_some(value)
    });
    matched
        .next()
        .is_some_and(|value| value.eq_ignore_ascii_case(candidate))
        && matched.next().is_none()
}

pub(super) fn improved_weapon_observation(
    best: &super::Preview,
    candidate: &super::Preview,
    old_text: Option<&str>,
    new_text: &str,
    export: Option<&RivenExport>,
) -> bool {
    let Some((old_text, data)) = old_text.zip(export) else {
        return false;
    };
    if super::super::riven_overlay::exact_weapon_prefix(data, old_text)
        || (!super::super::riven_overlay::exact_weapon_prefix(data, new_text)
            && old_text != new_text)
        || !candidate.complete
        || best.rank != candidate.rank
        || !best
            .stats
            .iter()
            .map(|row| &row.text)
            .eq(candidate.stats.iter().map(|row| &row.text))
    {
        return false;
    }
    match (
        super::super::riven_overlay::identified_weapon(data, old_text),
        super::super::riven_overlay::identified_weapon(data, new_text),
    ) {
        (Some((old, _)), Some((new, _))) => {
            old == new && (best.title != candidate.title || old_text != new_text)
        }
        _ => false,
    }
}
