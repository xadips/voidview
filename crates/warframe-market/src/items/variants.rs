//! Verified public identities whose collection paths encode a market subtype.
use super::{Listing, MarketItems};

const RIVENS: &[(&str, Option<&str>, &str)] = &[
    (
        "rifle_riven_mod_veiled",
        Some("LotusRifleRandomModRare"),
        "RawRifleRandomMod",
    ),
    (
        "shotgun_riven_mod_veiled",
        Some("LotusShotgunRandomModRare"),
        "RawShotgunRandomMod",
    ),
    (
        "pistol_riven_mod_veiled",
        Some("LotusPistolRandomModRare"),
        "RawPistolRandomMod",
    ),
    (
        "melee_riven_mod_veiled",
        Some("PlayerMeleeWeaponRandomModRare"),
        "RawMeleeRandomMod",
    ),
    (
        "kitgun_riven_mod_veiled",
        Some("LotusModularPistolRandomModRare"),
        "RawModularPistolRandomMod",
    ),
    (
        "zaw_riven_mod_veiled",
        Some("LotusModularMeleeRandomModRare"),
        "RawModularMeleeRandomMod",
    ),
    (
        "archgun_riven_mod_veiled",
        Some("LotusArchgunRandomModRare"),
        "RawArchgunRandomMod",
    ),
    (
        "companion_weapon_riven_mod_veiled",
        None,
        "RawSentinelWeaponRandomMod",
    ),
];
const RIVEN_PREFIX: &str = "/Lotus/Upgrades/Mods/Randomized/";
const GALVANIZED: &[(&str, &str, &str)] = &[
    (
        "galvanized_reflex",
        "/Lotus/Upgrades/Mods/Melee/Expert/WeaponHeavyAttackEfficiencySPSubMod",
        "/Lotus/Upgrades/Mods/Melee/Expert/WeaponHeavyAttackEfficiencySPMod",
    ),
    (
        "galvanized_elementalist",
        "/Lotus/Upgrades/Mods/Melee/Expert/WeaponMeleeStatusChanceSPSubMod",
        "/Lotus/Upgrades/Mods/Melee/Expert/WeaponMeleeStatusChanceSPMod",
    ),
];

pub(super) fn is_galvanized_slug(slug: Option<&str>) -> bool {
    GALVANIZED.iter().any(|(s, _, _)| slug == Some(*s))
}

pub(super) fn valid_galvanized(entry: &super::ItemEntry) -> bool {
    GALVANIZED.iter().any(|(slug, _, held)| {
        entry.slug.as_deref() == Some(*slug) && entry.catalog_path.as_deref() == Some(*held)
    }) && entry.name.is_some()
        && entry.max_rank.is_some()
        && entry.subtypes.is_empty()
        && !entry.is_set
        && !entry.star_counted
}

pub(super) fn normalize_market_path(slug: Option<&str>, path: String, valid_shape: bool) -> String {
    if valid_shape
        && let Some((_, _, held)) = GALVANIZED
            .iter()
            .find(|(s, market, _)| slug == Some(*s) && path == *market)
    {
        return (*held).to_owned();
    }
    path
}

const FISH: &str = "/Lotus/Types/Items/Fish/";
const DUVIRI_PUBLIC: &str = "/Lotus/Types/Gameplay/Duviri/Resource/Fish/";

fn fish_public_path(held: &str) -> Option<(String, &'static str)> {
    let name = held.strip_prefix(FISH)?;
    if let Some(tail) = name.strip_prefix("Duviri/") {
        return Some((format!("{DUVIRI_PUBLIC}{tail}"), "small"));
    }
    let (base, size) = if name.starts_with("Solaris/") {
        if let Some(prefix) = name.strip_suffix("LargeItem") {
            (format!("{prefix}Item"), "large")
        } else if let Some(prefix) = name.strip_suffix("MediumItem") {
            (format!("{prefix}Item"), "medium")
        } else if name.ends_with("Item") {
            (name.to_owned(), "small")
        } else {
            return None;
        }
    } else if name.starts_with("Deimos/") || name.starts_with("Eidolon/") {
        if let Some(prefix) = name.strip_suffix("ItemLarge") {
            (format!("{prefix}Item"), "large")
        } else if let Some(prefix) = name.strip_suffix("ItemMedium") {
            (format!("{prefix}Item"), "medium")
        } else if name.ends_with("Item") {
            (name.to_owned(), "small")
        } else {
            return None;
        }
    } else {
        return None;
    };
    Some((format!("{FISH}{base}"), size))
}

