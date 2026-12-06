//! Resolve one-character OCR errors only against a unique exported stat name.

use std::collections::BTreeSet;

use recognize::OcrLine;
use riven::{RivenExport, Unit, cycle, stat_name};

#[cfg(test)]
#[path = "riven_preview_label_tests.rs"]
mod tests;

pub(super) fn repair_lines(lines: &mut [OcrLine], data: &RivenExport) {
    let mut index = 0;
    while index < lines.len() {
        let wrapped = lines.get(index + 1).is_some_and(|next| {
            next.words
                .first()
                .is_some_and(|word| word.text.chars().next().is_some_and(char::is_alphabetic))
                && next
                    .words
                    .iter()
                    .all(|word| word.text.chars().all(|c| c.is_alphabetic() || c == '-'))
        }) && lines[index]
            .words
            .first()
            .is_some_and(|word| word.text.starts_with(['+', '-', 'x', 'X']));
        if wrapped {
            let mut joined = lines[index].clone();
            joined.confidence = joined.confidence.min(lines[index + 1].confidence);
            joined.words.extend(lines[index + 1].words.clone());
            repair(&mut joined, data);
            let split = lines[index].words.len();
            lines[index].words.clone_from_slice(&joined.words[..split]);
            lines[index + 1]
                .words
                .clone_from_slice(&joined.words[split..]);
            index += 2;
        } else {
            repair(&mut lines[index], data);
            index += 1;
        }
    }
}

fn repair(line: &mut OcrLine, data: &RivenExport) {
    if !(0.90..=1.0).contains(&line.confidence)
        || line
            .words
            .iter()
            .any(|word| !(0.90..=1.0).contains(&word.confidence))
    {
        return;
    }
    let text = line
        .words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if repair_damage_with_icon(line, &text, data) {
        return;
    }
    let mut stats = cycle::parse_stats(&text);
    let Some(stat) = (stats.len() == 1)
        .then(|| stats.remove(0))
        .or_else(|| stat_with_leading_confusable(&text))
    else {
        return;
    };
    // A previous parser normalization can remove an icon. Only edit a label when
    // the original numeric prefix and the complete OCR label are still available.
    let Some(prefix) = text.strip_suffix(&stat.name) else {
        return;
    };
    if stat.text != text {
        return;
    }

    if data.classes.iter().any(|(class, bases)| {
        bases
            .keys()
            .any(|tag| stat_name(tag, class.is_melee()).eq_ignore_ascii_case(&stat.name))
    }) {
        return;
    }
    let names: BTreeSet<String> = data
        .classes
        .iter()
        .flat_map(|(class, bases)| {
            // Plain signed values can represent either whole counts or known flat
            // stats. Reparse the corrected name below to verify the actual unit.
            bases
                .iter()
                .filter(|(_, base)| {
                    base.unit == stat.unit || (stat.unit == Unit::Count && base.unit == Unit::Flat)
                })
                .map(|(tag, _)| stat_name(tag, class.is_melee()))
        })
        .collect();
    let mut candidates = names.iter().filter(|name| {
        one_letter_edit(&stat.name, name) || non_ascii_letter_edit(&stat.name, name)
    });
    let Some(candidate) = candidates.next() else {
        return;
    };
    if candidates.next().is_some() {
        return;
    }
    let corrected = format!("{prefix}{candidate}");
    let parsed = cycle::parse_stats(&corrected);
    if !matches!(parsed.as_slice(), [value] if data.classes.iter().any(|(class, bases)| {
        bases.iter().any(|(tag, base)| base.unit == value.unit
            && stat_name(tag, class.is_melee()).eq_ignore_ascii_case(&value.name))
    })) {
        return;
    }
    let words: Vec<_> = corrected.split(' ').collect();
    if words.len() != line.words.len() || words.iter().any(|word| word.is_empty()) {
        return;
    }
    for (word, corrected) in line.words.iter_mut().zip(words) {
        word.text = corrected.to_owned();
    }
}

