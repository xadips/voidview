//! What a reward card may be named from: the squad's relic pool, the wider catalogue a near-exact
//! read may fall back on, and the local player's reward as the log names it.

use std::sync::Arc;

use warframe_acquisition::RelicRewardIndex;

/// Which names the cards are matched against.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PoolBasis {
    /// No relic catalogue: there is nothing to read the cards against.
    #[default]
    None,
    /// The rewards of the relics the squad loaded: a fuzzy read may name
    /// only these.
    Squad,
    /// The squad's relics are unknown or list no rewards, so every reward a relic can drop is a
    /// candidate; a weaker read, and the health row says so.
    Everything,
}

/// The names a read matches cards against.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Candidates {
    /// The rewards of the squad's relics, each once, in name order.
    pub pool: Vec<String>,
    /// Every reward a relic can drop, spelled as the reward screen spells it ("2X Forma
    /// Blueprint"). A near-exact read may name a card from it when the pool lacks the reward.
    pub catalogue: Arc<[String]>,
    pub basis: PoolBasis,
}

/// The catalogue of one relic index, kept while the index is the same.
#[derive(Debug, Default)]
pub(crate) struct CatalogueCache {
    index: Option<Arc<RelicRewardIndex>>,
    names: Arc<[String]>,
}

impl CatalogueCache {
    fn names(&mut self, index: &Arc<RelicRewardIndex>) -> Arc<[String]> {
        if !self
            .index
            .as_ref()
            .is_some_and(|known| Arc::ptr_eq(known, index))
        {
            let mut names: Vec<String> = index.reward_names().map(str::to_owned).collect();
            names.sort();
            names.dedup();
            self.names = names.into();
            self.index = Some(Arc::clone(index));
        }
        Arc::clone(&self.names)
    }
}

impl Candidates {
    /// The candidates of the squad whose relics are `relic_paths`, from the relic catalogue
    /// `relics` (`None` while it is not loaded).
    pub(crate) fn derive(
        relics: Option<&Arc<RelicRewardIndex>>,
        relic_paths: &[String],
        cache: &mut CatalogueCache,
    ) -> Self {
        let Some(relics) = relics else {
            return Self::default();
        };
        let catalogue = cache.names(relics);
        let pool = squad_pool(relics, relic_paths);
        let basis = if !pool.is_empty() {
            PoolBasis::Squad
        } else if !catalogue.is_empty() {
            PoolBasis::Everything
        } else {
            PoolBasis::None
        };
        Self {
            pool,
            catalogue,
            basis,
        }
    }

    /// The reward EE.log names by its store path, as the reward screen spells it. `None` when no
    /// single name matches: the read is then not checked against the local reward.
    ///
    /// The session has no item catalogue to resolve paths through, so the path's last segment
    /// ("BratonPrimeBarrel") is compared with the names, ignoring case, spaces and a trailing
    /// "Blueprint". The squad's pool answers first; the wider catalogue only when the pool has
    /// nothing; two different names for one segment answer nothing.
    pub fn local_reward_name(&self, path: &str) -> Option<String> {
        let key = squash(path.rsplit('/').next()?);
        if key.is_empty() {
            return None;
        }
        unique_match(&self.pool, &key).or_else(|| unique_match(&self.catalogue, &key))
    }
}

fn squad_pool(relics: &RelicRewardIndex, relic_paths: &[String]) -> Vec<String> {
    relics
        .reward_names_for_projection_paths(relic_paths)
        .into_iter()
        .map(str::to_owned)
        .collect()
}

fn squash(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn unique_match(names: &[String], key: &str) -> Option<String> {
    let mut found: Option<&String> = None;
    for name in names {
        let bare = name_without_quantity(name);
        let squashed = squash(bare);
        // EE.log names some parts "...Component" ("PerigalePrimeReceiverComponent").
        let bare_key = key.strip_suffix("component").unwrap_or(key);
        if [key, bare_key]
            .iter()
            .any(|k| squashed == *k || format!("{k}blueprint") == squashed)
        {
            match found {
                Some(other) if other != name => return None,
                _ => found = Some(name),
            }
        }
    }
    found.cloned()
}

/// "Forma Blueprint" for "2X Forma Blueprint".
fn name_without_quantity(name: &str) -> &str {
    name.split_once(' ')
        .filter(|(count, _)| {
            count
                .strip_suffix('X')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .map_or(name, |(_, rest)| rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn candidates() -> Candidates {
        Candidates {
            pool: names(&["Braton Prime Barrel", "2X Forma Blueprint"]),
            catalogue: names(&["Braton Prime Barrel", "Paris Prime String", "Kuva"]).into(),
            basis: PoolBasis::Squad,
        }
    }

    #[test]
    fn a_store_path_names_the_pool_reward_it_spells() {
        let c = candidates();
        assert_eq!(
            c.local_reward_name(
                "/Lotus/StoreItems/Types/Recipes/Weapons/WeaponParts/BratonPrimeBarrel"
            ),
            Some("Braton Prime Barrel".to_owned())
        );
        assert_eq!(
            c.local_reward_name("/Lotus/StoreItems/Types/Recipes/Components/FormaBlueprint"),
            Some("2X Forma Blueprint".to_owned())
        );
    }

    #[test]
    fn the_catalogue_answers_only_when_the_pool_has_nothing() {
        let c = candidates();
        assert_eq!(
            c.local_reward_name("/Lotus/StoreItems/Types/Recipes/ParisPrimeString"),
            Some("Paris Prime String".to_owned())
        );
        assert_eq!(
            c.local_reward_name("/Lotus/StoreItems/Types/Unknown/Thing"),
            None
        );
        assert_eq!(c.local_reward_name("/"), None);
    }

    #[test]
    fn two_names_for_one_segment_answer_nothing() {
        let c = Candidates {
            pool: names(&["Ash Prime", "Ash Prime Blueprint"]),
            ..Candidates::default()
        };
        assert_eq!(c.local_reward_name("/Lotus/StoreItems/AshPrime"), None);
        assert_eq!(
            c.local_reward_name("/Lotus/StoreItems/AshPrimeBlueprint"),
            Some("Ash Prime Blueprint".to_owned())
        );
    }

    #[test]
    fn squad_candidates_and_unknown_paths_preserve_catalogue_fallback() {
        let relics = Arc::new(
            RelicRewardIndex::from_wfcd_json(
                br#"[{"uniqueName":"/Lotus/Types/Game/Projections/TestA","rewards":[
                    {"item":{"name":"Zeta"}}, {"item":{"name":" Alpha "}},
                    {"item":{"name":"Zeta"}}
                ]}]"#,
            )
            .unwrap(),
        );
        let mut cache = CatalogueCache::default();
        let squad = Candidates::derive(
            Some(&relics),
            &names(&["/Unknown", "/Lotus/Types/Game/Projections/TestA"]),
            &mut cache,
        );
        assert_eq!(squad.basis, PoolBasis::Squad);
        assert_eq!(squad.pool, names(&["Alpha", "Zeta"]));

        let fallback = Candidates::derive(Some(&relics), &names(&["/Unknown"]), &mut cache);
        assert_eq!(fallback.basis, PoolBasis::Everything);
        assert!(fallback.pool.is_empty());
        assert_eq!(&*fallback.catalogue, names(&["Alpha", "Zeta"]));
    }

    #[test]
    fn without_a_relic_catalogue_there_is_no_basis() {
        let mut cache = CatalogueCache::default();
        let c = Candidates::derive(None, &[], &mut cache);
        assert_eq!(c.basis, PoolBasis::None);
        assert!(c.pool.is_empty());
    }
}
