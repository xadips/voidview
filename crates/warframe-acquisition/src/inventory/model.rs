use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use warframe_domain::Category;

use crate::{InventoryWeaponPartSection, InventoryWeaponSection};

/// Nullable balances directly observed in an inventory response.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct InventoryBalances {
    pub platinum: Option<u64>,
    pub credits: Option<u64>,
    pub endo: Option<u64>,
    pub ducats: Option<u64>,
    pub aya: Option<u64>,
    pub vitus: Option<u64>,
    pub trades_remaining: Option<u64>,
}

/// What the inventory says that the snapshot does not keep: affinity, foundry builds, and
/// installed Incarnon adapters. A normalized local snapshot preserves this evidence across runs.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MasteryFacts {
    pub(super) balances: InventoryBalances,
    pub(super) progress: Arc<MasteryProgress>,
    pub(super) pending: BTreeMap<String, u32>,
    pub(super) coverage: ChecklistCoverage,
    pub(super) foundry: Option<Arc<FoundryEvidence>>,
    pub(super) incarnon_installed: BTreeSet<String>,
    pub(super) zaw: Option<FoundrySection>,
    pub(super) kitgun: Option<FoundrySection>,
    pub(super) amp: Option<FoundrySection>,
    pub(super) modular_companion: Option<FoundrySection>,
    pub(super) modular_kdrive: Option<FoundrySection>,
}

/// Counts retain their source section so a malformed, identified row only affects that item.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FoundrySection {
    pub(super) identified: bool,
    pub(super) counts: BTreeMap<String, u32>,
    pub(super) uncertain: BTreeSet<String>,
}