// The recognizer can emit one accented letter in an English export label.
pub(in crate::riven_chat_preview) fn non_ascii_letter_edit(
    observed: &str,
    candidate: &str,
) -> bool {
    if observed.is_ascii() || !candidate.is_ascii() || observed.chars().count() != candidate.len() {
        return false;
    }
    let mut mismatches = observed
        .chars()
        .zip(candidate.chars())
        .filter(|(left, right)| !left.eq_ignore_ascii_case(right));
    matches!(mismatches.next(), Some((left, right)) if !left.is_ascii()
        && left.is_alphabetic() && right.is_ascii_alphabetic())
        && mismatches.next().is_none()
}

// A retry must conserve the separately recognized number and corroborate the label
// after the first glyph. Geometry establishes the icon independently of its OCR spelling.
pub(super) fn unresolved_inline_damage(
    line: &OcrLine,
    data: &RivenExport,
) -> Option<(String, String)> {
    let (number, words) = line.words.split_first()?;
    if !(0.90..=1.0).contains(&line.confidence)
        || line
            .words
            .iter()
            .any(|word| !(0.90..=1.0).contains(&word.confidence))
        || !number.text.ends_with('%')
    {
        return None;
    }
    signed_percent(&number.text)?;
    let raw = words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let label = raw.get(raw.chars().next()?.len_utf8()..)?.trim_start();
    if known_label(data, &raw)
        || known_label(data, label) && !cycle::has_unread_stat(&format!("{} {raw}", number.text))
    {
        return None;
    }
    let candidates: BTreeSet<_> = damage_names(data)
        .filter(|name| {
            label.eq_ignore_ascii_case(name)
                || one_letter_edit_at_least(label, name, 3)
                || non_ascii_letter_edit(label, name)
        })
        .collect();
    let mut candidates = candidates.into_iter();
    let name = candidates.next()?;
    if candidates.next().is_some() || known_label(data, label) && !label.eq_ignore_ascii_case(&name)
    {
        return None;
    }
    Some((label.to_owned(), name))
}

fn known_label(data: &RivenExport, label: &str) -> bool {
    data.classes.iter().any(|(class, bases)| {
        bases
            .keys()
            .any(|tag| stat_name(tag, class.is_melee()).eq_ignore_ascii_case(label))
    })
}

fn damage_names(data: &RivenExport) -> impl Iterator<Item = String> + '_ {
    data.classes.iter().flat_map(|(class, bases)| {
        bases
            .iter()
            .filter(|(tag, base)| base.unit == Unit::Percent && cycle::is_damage_stat(tag))
            .map(|(tag, _)| stat_name(tag, class.is_melee()))
    })
}

fn signed_percent(token: &str) -> Option<cycle::PrintedStat> {
    let stat = cycle::parse_stats(&format!("{token} Evidence"))
        .into_iter()
        .next()?;
    (stat.unit == Unit::Percent && token.starts_with(['+', '-']) && stat.name == "Evidence")
        .then_some(stat)
}

// Require a measured, non-numeric icon glyph and a strictly parsed signed percent.
// Keep the icon and all number text unchanged; the existing parser removes the
// now-verified icon after the unique damage name has been recovered.
fn repair_damage_with_icon(line: &mut OcrLine, text: &str, data: &RivenExport) -> bool {
    let Some((number, after_percent)) = text.split_once('%') else {
        return false;
    };
    let Some(number_stat) = signed_percent(&format!("{number}%")) else {
        return false;
    };
    let labeled = after_percent.trim_start();
    let Some(glyph) = labeled.chars().next() else {
        return false;
    };
    let after_glyph = &labeled[glyph.len_utf8()..];
    let measured_punctuation = matches!(glyph, '(' | '（' | '*' | '<' | '>' | '入');
    let separate_letter_icon = matches!(glyph, 'w' | 'W') && after_glyph.starts_with(' ');
    if !measured_punctuation && !separate_letter_icon {
        return false;
    }
    let observed = after_glyph.trim_start();
    if observed.is_empty() {
        return false;
    }
    // Exact existing labels always take precedence, including across units.
    if known_label(data, labeled) || known_label(data, observed) {
        return false;
    }
    let names: BTreeSet<_> = damage_names(data)
        .filter(|name| {
            one_letter_edit_at_least(observed, name, 3)
                || non_ascii_letter_edit(observed, name)
                || observed
                    .strip_prefix('|')
                    .zip(name.strip_prefix('I'))
                    .is_some_and(|(observed, expected)| observed.eq_ignore_ascii_case(expected))
        })
        .collect();
    let [candidate] = names.iter().collect::<Vec<_>>()[..] else {
        return false;
    };
    let Some(prefix) = text.strip_suffix(observed) else {
        return false;
    };
    let corrected = format!("{prefix}{candidate}");
    let parsed = cycle::parse_stats(&corrected);
    if !matches!(parsed.as_slice(), [value] if value.name.eq_ignore_ascii_case(candidate)
        && value.unit == Unit::Percent && value.value == number_stat.value
        && value.half_step == number_stat.half_step)
    {
        return false;
    }
    let words: Vec<_> = corrected.split(' ').collect();
    if words.len() != line.words.len() || words.iter().any(|word| word.is_empty()) {
        return false;
    }
    for (word, corrected) in line.words.iter_mut().zip(words) {
        word.text = corrected.to_owned();
    }
    true
}

