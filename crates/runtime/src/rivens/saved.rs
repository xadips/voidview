//! A bounded, normalized view of a previously observed Riven inventory.
use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use warframe_acquisition::RivenHoldings;

use super::data::{ParseError, Riven, RivenClass, RivenKey};

#[derive(Clone, Deserialize, Serialize)]
pub struct SavedRiven {
    pub key: RivenKey,
    pub class: Option<RivenClass>,
    pub parsed: Result<Riven, ParseError>,
}

/// Gameplay fields needed to regrade the last complete observation. Fingerprints never enter this
/// representation. Its Debug implementation deliberately omits account-specific details.
#[derive(Clone, Deserialize, Serialize)]
pub struct SavedRivens {
    pub observed_at: u64,
    pub revision: u64,
    pub complete: bool,
    pub rows: Vec<SavedRiven>,
    pub veiled: BTreeMap<String, u32>,
}

impl std::fmt::Debug for SavedRivens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedRivens")
            .field("observed_at", &self.observed_at)
            .field("rows", &self.rows.len())
            .finish()
    }
}

impl SavedRivens {
    pub fn from_holdings(
        holdings: &RivenHoldings,
        observed_at: u64,
        revision: u64,
    ) -> Option<Self> {
        if !holdings.complete() && holdings.is_empty() {
            return None;
        }
        let mut seen: HashMap<(Option<RivenClass>, String), u32> = HashMap::new();
        let rows = holdings
            .rows()
            .iter()
            .map(|row| {
                let class = RivenClass::from_item_type(row.item_type());
                let parsed = super::data::parse(row.item_type(), row.fingerprint());
                let normalized = serde_json::to_string(&parsed).unwrap_or_default();
                let occurrence = seen.entry((class, normalized.clone())).or_default();
                let key = RivenKey::new(
                    class.map_or("", RivenClass::item_type),
                    &normalized,
                    *occurrence,
                );
                *occurrence += 1;
                SavedRiven { key, class, parsed }
            })
            .collect();
        Some(Self {
            observed_at,
            revision,
            complete: holdings.complete(),
            rows,
            veiled: holdings.veiled().clone(),
        })
    }

    pub fn is_valid(&self) -> bool {
        self.rows.len() <= 10_000
            && self.veiled.len() <= 100
            && self.veiled.keys().all(|key| key.len() <= 256)
            && self.rows.iter().all(|row| match &row.parsed {
                Err(_) => true,
                Ok(riven) if row.class != Some(riven.class()) => false,
                Ok(Riven::Revealed(riven)) => {
                    riven.challenge.kind.len() <= 256
                        && riven
                            .challenge
                            .complication
                            .as_ref()
                            .is_none_or(|s| !s.is_empty() && s.len() <= 256)
                }
                Ok(Riven::Unveiled(riven)) => {
                    !riven.weapon.is_empty()
                        && riven.weapon.len() <= 256
                        && riven.rank.is_none_or(|rank| rank <= 8)
                        && riven.polarity.label().len() <= 32
                        && !riven.buffs.is_empty()
                        && riven.buffs.len() <= 8
                        && riven.curses.len() <= 8
                        && riven
                            .buffs
                            .iter()
                            .chain(&riven.curses)
                            .all(|stat| !stat.tag.is_empty() && stat.tag.len() <= 256)
                }
            })
    }
}
