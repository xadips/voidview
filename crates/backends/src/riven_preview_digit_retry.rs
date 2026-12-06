//! Bounded reread of a malformed signed numeric token, constrained by roll data.
use super::identity;
use recognize::{
    Charset, ImageView, Layout, OcrEngine, OcrOutput, OcrRequest, PixelRect, riven_preview,
};
use riven::{RivenExport, cycle, formula};
use std::collections::BTreeSet;

// Detect a malformed numeric token independently of whether a glyph has a
// known mapping, so a fresh read can resolve unfamiliar symbols.
fn malformed(token: &str) -> bool {
    let chars: Vec<_> = token.chars().collect();
    if !(3..=16).contains(&chars.len()) || !matches!(chars[0], '+' | '-' | 'x' | 'X') {
        return false;
    }
    let end = chars.len() - usize::from(chars.last() == Some(&'%'));
    if end <= 1 {
        return false;
    }
    let body = &chars[1..end];
    let unknown = body
        .iter()
        .filter(|c| !c.is_ascii_digit() && **c != '.')
        .count();
    let dots = body.iter().filter(|c| **c == '.').count();
    (1..=3).contains(&unknown)
        && dots <= 1
        && body.first() != Some(&'.')
        && body.last() != Some(&'.')
        && body
            .iter()
            .all(|c| !matches!(*c, '+' | '-' | '%' | 'x' | 'X'))
}

fn mapped(token: &str) -> Option<String> {
    if !malformed(token) {
        return None;
    }
    token
        .chars()
        .enumerate()
        .map(|(i, c)| {
            if i == 0 {
                return Some(c);
            }
            Some(match c {
                'i' | 'I' | 'l' | '|' => '1',
                'o' | 'O' => '0',
                's' | 'S' => '5',
                'z' | 'Z' => '2',
                'B' => '8',
                c if c.is_ascii_digit() || c == '.' || c == '%' => c,
                _ => return None,
            })
        })
        .collect()
}

fn consistent(observed: &str, fresh: &str) -> bool {
    let old: Vec<_> = observed.chars().collect();
    let new: Vec<_> = fresh.chars().collect();
    old.len() == new.len()
        && old.iter().zip(new).enumerate().all(|(i, (&a, b))| {
            if i == 0 || a.is_ascii_digit() || matches!(a, '.' | '%') {
                a == b
            } else if a == ',' {
                b == '.'
            } else {
                b.is_ascii_digit()
            }
        })
}

pub(super) fn contains_candidate(text: &str) -> bool {
    text.lines()
        .any(|line| line.split_whitespace().next().is_some_and(malformed))
}

fn in_crop(crop: PixelRect, rect: PixelRect) -> bool {
    rect.width > 0
        && rect.height > 0
        && rect
            .x
            .checked_add(rect.width)
            .is_some_and(|x| x <= crop.width)
        && rect
            .y
            .checked_add(rect.height)
            .is_some_and(|y| y <= crop.height)
}

fn eligible(output: &OcrOutput, data: &RivenExport, class: riven::RivenClass, rank: u8) -> bool {
    let text = output.text();
    let Some(body) = text.lines().position(|line| {
        let line = line.trim_start();
        line.starts_with(['+', '-'])
            || line
                .strip_prefix(['x', 'X'])
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    }) else {
        return false;
    };
    let body = text.lines().skip(body).collect::<Vec<_>>().join("\n");
    if cycle::has_unread_stat(&body) {
        return false;
    }
    let stats = cycle::parse_stats(&body);
    if !(2..=4).contains(&stats.len()) {
        return false;
    }
    let mut names = BTreeSet::new();
    let Some(known) = stats
        .iter()
        .map(|stat| {
            if !names.insert(cycle::canonical_stat_name(&stat.name).to_ascii_lowercase()) {
                return None;
            }
            let (tag, base) = super::super::riven_overlay::stat_base(data, class, &stat.name)?;
            Some((stat, tag, base, cycle::is_curse(stat, tag, base)?))
        })
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    let curses = known.iter().filter(|(_, _, _, curse)| *curse).count();
    let buffs = known.len() - curses;
    if !(2..=3).contains(&buffs) || curses > 1 {
        return false;
    }
    let shape = formula::Shape {
        disposition: formula::DEFAULT_DISPOSITION,
        rank,
        buffs,
        curses,
    };
    known
        .iter()
        .all(|(stat, tag, base, _curse)| cycle::valid_roll_band(stat, tag, base, &shape).is_some())
}