impl FoundrySection {
    fn count(&self, path: &str) -> (u32, bool) {
        (
            self.counts.get(path).copied().unwrap_or(0),
            self.identified && !self.uncertain.contains(path),
        )
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FoundryEvidence {
    pub(super) misc: FoundrySection,
    pub(super) recipes: FoundrySection,
    pub(super) pending: FoundrySection,
    pub(super) long_guns: FoundrySection,
    pub(super) pistols: FoundrySection,
    pub(super) melee: FoundrySection,
    pub(super) space_guns: FoundrySection,
    pub(super) space_melee: FoundrySection,
    pub(super) sentinel_weapons: FoundrySection,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct MasteryProgress {
    pub(super) xp: BTreeMap<String, u64>,
    pub(super) rank_caps: BTreeMap<String, RankCap>,
}

/// Best observed cap among held copies. An incomplete value is a lower bound.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RankCap {
    pub rank: u32,
    pub complete: bool,
}

impl MasteryFacts {
    pub fn from_parts(xp: BTreeMap<String, u64>, pending: BTreeMap<String, u32>) -> Self {
        Self {
            balances: InventoryBalances::default(),
            progress: Arc::new(MasteryProgress {
                xp,
                rank_caps: BTreeMap::new(),
            }),
            pending,
            coverage: ChecklistCoverage::default(),
            foundry: None,
            incarnon_installed: BTreeSet::new(),
            zaw: None,
            kitgun: None,
            amp: None,
            modular_companion: None,
            modular_kdrive: None,
        }
    }

    pub fn balances(&self) -> &InventoryBalances {
        &self.balances
    }

    /// Whether an owned copy was observed with an Incarnon Genesis installed.
    pub fn incarnon_installed(&self, path: &str) -> bool {
        self.incarnon_installed.contains(path)
    }

    /// Foundry's section-specific observed count and whether that path was fully read.
    /// `None` identifies a legacy snapshot without this evidence.
    pub fn foundry_count(&self, section: &str, path: &str) -> Option<(u32, bool)> {
        let evidence = self.foundry.as_ref()?;
        let section = match section {
            "MiscItems" => &evidence.misc,
            "Recipes" => &evidence.recipes,
            "PendingRecipes" => &evidence.pending,
            "LongGuns" => &evidence.long_guns,
            "Pistols" => &evidence.pistols,
            "Melee" => &evidence.melee,
            "SpaceGuns" => &evidence.space_guns,
            "SpaceMelee" => &evidence.space_melee,
            "SentinelWeapons" => &evidence.sentinel_weapons,
            _ => return None,
        };
        Some(section.count(path))
    }

    pub const fn xp_complete(&self) -> bool {
        self.coverage.xp
    }

    /// Assembled Zaw copies, independently of loose strike components.
    pub fn zaw_count(&self, path: &str) -> Option<(u32, bool)> {
        let canonical = crate::canonical_zaw_strike(path)?;
        let section = self.zaw.as_ref()?;
        Some(section.count(&canonical))
    }

    pub fn modular_equipment_count(&self, path: &str) -> Option<(u32, bool)> {
        if crate::is_modular_companion_part(path) {
            return self
                .modular_companion
                .as_ref()
                .map(|section| section.count(path));
        }
        if crate::is_modular_kdrive_part(path) {
            return self
                .modular_kdrive
                .as_ref()
                .map(|section| section.count(path));
        }
        if crate::is_kitgun_chamber(path) {
            return self.kitgun.as_ref().map(|section| section.count(path));
        }
        if crate::is_amp_prism(path) {
            return self.amp.as_ref().map(|section| section.count(path));
        }
        self.zaw_count(path)
    }

    pub fn checklist_absence_known(
        &self,
        path: &str,
        category: Option<Category>,
        ordinary_suit: bool,
    ) -> bool {
        (ordinary_suit && self.coverage.suits)
            || (category == Some(Category::Relic)
                && (path.starts_with("/Lotus/Types/Projections/")
                    || path.starts_with("/Lotus/Types/Game/Projections/"))
                && self.coverage.misc)
            || (((category == Some(Category::Mod) && path.starts_with("/Lotus/Upgrades/Mods/"))
                || (category == Some(Category::Arcane)
                    && path.starts_with("/Lotus/Upgrades/CosmeticEnhancers/")))
                && self.coverage.upgrades)
    }

    /// Both upgrade sections were present and structurally valid.
    pub const fn upgrades_absence_known(&self) -> bool {
        self.coverage.upgrades
    }

    pub const fn weapon_absence_known(&self, section: InventoryWeaponSection) -> bool {
        match section {
            InventoryWeaponSection::LongGuns => self.coverage.long_guns,
            InventoryWeaponSection::Pistols => self.coverage.pistols,
            InventoryWeaponSection::Melee => self.coverage.melee,
            InventoryWeaponSection::SpaceGuns => self.coverage.space_guns,
            InventoryWeaponSection::SpaceMelee => self.coverage.space_melee,
            InventoryWeaponSection::SentinelWeapons => self.coverage.sentinel_weapons,
        }
    }

    pub const fn weapon_part_absence_known(&self, section: InventoryWeaponPartSection) -> bool {
        match section {
            InventoryWeaponPartSection::Built => self.coverage.weapon_parts,
            InventoryWeaponPartSection::Blueprint => self.coverage.weapon_blueprints,
        }
    }

    pub const fn misc_stacks_complete(&self) -> bool {
        self.coverage.weapon_parts
    }

    /// Legacy evidence that the MiscItems array was present and its rows were readable.
    /// This does not establish that merged stack quantities were fully preserved.
    pub const fn misc_items_readable(&self) -> bool {
        self.coverage.misc
    }

    pub const fn blueprint_stacks_complete(&self) -> bool {
        self.coverage.weapon_blueprints
    }

    pub const fn pending_complete(&self) -> bool {
        self.coverage.pending
    }

    pub const fn prime_parts_complete(&self) -> bool {
        self.coverage.prime_parts
    }

    pub fn xp(&self, item: &str) -> u64 {
        self.progress.xp.get(item).copied().unwrap_or(0)
    }

    pub fn rank_cap(&self, item: &str) -> Option<(u32, bool)> {
        self.progress
            .rank_caps
            .get(item)
            .map(|cap| (cap.rank, cap.complete))
    }

    pub fn pending(&self, recipe: &str) -> u32 {
        self.pending.get(recipe).copied().unwrap_or(0)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChecklistCoverage {
    pub(super) xp: bool,
    pub(super) suits: bool,
    pub(super) long_guns: bool,
    pub(super) pistols: bool,
    pub(super) melee: bool,
    pub(super) space_guns: bool,
    pub(super) space_melee: bool,
    pub(super) sentinel_weapons: bool,
    pub(super) weapon_parts: bool,
    pub(super) weapon_blueprints: bool,
    pub(super) misc: bool,
    pub(super) upgrades: bool,
    pub(super) prime_parts: bool,
    pub(super) pending: bool,
}

impl ChecklistCoverage {
    /// A dropped domain entry cannot be used as evidence that its family is absent.
    pub(super) fn invalidate_entry(&mut self, category: Category) {
        match category {
            Category::Frame => self.suits = false,
            Category::Weapon => {
                self.long_guns = false;
                self.pistols = false;
                self.melee = false;
                self.space_guns = false;
                self.space_melee = false;
                self.sentinel_weapons = false;
            }
            Category::Companion => self.sentinel_weapons = false,
            Category::Relic => self.misc = false,
            Category::PrimePart | Category::Resource | Category::Blueprint => {
                self.prime_parts = false;
                self.weapon_parts = false;
                self.weapon_blueprints = false;
            }
            Category::Mod | Category::Arcane => self.upgrades = false,
            _ => {}
        }
    }
}

/// Bound riven rows and fingerprint size before parsing account data.
const MAX_RIVEN_ROWS: usize = 10_000;
const MAX_FINGERPRINT_BYTES: usize = 4_096;

#[derive(Clone, Eq, PartialEq)]
pub struct RivenRow {
    item_type: String,
    fingerprint: Option<String>,
}

impl RivenRow {
    pub fn new(item_type: impl Into<String>, fingerprint: Option<String>) -> Self {
        Self {
            item_type: item_type.into(),
            fingerprint,
        }
    }

    pub fn item_type(&self) -> &str {
        &self.item_type
    }

    pub fn fingerprint(&self) -> Option<&str> {
        self.fingerprint.as_deref()
    }
}

/// The rivens an inventory response holds, for this run only: never persisted, never logged, and
/// dropped when inventory access ends. Instance ids are not kept.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct RivenHoldings {
    rows: Vec<RivenRow>,
    veiled: BTreeMap<String, u32>,
    complete: bool,
}

impl RivenHoldings {
    pub fn new(rows: Vec<RivenRow>, veiled: BTreeMap<String, u32>) -> Self {
        Self {
            rows,
            veiled,
            complete: false,
        }
    }

    /// Construct holdings with explicitly established section coverage (e.g. verified fixtures).
    pub fn with_coverage(
        rows: Vec<RivenRow>,
        veiled: BTreeMap<String, u32>,
        complete: bool,
    ) -> Self {
        Self {
            rows,
            veiled,
            complete,
        }
    }

    /// Both upgrade sections were read without losing potentially relevant data.
    pub const fn complete(&self) -> bool {
        self.complete
    }

    pub fn rows(&self) -> &[RivenRow] {
        &self.rows
    }

    pub fn veiled(&self) -> &BTreeMap<String, u32> {
        &self.veiled
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.veiled.is_empty()
    }
}

/// Counts only: a fingerprint is an account's rolled stats and has no business in a log.
impl std::fmt::Debug for RivenHoldings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RivenHoldings")
            .field("rows", &self.rows.len())
            .field("veiled_stacks", &self.veiled.len())
            .finish()
    }
}

const RIVEN_ITEM_PREFIX: &str = "/Lotus/Upgrades/Mods/Randomized/";

/// Split riven rows from ordinary mod holdings; malformed rows are skipped.
pub(super) fn riven_holdings(
    upgrades: &ObservedRows,
    raw_upgrades: &ObservedRows,
) -> RivenHoldings {
    let item_type = |row: &serde_json::Value| {
        row.get("ItemType")
            .and_then(serde_json::Value::as_str)
            .filter(|path| path.starts_with(RIVEN_ITEM_PREFIX) && validate_item_type(path))
            .map(str::to_owned)
    };
    let mut complete = upgrades.valid_items() && raw_upgrades.valid_stack_counts();
    let candidates = upgrades
        .rows
        .iter()
        .filter(|row| item_type(row).is_some())
        .count();
    complete &= candidates <= MAX_RIVEN_ROWS;
    let rows = upgrades
        .rows
        .iter()
        .filter_map(|row| {
            let item_type = item_type(row)?;
            if row
                .get("UpgradeFingerprint")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|text| text.len() > MAX_FINGERPRINT_BYTES)
            {
                complete = false;
            }
            let fingerprint = row
                .get("UpgradeFingerprint")
                .and_then(serde_json::Value::as_str)
                .filter(|text| text.len() <= MAX_FINGERPRINT_BYTES)
                .map(str::to_owned);
            Some(RivenRow::new(item_type, fingerprint))
        })
        .take(MAX_RIVEN_ROWS)
        .collect();
    let mut veiled = BTreeMap::<String, u32>::new();
    for row in &raw_upgrades.rows {
        let Some(item_type) = item_type(row) else {
            continue;
        };
        let count = match row.get("ItemCount") {
            None => Some(1),
            Some(value) => value.as_i64(),
        };
        if let Some(Ok(count @ 1..)) = count.map(u32::try_from) {
            let held = veiled.entry(item_type).or_default();
            match held.checked_add(count) {
                Some(sum) => *held = sum,
                None => {
                    *held = u32::MAX;
                    complete = false;
                }
            }
        } else if count != Some(0) {
            complete = false;
        }
    }
    RivenHoldings::with_coverage(rows, veiled, complete)
}

