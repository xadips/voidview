use std::collections::{BTreeMap, HashMap, HashSet};

use warframe_domain::{CatalogItem, Category, InventoryEntry, InventorySnapshot, ItemId};

use super::gear_copy::copy_is_unaltered;
use super::model::{
    ChecklistCoverage, FoundryEvidence, FoundrySection, MasteryFacts, MasteryProgress, RawEntry,
    RawInventory, RawXpEntry, RivenHoldings, incarnon_installed, mastery_threshold, riven_holdings,
    validate_item_type,
};
use crate::{AcquisitionError, CatalogIndex, SnapshotDecoder};

#[derive(Default)]
pub struct InventoryJsonDecoder<'a> {
    catalog: Option<&'a CatalogIndex>,
}

impl<'a> InventoryJsonDecoder<'a> {
    pub const fn with_catalog(catalog: &'a CatalogIndex) -> Self {
        Self {
            catalog: Some(catalog),
        }
    }
}

/// Decode omissions, reported without exposing account payload data.
#[derive(Default)]
struct DecodeReport {
    rows_seen: usize,
    rows_skipped: usize,
    first_skip: Option<String>,
}

impl DecodeReport {
    fn skip(&mut self, reason: &str, row: &serde_json::Value) {
        self.rows_skipped += 1;
        if self.first_skip.is_none() {
            self.first_skip = Some(format!("{reason} ({})", row_label(row)));
        }
    }

    fn summary(&self) -> String {
        let first = self.first_skip.as_deref().unwrap_or("none");
        format!(
            "rows_seen={} rows_skipped={} first_skip={first}",
            self.rows_seen, self.rows_skipped
        )
    }
}

/// Identify a skipped row by its shared item path only.
fn row_label(row: &serde_json::Value) -> String {
    match row.get("ItemType").and_then(serde_json::Value::as_str) {
        Some(path) if path.len() <= 128 => format!("ItemType={path}"),
        Some(_) => "ItemType=<overlong>".to_owned(),
        None => "ItemType absent".to_owned(),
    }
}

fn parse_entry(row: serde_json::Value, report: &mut DecodeReport) -> Option<RawEntry> {
    report.rows_seen += 1;
    match serde_json::from_value::<RawEntry>(row.clone()) {
        Ok(entry) if validate_item_type(&entry.item_type) => Some(entry),
        Ok(_) => {
            report.skip("item path is not canonical", &row);
            None
        }
        Err(_) => {
            report.skip("row does not have an item type", &row);
            None
        }
    }
}

struct AccumulatedEntry {
    path: String,
    name: Option<String>,
    category: Category,
    quantity: i64,
    mastered: bool,
    masterable: bool,
    max_rank: Option<u32>,
    rank: Option<u32>,
    fusion_limit: Option<u32>,
    image_name: Option<String>,
    equipped: Option<u32>,
    /// Unique gear only: copies with no affinity, Forma, Reactor, feature, modular part or lens.
    tradable: Option<u32>,
}

impl SnapshotDecoder for InventoryJsonDecoder<'_> {
    fn decode(&self, response: &[u8]) -> Result<InventorySnapshot, AcquisitionError> {
        self.decode_with_facts(response)
            .map(|(snapshot, _)| snapshot)
    }
}

