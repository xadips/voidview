//! Weapon identity and class resolution for Riven grading.

use riven::{RivenClass, RivenExport};

pub(crate) fn find_weapon<'a>(
    data: &'a RivenExport,
    text: &str,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> Option<(&'a riven::Weapon, RivenClass)> {
    let (path, weapon) = identified_weapon(data, text)?;
    let class = match weapon.category.as_str() {
        "LongGuns" => {
            use warframe_acquisition::PrimaryWeaponSubtype;
            let catalog = catalog?;
            let item = catalog.resolve(path)?;
            if !item.name().eq_ignore_ascii_case(&weapon.name) {
                return None;
            }
            match catalog.primary_weapon_subtype(path)? {
                PrimaryWeaponSubtype::Rifle | PrimaryWeaponSubtype::Bow => RivenClass::Rifle,
                PrimaryWeaponSubtype::Shotgun => RivenClass::Shotgun,
            }
        }
        category => fixed_class(category)?,
    };
    Some((weapon, class))
}

fn fixed_class(category: &str) -> Option<RivenClass> {
    Some(match category {
        "Melee" => RivenClass::Melee,
        "Pistols" => RivenClass::Pistol,
        "SpaceGuns" => RivenClass::Archgun,
        _ => return None,
    })
}

pub(crate) fn identified_weapon<'a>(
    data: &'a RivenExport,
    text: &str,
) -> Option<(&'a str, &'a riven::Weapon)> {
    identify_weapon_prefix(data, text).map(|(path, weapon, _)| (path, weapon))
}

// Duplicate export paths may denote the same printed weapon. Only collapse
// them when all grading inputs and the class implied by the category agree.
fn equivalent_exact<'a>(
    mut candidates: impl Iterator<Item = (&'a String, &'a riven::Weapon)>,
) -> Option<(&'a str, &'a riven::Weapon)> {
    let (path, weapon) = candidates.next()?;
    if path.to_ascii_lowercase().contains("modular") {
        return None;
    }
    for (other_path, other) in candidates {
        if other_path.to_ascii_lowercase().contains("modular")
            || fixed_class(&weapon.category).is_none()
            || !weapon.name.eq_ignore_ascii_case(&other.name)
            || weapon.category != other.category
            || !weapon
                .attenuation
                .is_some_and(|value| value.is_finite() && value > 0.0)
            || weapon.attenuation != other.attenuation
        {
            return None;
        }
    }
    Some((path, weapon))
}

pub(crate) fn exact_named_weapon<'a>(
    data: &'a RivenExport,
    name: &str,
) -> Option<(&'a str, &'a riven::Weapon)> {
    equivalent_exact(
        data.weapons
            .iter()
            .filter(|(_, weapon)| weapon.name.eq_ignore_ascii_case(name)),
    )
}

/// Resolve only the weapon-name tokens, never the Riven affix or the stat rows.
/// Exact export names win; otherwise an edit is allowed only for one export family.
pub(crate) fn identify_weapon_prefix<'a>(
    data: &'a RivenExport,
    text: &str,
) -> Option<(&'a str, &'a riven::Weapon, usize)> {
    let lines: Vec<String> = text
        .lines()
        .map(str::trim)
        .take_while(|line| {
            !(line.starts_with(['+', '-', 'x', 'X']) && line.chars().any(|c| c.is_ascii_digit()))
        })
        .map(str::to_lowercase)
        .collect();
    let candidates = data.weapons.iter().filter(|(_, weapon)| {
        let name = weapon.name.to_lowercase();
        !name.is_empty()
            && lines
                .iter()
                .any(|line| line == &name || line.starts_with(&format!("{name} ")))
    });
    let longest = candidates
        .clone()
        .map(|(_, weapon)| weapon.name.len())
        .max();
    if let Some(longest) = longest {
        let (path, weapon) =
            equivalent_exact(candidates.filter(|(_, weapon)| weapon.name.len() == longest))?;
        return Some((path, weapon, weapon.name.split_whitespace().count()));
    }
    let mut fuzzy = Vec::new();
    for (path, weapon) in &data.weapons {
        if path.to_ascii_lowercase().contains("modular") {
            continue;
        }
        let name = riven::sheet::normalize_name(&weapon.name);
        // The prefix is taken from raw OCR words; normalization splits punctuation such
        // as the hyphen in MK1-Braton and must not change how many words we consume.
        let count = weapon.name.split_whitespace().count();
        if name.chars().filter(|c| c.is_alphanumeric()).count() < 4 || count == 0 {
            continue;
        }
        let matches = lines.iter().any(|line| {
            let prefix = line.split_whitespace().take(count).collect::<Vec<_>>();
            prefix.len() == count
                && prefix.iter().all(|word| {
                    word.chars().any(char::is_alphabetic)
                        && word
                            .chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '\''))
                })
                && recognize::matching::edit_distance(
                    &riven::sheet::normalize_name(&prefix.join(" ")),
                    &name,
                ) == 1
        });
        if matches {
            let family = weapon_family(data, weapon);
            fuzzy.push((path.as_str(), weapon, count, family));
        }
    }
    let family = &fuzzy.first()?.3;
    if fuzzy.iter().any(|candidate| &candidate.3 != family) {
        return None;
    }
    if fuzzy.len() == 1 {
        let (path, weapon, count, _) = fuzzy.pop()?;
        return Some((path, weapon, count));
    }
    // Distinct variants in the same family do not establish which variant was printed.
    // A unique verified base is the only safe shared identity.
    let mut bases = data.weapons.iter().filter(|(path, weapon)| {
        !path.to_ascii_lowercase().contains("modular")
            && riven::sheet::normalize_name(&weapon.name) == *family
    });
    let (path, weapon) = bases.next()?;
    if bases.next().is_some() {
        return None;
    }
    let count = fuzzy.first()?.2;
    fuzzy
        .iter()
        .all(|candidate| candidate.2 == count)
        .then_some((path, weapon, count))
}

pub(crate) fn weapon_family(data: &RivenExport, weapon: &riven::Weapon) -> String {
    let name = riven::sheet::normalize_name(&weapon.name);
    riven::sheet::strip_variants(&name)
        .into_iter()
        .filter(|candidate| {
            candidate != &name
                && data
                    .weapons
                    .iter()
                    .filter(|(base_path, base)| {
                        !base_path.to_ascii_lowercase().contains("modular")
                            && base.category == weapon.category
                            && riven::sheet::normalize_name(&base.name) == *candidate
                    })
                    .count()
                    == 1
        })
        .min_by_key(|candidate| candidate.len())
        .unwrap_or(name)
}

pub(crate) fn exact_weapon_prefix(data: &RivenExport, text: &str) -> bool {
    let Some((_, weapon, count)) = identify_weapon_prefix(data, text) else {
        return false;
    };
    text.lines()
        .take_while(|line| {
            !(line.trim().starts_with(['+', '-', 'x', 'X'])
                && line.chars().any(|c| c.is_ascii_digit()))
        })
        .any(|line| {
            let prefix = line
                .split_whitespace()
                .take(count)
                .collect::<Vec<_>>()
                .join(" ");
            prefix.eq_ignore_ascii_case(&weapon.name)
        })
}
