//! Conservative parsing and grading of values read from a cycle comparison card.
//!
//! OCR is not authoritative. The printed precision is kept, and a grade is returned only when
//! all rolls compatible with that rounding have the same letter grade. Missing class, rank,
//! weapon disposition, stat names, signs or shape must be handled as unknown by the caller.

use crate::{Base, Grade, Shape, Unit, formula};

/// A number and stat name as printed, retaining the rounding precision.
#[derive(Clone, Debug, PartialEq)]
pub struct PrintedStat {
    pub text: String,
    pub name: String,
    pub value: f64,
    pub unit: Unit,
    pub half_step: f64,
}

/// Whether an exported stat tag represents a damage type with an inline card icon.
pub fn is_damage_stat(tag: &str) -> bool {
    crate::analysis::DAMAGE_STATS
        .iter()
        .any(|(known, _)| *known == tag)
}

/// Read stat lines, joining names wrapped onto subsequent lines. Non-stat text is ignored.
/// A number without its required sign or a multiplier with a broken decimal stays unread.
pub fn parse_stats(text: &str) -> Vec<PrintedStat> {
    let (text, _) = normalize_qualifiers(card_body(text));
    let mut stats: Vec<PrintedStat> = Vec::new();
    let mut can_wrap = false;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(stat) = parse_line(line) {
            stats.push(stat);
            can_wrap = true;
        } else if can_wrap
            && !has_numeric_evidence(line)
            && !line.eq_ignore_ascii_case("mr")
            && line.chars().next().is_some_and(char::is_alphabetic)
        {
            let stat = stats.last_mut().expect("last was checked");
            stat.text.push(' ');
            stat.text.push_str(line);
            stat.name.push(' ');
            stat.name.push_str(line);
        } else {
            can_wrap = false;
        }
    }
    stats
}

/// Any malformed numeric or signed line makes the card's buff/curse shape uncertain.
/// Alphabetic wrapped names do not count as numeric evidence.
pub fn has_unread_stat(text: &str) -> bool {
    let (body, verified) = normalize_qualifiers(card_body(text));
    !verified
        || body.lines().any(|line| {
            has_numeric_evidence(line)
                && parse_line(line).is_none_or(|stat| stat.name.chars().any(char::is_numeric))
        })
}

/// Check a recognized card body after its first, title-shaped line.
/// A numeric weapon name may contain a digit in a word such as EFV-5.
pub fn has_unread_card_stat(text: &str) -> bool {
    let text = text.trim_start();
    if let Some((first, body)) = text.split_once('\n')
        && is_card_title(first.trim())
    {
        return has_unread_stat(body);
    }
    has_unread_stat(text)
}

fn has_numeric_evidence(line: &str) -> bool {
    line.starts_with(['+', '-', 'x', 'X', '−', '×', '﹣', '－', '＋'])
        || line.chars().any(char::is_numeric)
}

fn is_card_title(line: &str) -> bool {
    let mut words = line.split_whitespace();
    let starts_with_multiplier = line
        .strip_prefix(['x', 'X'])
        .is_some_and(|rest| rest.starts_with(char::is_numeric));
    words.clone().nth(1).is_some()
        && !starts_with_multiplier
        && words.all(|word| {
            word.starts_with(char::is_alphabetic)
                && word
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '\'' | '’'))
                && (!word.chars().any(char::is_numeric)
                    || word.contains('-')
                    || word.ends_with(char::is_alphabetic))
        })
}

fn card_body(text: &str) -> &str {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if is_mastery_footer(line.trim()) {
            return &text[..offset];
        }
        offset += line.len();
    }
    text
}

fn is_mastery_footer(line: &str) -> bool {
    // The rank and cycle count can run together through the cycle icon. The
    // comparison fixtures read the footer as both "aMR 1001" and "MR 10O1N".
    let lowercase = line.to_ascii_lowercase();
    let Some(rest) = lowercase.strip_prefix("mr").or_else(|| {
        let mut chars = lowercase.chars();
        chars
            .next()
            .filter(char::is_ascii_alphabetic)
            .and_then(|_| chars.as_str().strip_prefix("mr"))
    }) else {
        return false;
    };
    let mut fields = rest.split_whitespace();
    let Some(rank) = fields.next() else {
        return false;
    };
    if !rank.starts_with(|c: char| c.is_ascii_digit())
        || !rank.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return false;
    }
    match (fields.next(), fields.next(), fields.next()) {
        (None, None, None) => true,
        (Some(count), None, None) | (Some("⟲" | "↻" | "⟳"), Some(count), None) => {
            count.chars().all(|c| c.is_ascii_digit())
        }
        _ => false,
    }
}