impl InventoryJsonDecoder<'_> {
    pub fn decode_with_facts(
        &self,
        response: &[u8],
    ) -> Result<(InventorySnapshot, MasteryFacts), AcquisitionError> {
        self.decode_all(response)
            .map(|(snapshot, facts, _)| (snapshot, facts))
    }

    pub fn decode_all(
        &self,
        response: &[u8],
    ) -> Result<(InventorySnapshot, MasteryFacts, RivenHoldings), AcquisitionError> {
        let mut raw = parse_inventory(response)?;
        let mut coverage = checklist_coverage(&raw);
        let foundry = foundry_evidence(&raw);
        let zaw = zaw_evidence(&raw);
        let incarnon_installed = incarnon_installed(&raw);
        // Before the `add_*` calls below take the sections.
        let installed = installed_copies(&raw);
        let rivens = riven_holdings(&raw.upgrades, &raw.raw_upgrades);
        let rank_caps = super::rank_caps::rank_caps(&raw, self.catalog, &coverage);
        let mut entries = BTreeMap::<String, AccumulatedEntry>::new();
        let report = &mut DecodeReport::default();
        let pending = self.collect_basic_holdings(&mut raw, &mut entries, report);
        self.collect_remaining_holdings(&mut raw, &mut entries, report);

        let mut affinity = BTreeMap::<String, u64>::new();
        for row in raw.xp_info.rows {
            report.rows_seen += 1;
            let Ok(xp_row) = serde_json::from_value::<RawXpEntry>(row.clone()) else {
                report.skip("row does not have an item type and XP", &row);
                continue;
            };
            if !validate_item_type(&xp_row.item_type) {
                report.skip("item path is not canonical", &row);
                continue;
            }
            // A repeated path keeps the larger affinity: the facts answer "how much", and the
            // larger reading is the one the game last wrote.
            let path = crate::canonical_zaw_strike(&xp_row.item_type)
                .unwrap_or_else(|| xp_row.item_type.clone());
            affinity
                .entry(path.clone())
                .and_modify(|kept| *kept = (*kept).max(xp_row.xp))
                .or_insert(xp_row.xp);
            let xp = xp_row;
            let fallback = category_from_path(&path);
            let entry = entries
                .entry(path.clone())
                .or_insert_with(|| accumulated_entry(&path, fallback, self.catalog));
            if entry.masterable
                && entry
                    .max_rank
                    .and_then(|rank| mastery_threshold(entry.category, rank))
                    .is_some_and(|threshold| xp.xp >= threshold)
            {
                entry.mastered = true;
            }
        }

        // Zero in use is a claim. Unless some build reference lands on a held row, every row
        // stays unknown: a young account's empty builds, or a shape this no longer reads.
        let resolved = installed
            .counts
            .keys()
            .any(|key| entries.get(key).is_some_and(|entry| entry.quantity > 0));
        if resolved {
            for (key, entry) in &mut entries {
                entry.equipped = match entry.category {
                    // Gear is in use by sitting in a loadout, which this does not read.
                    Category::Frame
                    | Category::Weapon
                    | Category::Companion
                    | Category::Vehicle => None,
                    Category::PrimePart
                    | Category::Relic
                    | Category::Resource
                    | Category::Blueprint
                    | Category::Mod
                    | Category::Arcane => Some(installed.counts.get(key).copied().unwrap_or(0)),
                };
            }
        }
        // An unread slot shape undercounts what is in use, which offers an installed copy for sale.
        if installed.not_understood > 0 || (!resolved && installed.slots > 0) {
            trace_decode(&format!(
                "[decode] installed copies: resolved={resolved} slots={} not_understood={}",
                installed.slots, installed.not_understood
            ));
        }

        let domain_entries = entries
            .into_iter()
            .filter_map(|(path, accumulated)| {
                let category = accumulated.category;
                if accumulated.quantity < 0 {
                    coverage.invalidate_entry(category);
                    return None;
                }
                build_entry(path, accumulated).or_else(|| {
                    coverage.invalidate_entry(category);
                    report.rows_skipped += 1;
                    None
                })
            })
            .collect::<Vec<_>>();
        // Every section being optional is what lets a young account read at all, but it also means
        // a response whose shape we stopped understanding would decode quietly to nothing. No
        // logged-in account owns nothing, so an empty snapshot is a failed read, not a poor one.
        if domain_entries.is_empty() {
            trace_decode(&format!("[decode] rejected empty: {}", report.summary()));
            return Err(AcquisitionError::SnapshotInvalid);
        }
        if report.rows_skipped != 0 {
            trace_decode(&format!("[decode] tolerated: {}", report.summary()));
        }
        let snapshot = InventorySnapshot::coherent(domain_entries)
            .map_err(|_| AcquisitionError::SnapshotInvalid)?;
        Ok((
            snapshot,
            MasteryFacts {
                progress: MasteryProgress {
                    xp: affinity,
                    rank_caps,
                }
                .into(),
                pending,
                coverage,
                foundry: Some(foundry.into()),
                incarnon_installed,
                zaw: Some(zaw),
            },
            rivens,
        ))
    }

    fn collect_basic_holdings(
        &self,
        raw: &mut RawInventory,
        entries: &mut BTreeMap<String, AccumulatedEntry>,
        report: &mut DecodeReport,
    ) -> BTreeMap<String, u32> {
        add_unique_section(
            entries,
            std::mem::take(&mut raw.suits.rows),
            Category::Frame,
            false,
            self.catalog,
            report,
        );
        add_unique_section(
            entries,
            std::mem::take(&mut raw.long_guns.rows),
            Category::Weapon,
            false,
            self.catalog,
            report,
        );
        add_unique_section(
            entries,
            std::mem::take(&mut raw.pistols.rows),
            Category::Weapon,
            false,
            self.catalog,
            report,
        );
        add_unique_section(
            entries,
            std::mem::take(&mut raw.melee.rows),
            Category::Weapon,
            false,
            self.catalog,
            report,
        );
        add_unique_section(
            entries,
            std::mem::take(&mut raw.sentinels),
            Category::Companion,
            false,
            self.catalog,
            report,
        );
        add_misc_section(
            entries,
            std::mem::take(&mut raw.misc_items.rows),
            self.catalog,
            report,
        );
        add_stackable_section(
            entries,
            std::mem::take(&mut raw.recipes.rows),
            Category::Blueprint,
            1,
            self.catalog,
            report,
        );
        // Pending builds run through the same section as the recipes, so the two counts agree
        // by construction; a scratch report keeps those rows out of the real one.
        let mut pending_holdings = BTreeMap::<String, AccumulatedEntry>::new();
        add_stackable_section(
            &mut pending_holdings,
            raw.pending_recipes.rows.clone(),
            Category::Blueprint,
            1,
            None,
            &mut DecodeReport::default(),
        );
        let pending = pending_holdings
            .into_iter()
            .map(|(path, accumulated)| {
                (
                    path,
                    u32::try_from(accumulated.quantity.max(0)).unwrap_or(u32::MAX),
                )
            })
            .collect::<BTreeMap<_, _>>();

        add_stackable_section(
            entries,
            std::mem::take(&mut raw.pending_recipes.rows),
            Category::Blueprint,
            -1,
            self.catalog,
            report,
        );
        pending
    }

    fn collect_remaining_holdings(
        &self,
        raw: &mut RawInventory,
        entries: &mut BTreeMap<String, AccumulatedEntry>,
        report: &mut DecodeReport,
    ) {
        add_unique_section(
            entries,
            std::mem::take(&mut raw.space_suits),
            Category::Frame,
            false,
            self.catalog,
            report,
        );
        add_unique_section(
            entries,
            std::mem::take(&mut raw.space_melee.rows),
            Category::Weapon,
            false,
            self.catalog,
            report,
        );
        add_unique_section(
            entries,
            std::mem::take(&mut raw.space_guns.rows),
            Category::Weapon,
            false,
            self.catalog,
            report,
        );
        add_unique_section(
            entries,
            std::mem::take(&mut raw.sentinel_weapons.rows),
            Category::Weapon,
            false,
            self.catalog,
            report,
        );
        add_unique_section(
            entries,
            std::mem::take(&mut raw.kubrow_pets),
            Category::Companion,
            true,
            self.catalog,
            report,
        );
        add_unique_section(
            entries,
            std::mem::take(&mut raw.operator_amps),
            Category::Weapon,
            false,
            self.catalog,
            report,
        );
        add_unique_section(
            entries,
            std::mem::take(&mut raw.mech_suits),
            Category::Frame,
            false,
            self.catalog,
            report,
        );
        add_upgrade_section(
            entries,
            std::mem::take(&mut raw.raw_upgrades.rows),
            true,
            self.catalog,
            report,
        );
        // One row per copy and no `ItemCount`. Copies that carry a rank get a row per rank rather
        // than joining the unranked stack, because the market prices the ranks separately.
        add_upgrade_section(
            entries,
            std::mem::take(&mut raw.upgrades.rows),
            false,
            self.catalog,
            report,
        );
        add_stackable_section(
            entries,
            std::mem::take(&mut raw.fusion_treasures),
            Category::Resource,
            1,
            self.catalog,
            report,
        );
        add_unique_section(
            entries,
            std::mem::take(&mut raw.crew_ship_weapons),
            Category::Weapon,
            false,
            self.catalog,
            report,
        );
    }
}

