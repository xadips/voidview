//! Cached, incremental slice building avoids rebuilding everything from SQLite on every call.
//!
//! The core thread keeps module state and publishes slices as modules change it. A *derived* slice
//! is computed from several of those states, so [`SliceCache`] remembers what each part was built
//! from (by `Arc::ptr_eq` on the shared inputs) and rebuilds only the part whose inputs moved. A
//! rebuilt slice that equals the published one is not published again, so its epoch stays put.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use warframe_acquisition::{CatalogIndex, Holdings, MasteryEvidence, MasteryFacts, MasteryLedger};
use warframe_domain::{Category, KioskMastery};
pub use warframe_domain::{MasteryMark, SetPart};

use crate::access::AccessPolicy;
use crate::collection::CollectionRow;

/// The equipment categories the checklist counts, in display order.
const CATEGORIES: [Category; 4] = [
    Category::Frame,
    Category::Weapon,
    Category::Companion,
    Category::Vehicle,
];

/// How far along one equipment category is, by the catalogue's masterable set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MasteryCategoryTotal {
    pub category: Category,
    pub mastered: usize,
    pub total: usize,
}

/// What mastery marks may say, taken as one consistent view: a reward and a kiosk tile read the
/// same catalogue, holdings and facts. Cheap to clone.
#[derive(Clone, Default)]
pub struct MasteryMarks {
    catalog: Option<Arc<CatalogIndex>>,
    source_rows: Arc<[CollectionRow]>,
    holdings: Arc<Holdings>,
    facts: Option<Arc<MasteryFacts>>,
    facts_saved: bool,
}

impl MasteryMarks {
    pub fn evidence(&self) -> MasteryEvidence {
        if self.facts.is_some() && !self.facts_saved {
            MasteryEvidence::Live
        } else if self.facts.is_some() || !self.holdings.is_empty() {
            MasteryEvidence::Saved
        } else {
            MasteryEvidence::None
        }
    }

    /// The mark a reward name carries, or nothing when no catalogue is loaded or the name is not
    /// a mastery part.
    pub fn reward_mark(&self, reward_name: &str) -> Option<MasteryMark> {
        self.ledger()?.reward_mark(reward_name)
    }

    /// Exact live reward evidence suitable for a current overlay; saved and incomplete reads
    /// cannot establish missing stacks or a completed set.
    pub fn verified_reward(&self, reward_name: &str) -> Option<(u32, MasteryMark)> {
        if self.facts_saved {
            return None;
        }
        self.ledger()?.verified_reward(reward_name)
    }

    /// Reject inconsistent publication generations, stale/saved evidence, and downgraded reads.
    pub fn verified_reward_for(
        &self,
        holdings: &crate::collection::MasteryHelperHoldings,
        catalog: &Arc<CatalogIndex>,
        reward_name: &str,
    ) -> Option<(u32, MasteryMark)> {
        if !self.overlay_source_matches(holdings, catalog) {
            return None;
        }
        self.verified_reward(reward_name)
    }

    pub fn verified_reward_count_for(
        &self,
        holdings: &crate::collection::MasteryHelperHoldings,
        catalog: &Arc<CatalogIndex>,
        reward_name: &str,
    ) -> Option<u32> {
        if self.facts_saved || !self.overlay_source_matches(holdings, catalog) {
            return None;
        }
        self.ledger()?.verified_reward_count(reward_name)
    }

    fn overlay_source_matches(
        &self,
        holdings: &crate::collection::MasteryHelperHoldings,
        catalog: &Arc<CatalogIndex>,
    ) -> bool {
        Arc::ptr_eq(&self.source_rows, &holdings.rows)
            && self.facts.as_deref() == Some(holdings.facts.as_ref())
            && self
                .catalog
                .as_ref()
                .is_some_and(|known| Arc::ptr_eq(known, catalog))
    }

    /// The strip a kiosk tile carries, or nothing without live facts or for mastered parts.
    pub fn kiosk_mastery(&self, part_name: &str) -> Option<KioskMastery> {
        if self.facts_saved {
            return None;
        }
        self.ledger()?.kiosk_mastery(part_name)
    }