/// Mastery rank inferred from affinity, capped at the item's maximum.
pub fn mastery_rank(category: Category, xp: u64, max_rank: u32) -> Option<u32> {
    let affinity_per_rank_squared = mastery_threshold(category, 1)?;
    Some(max_rank.min((xp / affinity_per_rank_squared).isqrt() as u32))
}

pub(super) fn mastery_threshold(category: Category, max_rank: u32) -> Option<u64> {
    let max_rank = u64::from(max_rank);
    let affinity_per_rank_squared = match category {
        Category::Frame | Category::Companion | Category::Vehicle => 1_000_u64,
        Category::Weapon => 500_u64,
        Category::PrimePart
        | Category::Relic
        | Category::Resource
        | Category::Blueprint
        | Category::Mod
        | Category::Arcane => {
            return None;
        }
    };
    affinity_per_rank_squared
        .checked_mul(max_rank)?
        .checked_mul(max_rank)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct RawEntry {
    pub(super) item_type: String,
    #[serde(default)]
    pub(super) item_count: Option<i64>,
    #[serde(default)]
    pub(super) upgrade_fingerprint: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct RawXpEntry {
    pub(super) item_type: String,
    #[serde(rename = "XP")]
    pub(super) xp: u64,
}

/// Raw inventory response. Optional sections and malformed rows are tolerated individually;
/// the sync marker remains required to reject unrelated JSON.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct RawInventory {
    pub(super) last_inventory_sync: serde_json::Value,
    #[serde(default)]
    pub(super) premium_credits: serde_json::Value,
    #[serde(default)]
    pub(super) regular_credits: serde_json::Value,
    #[serde(default)]
    pub(super) fusion_points: serde_json::Value,
    #[serde(default)]
    pub(super) trades_remaining: serde_json::Value,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) suits: ObservedRows,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) long_guns: ObservedRows,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) pistols: ObservedRows,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) melee: ObservedRows,
    #[serde(default, deserialize_with = "rows")]
    pub(super) sentinels: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) misc_items: ObservedRows,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) recipes: ObservedRows,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) pending_recipes: ObservedRows,
    #[serde(rename = "XPInfo", default, deserialize_with = "observed_rows")]
    pub(super) xp_info: ObservedRows,
    #[serde(default, deserialize_with = "rows")]
    pub(super) space_suits: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) space_melee: ObservedRows,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) space_guns: ObservedRows,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) sentinel_weapons: ObservedRows,
    #[serde(default, deserialize_with = "rows")]
    pub(super) kubrow_pets: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) operator_amps: ObservedRows,
    #[serde(default, deserialize_with = "rows")]
    pub(super) mech_suits: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) raw_upgrades: ObservedRows,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) upgrades: ObservedRows,
    #[serde(default, deserialize_with = "rows")]
    pub(super) fusion_treasures: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "rows")]
    pub(super) crew_ship_weapons: Vec<serde_json::Value>,
    // Read for installed builds, never as holdings: an exalted weapon, the Parazon, a K-Drive,
    // a Railjack or the Operator keeps its mods here. Modular equipment identities are tracked
    // separately from the dedicated companion and hoverboard sections.
    #[serde(default, deserialize_with = "rows")]
    pub(super) special_items: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) hoverboards: ObservedRows,
    #[serde(default, deserialize_with = "rows")]
    pub(super) antiques: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "observed_rows")]
    pub(super) moa_pets: ObservedRows,
    #[serde(default, deserialize_with = "rows")]
    pub(super) scoops: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "rows")]
    pub(super) horses: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "rows")]
    pub(super) drifter_guns: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "rows")]
    pub(super) drifter_melee: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "rows")]
    pub(super) motorcycles: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "rows")]
    pub(super) crew_ships: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "rows")]
    pub(super) data_knives: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "rows")]
    pub(super) crew_ship_harnesses: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "rows")]
    pub(super) crew_ship_salvaged_weapons: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "rows")]
    pub(super) operator_suits: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "rows")]
    pub(super) operator_load_outs: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "rows")]
    pub(super) adult_operator_load_outs: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "rows")]
    pub(super) kahl_load_outs: Vec<serde_json::Value>,
}