fn zaw_evidence(raw: &RawInventory) -> FoundrySection {
    const BASE: &str = "/Lotus/Weapons/Ostron/Melee/LotusModularWeapon";
    let mut result = FoundrySection {
        identified: raw.melee.valid_items(),
        ..Default::default()
    };
    for row in &raw.melee.rows {
        let item_type = row.get("ItemType").and_then(serde_json::Value::as_str);
        if item_type != Some(BASE) {
            if item_type.is_some_and(|path| {
                path.starts_with("/Lotus/Weapons/Ostron/Melee/LotusModular")
                    || crate::canonical_zaw_strike(path).is_some()
            }) {
                result.identified = false;
            }
            continue;
        }
        let Some(parts) = row
            .get("ModularParts")
            .and_then(serde_json::Value::as_array)
        else {
            result.identified = false;
            continue;
        };
        let mut strikes = parts
            .iter()
            .filter_map(|part| part.as_str().and_then(crate::canonical_zaw_strike));
        let Some(strike) = strikes.next() else {
            result.identified = false;
            continue;
        };
        if strikes.next().is_some()
            || parts
                .iter()
                .any(|part| !part.as_str().is_some_and(validate_item_type))
        {
            result.identified = false;
            continue;
        }
        let count = result.counts.entry(strike).or_default();
        *count = count.saturating_add(1);
    }
    result
}