fn parse_line(line: &str) -> Option<PrintedStat> {
    let prefix = line.chars().next()?;
    let multiplier = matches!(prefix, 'x' | 'X');
    if !multiplier && !matches!(prefix, '+' | '-') {
        return None;
    }
    let rest = line.get(1..)?;
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(rest.len());
    let number = &rest[..end];
    if number.is_empty() || number.matches('.').count() > 1 || number.ends_with('.') {
        return None;
    }
    let digits = number
        .split_once('.')
        .map_or(0, |(_, fraction)| fraction.len());
    if digits > 6 {
        return None;
    }
    let value = number.parse::<f64>().ok()? * if prefix == '-' { -1.0 } else { 1.0 };
    if !value.is_finite() {
        return None;
    }
    let suffix = &rest[end..];
    let (mut unit, suffix) = if multiplier {
        (Unit::Multiplier, suffix)
    } else if let Some(suffix) = suffix.strip_prefix('%') {
        (Unit::Percent, suffix)
    } else if let Some(suffix) = suffix
        .strip_prefix('s')
        .or_else(|| suffix.strip_prefix('m'))
    {
        (Unit::Flat, suffix)
    } else {
        (Unit::Count, suffix)
    };
    let original_name = suffix.trim();
    let (original_name, qualifier) = original_name
        .split_once(" (")
        .filter(|(name, qualifier)| recognized_qualifier(name.trim(), &format!("({qualifier}")))
        .map_or((original_name, None), |(name, qualifier)| {
            (name.trim(), Some(qualifier))
        });
    let name = if unit == Unit::Percent {
        damage_icon_name(original_name).unwrap_or(original_name)
    } else {
        original_name
    };
    // The game's plain signed numbers carry no unit suffix for these flat stats.
    // Do not infer the unit of an unfamiliar name from its decimal precision.
    if unit == Unit::Count
        && ["Punch Through", "Range", "Combo Duration", "Parry Angle"]
            .iter()
            .any(|flat| name.eq_ignore_ascii_case(flat))
    {
        unit = Unit::Flat;
    }
    if !name.starts_with(char::is_alphabetic) {
        return None;
    }
    let text = if name == original_name {
        line.to_owned()
    } else {
        let value_and_unit = line.strip_suffix(suffix)?;
        let qualifier = qualifier.map_or_else(String::new, |value| format!(" ({value}"));
        format!("{value_and_unit} {name}{qualifier}")
    };
    Some(PrintedStat {
        text,
        name: name.to_owned(),
        value,
        unit,
        half_step: 0.5 * 10_f64.powi(-(digits as i32)),
    })
}

// PP-OCR may interpret an inline damage icon as a single character. Only remove one
// icon character if the remaining text spells a complete, recognized damage name.
fn damage_icon_name(name: &str) -> Option<&str> {
    let glyph = name.chars().next()?;
    // Signs, decimal separators and a second percent sign are numeric corruption,
    // not icon evidence. Retain only the two measured numeric icon artifacts.
    if (glyph.is_numeric() && !matches!(glyph, '4' | '9'))
        || matches!(
            glyph,
            '+' | '-' | '%' | '.' | ',' | '−' | '﹣' | '－' | '＋' | '％' | '٪' | '٫' | '．' | '±'
        )
    {
        return None;
    }
    let remainder = name[glyph.len_utf8()..].trim_start();
    crate::analysis::DAMAGE_STATS
        .iter()
        .find_map(|(_, canonical)| {
            if remainder.eq_ignore_ascii_case(canonical)
                || (canonical.starts_with('I')
                    && remainder.starts_with('l')
                    && remainder[1..].eq_ignore_ascii_case(&canonical[1..]))
                || remainder
                    .chars()
                    .map(|letter| match letter {
                        'Š' | 'š' => 's',
                        other => other.to_ascii_lowercase(),
                    })
                    .eq(canonical.chars().map(|letter| letter.to_ascii_lowercase()))
            {
                Some(*canonical)
            } else {
                None
            }
        })
}