// Restrict repairs to one letter or common OCR lookalike in an exported name.
// A changed space or punctuation is not letter evidence and must not be inferred.
pub(in crate::riven_chat_preview) fn one_letter_edit(observed: &str, candidate: &str) -> bool {
    one_letter_edit_at_least(observed, candidate, 4)
}

// A digit mistaken for the first letter of a percent stat prevents the normal
// parser from reaching the label. Validate the signed number independently,
// retain it byte-for-byte, and leave label resolution to the exported names.
pub(super) fn stat_with_leading_confusable(text: &str) -> Option<cycle::PrintedStat> {
    if !text.starts_with(['+', '-']) || text.lines().count() != 1 {
        return None;
    }
    let (number, rest) = text.split_once('%')?;
    let label = rest.trim_start();
    let mut chars = label.chars();
    if !matches!(chars.next(), Some('0' | '1'))
        || !chars
            .clone()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
        || !chars.all(|c| c.is_ascii_alphabetic() || c.is_ascii_whitespace())
    {
        return None;
    }
    let test = format!("{number}% Evidence");
    if cycle::has_unread_stat(&test) {
        return None;
    }
    let mut values = cycle::parse_stats(&test);
    let [value] = values.as_mut_slice() else {
        return None;
    };
    if value.unit != Unit::Percent {
        return None;
    }
    value.name = label.to_owned();
    value.text = text.to_owned();
    values.pop()
}

fn one_letter_edit_at_least(observed: &str, candidate: &str, minimum: usize) -> bool {
    if !observed.is_ascii()
        || !candidate.is_ascii()
        || candidate.len() < minimum
        || observed.len() < minimum.saturating_sub(1)
        || observed.len().abs_diff(candidate.len()) > 1
    {
        return false;
    }
    let left = observed.as_bytes();
    let right = candidate.as_bytes();
    let first = left
        .iter()
        .zip(right)
        .position(|(a, b)| !a.eq_ignore_ascii_case(b))
        .unwrap_or(left.len().min(right.len()));
    if first == left.len() && first == right.len() {
        return false;
    }
    let (removed_left, removed_right) = match left.len().cmp(&right.len()) {
        std::cmp::Ordering::Equal => (1, 1),
        std::cmp::Ordering::Greater => (1, 0),
        std::cmp::Ordering::Less => (0, 1),
    };
    let is_letter = |bytes: &[u8], count: usize| {
        count == 0 || bytes.get(first).is_some_and(u8::is_ascii_alphabetic)
    };
    let lookalike = removed_left == 1 && removed_right == 1 && {
        let a = left[first].to_ascii_lowercase();
        let b = right[first].to_ascii_lowercase();
        matches!(
            (a, b),
            (b'0', b'o') | (b'o', b'0') | (b'1', b'i' | b'l') | (b'i' | b'l', b'1')
        )
    };
    ((is_letter(left, removed_left) && is_letter(right, removed_right)) || lookalike)
        && left[first + removed_left..].eq_ignore_ascii_case(&right[first + removed_right..])
}