pub(super) fn repair_unless(
    frame: &ImageView<'_>,
    located: &riven_preview::Located,
    mut output: OcrOutput,
    engine: &mut dyn OcrEngine,
    export: Option<&RivenExport>,
    (side, catalog): (
        &riven_preview::SideLabels,
        Option<&warframe_acquisition::CatalogIndex>,
    ),
    cancelled: &impl Fn() -> bool,
) -> Option<OcrOutput> {
    if cancelled() {
        return None;
    }
    let Some(data) = export.filter(|data| data.is_usable()) else {
        return Some(output);
    };
    let Some(rank) = located.rank.filter(|rank| *rank <= formula::MAX_RANK) else {
        return Some(output);
    };
    let text = output.text();
    let Some((weapon, class)) = identity::find_with_side(data, &text, catalog, side) else {
        return Some(output);
    };
    if !(super::super::riven_overlay::exact_weapon_prefix(data, &text)
        || identity::exact_modular_title(data, &text, side))
        || weapon.name.is_empty()
    {
        return Some(output);
    }
    let candidates: Vec<_> = output
        .lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            line.words
                .first()
                .filter(|word| malformed(&word.text))
                .map(|_| i)
        })
        .collect();
    if candidates.is_empty() || candidates.len() > 4 {
        return Some(output);
    }
    let mut repaired = output.clone();
    for &index in &candidates {
        let line = &output.lines[index];
        if !(0.50..=1.0).contains(&line.confidence)
            || line.words.len() < 2
            || !(0.50..=1.0).contains(&line.words[0].confidence)
            || line.words[1..]
                .iter()
                .any(|word| !(0.90..=1.0).contains(&word.confidence))
        {
            return Some(output);
        }
        let label = line.words[1..]
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if super::super::riven_overlay::stat_base(data, class, &label).is_none() {
            return Some(output);
        }
        let Some(rect) = riven_preview::single_band_rect(frame, located, line) else {
            return Some(output);
        };
        let Ok(image) = frame.crop(rect) else {
            return Some(output);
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
        let Ok(read) = read else {
            return Some(output);
        };
        let [fresh] = read.lines.as_slice() else {
            return Some(output);
        };
        if !(0.90..=1.0).contains(&fresh.confidence)
            || !in_crop(rect, fresh.bbox)
            || fresh.words.len() != line.words.len()
            || fresh
                .words
                .iter()
                .any(|word| !(0.90..=1.0).contains(&word.confidence) || !in_crop(rect, word.bbox))
        {
            return Some(output);
        }
        let observed = &line.words[0].text;
        let fixed = if fresh.words[0].text == *observed {
            mapped(observed)
        } else if consistent(observed, &fresh.words[0].text) {
            Some(fresh.words[0].text.clone())
        } else {
            None
        };
        let Some(fixed) = fixed else {
            return Some(output);
        };
        if !fresh.words[1..]
            .iter()
            .zip(&line.words[1..])
            .all(|(a, b)| a.text.eq_ignore_ascii_case(&b.text))
        {
            return Some(output);
        }
        repaired.lines[index].words[0].text = fixed;
        repaired.lines[index].words[0].confidence = fresh.words[0].confidence;
        repaired.lines[index].words[0].symbols.clear();
        repaired.lines[index].confidence = fresh.confidence;
    }
    if riven_preview::tight_title_bands(frame, located, &repaired).is_none()
        || !eligible(&repaired, data, class, rank)
    {
        return Some(output);
    }
    output = repaired;
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::{consistent, malformed, mapped};
    #[test]
    fn glyph_detection_and_repair_preserve_sign_and_readable_digits() {
        for (old, new) in [
            ("+i01.1%", "+101.1%"),
            ("-O2.5", "-02.5"),
            ("xO.6S", "x0.65"),
            ("+|0", "+10"),
            ("+S%", "+5%"),
            ("+Z.B%", "+2.8%"),
            ("xO.S", "x0.5"),
        ] {
            assert!(malformed(old));
            assert_eq!(mapped(old).as_deref(), Some(new));
            assert!(consistent(old, new));
        }
        assert!(consistent("+101,1%", "+101.1%"));
        assert_eq!(mapped("+101,1%"), None);
        assert!(!consistent("+101,1%", "+10111%"));
        assert!(malformed("+10?.1%"));
        assert_eq!(mapped("+10?.1%"), None);
        assert!(consistent("+10?.1%", "+101.1%"));
        for wrong in ["-101.1%", "+111.1%", "+101.2%", "+101.1"] {
            assert!(!consistent("+10?.1%", wrong));
        }
        for valid in ["+101.1%", "i01.1%", "+i01..1%", "+i01.-1%", "+iiiii%"] {
            assert!(!malformed(valid));
        }
    }
    #[test]
    fn full_card_roll_validation_rejects_out_of_range_and_duplicate_rows() {
        use riven::{Base, RivenClass, RivenExport, Unit};
        use std::collections::BTreeMap;
        let base = |value| Base {
            value,
            unit: Unit::Percent,
            reverse: false,
        };
        let data = RivenExport {
            affixes: BTreeMap::new(),
            weapons: BTreeMap::new(),
            classes: BTreeMap::from([(
                RivenClass::Rifle,
                BTreeMap::from([
                    ("WeaponDamageAmountMod".into(), base(0.0183333)),
                    ("WeaponCorrosiveDamageMod".into(), base(0.01)),
                    ("WeaponFireIterationsMod".into(), base(0.01)),
                    ("WeaponCritChanceMod".into(), base(0.016666)),
                ]),
            )]),
        };
        let output = |rows: &[&str]| recognize::OcrOutput {
            lines: rows
                .iter()
                .map(|text| {
                    let bbox = recognize::PixelRect {
                        x: 0,
                        y: 0,
                        width: 1,
                        height: 1,
                    };
                    recognize::OcrLine {
                        words: vec![recognize::OcrWord {
                            text: (*text).into(),
                            confidence: 1.0,
                            bbox,
                            symbols: vec![],
                        }],
                        confidence: 1.0,
                        bbox,
                    }
                })
                .collect(),
            elapsed: std::time::Duration::ZERO,
        };
        let rows = [
            "Phenmor Visi-satior",
            "+196.7% Damage",
            "+96.7% Corrosive",
            "+103.4% Multishot",
            "-130.9% Critical Chance",
        ];
        assert!(super::eligible(&output(&rows), &data, RivenClass::Rifle, 8));
        let mut bad = rows;
        bad[1] = "+896.7% Damage";
        assert!(!super::eligible(&output(&bad), &data, RivenClass::Rifle, 8));
        bad = rows;
        bad[2] = "+96.7% Damage";
        assert!(!super::eligible(&output(&bad), &data, RivenClass::Rifle, 8));
    }
}

#[cfg(test)]
#[path = "riven_preview_digit_retry_tests.rs"]
mod retry_tests;