    fn ledger(&self) -> Option<MasteryLedger<'_>> {
        let catalog = self.catalog.as_deref()?;
        Some(MasteryLedger::new(
            catalog,
            &self.holdings,
            self.facts.as_deref(),
        ))
    }
}

impl PartialEq for MasteryMarks {
    fn eq(&self, other: &Self) -> bool {
        same_arc(self.catalog.as_ref(), other.catalog.as_ref())
            && Arc::ptr_eq(&self.holdings, &other.holdings)
            && self.facts == other.facts
            && self.facts_saved == other.facts_saved
    }
}

impl fmt::Debug for MasteryMarks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MasteryMarks")
            .field("catalog", &self.catalog.is_some())
            .field("evidence", &self.evidence())
            .finish_non_exhaustive()
    }
}

/// The Mastery tab: what is left to master, and the marks rewards and kiosk tiles carry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MasterySlice {
    /// False until an inventory has been read, and unless the catalogue is loaded and the current
    /// policy reads the inventory: "never mastered" would otherwise mean "unknown", or a saved
    /// snapshot would claim what the account never held.
    pub available: bool,
    /// The catalogue's masterable equipment the account has not mastered, sorted by id: held rows
    /// at any quantity, and catalogue items never held (at quantity 0).
    pub items: Arc<[CollectionRow]>,
    /// One entry per equipment category when `available`, empty otherwise.
    pub totals: Arc<[MasteryCategoryTotal]>,
    pub marks: MasteryMarks,
}

/// What mastery is derived from, borrowed from the collection's state.
pub(crate) struct MasteryInputs<'a> {
    pub rows: &'a Arc<[CollectionRow]>,
    pub catalog: Option<&'a Arc<CatalogIndex>>,
    pub facts: Option<&'a Arc<MasteryFacts>>,
    pub inventory_read: bool,
    pub facts_saved: bool,
}

/// How many times each part of a derived slice has been built.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Rebuilds {
    pub checklist: u32,
    pub holdings: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Checklist {
    available: bool,
    items: Arc<[CollectionRow]>,
    totals: Arc<[MasteryCategoryTotal]>,
}

/// The inputs the last [`SliceCache::mastery`] call saw.
struct Seen {
    rows: Arc<[CollectionRow]>,
    catalog: Option<Arc<CatalogIndex>>,
    facts: Option<Arc<MasteryFacts>>,
    inventory_read: bool,
    facts_saved: bool,
    acquire_inventory: bool,
}

impl Seen {
    fn matches(&self, inputs: &MasteryInputs<'_>, policy: AccessPolicy) -> bool {
        Arc::ptr_eq(&self.rows, inputs.rows)
            && same_arc(self.catalog.as_ref(), inputs.catalog)
            && same_arc(self.facts.as_ref(), inputs.facts)
            && self.inventory_read == inputs.inventory_read
            && self.facts_saved == inputs.facts_saved
            && self.acquire_inventory == policy.acquire_inventory
    }
}

struct BuiltChecklist {
    rows: Arc<[CollectionRow]>,
    catalog: Arc<CatalogIndex>,
    checklist: Arc<Checklist>,
}

/// Remembers what each derived slice was built from, so a change rebuilds only what depends on it.
pub struct SliceCache {
    policy: AccessPolicy,
    seen: Option<Seen>,
    /// The last available checklist with its inputs, kept while the checklist is unavailable so
    /// that regaining access with the same rows and catalogue reuses it.
    checklist: Option<BuiltChecklist>,
    unavailable: Arc<Checklist>,
    holdings: Option<(Arc<[CollectionRow]>, Arc<Holdings>)>,
    published: Arc<MasterySlice>,
    rebuilds: Rebuilds,
}