pub(super) fn incarnon_installed(raw: &RawInventory) -> BTreeSet<String> {
    const INCARNON_GENESIS: u64 = 512;

    [&raw.long_guns, &raw.pistols, &raw.melee]
        .into_iter()
        .flat_map(|section| &section.rows)
        .filter_map(|row| {
            row.get("Features")?
                .as_u64()
                .filter(|features| features & INCARNON_GENESIS != 0)?;
            let item = serde_json::from_value::<RawEntry>(row.clone()).ok()?;
            validate_item_type(&item.item_type).then_some(item.item_type)
        })
        .collect()
}

/// Parse a section that may be absent, null or a list; reject unknown shapes.
fn rows<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<serde_json::Value>, D::Error> {
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Array(rows) => rows,
        _ => Vec::new(),
    })
}

#[derive(Default)]
pub(super) struct ObservedRows {
    pub(super) rows: Vec<serde_json::Value>,
    array: bool,
}

fn observed_rows<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<ObservedRows, D::Error> {
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Array(rows) => ObservedRows { rows, array: true },
        _ => ObservedRows::default(),
    })
}

impl ObservedRows {
    pub(super) fn foundry_counts(&self, stackable: bool) -> FoundrySection {
        let mut result = FoundrySection {
            identified: self.array,
            ..FoundrySection::default()
        };
        for row in &self.rows {
            let Some(path) = row
                .get("ItemType")
                .and_then(serde_json::Value::as_str)
                .filter(|path| validate_item_type(path))
            else {
                result.identified = false;
                continue;
            };
            let count = RawEntry::deserialize(row).ok().and_then(|entry| {
                let count = entry.item_count.unwrap_or(1);
                if stackable {
                    u32::try_from(count).ok()
                } else {
                    (count >= 0).then_some(1)
                }
            });
            let Some(count) = count else {
                result.uncertain.insert(path.to_owned());
                continue;
            };
            let held = result.counts.entry(path.to_owned()).or_default();
            match held.checked_add(count) {
                Some(sum) => *held = sum,
                None => {
                    *held = u32::MAX;
                    result.uncertain.insert(path.to_owned());
                }
            }
        }
        result
    }

