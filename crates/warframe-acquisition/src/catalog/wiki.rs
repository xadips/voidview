use super::{CatalogIndex, WfcdItem};

impl CatalogIndex {
    /// Exact Foundry paths checked against the official Wiki API on 2026-12-04.
    /// WFCD catalogue SHA-256 819ac2199bcac965fcc7db89cae35b3768a477ce7411e6cbaf443cba373c2acd;
    /// public export manifest ExportRecipes_en.json!00_oac+LCAtIyqDxZF8Qe1ZZA.
    /// New catalogue entries continue through the ordinary dynamic resolver.
    pub fn audited_foundry_wiki_url(unique_name: &str) -> Option<&'static str> {
        static ROUTES: std::sync::OnceLock<std::collections::BTreeMap<&'static str, &'static str>> =
            std::sync::OnceLock::new();
        ROUTES
            .get_or_init(|| {
                include_str!("foundry_wiki_2026_12.tsv")
                    .lines()
                    .filter_map(|line| line.split_once('\t'))
                    .collect()
            })
            .get(unique_name)
            .copied()
    }

    pub(super) fn index_component_wiki_owners(&mut self, items: &[WfcdItem]) {
        use super::{Category, ComponentKind, classify_item};

        let mut seen_items = std::collections::BTreeSet::new();
        for parent in items {
            let url = parent
                .wikia_url
                .as_deref()
                .filter(|url| valid_wiki_url(url))
                .map(str::to_owned);
            let first = seen_items.insert(parent.unique_name.as_str());
            if !first || url.is_some() {
                self.item_wiki_urls
                    .entry(parent.unique_name.clone())
                    .and_modify(|previous| {
                        if *previous != url {
                            *previous = None;
                        }
                    })
                    .or_insert(if first { url } else { None });
            }
            if !matches!(
                classify_item(parent),
                Some(Category::Frame | Category::Weapon)
            ) {
                continue;
            }
            let Some(recipe) = self.helper_recipe(&parent.unique_name) else {
                continue;
            };
            let paths: Vec<_> = recipe
                .components
                .iter()
                .filter(|slot| slot.kind == ComponentKind::Part)
                .map(|slot| slot.path.clone())
                .collect();
            let evidence = Some(parent.unique_name.clone());
            for path in paths {
                self.component_wiki_owners
                    .entry(path)
                    .and_modify(|previous| {
                        if *previous != evidence {
                            *previous = None;
                        }
                    })
                    .or_insert_with(|| evidence.clone());
            }
        }
    }

    pub fn item_wiki_url(&self, unique_name: &str) -> Option<&str> {
        self.item_wiki_urls
            .get(unique_name)
            .and_then(Option::as_deref)
    }

    pub fn is_wiki_search_item(&self, unique_name: &str, name: &str) -> bool {
        self.resolve(unique_name).is_some_and(|item| {
            item.name() == name
                && (item.category() == Some(super::Category::Resource)
                    || unique_name.starts_with("/Lotus/Types/Items/"))
        })
    }

    pub fn component_owner_wiki_url(&self, unique_name: &str) -> Option<&str> {
        self.component_wiki_owners
            .get(unique_name)
            .and_then(Option::as_deref)
            .and_then(|parent| self.item_wiki_url(parent))
    }
}

fn valid_wiki_url(url: &str) -> bool {
    let Some(page) = url.strip_prefix("https://wiki.warframe.com/w/") else {
        return false;
    };
    if page.is_empty() {
        return false;
    }
    let mut bytes = page.bytes();
    let mut decoded = Vec::new();
    while let Some(byte) = bytes.next() {
        let byte = if byte == b'%' {
            let (Some(a), Some(b)) = (bytes.next(), bytes.next()) else {
                return false;
            };
            let (Some(a), Some(b)) = ((a as char).to_digit(16), (b as char).to_digit(16)) else {
                return false;
            };
            (a * 16 + b) as u8
        } else {
            if !byte.is_ascii_alphanumeric()
                && !matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/' | b'\'' | b'(' | b')')
            {
                return false;
            }
            byte
        };
        if byte.is_ascii_control() || matches!(byte, b'?' | b'#' | b'\\' | b':') {
            return false;
        }
        decoded.push(byte);
    }
    !decoded
        .split(|byte| *byte == b'/')
        .any(|segment| segment == b"." || segment == b"..")
}