impl SliceCache {
    pub(crate) fn new(policy: AccessPolicy) -> Self {
        Self {
            policy,
            seen: None,
            checklist: None,
            unavailable: Arc::default(),
            holdings: None,
            published: Arc::default(),
            rebuilds: Rebuilds::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn rebuilds(&self) -> Rebuilds {
        self.rebuilds
    }

    /// The mastery slice as of the last [`Self::mastery`] call.
    pub(crate) fn current(&self) -> Arc<MasterySlice> {
        Arc::clone(&self.published)
    }

    /// Brings the mastery slice up to date with `inputs`. Returns it only when its value differs
    /// from the last one returned (or from the default, on the first call): the caller publishes
    /// exactly then.
    pub(crate) fn mastery(&mut self, inputs: &MasteryInputs<'_>) -> Option<Arc<MasterySlice>> {
        if self
            .seen
            .as_ref()
            .is_some_and(|seen| seen.matches(inputs, self.policy))
        {
            return None;
        }
        let first = self.seen.is_none();
        self.seen = Some(Seen {
            rows: Arc::clone(inputs.rows),
            catalog: inputs.catalog.cloned(),
            facts: inputs.facts.cloned(),
            inventory_read: inputs.inventory_read,
            facts_saved: inputs.facts_saved,
            acquire_inventory: self.policy.acquire_inventory,
        });
        let checklist = self.checklist(inputs);
        let slice = MasterySlice {
            available: checklist.available,
            items: Arc::clone(&checklist.items),
            totals: Arc::clone(&checklist.totals),
            marks: MasteryMarks {
                catalog: inputs.catalog.cloned(),
                source_rows: Arc::clone(inputs.rows),
                holdings: self.holdings(inputs.rows),
                facts: inputs.facts.cloned(),
                facts_saved: inputs.facts_saved,
            },
        };
        if !first && slice == *self.published {
            return None;
        }
        self.published = Arc::new(slice);
        Some(Arc::clone(&self.published))
    }

    /// Unavailable whatever the rows are, so rows that change meanwhile rebuild nothing.
    fn checklist(&mut self, inputs: &MasteryInputs<'_>) -> Arc<Checklist> {
        let Some(catalog) = inputs
            .catalog
            .filter(|_| self.policy.acquire_inventory && inputs.inventory_read)
        else {
            return Arc::clone(&self.unavailable);
        };
        if let Some(built) = &self.checklist
            && Arc::ptr_eq(&built.rows, inputs.rows)
            && Arc::ptr_eq(&built.catalog, catalog)
        {
            return Arc::clone(&built.checklist);
        }
        self.rebuilds.checklist += 1;
        let checklist = Arc::new(Checklist::build(inputs.rows, catalog));
        self.checklist = Some(BuiltChecklist {
            rows: Arc::clone(inputs.rows),
            catalog: Arc::clone(catalog),
            checklist: Arc::clone(&checklist),
        });
        checklist
    }

    fn holdings(&mut self, rows: &Arc<[CollectionRow]>) -> Arc<Holdings> {
        if let Some((cached, holdings)) = &self.holdings
            && Arc::ptr_eq(cached, rows)
        {
            return Arc::clone(holdings);
        }
        self.rebuilds.holdings += 1;
        let mut quantity: BTreeMap<String, u32> = BTreeMap::new();
        let mut mastered = BTreeSet::new();
        for row in rows.iter() {
            let path = row.catalog_path();
            *quantity.entry(path.to_owned()).or_default() += row.quantity;
            if row.mastered {
                mastered.insert(path.to_owned());
            }
        }
        let holdings = Arc::new(Holdings::from_parts(quantity, mastered));
        self.holdings = Some((Arc::clone(rows), Arc::clone(&holdings)));
        holdings
    }
}

impl fmt::Debug for SliceCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SliceCache")
            .field("rebuilds", &self.rebuilds)
            .finish_non_exhaustive()
    }
}