fn checklist_coverage(raw: &RawInventory) -> ChecklistCoverage {
    ChecklistCoverage {
        xp: raw.xp_info.valid_xp(),
        suits: raw.suits.valid_items(),
        long_guns: raw.long_guns.valid_items(),
        pistols: raw.pistols.valid_items(),
        melee: raw.melee.valid_items(),
        space_guns: raw.space_guns.valid_items(),
        space_melee: raw.space_melee.valid_items(),
        sentinel_weapons: raw.sentinel_weapons.valid_items(),
        weapon_parts: raw.misc_items.valid_stack_counts(),
        weapon_blueprints: raw.recipes.valid_stack_counts()
            && raw.pending_recipes.valid_stack_counts(),
        misc: raw.misc_items.valid_items(),
        upgrades: raw.raw_upgrades.valid_stack_counts() && raw.upgrades.valid_stack_counts(),
        pending: raw.pending_recipes.valid_stack_counts(),
        prime_parts: raw.misc_items.valid_stack_counts()
            && raw.recipes.valid_stack_counts()
            && raw.pending_recipes.valid_stack_counts(),
    }
}

fn foundry_evidence(raw: &RawInventory) -> FoundryEvidence {
    FoundryEvidence {
        misc: raw.misc_items.foundry_counts(true),
        recipes: raw.recipes.foundry_counts(true),
        pending: raw.pending_recipes.foundry_counts(true),
        long_guns: raw.long_guns.foundry_counts(false),
        pistols: raw.pistols.foundry_counts(false),
        melee: raw.melee.foundry_counts(false),
        space_guns: raw.space_guns.foundry_counts(false),
        space_melee: raw.space_melee.foundry_counts(false),
        sentinel_weapons: raw.sentinel_weapons.foundry_counts(false),
    }
}

fn parse_inventory(response: &[u8]) -> Result<RawInventory, AcquisitionError> {
    let raw: RawInventory = match serde_json::from_slice(response) {
        Ok(raw) => raw,
        Err(error) => {
            // Not `{error}`: serde's type-error text quotes the offending value, which
            // here is account data ("invalid type: string \"<their handle>\"").
            tracing::warn!(
                "inventory decode failed: {:?} at line {} column {} payload_bytes={}",
                error.classify(),
                error.line(),
                error.column(),
                response.len()
            );
            return Err(AcquisitionError::SnapshotInvalid);
        }
    };
    if raw.last_inventory_sync.is_null() {
        tracing::warn!(
            "inventory sync timestamp missing payload_bytes={}",
            response.len()
        );
        return Err(AcquisitionError::SnapshotInvalid);
    }
    Ok(raw)
}