/// Join a verified parenthetical qualifier to its own signed stat, whether it starts
/// on that row or the next. An unknown or incomplete qualifier remains unverified.
pub fn normalize_qualifiers(text: &str) -> (String, bool) {
    let mut rows = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .peekable();
    let mut output: Vec<String> = Vec::new();
    let mut verified = true;
    while let Some(line) = rows.next() {
        let inline = line
            .split_once('(')
            .filter(|(head, _)| {
                head.starts_with(['+', '-', 'x', 'X'])
                    && head
                        .trim_end()
                        .chars()
                        .last()
                        .is_some_and(char::is_alphabetic)
            })
            .map(|(head, rest)| (head.trim_end(), rest));
        let standalone = line.starts_with('(');
        if inline.is_none() && !standalone {
            output.push(line.to_owned());
            continue;
        }
        let (head, mut qualifier) = match inline {
            Some((head, rest)) => (Some(head), format!("({rest}")),
            None => (None, line.to_owned()),
        };
        let mut count = 1;
        while !qualifier.contains(')') && count < 3 {
            let Some(next) = rows.peek().copied() else {
                break;
            };
            let next_lower = next.to_ascii_lowercase();
            let starts_qualifier =
                qualifier == "(" && (next_lower == "x2 for" || next_lower.starts_with("x2 for "));
            if next.starts_with(['+', '-', '−', '×', '﹣', '－', '＋', '('])
                || (has_numeric_evidence(next) && !starts_qualifier)
                || is_mastery_footer(next)
            {
                break;
            }
            if !starts_qualifier {
                qualifier.push(' ');
            }
            qualifier.push_str(rows.next().expect("peeked"));
            count += 1;
        }
        let base = head.or_else(|| output.last().map(String::as_str));
        let stat = base.and_then(parse_line);
        let valid = base.is_some_and(|base| !base.contains(" ("))
            && stat
                .as_ref()
                .is_some_and(|stat| recognized_qualifier(&stat.name, &qualifier));
        if valid {
            if let Some(head) = head {
                output.push(format!("{head} {qualifier}"));
            } else if let Some(previous) = output.last_mut() {
                previous.push(' ');
                previous.push_str(&qualifier);
            }
        } else {
            verified = false;
            output.push(head.map_or(qualifier.clone(), |head| format!("{head} {qualifier}")));
        }
    }
    (output.join("\n"), verified)
}

/// Recognize the game's explanatory qualifier without treating it as a separate stat.
pub fn recognized_qualifier(name: &str, qualifier: &str) -> bool {
    let normalized = qualifier.to_ascii_lowercase();
    let normalized = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    match name.to_ascii_lowercase().as_str() {
        "critical chance" => normalized == "(x2 for heavy attacks)",
        "fire rate" => matches!(
            normalized.as_str(),
            "(x2 for bows)"
                | "(x2 for snipers)"
                | "(x2 for bows/snipers)"
                | "(x2 for bows / snipers)"
                | "(x2 for bows/ snipers)"
                | "(x2 for bows and snipers)"
        ),
        _ => false,
    }
}

/// Normalize the printed slide-attack wording to the exported stat label.
pub fn canonical_stat_name(name: &str) -> &str {
    if name.eq_ignore_ascii_case("Critical Chance for Slide Attack") {
        "Critical Chance on Slide Attack"
    } else if name.eq_ignore_ascii_case("Magazine Reloaded/s when Holstered") {
        "Holstered Reload"
    } else {
        name
    }
}

/// Grade a stat only with a known base, known complete shape and a readable sign.
/// `None` also covers grades straddling a boundary because the card rounded the value.
pub fn grade_stat(stat: &PrintedStat, tag: &str, base: &Base, shape: &Shape) -> Option<Grade> {
    if stat.unit != base.unit || !(1..=3).contains(&shape.buffs) || shape.curses > 1 {
        return None;
    }
    let curse = is_curse(stat, tag, base)?;
    formula::reverse_with_half_step(base, curse, shape, stat.value, stat.half_step)?
        .stable_grade(curse)
}