impl Checklist {
    /// The catalogue's masterable equipment minus what the account has mastered: held rows that
    /// are unmastered at any quantity (an item sold before it was ranked is still to do) and
    /// catalogue items never held. Mastered rows are progress whether or not they are still held,
    /// which is how the game's profile counts. Totals are the catalogue's masterable set per
    /// category, so a held row the catalogue cannot resolve is neither listed nor counted.
    fn build(rows: &[CollectionRow], catalog: &CatalogIndex) -> Self {
        let slot = |category: Category| CATEGORIES.iter().position(|known| *known == category);
        // (mastered, total) per category, in CATEGORIES order.
        let mut counts = [(0usize, 0usize); CATEGORIES.len()];
        let mut held = Vec::new();
        let mut items = Vec::new();
        for row in rows {
            let path = row.catalog_path();
            if catalog.checklist_classification(path)
                == Some(warframe_acquisition::ChecklistClassification::Excluded)
            {
                continue;
            }
            // Masterable implies an equipment category at parse time, so a `None` here is a row
            // the catalogue does not call masterable.
            let Some(index) = catalog
                .resolve(path)
                .and_then(|metadata| metadata.category().filter(|_| metadata.masterable()))
                .and_then(slot)
            else {
                continue;
            };
            held.push(path);
            counts[index].1 += 1;
            if row.mastered {
                counts[index].0 += 1;
            } else {
                items.push(row.clone());
            }
        }
        // Unreachable for an index built by `CatalogIndex::from_wfcd_json`; a corrupt one cannot
        // say what is left, so the checklist stays unavailable.
        let Ok(unowned) = catalog.unowned_masterables(held.iter().copied()) else {
            return Self::default();
        };
        for entry in &unowned {
            let index = slot(entry.item.category)
                .expect("unowned_masterables yields equipment categories only");
            counts[index].1 += 1;
            items.push(CollectionRow::from(entry));
        }
        items.sort_by(|left, right| left.id.cmp(&right.id));
        Self {
            available: true,
            items: items.into(),
            totals: CATEGORIES
                .iter()
                .zip(counts)
                .map(|(category, (mastered, total))| MasteryCategoryTotal {
                    category: *category,
                    mastered,
                    total,
                })
                .collect(),
        }
    }
}

pub(crate) fn same_arc<T: ?Sized>(left: Option<&Arc<T>>, right: Option<&Arc<T>>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => Arc::ptr_eq(left, right),
        _ => false,
    }
}