#[cfg(test)]
mod wiki_tests {
    use super::*;

    #[test]
    fn audited_foundry_snapshot_is_complete_sorted_and_resolvable() {
        let mut previous = "";
        let mut count = 0;
        for line in include_str!("foundry_wiki_2026_12.tsv").lines() {
            let (path, url) = line.split_once('\t').unwrap();
            assert!(path.starts_with("/Lotus/") && path > previous, "{path}");
            assert!(url.starts_with("https://wiki.warframe.com/w/"), "{url}");
            assert_eq!(CatalogIndex::audited_foundry_wiki_url(path), Some(url));
            previous = path;
            count += 1;
        }
        assert_eq!(count, 3211);
        assert_eq!(
            CatalogIndex::audited_foundry_wiki_url("/Lotus/unknown"),
            None
        );
        for (path, suffix) in [
            (
                "/Lotus/Types/Recipes/Weapons/WeaponParts/ArchSwordShieldAegis",
                "/Centaur#Acquisition",
            ),
            (
                "/Lotus/Types/Recipes/Weapons/WeaponParts/CrpGhostCatcherGlaivePartCore",
                "/Xoris#Acquisition",
            ),
            (
                "/Lotus/Types/Recipes/WarframeRecipes/AnimaChassisComponent",
                "/Equinox#Night_Aspect",
            ),
            (
                "/Lotus/Types/Recipes/Weapons/WeaponParts/CorvasPrimeBarrel",
                "/Corvas_Prime#Acquisition",
            ),
        ] {
            assert!(
                CatalogIndex::audited_foundry_wiki_url(path)
                    .unwrap()
                    .ends_with(suffix)
            );
        }
    }

