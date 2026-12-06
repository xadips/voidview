//! Same-frame optional evidence for the Riven preview identity and class.

use super::Preview;
use recognize::riven_preview;
use riven::RivenExport;

// Accept an uncertain continuation only when the exact weapon and exported
// affix fragments corroborate the observed letters. OCR commonly capitalizes
// the first letter of a wrapped lowercase row.
pub(super) fn recover_verified_wrapped_title(
    output: &recognize::OcrOutput,
    title_rows: usize,
    export: Option<&RivenExport>,
    side: &riven_preview::SideLabels,
) -> Option<String> {
    if title_rows != 2 {
        return None;
    }
    let data = export.filter(|data| data.is_usable())?;
    let first = output.lines.first()?;
    if !(0.90..=1.0).contains(&first.confidence)
        || first
            .words
            .iter()
            .any(|word| !(0.90..=1.0).contains(&word.confidence))
    {
        return None;
    }
    let title = first
        .words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if !title.ends_with('-')
        || !crate::riven_overlay::exact_weapon_prefix(data, &title)
        || !side_agrees(data, &title, side)
    {
        return None;
    }
    let (_, weapon, count) = preview_weapon_prefix(data, &title, side)?;
    let first_suffix = title
        .split_whitespace()
        .skip(count)
        .collect::<Vec<_>>()
        .join(" ");
    let continuation = output.lines.get(1)?;
    if !(0.85..=1.0).contains(&continuation.confidence) || continuation.words.len() != 1 {
        return None;
    }
    let word = &continuation.words[0];
    if !(0.85..=1.0).contains(&word.confidence)
        || word.text.is_empty()
        || !word
            .text
            .chars()
            .enumerate()
            .all(|(i, c)| c.is_ascii_lowercase() || (i == 0 && c.is_ascii_uppercase()))
    {
        return None;
    }
    let suffix = format!("{}{}", first_suffix, word.text.to_ascii_lowercase());
    if !known_affix_with_class(data, &suffix, &weapon.category, card_type(side)) {
        return None;
    }
    let mut result = format!("{} {suffix}", weapon.name);
    for line in &output.lines[title_rows..] {
        result.push('\n');
        result.push_str(
            &line
                .words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    Some(result)
}

// A confidently read weapon and its independent FITS IN label can establish
// the identity of a fully covered card when only the inline affix is weak.
pub(super) fn discard_weak_inline_affix(
    data: &RivenExport,
    side: &riven_preview::SideLabels,
    title: &mut recognize::OcrLine,
) -> bool {
    let Some(weapon) = exact_side_weapon(data, side) else {
        return false;
    };
    let count = weapon.name.split_whitespace().count();
    let Some((prefix, [affix])) = title.words.split_at_checked(count) else {
        return false;
    };
    if !(0.50..0.90).contains(&affix.confidence)
        || affix.text.len() < 2
        || !affix.text.as_bytes()[0].is_ascii_alphabetic()
        || affix.text.ends_with('-')
        || !affix
            .text
            .bytes()
            .all(|c| c.is_ascii_alphabetic() || c == b'-')
        || !prefix
            .iter()
            .zip(weapon.name.split_whitespace())
            .all(|(word, expected)| {
                (0.90..=1.0).contains(&word.confidence) && word.text.eq_ignore_ascii_case(expected)
            })
    {
        return false;
    }
    let observed = title
        .words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if !preview_weapon_prefix(data, &observed, side)
        .is_some_and(|(_, resolved, _)| std::ptr::eq(resolved, weapon))
    {
        return false;
    }
    title.words.truncate(count);
    true
}

// Keep the independently verified weapon and every body row when the suffix is
// uncertain. Never invent a suffix.
pub(super) fn recover_ambiguous_title(
    output: &recognize::OcrOutput,
    title_rows: usize,
    export: Option<&RivenExport>,
    side: &riven_preview::SideLabels,
) -> Option<String> {
    let first = output.lines.first()?;
    let title = first
        .words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let data = export.filter(|data| data.is_usable())?;
    if !side_agrees(data, &title, side)
        || (title_rows == 1
            && title.ends_with('-')
            && !crate::riven_overlay::exact_weapon_prefix(data, &title)
            && modular_component(data, side).is_none())
    {
        return None;
    }
    let (_, weapon, count) = preview_weapon_prefix(data, &title, side)?;
    let prefix_len = title
        .split_whitespace()
        .take(count)
        .collect::<Vec<_>>()
        .join(" ")
        .len();
    if title.get(prefix_len..)?.trim().is_empty() {
        return None;
    }
    let mut consumed = 0;
    let mut weak_weapon = None;
    for word in &first.words {
        if consumed < prefix_len
            && !(0.90..=1.0).contains(&word.confidence)
            && weak_weapon.replace(word.confidence).is_some()
        {
            return None;
        }
        consumed += word.text.len() + 1;
    }
    if consumed <= prefix_len {
        return None;
    }
    let mut result = weapon.name.clone();
    if let Some(confidence) = weak_weapon {
        // The title still has to identify a unique export family. A separately
        // read FITS IN label can corroborate one weak word in that weapon name.
        if title_rows != 1
            || title.ends_with('-')
            || !(0.85..0.90).contains(&confidence)
            || exact_side_weapon(data, side).is_none()
            || !side_agrees(data, &title, side)
        {
            return None;
        }
        if let [suffix] = first.words.get(count..)?
            && (0.90..=1.0).contains(&suffix.confidence)
            && valid_affix_text(&suffix.text)
        {
            result.push(' ');
            result.push_str(&suffix.text);
        }
    }
    for line in &output.lines[title_rows..] {
        result.push('\n');
        result.push_str(
            &line
                .words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    Some(result)
}

// A separately read weapon can identify the real title when OCR also
// reports a weak duplicate at the edge of that same printed row.
pub(super) fn recover_corroborated_title(
    image: &recognize::ImageView<'_>,
    located: &riven_preview::Located,
    output: &recognize::OcrOutput,
    export: Option<&RivenExport>,
    side: &riven_preview::SideLabels,
) -> Option<String> {
    let data = export.filter(|data| data.is_usable())?;
    let weapon = exact_side_weapon(data, side)?;
    let line_text = |line: &recognize::OcrLine| {
        line.words
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let (index, title) = output
        .lines
        .iter()
        .enumerate()
        .filter(|(_, line)| (0.90..=1.0).contains(&line.confidence))
        .map(|(index, line)| (index, line_text(line)))
        .find(|(_, text)| {
            text.get(..weapon.name.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(&weapon.name))
                && text
                    .get(weapon.name.len()..)
                    .is_some_and(|tail| tail.is_empty() || tail.starts_with(' '))
        })?;
    if output.lines[..index].iter().map(line_text).any(|line| {
        crate::riven_overlay::exact_weapon_prefix(data, &line) && !side_agrees(data, &line, side)
    }) {
        return None;
    }
    let mut bands = 1;
    let mut title = title;
    if title.eq_ignore_ascii_case(&weapon.name)
        && let Some(suffix) = output.lines.get(index + 1).map(line_text)
        && known_affix_with_class(data, &suffix, &weapon.category, card_type(side))
    {
        title.push(' ');
        title.push_str(&suffix);
        bands += 1;
    }
    if !riven_preview::corroborated_title_covers_body(image, located, output, index, bands) {
        return None;
    }
    Some(
        std::iter::once(title)
            .chain(output.lines[index + bands..].iter().map(line_text))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

// Two printed title bands can contain an exact weapon followed by a whole
// exported affix, even when the independent FITS IN OCR is slightly weak.
pub(super) fn recover_separate_affix(
    image: &recognize::ImageView<'_>,
    located: &riven_preview::Located,
    output: &recognize::OcrOutput,
    export: Option<&RivenExport>,
    side: &riven_preview::SideLabels,
) -> Option<String> {
    let data = export.filter(|data| data.is_usable())?;
    let class = card_type(side)?;
    for (index, line) in output.lines.iter().enumerate() {
        let title = line
            .words
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let Some((_, weapon, _)) = preview_weapon_prefix(data, &title, side) else {
            continue;
        };
        if !title.eq_ignore_ascii_case(&weapon.name) || !side_agrees(data, &title, side) {
            continue;
        }
        if let Some(label) = side.fits_in.as_deref()
            && recognize::matching::edit_distance(
                &label.to_ascii_lowercase(),
                &weapon.name.to_ascii_lowercase(),
            ) > 1
        {
            continue;
        }
        let Some(next) = output.lines.get(index + 1) else {
            continue;
        };
        let suffix = next
            .words
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if !known_affix_with_class(data, &suffix, &weapon.category, Some(class))
            || !riven_preview::corroborated_title_covers_body(image, located, output, index, 2)
        {
            continue;
        }
        let mut result = format!("{} {}", weapon.name, suffix);
        for body in &output.lines[index + 2..] {
            result.push('\n');
            result.push_str(
                &body
                    .words
                    .iter()
                    .map(|word| word.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        return Some(result);
    }
    None
}

/// Split the OCR word in place so its original confidence and bounds still
/// establish the printed title's coverage.
pub(super) fn split_joined_ocr_title(
    output: &mut recognize::OcrOutput,
    export: Option<&RivenExport>,
    side: &riven_preview::SideLabels,
) {
    let Some((data, line)) = export.zip(output.lines.first_mut()) else {
        return;
    };
    let title = line
        .words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let boundaries = joined_title_boundaries(data, &title, side);
    let mut offset = 0;
    for word in &mut line.words {
        let end = offset + word.text.len();
        for boundary in boundaries.iter().copied().rev() {
            if boundary > offset && boundary < end {
                word.text.insert(boundary - offset, ' ');
            }
        }
        offset = end + 1;
    }
}

pub(super) fn joined_title_boundaries(
    data: &RivenExport,
    title: &str,
    side: &riven_preview::SideLabels,
) -> Vec<usize> {
    joined_weapon_boundaries(data, title, side).unwrap_or_else(|| {
        joined_title_boundary(data, title, side)
            .into_iter()
            .collect()
    })
}

// Match only missing printed spaces: every letter and punctuation mark in the
// observed prefix must still match the exported weapon name.
fn joined_weapon_boundaries(
    data: &RivenExport,
    title: &str,
    side: &riven_preview::SideLabels,
) -> Option<Vec<usize>> {
    let existing = crate::riven_overlay::exact_weapon_prefix(data, title)
        .then(|| crate::riven_overlay::identified_weapon(data, title))
        .flatten();
    let mut matches = data
        .weapons
        .iter()
        .filter_map(|(path, weapon)| {
            let (end, mut boundaries) = matched_name_boundaries(title, &weapon.name)?;
            if path.to_ascii_lowercase().contains("modular")
                || existing.is_some_and(|(_, known)| known.name.len() >= end)
            {
                return None;
            }
            let suffix = &title[end..];
            if !suffix.is_empty() && !suffix.starts_with(' ') {
                if !camel_boundary(title.as_bytes(), end)
                    || !valid_affix_text(suffix)
                    || (exact_side_weapon(data, side).is_none()
                        && !known_affix(data, suffix, &weapon.category))
                {
                    return None;
                }
                boundaries.push(end);
            }
            Some((end, &weapon.name, boundaries))
        })
        .collect::<Vec<_>>();
    matches.sort_by_key(|(end, _, _)| std::cmp::Reverse(*end));
    let (end, name, boundaries) = matches.first()?;
    if matches.get(1).is_some_and(|(other, _, _)| other == end)
        || !crate::riven_overlay::exact_weapon_prefix(data, name)
        || !side_agrees(data, name, side)
    {
        return None;
    }
    Some(boundaries.clone())
}

fn matched_name_boundaries(title: &str, name: &str) -> Option<(usize, Vec<usize>)> {
    let title = title.as_bytes();
    let mut end = 0;
    let mut boundaries = Vec::new();
    for letter in name.bytes() {
        let observed = *title.get(end)?;
        if letter.eq_ignore_ascii_case(&observed) {
            end += 1;
        } else if letter == b' ' && camel_boundary(title, end) {
            boundaries.push(end);
        } else {
            return None;
        }
    }
    (!boundaries.is_empty()).then_some((end, boundaries))
}

fn camel_boundary(text: &[u8], index: usize) -> bool {
    index > 0
        && text[index - 1].is_ascii_lowercase()
        && text.get(index).is_some_and(u8::is_ascii_uppercase)
}

/// Find a missing OCR word boundary only when the weapon is an exact export
/// match and the suffix or the separate FITS IN label corroborates it.
pub(super) fn joined_title_boundary(
    data: &RivenExport,
    title: &str,
    side: &riven_preview::SideLabels,
) -> Option<usize> {
    let existing = crate::riven_overlay::exact_weapon_prefix(data, title)
        .then(|| crate::riven_overlay::identified_weapon(data, title))
        .flatten();
    let mut matches = title
        .char_indices()
        .filter_map(|(index, current)| {
            let before = title[..index].chars().next_back()?;
            if !before.is_ascii_lowercase() || !current.is_ascii_uppercase() {
                return None;
            }
            let (name, suffix) = title.split_at(index);
            if !valid_affix_text(suffix) || !crate::riven_overlay::exact_weapon_prefix(data, name) {
                return None;
            }
            let (_, weapon) = crate::riven_overlay::identified_weapon(data, name)?;
            if !name.eq_ignore_ascii_case(&weapon.name)
                || existing.is_some_and(|(_, known)| known.name.len() >= weapon.name.len())
            {
                return None;
            }
            if !side_agrees(data, name, side) {
                return None;
            }
            let side_confirmed = exact_side_weapon(data, side).is_some();
            (side_confirmed || known_affix(data, suffix, &weapon.category))
                .then_some((index, weapon))
        })
        .collect::<Vec<_>>();
    matches.sort_by_key(|(index, _)| std::cmp::Reverse(*index));
    let (index, weapon) = matches.first()?;
    if matches.iter().skip(1).any(|(_, other)| {
        other.category != weapon.category
            || crate::riven_overlay::weapon_family(data, other)
                != crate::riven_overlay::weapon_family(data, weapon)
    }) {
        return None;
    }
    Some(*index)
}

pub(super) fn known_affix(data: &RivenExport, suffix: &str, category: &str) -> bool {
    known_affix_with_class(data, suffix, category, None)
}

pub(super) fn known_affix_with_class(
    data: &RivenExport,
    suffix: &str,
    category: &str,
    expected_class: Option<riven::RivenClass>,
) -> bool {
    if !valid_affix_text(suffix) {
        return false;
    }
    let suffix = suffix.to_ascii_lowercase();
    data.affixes.iter().any(|(class, entries)| {
        use riven::RivenClass;
        let applies = match category {
            "LongGuns" => {
                matches!(class, RivenClass::Rifle | RivenClass::Shotgun)
                    || (expected_class == Some(RivenClass::Kitgun) && *class == RivenClass::Kitgun)
            }
            "Pistols" => {
                *class == RivenClass::Pistol
                    || (expected_class == Some(RivenClass::Kitgun) && *class == RivenClass::Kitgun)
            }
            "Melee" => {
                *class == RivenClass::Melee
                    || (expected_class == Some(RivenClass::Zaw) && *class == RivenClass::Zaw)
            }
            "SpaceGuns" => *class == RivenClass::Archgun,
            "SentinelWeapons" => matches!(
                class,
                RivenClass::Rifle | RivenClass::Shotgun | RivenClass::Pistol
            ),
            _ => false,
        };
        applies
            && expected_class.is_none_or(|expected| expected == *class)
            && entries.iter().any(|(first_tag, first)| {
                if first.prefix.is_empty() || first.suffix.is_empty() {
                    return false;
                }
                let Some(remainder) = suffix.strip_prefix(&first.prefix) else {
                    return false;
                };
                if let Some(remainder) = remainder.strip_prefix('-') {
                    entries.iter().any(|(middle_tag, middle)| {
                        middle_tag != first_tag
                            && !middle.prefix.is_empty()
                            && remainder
                                .strip_prefix(&middle.prefix)
                                .is_some_and(|ending| {
                                    !ending.is_empty()
                                        && entries.iter().any(|(last_tag, last)| {
                                            last_tag != first_tag
                                                && last_tag != middle_tag
                                                && ending == last.suffix
                                        })
                                })
                    })
                } else {
                    !remainder.is_empty()
                        && entries.iter().any(|(last_tag, last)| {
                            last_tag != first_tag && remainder == last.suffix
                        })
                }
            })
    })
}

fn valid_affix_text(suffix: &str) -> bool {
    let Some(first) = suffix.chars().next() else {
        return false;
    };
    first.is_ascii_uppercase()
        && suffix.len() > 1
        && suffix[1..]
            .chars()
            .all(|character| character.is_ascii_lowercase() || character == '-')
}

fn modular_class(side: &riven_preview::SideLabels) -> Option<riven::RivenClass> {
    card_type(side)
        .filter(|class| matches!(class, riven::RivenClass::Kitgun | riven::RivenClass::Zaw))
}

// The base component identifies the Riven. Require same-frame class and FITS IN evidence.
fn modular_component<'a>(
    data: &'a RivenExport,
    side: &riven_preview::SideLabels,
) -> Option<(&'a str, &'a riven::Weapon)> {
    let class = modular_class(side)?;
    let label = side.fits_in.as_deref()?;
    let mut matches = data.weapons.iter().filter(|(path, weapon)| {
        if !weapon.name.eq_ignore_ascii_case(label) {
            return false;
        }
        let path = path.to_ascii_lowercase();
        if class == riven::RivenClass::Zaw {
            const STRIKE_PREFIXES: [&str; 3] = [
                "/lotus/weapons/ostron/melee/modularmelee01/tip/tip",
                "/lotus/weapons/ostron/melee/modularmelee02/tip/tip",
                "/lotus/weapons/ostron/melee/modularmeleeinfested/tips/infestedtip",
            ];
            STRIKE_PREFIXES.iter().any(|prefix| {
                path.strip_prefix(prefix)
                    .is_some_and(|tip| !tip.is_empty() && !tip.contains('/'))
            })
        } else {
            path.contains("/infkitgun/barrels/")
                || (path.contains("/solarisunited/secondary/sumodularsecondaryset")
                    && path.contains("/barrel/"))
        }
    });
    let (path, weapon) = matches.next()?;
    matches.next().is_none().then_some((path.as_str(), weapon))
}

pub(super) fn preview_weapon_prefix<'a>(
    data: &'a RivenExport,
    title: &str,
    side: &riven_preview::SideLabels,
) -> Option<(&'a str, &'a riven::Weapon, usize)> {
    if modular_class(side).is_some() {
        let (path, weapon) = modular_component(data, side)?;
        let count = weapon.name.split_whitespace().count();
        let prefix = title
            .split_whitespace()
            .take(count)
            .collect::<Vec<_>>()
            .join(" ");
        return prefix
            .eq_ignore_ascii_case(&weapon.name)
            .then_some((path, weapon, count));
    }
    crate::riven_overlay::identify_weapon_prefix(data, title)
}

pub(super) fn exact_modular_title(
    data: &RivenExport,
    title: &str,
    side: &riven_preview::SideLabels,
) -> bool {
    modular_class(side).is_some()
        && title
            .lines()
            .next()
            .is_some_and(|first| preview_weapon_prefix(data, first, side).is_some())
}

pub(super) fn exact_side_weapon<'a>(
    data: &'a RivenExport,
    side: &riven_preview::SideLabels,
) -> Option<&'a riven::Weapon> {
    if modular_class(side).is_some() {
        return modular_component(data, side).map(|(_, weapon)| weapon);
    }
    let label = side.fits_in.as_ref()?;
    let mut matches = data.weapons.iter().filter(|(path, weapon)| {
        !path.to_ascii_lowercase().contains("modular") && weapon.name.eq_ignore_ascii_case(label)
    });
    let (_, weapon) = matches.next()?;
    matches.next().is_none().then_some(weapon)
}

pub(super) fn side_agrees(
    data: &RivenExport,
    title: &str,
    side: &riven_preview::SideLabels,
) -> bool {
    let Some(side_weapon) = exact_side_weapon(data, side) else {
        return true;
    };
    let Some((_, title_weapon, _)) = preview_weapon_prefix(data, title, side) else {
        return false;
    };
    side_weapon.category == title_weapon.category
        && crate::riven_overlay::weapon_family(data, side_weapon)
            == crate::riven_overlay::weapon_family(data, title_weapon)
}

pub(super) fn find_with_side<'a>(
    data: &'a RivenExport,
    title: &str,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    side: &riven_preview::SideLabels,
) -> Option<(&'a riven::Weapon, riven::RivenClass)> {
    if !side_agrees(data, title, side) {
        return None;
    }
    if let Some(class) = modular_class(side) {
        let (_, weapon, _) = preview_weapon_prefix(data, title, side)?;
        return Some((weapon, class));
    }
    if let Some(found) = crate::riven_overlay::find_weapon(data, title, catalog) {
        if card_type(side).is_some_and(|class| class != found.1) {
            return None;
        }
        if let Some(side_weapon) = exact_side_weapon(data, side)
            && !side_weapon.name.eq_ignore_ascii_case(&found.0.name)
            && crate::riven_overlay::find_weapon(data, &side_weapon.name, catalog)
                .is_none_or(|(_, class)| class != found.1)
        {
            return None;
        }
        return Some(found);
    }
    let (_, weapon) = crate::riven_overlay::identified_weapon(data, title)?;
    if weapon.category != "SentinelWeapons" || exact_side_weapon(data, side).is_none() {
        return None;
    }
    Some((weapon, card_type(side)?))
}

pub(super) fn card_type(side: &riven_preview::SideLabels) -> Option<riven::RivenClass> {
    Some(match side.card_type.as_deref()? {
        label if label.eq_ignore_ascii_case("Rifle Riven Mod") => riven::RivenClass::Rifle,
        label if label.eq_ignore_ascii_case("Shotgun Riven Mod") => riven::RivenClass::Shotgun,
        label if label.eq_ignore_ascii_case("Pistol Riven Mod") => riven::RivenClass::Pistol,
        label if label.eq_ignore_ascii_case("Kitgun Riven Mod") => riven::RivenClass::Kitgun,
        label if label.eq_ignore_ascii_case("Zaw Riven Mod") => riven::RivenClass::Zaw,
        label if label.eq_ignore_ascii_case("Melee Riven Mod") => riven::RivenClass::Melee,
        label if label.eq_ignore_ascii_case("Archgun Riven Mod") => riven::RivenClass::Archgun,
        _ => return None,
    })
}

pub(super) fn missing_companion_evidence(
    data: &RivenExport,
    title: &str,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    side: &riven_preview::SideLabels,
) -> bool {
    crate::riven_overlay::identified_weapon(data, title)
        .is_some_and(|(_, weapon)| weapon.category == "SentinelWeapons")
        && find_with_side(data, title, catalog, side).is_none()
}

pub(super) fn improves_side_evidence(
    best: &Preview,
    candidate: &Preview,
    data: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    previous: &riven_preview::SideLabels,
    new: &riven_preview::SideLabels,
) -> bool {
    let Some(data) = data else { return false };
    best.complete
        && candidate.complete
        && best.title == candidate.title
        && best.rank == candidate.rank
        && best
            .stats
            .iter()
            .map(|row| &row.text)
            .eq(candidate.stats.iter().map(|row| &row.text))
        && missing_companion_evidence(data, &best.title, catalog, previous)
        && find_with_side(data, &candidate.title, catalog, new).is_some()
}