/// Called after the access policy changed. The checklist depends on whether the policy reads the
/// inventory, so the next [`SliceCache::mastery`] call re-checks.
pub(crate) fn on_policy(cache: &mut SliceCache, policy: AccessPolicy) {
    cache.policy = policy;
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    const ACQUIRE: AccessPolicy = AccessPolicy::FULL;

    fn row(id: String, mastered: bool) -> CollectionRow {
        CollectionRow {
            name: id.clone(),
            id,
            quantity: 1,
            mastered,
            category: Some(Category::Weapon),
            ..CollectionRow::default()
        }
    }

    /// `masterable` equipment entries and `others` mods, in WFCD's format.
    fn catalog(masterable: usize, others: usize) -> Arc<CatalogIndex> {
        let equipment = (0..masterable).map(|i| {
            format!(
                r#"{{"uniqueName":"/Lotus/Weapons/W{i}","name":"Weapon {i}","type":"Rifle","category":"Primary","masterable":true}}"#
            )
        });
        let mods = (0..others).map(|i| {
            format!(
                r#"{{"uniqueName":"/Lotus/Upgrades/Mods/M{i}","name":"Mod {i}","type":"Rifle Mod","category":"Mods","masterable":false}}"#
            )
        });
        let json = format!("[{}]", equipment.chain(mods).collect::<Vec<_>>().join(","));
        Arc::new(CatalogIndex::from_wfcd_json(json.as_bytes()).expect("catalog parses"))
    }

    fn rows(count: usize, masterable: usize) -> Arc<[CollectionRow]> {
        (0..count)
            .map(|i| {
                if i < masterable {
                    row(format!("/Lotus/Weapons/W{i}"), i % 2 == 0)
                } else {
                    row(format!("/Lotus/Upgrades/Mods/M{i}"), false)
                }
            })
            .collect()
    }

    fn inputs<'a>(
        rows: &'a Arc<[CollectionRow]>,
        catalog: Option<&'a Arc<CatalogIndex>>,
        facts: Option<&'a Arc<MasteryFacts>>,
    ) -> MasteryInputs<'a> {
        MasteryInputs {
            rows,
            catalog,
            facts,
            inventory_read: true,
            facts_saved: false,
        }
    }

    #[test]
    fn unchanged_inputs_rebuild_nothing_and_publish_nothing() {
        let (rows, catalog) = (rows(50, 10), catalog(10, 40));
        let mut cache = SliceCache::new(ACQUIRE);
        assert!(
            cache
                .mastery(&inputs(&rows, Some(&catalog), None))
                .is_some()
        );
        let built = cache.rebuilds();
        assert_eq!(
            built,
            Rebuilds {
                checklist: 1,
                holdings: 1
            }
        );

        for _ in 0..3 {
            assert!(
                cache
                    .mastery(&inputs(&rows, Some(&catalog), None))
                    .is_none()
            );
        }

        assert_eq!(cache.rebuilds(), built);
    }

    #[test]
    fn new_facts_rebuild_neither_checklist_nor_holdings() {
        let (rows, catalog) = (rows(50, 10), catalog(10, 40));
        let mut cache = SliceCache::new(ACQUIRE);
        cache.mastery(&inputs(&rows, Some(&catalog), None));
        let built = cache.rebuilds();
        let facts = Arc::new(MasteryFacts::default());

        let slice = cache
            .mastery(&inputs(&rows, Some(&catalog), Some(&facts)))
            .expect("facts change the marks");

        assert_eq!(slice.marks.evidence(), MasteryEvidence::Live);
        assert_eq!(cache.rebuilds(), built);

        let equal = Arc::new(MasteryFacts::default());
        assert!(
            cache
                .mastery(&inputs(&rows, Some(&catalog), Some(&equal)))
                .is_none(),
            "equal facts in a new Arc are not a change"
        );
    }

    #[test]
    fn rows_that_change_while_unavailable_rebuild_no_checklist() {
        let mut cache = SliceCache::new(ACQUIRE);
        let first = rows(50, 10);
        cache.mastery(&inputs(&first, None, None));
        let built = cache.rebuilds();
        assert_eq!(built.checklist, 0, "no catalogue, no checklist to build");

        let second = rows(60, 10);
        let slice = cache.mastery(&inputs(&second, None, None));

        assert!(slice.is_some(), "the marks hold the new holdings");
        assert_eq!(
            cache.rebuilds(),
            Rebuilds {
                holdings: built.holdings + 1,
                ..built
            }
        );
    }

    #[test]
    fn a_policy_change_rebuilds_the_checklist_only_when_availability_flips() {
        let (rows, catalog) = (rows(50, 10), catalog(10, 40));
        let mut cache = SliceCache::new(AccessPolicy::OVERLAY);
        let slice = cache
            .mastery(&inputs(&rows, Some(&catalog), None))
            .expect("first build");
        assert!(!slice.available);
        assert_eq!(cache.rebuilds().checklist, 0);

        on_policy(&mut cache, ACQUIRE);
        let slice = cache
            .mastery(&inputs(&rows, Some(&catalog), None))
            .expect("available now");
        assert!(slice.available);
        assert_eq!(cache.rebuilds().checklist, 1);

        on_policy(&mut cache, AccessPolicy::OVERLAY);
        assert!(
            !cache
                .mastery(&inputs(&rows, Some(&catalog), None))
                .expect("withdrawn")
                .available
        );
        on_policy(&mut cache, ACQUIRE);
        assert!(
            cache
                .mastery(&inputs(&rows, Some(&catalog), None))
                .expect("available again")
                .available
        );
        assert_eq!(
            cache.rebuilds().checklist,
            1,
            "the same rows and catalogue reuse the checklist"
        );
    }

    #[test]
    fn mastery_of_5000_rows_builds_well_inside_the_budget() {
        // 17,000 catalogue entries of which 800 are masterable, as in the real catalogue; the
        // account holds 600 masterable rows among 5,000.
        let (rows, catalog) = (rows(5000, 600), catalog(800, 16_200));
        let mut cache = SliceCache::new(ACQUIRE);
        let started = Instant::now();
        let slice = cache
            .mastery(&inputs(&rows, Some(&catalog), None))
            .expect("first build");
        let built = started.elapsed();

        assert!(slice.available);
        assert_eq!(slice.items.len(), 300 + 200);
        let started = Instant::now();
        assert!(
            cache
                .mastery(&inputs(&rows, Some(&catalog), None))
                .is_none()
        );
        let unchanged = started.elapsed();
        eprintln!("mastery build, 5000 rows: {built:?}; unchanged input check: {unchanged:?}");
        assert_eq!(cache.rebuilds().checklist, 1);
    }
}