    #[test]
    fn component_owners_require_unambiguous_recipe_parts_and_safe_urls() {
        let raw = br#"[
          {"uniqueName":"/Lotus/Weapon/Shedu","name":"Shedu","type":"Rifle","category":"Primary","masterable":true,"wikiaUrl":"https://wiki.warframe.com/w/Shedu","components":[
            {"uniqueName":"/Lotus/Types/Recipes/SheduBlueprint","name":"Blueprint"},
            {"uniqueName":"/Lotus/Types/Recipes/SheduBarrelComponent","name":"Barrel"},
            {"uniqueName":"/Lotus/Weapon/Other","name":"Other"}]},
          {"uniqueName":"/Lotus/Weapon/Other","name":"Other","type":"Rifle","category":"Primary","masterable":true},
          {"uniqueName":"/Lotus/Weapon/Prime","name":"Acceltra Prime","type":"Rifle","category":"Primary","masterable":true,"wikiaUrl":"https://wiki.warframe.com/w/Acceltra%2FPrime","components":[
            {"uniqueName":"/Lotus/Types/Recipes/AcceltraPrimeBlueprint","name":"Blueprint","tradable":true,"ducats":15},
            {"uniqueName":"/Lotus/Parts/AcceltraPrimeBarrel","name":"Barrel","tradable":true,"ducats":15}]},
          {"uniqueName":"/Lotus/Archwing/Odonata","name":"Odonata","type":"Archwing","category":"Archwing","masterable":true,"wikiaUrl":"https://wiki.warframe.com/w/Odonata","components":[
            {"uniqueName":"/Lotus/Types/Recipes/OdonataBlueprint","name":"Blueprint"},
            {"uniqueName":"/Lotus/Types/Recipes/OdonataChassisComponent","name":"Harness"}]},
          {"uniqueName":"/Lotus/Archwing/OdonataPrime","name":"Odonata Prime","type":"Archwing","category":"Archwing","masterable":true,"wikiaUrl":"https://wiki.warframe.com/w/Odonata%2FPrime","components":[
            {"uniqueName":"/Lotus/Types/Recipes/OdonataPrimeBlueprint","name":"Blueprint","tradable":true,"ducats":15},
            {"uniqueName":"/Lotus/Types/Recipes/OdonataPrimeWingsComponent","name":"Wings","tradable":true,"ducats":15}]},
          {"uniqueName":"/Lotus/Frame/Ash","name":"Ash","type":"Warframe","category":"Warframes","masterable":true,"wikiaUrl":"https://wiki.warframe.com/w/Ash","components":[
            {"uniqueName":"/Lotus/Types/Recipes/AshBlueprint","name":"Blueprint"},
            {"uniqueName":"/Lotus/Types/Recipes/AshHelmetComponent","name":"Neuroptics"}]},
          {"uniqueName":"/Lotus/Weapon/A","name":"A","type":"Rifle","category":"Primary","masterable":true,"wikiaUrl":"https://wiki.warframe.com/w/A","components":[
            {"uniqueName":"/Lotus/Types/Recipes/ABlueprint","name":"Blueprint"},
            {"uniqueName":"/Lotus/Types/Recipes/SharedComponent","name":"Barrel"}]},
          {"uniqueName":"/Lotus/Weapon/B","name":"B","type":"Rifle","category":"Primary","masterable":true,"wikiaUrl":42,"components":[
            {"uniqueName":"/Lotus/Types/Recipes/BBlueprint","name":"Blueprint"},
            {"uniqueName":"/Lotus/Types/Recipes/SharedComponent","name":"Barrel"},
            {"uniqueName":"/Lotus/Types/Recipes/BBarrelComponent","name":"Barrel"}]}
        ]"#;
        let index = CatalogIndex::from_wfcd_json(raw).unwrap();
        for (path, expected) in [
            (
                "/Lotus/Types/Recipes/SheduBarrelComponent",
                "https://wiki.warframe.com/w/Shedu",
            ),
            (
                "/Lotus/Parts/AcceltraPrimeBarrel",
                "https://wiki.warframe.com/w/Acceltra%2FPrime",
            ),
            (
                "/Lotus/Types/Recipes/OdonataChassisComponent",
                "https://wiki.warframe.com/w/Odonata",
            ),
            (
                "/Lotus/Types/Recipes/OdonataPrimeWingsComponent",
                "https://wiki.warframe.com/w/Odonata%2FPrime",
            ),
            (
                "/Lotus/Types/Recipes/AshHelmetComponent",
                "https://wiki.warframe.com/w/Ash",
            ),
        ] {
            assert_eq!(
                index.component_owner_wiki_url(path),
                Some(expected),
                "{path}"
            );
        }
        for path in [
            "/Lotus/Weapon/Other",
            "/Lotus/Types/Recipes/SharedComponent",
            "/Lotus/Types/Recipes/BBarrelComponent",
        ] {
            assert_eq!(index.component_owner_wiki_url(path), None, "{path}");
        }
    }

    #[test]
    fn wiki_destinations_are_exact_official_article_urls() {
        for url in [
            "https://wiki.warframe.com/w/Ash",
            "https://wiki.warframe.com/w/Ash%2FPrime",
            "https://wiki.warframe.com/w/Corvas_Prime_(Atmosphere)",
        ] {
            assert!(valid_wiki_url(url), "{url}");
        }
        for url in [
            "http://wiki.warframe.com/w/Ash",
            "https://wiki.warframe.com.evil/w/Ash",
            "https://user@wiki.warframe.com/w/Ash",
            "https://wiki.warframe.com/w/Ash?x=1",
            "https://wiki.warframe.com/w/Ash#test",
            "https://wiki.warframe.com/w/Ash%3Ftest",
            "https://wiki.warframe.com/w/Ash%xx",
            "https://wiki.warframe.com/w/%2e%2e/Ash",
            "https://wiki.warframe.com/w/Special%3aSearch",
            "https://wiki.warframe.com/w/",
        ] {
            assert!(!valid_wiki_url(url), "{url}");
        }
    }
}