/// Return the physically possible roll band for one printed stat.
///
/// The caller must independently resolve the weapon, exact stat tag and complete
/// card shape; use this for every stat in each candidate card. A nonempty band
/// proves only numerical plausibility, not that OCR read the printed value.
pub fn valid_roll_band(
    stat: &PrintedStat,
    tag: &str,
    base: &Base,
    shape: &Shape,
) -> Option<formula::Band> {
    if !(1..=3).contains(&shape.buffs)
        || shape.curses > 1
        || shape.rank > formula::MAX_RANK
        || !shape.disposition.is_finite()
        || shape.disposition <= 0.0
        || !base.value.is_finite()
        || base.value == 0.0
        || !stat.value.is_finite()
    {
        return None;
    }
    let curse = is_curse(stat, tag, base)?;
    if curse && shape.curses == 0 {
        return None;
    }
    formula::reverse_with_half_step(base, curse, shape, stat.value, stat.half_step)
}

/// Determines whether the printed sign is the inverse of this stat's buff direction.
pub fn is_curse(stat: &PrintedStat, tag: &str, base: &Base) -> Option<bool> {
    if stat.unit != base.unit || base.value == 0.0 {
        return None;
    }
    let signed = if base.unit == Unit::Multiplier {
        stat.value - 1.0
    } else {
        stat.value
    };
    if signed == 0.0 {
        return None;
    }
    let mut buff_sign = base.value.signum();
    if base.reverse || tag == "WeaponAmmoEfficiency" {
        buff_sign = -buff_sign;
    }
    Some(signed.is_sign_negative() != buff_sign.is_sign_negative())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printed_values_preserve_precision_signs_and_wrapped_names() {
        let stats = parse_stats(
            "Title\n+104.5% Critical Damage\n+9.2s Combo Duration\n-96.6% Chance to Gain\nCombo Count\nx1.7 Damage to Grineer\nx0.71 Damage to Infested\nMR 10",
        );
        assert_eq!(stats.len(), 5);
        assert_eq!(stats[2].name, "Chance to Gain Combo Count");
        assert_eq!(stats[2].value, -96.6);
        assert_eq!(stats[3].half_step, 0.05);
        assert_eq!(stats[4].half_step, 0.005);
        assert!(parse_stats("x0 71 Damage to Infested").is_empty());
        assert!(parse_stats("104.5% Critical Damage").is_empty());
        assert!(has_unread_stat("Title\n+12.0% Damage\n96.6% Missing Sign"));
        assert!(has_unread_stat("Title\n+12.0% Damage\nCombo Count1"));
        assert!(!has_unread_stat("Title\n+12.0% Damage\nCombo Count\nMR 10"));
    }

    #[test]
    fn multiple_continuations_keep_each_numeric_stat_and_holstered_reload_identity() {
        let text = "+51.4% Magazine\nCapacity\n+105.6% Magazine\nReloaded/s when\nHolstered\n+102% Toxin\n-38.4% Zoom";
        let stats = parse_stats(text);
        assert_eq!(
            stats.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
            [
                "+51.4% Magazine Capacity",
                "+105.6% Magazine Reloaded/s when Holstered",
                "+102% Toxin",
                "-38.4% Zoom",
            ]
        );
        assert_eq!(canonical_stat_name(&stats[1].name), "Holstered Reload");
        assert_eq!(
            canonical_stat_name("Magazine Reloaded when Holstered"),
            "Magazine Reloaded when Holstered"
        );
        assert!(!has_unread_stat(text));
        assert!(has_unread_stat(&format!("{text}\n88.3% Missing Sign")));
    }

    #[test]
    fn card_titles_with_digits_do_not_hide_malformed_body_rows() {
        let title = "Efv-5 Jupiter Scides";
        for title in [title, "AX-52 Scides", "MK1Braton Scides"] {
            assert!(!has_unread_card_stat(&format!(
                "{title}\n+109.2% Status Duration\n+144.7% Slash\nMR 16"
            )));
        }
        assert!(has_unread_card_stat(&format!(
            "{title}\n109.2% Status Duration\n+144.7% Slash\nMR 16"
        )));
        assert!(has_unread_card_stat(&format!(
            "{title}\n+109.2% Status Duration\nSlash1\nMR 16"
        )));
        assert!(has_unread_card_stat(
            "109.2% Status Duration\n+144.7% Slash"
        ));
        assert!(has_unread_stat("109.2% Status Duration\n+144.7% Slash"));
    }

    #[test]
    fn malformed_numeric_evidence_is_unread_anywhere_before_the_footer() {
        for row in [
            "−96.6% Zoom",
            "−96..6% Zoom",
            "×0.71 Damage to Infested",
            "×0 71 Damage to Infested",
            "–96.6% Zoom",
            "％96.6 Zoom",
            "＋109.2% Status Duration",
            ".71 Damage to Infested",
            "١٠٩% Status Duration",
            "O109.2% Status Duration",
            "O109 Zoom",
            "O 109 Zoom",
            "x 0.71 Damage to Infested",
            "• Zoom2",
            "mr3.2 Damage",
        ] {
            assert!(
                has_unread_card_stat(&format!("{row}\n+12% Damage")),
                "{row}"
            );
            let card = format!("Efv-5 Jupiter Scides\n+12% Damage\n{row}\nMR 16");
            assert!(has_unread_card_stat(&card), "{row}");
            let stats = parse_stats(&card);
            assert_eq!(stats.len(), 1, "{row}");
            assert_eq!(stats[0].name, "Damage", "{row}");
        }
        for footer in ["MR16", "MR 10O1N", "aMR 1001", "MR 10 ⟲ 1"] {
            let card = format!("Efv-5 Jupiter Scides\n+12% Critical\nChance\n{footer}\n*2\n(");
            assert!(!has_unread_card_stat(&card));
            assert_eq!(parse_stats(&card)[0].name, "Critical Chance");
        }
        let card = "Title\n+12% Damage\nMR\n*96.6% Zoom\n+40% Critical Chance";
        assert!(has_unread_card_stat(card));
        assert_eq!(parse_stats(card).len(), 2);

        for row in ["+12% Damage2", "x0 Damage2"] {
            assert!(has_unread_card_stat(&format!("{row}\n+12% Damage")));
            assert_eq!(parse_stats(row)[0].text, row);
        }
    }

    #[test]
    fn only_measured_icons_with_complete_stat_names_are_removed() {
        for (line, name, displayed) in [
            ("+122.2%*Cold", "Cold", "+122.2% Cold"),
            ("+122.2%本Cold", "Cold", "+122.2% Cold"),
            ("+144.7%(Slash", "Slash", "+144.7% Slash"),
        ] {
            let stat = parse_line(line).unwrap();
            assert_eq!(stat.name, name);
            assert_eq!(stat.text, displayed);
            assert_eq!(stat.unit, Unit::Percent);
            assert_eq!(stat.half_step, 0.05);
        }
        assert!(parse_line("+144.7%(Slash2").is_none());
        assert!(parse_line("+122.2%*Corrupted").is_none());
        assert!(parse_line("+144.7%(").is_none());
        assert!(has_unread_stat("+144.7%(Slash2"));
    }

    #[test]
    fn every_known_damage_type_accepts_one_inline_icon_without_changing_values() {
        let expected = [
            ("WeaponImpactDamageMod", "Impact"),
            ("WeaponArmorPiercingDamageMod", "Puncture"),
            ("WeaponSlashDamageMod", "Slash"),
            ("WeaponFreezeDamageMod", "Cold"),
            ("WeaponFireDamageMod", "Heat"),
            ("WeaponElectricityDamageMod", "Electricity"),
            ("WeaponToxinDamageMod", "Toxin"),
            ("WeaponCorrosiveDamageMod", "Corrosive"),
            ("WeaponViralDamageMod", "Viral"),
            ("WeaponRadiationDamageMod", "Radiation"),
            ("WeaponGasDamageMod", "Gas"),
            ("WeaponBlastDamageMod", "Blast"),
            ("WeaponMagneticDamageMod", "Magnetic"),
        ];
        for (tag, name) in expected {
            assert_eq!(crate::stat_name(tag, false), name);
            for glyph in ["W", "w", "4", "9", "入", "(", "*"] {
                for spacing in ["", " "] {
                    let line = format!("-16.2% {glyph}{spacing}{name}");
                    let stat = parse_line(&line).unwrap();
                    assert_eq!(stat.name, name, "{line}");
                    assert_eq!(stat.text, format!("-16.2% {name}"));
                    assert_eq!(stat.unit, Unit::Percent);
                    assert_eq!(stat.value, -16.2);
                    assert_eq!(stat.half_step, 0.05);
                }
            }
        }
        for line in ["+16.2% wheat", "+16.2% wHeAt", "+16.2% WHEAT"] {
            let stat = parse_line(line).unwrap();
            assert_eq!(stat.name, "Heat", "{line}");
            assert_eq!(stat.text, "+16.2% Heat", "{line}");
        }
        assert_eq!(parse_line("+16.2% 9toxin").unwrap().name, "Toxin");
        assert_eq!(parse_line("+12.3%>lmpact").unwrap().name, "Impact");
        assert_eq!(parse_line("-105.2%（Šlash").unwrap().text, "-105.2% Slash");
    }

    #[test]
    fn damage_icons_do_not_complete_unverified_values_or_stat_names() {
        for line in [
            "16.2% WHeat",
            "+16..2% WHeat",
            "+16.2% 8Heat",
            "+16.2% 8heat",
            "+16.2% ١Heat",
            "+16.2%%Heat",
            "+16.2% -Heat",
            "+16.2% +Heat",
            "+16.2% −Heat",
            "+16.2% .Heat",
        ] {
            assert!(parse_line(line).is_none(), "{line}");
        }
        for line in [
            "+16.2 WHeat",
            "+16.2% WHeat Extra",
            "+16.2% WWHeat",
            "+16.2% WUnknown",
            "+16.2% 入",
        ] {
            assert_ne!(parse_line(line).unwrap().name, "Heat", "{line}");
        }
        assert_eq!(parse_line("+16.2% Heat").unwrap().text, "+16.2% Heat");
    }

    #[test]
    fn parenthetical_qualifiers_preserve_stat_boundaries_for_both_layouts() {
        for (row, name, expected) in [
            (
                "+105.8% Fire Rate (x2 for\nBows)",
                "Fire Rate",
                "+105.8% Fire Rate (x2 for Bows)",
            ),
            (
                "+105.8% Fire Rate(x2 for\nBows)",
                "Fire Rate",
                "+105.8% Fire Rate (x2 for Bows)",
            ),
            (
                "+105.8% Fire Rate\n(x2 for Bows/\nSnipers)",
                "Fire Rate",
                "+105.8% Fire Rate (x2 for Bows/ Snipers)",
            ),
            (
                "+217.6% Critical Chance (x2 for Heavy\nAttacks)",
                "Critical Chance",
                "+217.6% Critical Chance (x2 for Heavy Attacks)",
            ),
            (
                "+105.8% Fire Rate (\nx2 for Bows)",
                "Fire Rate",
                "+105.8% Fire Rate (x2 for Bows)",
            ),
            (
                "+217.6% Critical Chance (\nX2 for Heavy\nAttacks)",
                "Critical Chance",
                "+217.6% Critical Chance (X2 for Heavy Attacks)",
            ),
            (
                "+105.8% Fire Rate\n(\nx2 for Bows)",
                "Fire Rate",
                "+105.8% Fire Rate (x2 for Bows)",
            ),
        ] {
            let text = format!("{row}\n+100.2% Status Damage\n-104.8% Slash");
            let stats = parse_stats(&text);
            assert_eq!(stats.len(), 3, "{text}");
            assert_eq!(stats[0].name, name);
            assert_eq!(stats[0].text, expected);
            assert_eq!(stats[1].text, "+100.2% Status Damage");
            assert_eq!(stats[2].text, "-104.8% Slash");
            assert!(!has_unread_stat(&text));
        }
        let (untouched, verified) =
            normalize_qualifiers("+105.8% Fire Rate (x2 for\n−104.8% Slash\n+100% Status Damage");
        assert!(!verified);
        assert!(untouched.contains("\n−104.8% Slash\n"));
        for multiplier in ["x1.07 Damage to Infested", "x2 Damage to Grineer"] {
            let text = format!("+105.8% Fire Rate (\n{multiplier}\n+100% Status Damage");
            let (normalized, verified) = normalize_qualifiers(&text);
            assert!(!verified, "{text}");
            assert!(normalized.contains(&format!("\n{multiplier}\n")), "{text}");
            assert!(
                parse_stats(&text)
                    .iter()
                    .any(|stat| stat.text == multiplier)
            );
            assert!(has_unread_stat(&text));
        }
        for row in [
            "+105.8% Fire Rate (x3 for\nBows)",
            "+105.8% Fire Rate (x2 for",
            "+105.8% Fire Rate (x2 for\n+99% Critical Chance",
            "+105.8% Fire Rate (x2 for\n123 Missing Sign",
            "+105.8% Fire Rate (x2 for Bows) extra",
            "+105.8% Fire Rate (x2 for Bows)\n(x2 for Bows)",
        ] {
            let text = format!("{row}\n+100.2% Status Damage\n-104.8% Slash");
            assert!(has_unread_stat(&text), "{text}");
            let stats = parse_stats(&text);
            assert!(
                stats.iter().any(|s| s.text == "+100.2% Status Damage"),
                "{text}"
            );
            assert!(stats.iter().any(|s| s.text == "-104.8% Slash"), "{text}");
        }
    }

    #[test]
    fn plain_flat_stats_keep_unit_and_precision() {
        let stats = parse_stats("+2.4 Punch Through\n+2 Range\n+3 Initial Combo");
        assert_eq!(stats.len(), 3);
        assert_eq!(stats[0].unit, Unit::Flat);
        assert_eq!(stats[0].half_step, 0.05);
        assert_eq!(stats[1].unit, Unit::Flat);
        assert_eq!(stats[2].unit, Unit::Count);
        assert_eq!(stats[0].text, "+2.4 Punch Through");
    }

    #[test]
    fn physical_roll_band_rejects_out_of_range_and_invalid_shape() {
        let base = Base {
            value: 0.01,
            unit: Unit::Percent,
            reverse: false,
        };
        let shape = Shape {
            disposition: 1.2,
            rank: 8,
            buffs: 3,
            curses: 1,
        };
        let parse = |text| parse_stats(text).remove(0);
        let tag = "WeaponCritDamageMod";
        for text in [
            "+91.1% Critical Damage",
            "+101.1% Critical Damage",
            "+111.4% Critical Damage",
        ] {
            assert!(
                valid_roll_band(&parse(text), tag, &base, &shape).is_some(),
                "{text}"
            );
        }
        for text in [
            "+90.9% Critical Damage",
            "+111.6% Critical Damage",
            "+201.1% Critical Damage",
        ] {
            assert!(
                valid_roll_band(&parse(text), tag, &base, &shape).is_none(),
                "{text}"
            );
        }
        let good = parse("+101.1% Critical Damage");
        assert!(valid_roll_band(&good, tag, &base, &Shape { rank: 9, ..shape }).is_none());
        assert!(
            valid_roll_band(
                &good,
                tag,
                &base,
                &Shape {
                    disposition: f32::NAN,
                    ..shape
                }
            )
            .is_none()
        );
        assert!(
            valid_roll_band(
                &good,
                tag,
                &Base {
                    unit: Unit::Flat,
                    ..base
                },
                &shape
            )
            .is_none()
        );
        let faction = Base {
            value: 0.005,
            unit: Unit::Multiplier,
            reverse: false,
        };
        let faction_tag = "WeaponMeleeFactionDamageInfested";
        assert!(
            valid_roll_band(
                &parse("x0.62 Damage to Infested"),
                faction_tag,
                &faction,
                &shape
            )
            .is_some()
        );
        assert!(
            valid_roll_band(
                &parse("x0.42 Damage to Infested"),
                faction_tag,
                &faction,
                &shape
            )
            .is_none()
        );
        assert!(
            valid_roll_band(
                &parse("x1.62 Damage to Infested"),
                faction_tag,
                &faction,
                &shape
            )
            .is_none()
        );
        assert!(
            valid_roll_band(
                &parse("-101.1% Critical Damage"),
                tag,
                &base,
                &Shape { curses: 0, ..shape }
            )
            .is_none()
        );
    }

    #[test]
    fn grade_never_guesses_a_rounded_boundary_or_wrong_unit() {
        let base = Base {
            value: 0.016_666,
            unit: Unit::Percent,
            reverse: false,
        };
        let shape = Shape {
            disposition: 1.0,
            rank: 8,
            buffs: 2,
            curses: 0,
        };
        let displayed = formula::display("WeaponCritChanceMod", &base, 0.5, false, &shape);
        let stat = parse_stats(&format!("+{:.1}% Critical Chance", displayed.value)).remove(0);
        assert_eq!(
            grade_stat(&stat, "WeaponCritChanceMod", &base, &shape),
            Some(Grade::B)
        );
        let mut unknown = stat.clone();
        unknown.half_step = 100.0;
        assert_eq!(
            grade_stat(&unknown, "WeaponCritChanceMod", &base, &shape),
            None
        );
        unknown.unit = Unit::Flat;
        assert_eq!(
            grade_stat(&unknown, "WeaponCritChanceMod", &base, &shape),
            None
        );
    }
}