fn build_entry(path: String, accumulated: AccumulatedEntry) -> Option<InventoryEntry> {
    let name = match accumulated.name {
        Some(name) => name,
        None => display_label(&accumulated.path)?,
    };
    let item = CatalogItem::new(ItemId::new(path).ok()?, name, accumulated.category).ok()?;
    let item = match accumulated.image_name {
        Some(image_name) => item.with_image_name(image_name).ok()?,
        None => item,
    };
    let quantity = u32::try_from(accumulated.quantity).ok()?;
    let entry = InventoryEntry::new(item, quantity)
        .with_mastered(accumulated.mastered)
        // A path slot and an id slot can both land on a stack that holds a single copy.
        .with_equipped(accumulated.equipped.map(|count| count.min(quantity)))
        .with_tradable_copies(accumulated.tradable.map(|count| count.min(quantity)));
    Some(match accumulated.rank {
        Some(rank) => entry.with_rank(rank, accumulated.fusion_limit),
        None => entry,
    })
}

struct InstalledCopies {
    counts: HashMap<String, u32>,
    slots: usize,
    not_understood: usize,
}

/// Deduplicated installed copies. IDs remain local to this account's decode.
fn installed_copies(raw: &RawInventory) -> InstalledCopies {
    let mut ids = HashSet::<&str>::new();
    let mut paths = HashSet::<&str>::new();
    let mut slots = 0;
    let mut not_understood = 0;
    let equipment = [
        &raw.suits.rows,
        &raw.long_guns.rows,
        &raw.pistols.rows,
        &raw.melee.rows,
        &raw.special_items,
        &raw.sentinels,
        &raw.sentinel_weapons.rows,
        &raw.space_suits,
        &raw.space_guns.rows,
        &raw.space_melee.rows,
        &raw.hoverboards,
        &raw.operator_amps,
        &raw.antiques,
        &raw.moa_pets,
        &raw.scoops,
        &raw.horses,
        &raw.drifter_guns,
        &raw.drifter_melee,
        &raw.motorcycles,
        &raw.crew_ships,
        &raw.data_knives,
        &raw.mech_suits,
        &raw.crew_ship_harnesses,
        &raw.kubrow_pets,
        &raw.crew_ship_weapons,
        &raw.crew_ship_salvaged_weapons,
        &raw.operator_suits,
    ];
    let configs = equipment
        .into_iter()
        .flatten()
        .filter_map(|row| row.get("Configs")?.as_array())
        .flatten()
        .chain(
            [
                &raw.operator_load_outs,
                &raw.adult_operator_load_outs,
                &raw.kahl_load_outs,
            ]
            .into_iter()
            .flatten(),
        );
    for config in configs {
        // Conclave builds keep their own slots, and a copy used only there is still in use.
        for key in ["Upgrades", "PvpUpgrades"] {
            let Some(slotted) = config.get(key).and_then(serde_json::Value::as_array) else {
                continue;
            };
            for slot in slotted {
                match slot {
                    serde_json::Value::Null => {}
                    serde_json::Value::String(text) if text.is_empty() => {}
                    serde_json::Value::String(text) if is_object_id(text) => {
                        slots += 1;
                        ids.insert(text);
                    }
                    serde_json::Value::String(text) if text.starts_with("/Lotus/") => {
                        slots += 1;
                        paths.insert(text);
                    }
                    serde_json::Value::Object(_) => match instance_id(slot) {
                        Some(id) => {
                            slots += 1;
                            ids.insert(id);
                        }
                        None => not_understood += 1,
                    },
                    _ => not_understood += 1,
                }
            }
        }
    }

    let mut counts = HashMap::<String, u32>::new();
    for row in &raw.upgrades.rows {
        if ids.is_empty() {
            break;
        }
        let Some(id) = row.get("ItemId").and_then(instance_id) else {
            continue;
        };
        // Removed as it is found, so a duplicated row cannot count the same copy twice.
        if !ids.remove(id) {
            continue;
        }
        let Some(path) = row.get("ItemType").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let fingerprint = row
            .get("UpgradeFingerprint")
            .and_then(serde_json::Value::as_str);
        let key = match fused_rank(fingerprint) {
            0 => path.to_owned(),
            rank => format!("{path}#{rank}"),
        };
        *counts.entry(key).or_default() += 1;
    }
    for path in paths {
        *counts.entry(path.to_owned()).or_default() += 1;
    }
    InstalledCopies {
        counts,
        slots,
        not_understood,
    }
}