    pub(super) fn valid_items(&self) -> bool {
        self.array
            && self.rows.iter().all(|row| {
                RawEntry::deserialize(row).is_ok_and(|entry| {
                    validate_item_type(&entry.item_type)
                        && entry.item_count.is_none_or(|count| count >= 0)
                })
            })
    }

    pub(super) fn valid_stack_counts(&self) -> bool {
        if !self.valid_items() {
            return false;
        }
        let mut sums = BTreeMap::<String, u64>::new();
        for row in &self.rows {
            let Ok(entry) = RawEntry::deserialize(row) else {
                return false;
            };
            let sum = sums.entry(entry.item_type).or_default();
            let Some(next) = sum.checked_add(entry.item_count.unwrap_or(1) as u64) else {
                return false;
            };
            if next > u64::from(u32::MAX) {
                return false;
            }
            *sum = next;
        }
        true
    }

    pub(super) fn valid_xp(&self) -> bool {
        self.array
            && self.rows.iter().all(|row| {
                RawXpEntry::deserialize(row).is_ok_and(|entry| validate_item_type(&entry.item_type))
            })
    }
}

pub(super) fn validate_item_type(path: &str) -> bool {
    warframe_domain::is_catalog_path(path, 512)
        && path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'_' | b'-'))
        && path
            .rsplit('/')
            .next()
            .is_some_and(|segment| !segment.is_empty())
}