fn fish_held_path(public: &str, subtype: &str) -> Option<String> {
    let size = match subtype {
        "small" | "basic" => "",
        "medium" | "adorned" => "Medium",
        "large" | "magnificent" => "Large",
        _ => return None,
    };
    if let Some(tail) = public.strip_prefix(DUVIRI_PUBLIC) {
        return (subtype == "small").then(|| format!("{FISH}Duviri/{tail}"));
    }
    let tail = public.strip_prefix(FISH)?;
    if tail.starts_with("Solaris/") {
        return Some(format!("{FISH}{}{size}Item", tail.strip_suffix("Item")?));
    }
    if tail.starts_with("Deimos/") || tail.starts_with("Eidolon/") {
        return Some(format!("{public}{size}"));
    }
    None
}

impl MarketItems {
    fn variant_listing(
        &self,
        slug: Option<&str>,
        public_path: Option<&str>,
        held: &str,
        subtype: &str,
        vocabulary: &[&str],
    ) -> Option<Listing<'_>> {
        let (id, entry) = if let Some(path) = public_path {
            let ids = self.by_path.get(path)?;
            if ids.len() != 1 {
                return None;
            }
            let id = &ids[0];
            (id, self.entries.get(id)?)
        } else {
            let mut entries = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.slug.as_deref() == slug);
            let entry = entries.next()?;
            if entries.next().is_some() {
                return None;
            }
            entry
        };
        if slug.is_some() && entry.slug.as_deref() != slug {
            return None;
        }
        if entry.name.is_none()
            || entry.is_set
            || entry.star_counted
            || entry.max_rank.is_some()
            || entry.catalog_path.as_deref() != public_path
            || entry.subtypes.len() != vocabulary.len()
            || !vocabulary
                .iter()
                .all(|word| entry.subtypes.iter().any(|s| s == word))
        {
            return None;
        }
        if held != public_path.unwrap_or("") && self.by_path.contains_key(held) {
            return None;
        }
        let subtype = entry.subtypes.iter().find(|s| s.as_str() == subtype)?;
        Some(Listing {
            item_id: id,
            rank: None,
            subtype: Some(subtype),
            per_trade: entry.bulk_tradable.then_some(1),
        })
    }

    pub(super) fn variant_holding(&self, held: &str) -> Option<Listing<'_>> {
        if let Some((market, size)) = fish_public_path(held) {
            let (_, entry) = self.entry_for_path(&market)?;
            let quality = entry.subtypes.iter().any(|s| s == "basic");
            let subtype = if quality {
                match size {
                    "small" => "basic",
                    "medium" => "adorned",
                    _ => "magnificent",
                }
            } else {
                size
            };
            let vocabulary: &[&str] = if quality {
                &["basic", "adorned", "magnificent"]
            } else if market.starts_with(DUVIRI_PUBLIC) {
                &["small"]
            } else {
                &["small", "medium", "large"]
            };
            return self.variant_listing(None, Some(&market), held, subtype, vocabulary);
        }
        let raw = held.strip_prefix(RIVEN_PREFIX)?;
        let (slug, market, _) = RIVENS.iter().find(|(_, _, path)| *path == raw)?;
        let market_path = market.map(|path| format!("{RIVEN_PREFIX}{path}"));
        self.variant_listing(
            Some(slug),
            market_path.as_deref(),
            held,
            "unrevealed",
            &["unrevealed", "revealed"],
        )
    }

    pub(super) fn variant_row(
        &self,
        id: &str,
        rank: Option<u32>,
        subtype: Option<&str>,
    ) -> Option<String> {
        if rank.is_some() {
            return None;
        }
        let subtype = subtype?;
        let entry = self.entries.get(id)?;
        if let Some(path) = entry
            .catalog_path
            .as_deref()
            .and_then(|path| fish_held_path(path, subtype))
            && self
                .variant_holding(&path)
                .is_some_and(|listing| listing.item_id == id && listing.subtype == Some(subtype))
        {
            return Some(path);
        }
        if subtype == "unrevealed" {
            let (_, _, raw) = RIVENS
                .iter()
                .find(|(slug, _, _)| entry.slug.as_deref() == Some(*slug))?;
            let path = format!("{RIVEN_PREFIX}{raw}");
            if self
                .variant_holding(&path)
                .is_some_and(|listing| listing.item_id == id)
            {
                return Some(path);
            }
        }
        None
    }

    /// Identify a sculpture for opening its public price page without inferring star counts.
    pub fn sculpture_for_holding(&self, path: &str) -> Option<(&str, &str)> {
        if !path.starts_with("/Lotus/Types/Items/FusionTreasures/") {
            return None;
        }
        let ids = self.by_path.get(path)?;
        if ids.len() != 1 {
            return None;
        }
        let id = &ids[0];
        let entry = self.entries.get(id)?;
        let name = entry.name.as_deref()?;
        let slug = self.public_slug(id)?;
        if !entry.is_set
            && entry.star_counted
            && entry.max_rank.is_none()
            && entry.subtypes.is_empty()
            && name.starts_with("Ayatan ")
            && name.ends_with(" Sculpture")
            && slug.starts_with("ayatan_")
            && slug.ends_with("_sculpture")
        {
            Some((name, slug))
        } else {
            None
        }
    }
}