fn instance_id(value: &serde_json::Value) -> Option<&str> {
    match value {
        serde_json::Value::String(text) => Some(text),
        serde_json::Value::Object(object) => {
            object.get("$oid").or_else(|| object.get("$id"))?.as_str()
        }
        _ => None,
    }
}

fn is_object_id(text: &str) -> bool {
    text.len() == 24 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Format a decode omission without logging account-specific values.
fn trace_decode(line: &str) {
    tracing::warn!("{line}");
}

fn add_misc_section(
    output: &mut BTreeMap<String, AccumulatedEntry>,
    rows: Vec<serde_json::Value>,
    catalog: Option<&CatalogIndex>,
    report: &mut DecodeReport,
) {
    for row in rows {
        let Some(item) = parse_entry(row, report) else {
            continue;
        };
        let category = if item.item_type.contains("/Projections/") {
            Category::Relic
        } else {
            Category::Resource
        };
        add_stackable_item(output, item, category, 1, catalog, report);
    }
}

/// Classify upgrade paths, defaulting unresolved entries to mods. `stacked` marks `RawUpgrades`,
/// whose rows are counted stacks; `Upgrades` rows are single copies that carry a fingerprint.
fn add_upgrade_section(
    output: &mut BTreeMap<String, AccumulatedEntry>,
    rows: Vec<serde_json::Value>,
    stacked: bool,
    catalog: Option<&CatalogIndex>,
    report: &mut DecodeReport,
) {
    for row in rows {
        let Some(item) = parse_entry(row, report) else {
            continue;
        };
        let category = if item.item_type.contains("/CosmeticEnhancers/") {
            Category::Arcane
        } else {
            Category::Mod
        };
        // Rivens share one path whether veiled or rolled, and only a veiled copy matches the
        // market's "veiled" listing. The veiled ones are the counted `RawUpgrades` stacks; a
        // single `Upgrades` copy with a fingerprint has a challenge or rolled stats of its own.
        let veiled = item.item_type.starts_with(RIVEN_PATH_PREFIX).then(|| {
            if stacked {
                u32::try_from(item.item_count.unwrap_or(1).max(0)).unwrap_or(u32::MAX)
            } else {
                0
            }
        });
        let path = item.item_type.clone();
        match fused_rank(item.upgrade_fingerprint.as_deref()) {
            0 => add_stackable_item(output, item, category, 1, catalog, report),
            rank => add_ranked_copy(output, item.item_type, category, rank, catalog),
        }
        if let Some(veiled) = veiled
            && let Some(entry) = output.get_mut(&path)
        {
            entry.tradable = Some(entry.tradable.unwrap_or(0).saturating_add(veiled));
        }
    }
}

const RIVEN_PATH_PREFIX: &str = "/Lotus/Upgrades/Mods/Randomized/";

/// Read a fused rank from the fingerprint's nested JSON; missing `lvl` means rank zero.
fn fused_rank(fingerprint: Option<&str>) -> u32 {
    fingerprint
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .and_then(|parsed| parsed.get("lvl")?.as_u64())
        .and_then(|rank| u32::try_from(rank).ok())
        .unwrap_or(0)
}

/// Add a ranked copy on its own row because market quotes vary by rank.
fn add_ranked_copy(
    output: &mut BTreeMap<String, AccumulatedEntry>,
    path: String,
    category: Category,
    rank: u32,
    catalog: Option<&CatalogIndex>,
) {
    let mut resolved = accumulated_entry(&path, category, catalog);
    resolved.rank = Some(rank);
    // The key, not the path: the path is what the catalogue is asked about, and several rows share
    // it. `#` cannot occur in an item path, which `validate_item_type` has already established.
    let entry = output.entry(format!("{path}#{rank}")).or_insert(resolved);
    entry.quantity = entry.quantity.saturating_add(1);
}

/// `never_tradable` is for live companions, which no listing sells as they are.
fn add_unique_section(
    output: &mut BTreeMap<String, AccumulatedEntry>,
    rows: Vec<serde_json::Value>,
    category: Category,
    never_tradable: bool,
    catalog: Option<&CatalogIndex>,
    report: &mut DecodeReport,
) {
    for row in rows {
        let Some(item) = parse_entry(row.clone(), report) else {
            continue;
        };
        let clean = u32::from(!never_tradable && copy_is_unaltered(&row));
        let path = item.item_type;
        let resolved = accumulated_entry(&path, category, catalog);
        let entry = output.entry(path).or_insert(resolved);
        // Stacked items that already share this path are plain copies and stay tradable.
        let stacked = u32::try_from(entry.quantity.max(0)).unwrap_or(u32::MAX);
        let held = entry.tradable.unwrap_or(stacked);
        entry.quantity = entry.quantity.saturating_add(1);
        entry.tradable = Some(held.saturating_add(clean));
    }
}

fn add_stackable_section(
    output: &mut BTreeMap<String, AccumulatedEntry>,
    rows: Vec<serde_json::Value>,
    category: Category,
    direction: i64,
    catalog: Option<&CatalogIndex>,
    report: &mut DecodeReport,
) {
    for row in rows {
        let Some(item) = parse_entry(row, report) else {
            continue;
        };
        add_stackable_item(output, item, category, direction, catalog, report);
    }
}

fn add_stackable_item(
    output: &mut BTreeMap<String, AccumulatedEntry>,
    item: RawEntry,
    category: Category,
    direction: i64,
    catalog: Option<&CatalogIndex>,
    report: &mut DecodeReport,
) {
    let quantity = item.item_count.unwrap_or(1);
    if quantity < 0 {
        report.skip(
            "negative count",
            &serde_json::json!({"ItemType": item.item_type}),
        );
        return;
    }
    if quantity == 0 {
        return;
    }
    let path = item.item_type;
    let resolved = accumulated_entry(&path, category, catalog);
    let entry = output.entry(path).or_insert(resolved);
    entry.quantity = entry
        .quantity
        .saturating_add(quantity.saturating_mul(direction));
}

fn category_from_path(path: &str) -> Category {
    if path.contains("/Projections/") {
        Category::Relic
    } else if path.contains("/Recipes/") {
        // Prime recipe holdings are the tradeable blueprint itself, not an instruction category.
        // Keeping them with Prime Parts puts their market and Ducat decisions in one place even
        // when a stale catalogue cannot provide richer metadata for a newly released item.
        if path
            .rsplit('/')
            .next()
            .is_some_and(|name| name.contains("Prime"))
        {
            Category::PrimePart
        } else {
            Category::Blueprint
        }
    } else if path.contains("/Powersuits/") || path.contains("/MechSuits/") {
        Category::Frame
    } else if path.contains("/Weapons/")
        || path.contains("/SentinelWeapons/")
        || path.contains("/OperatorAmp")
    {
        Category::Weapon
    } else if path.contains("/Sentinel") || path.contains("/Kubrow") || path.contains("/Pets/") {
        Category::Companion
    } else {
        Category::Resource
    }
}

fn accumulated_entry(
    path: &str,
    fallback_category: Category,
    catalog: Option<&CatalogIndex>,
) -> AccumulatedEntry {
    let path_category = category_from_path(path);
    let category =
        if fallback_category == Category::Blueprint && path_category == Category::PrimePart {
            Category::PrimePart
        } else {
            catalog
                .and_then(|catalog| catalog.resolve(path))
                .and_then(|metadata| metadata.category())
                .unwrap_or(fallback_category)
        };
    let metadata = catalog.and_then(|catalog| catalog.resolve(path));
    AccumulatedEntry {
        path: path.to_owned(),
        name: metadata.map(|metadata| metadata.name().to_owned()),
        category,
        quantity: 0,
        mastered: false,
        masterable: metadata.is_some_and(|metadata| metadata.masterable()),
        max_rank: metadata.map(|metadata| metadata.max_rank()),
        rank: None,
        fusion_limit: metadata.and_then(|metadata| metadata.fusion_limit()),
        // Components without a classified item identity still carry exact-path art.
        image_name: catalog
            .and_then(|catalog| catalog.artwork_name(path))
            .map(str::to_owned),
        equipped: None,
        tradable: None,
    }
}

fn display_label(path: &str) -> Option<String> {
    let segment = path.rsplit('/').next()?;
    let chars: Vec<char> = segment.chars().collect();
    let mut label = String::with_capacity(segment.len() + 8);
    for (index, &current) in chars.iter().enumerate() {
        let previous = index.checked_sub(1).and_then(|i| chars.get(i)).copied();
        let next = chars.get(index + 1).copied();
        let boundary = previous.is_some_and(|previous| {
            (previous.is_ascii_lowercase() && current.is_ascii_uppercase())
                || (previous.is_ascii_alphabetic() && current.is_ascii_digit())
                || (previous.is_ascii_digit() && current.is_ascii_alphabetic())
                || (previous.is_ascii_uppercase()
                    && current.is_ascii_uppercase()
                    && next.is_some_and(|next| next.is_ascii_lowercase()))
                || previous == '_'
                || previous == '-'
        });
        if boundary && !label.ends_with(' ') {
            label.push(' ');
        }
        if !matches!(current, '_' | '-') {
            label.push(current);
        }
    }
    let label = label.trim().to_owned();
    (!label.is_empty()).then_some(label)
}

#[cfg(test)]
mod tests {
    use crate::{CatalogIndex, InventoryJsonDecoder, SnapshotDecoder};

    #[test]
    fn inventory_components_use_exact_path_catalogue_art_when_unclassified() {
        let catalog = CatalogIndex::from_wfcd_json(
            br#"[
              {"uniqueName":"/Lotus/Powersuits/Ash/Ash","name":"Ash","type":"Warframe","category":"Warframes","masterable":true,"imageName":"Ash.png",
               "components":[
                 {"uniqueName":"/Lotus/Types/Recipes/WarframeRecipes/AshHelmetComponent","name":"Neuroptics","imageName":"AshNeuroptics.png"},
                 {"uniqueName":"/Lotus/Types/Recipes/WarframeRecipes/AshSystemsComponent","name":"Systems"}]}
            ]"#,
        )
        .unwrap();
        let payload = br#"{
          "LastInventorySync":{"$date":{"$numberLong":"1753392000000"}},
          "Suits":[],"LongGuns":[],"Pistols":[],"Melee":[],"Sentinels":[],
          "MiscItems":[
            {"ItemType":"/Lotus/Types/Recipes/WarframeRecipes/AshHelmetComponent","ItemCount":2},
            {"ItemType":"/Lotus/Types/Recipes/WarframeRecipes/AshSystemsComponent","ItemCount":1}],
          "Recipes":[],"PendingRecipes":[],"SpaceSuits":[],"SpaceMelee":[],"SpaceGuns":[],
          "SentinelWeapons":[],"KubrowPets":[],"OperatorAmps":[],"MechSuits":[],"XPInfo":[]
        }"#;
        let snapshot = InventoryJsonDecoder::with_catalog(&catalog)
            .decode(payload)
            .unwrap();
        let art = |path: &str| {
            snapshot
                .entries()
                .iter()
                .find(|entry| entry.item.id.as_str() == path)
                .unwrap_or_else(|| panic!("missing {path}"))
                .item
                .image_name
                .clone()
        };
        assert_eq!(
            art("/Lotus/Types/Recipes/WarframeRecipes/AshHelmetComponent").as_deref(),
            Some("AshNeuroptics.png")
        );
        assert_eq!(
            art("/Lotus/Types/Recipes/WarframeRecipes/AshSystemsComponent"),
            None
        );
    }
}
