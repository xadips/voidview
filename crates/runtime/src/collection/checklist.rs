//! Cached catalogue union and its account-dependent evidence.

use warframe_acquisition::ChecklistClassification;

use super::{
    Arc, BTreeMap, CatalogIndex, ChecklistCounts, ChecklistGroup, ChecklistMastery,
    ChecklistOwnership, CollectionRow, CollectionState, HashSet, MasteryFacts, mastery_rank, query,
};

#[derive(Debug, Default)]
pub(super) struct ChecklistCache {
    pub(super) rows: Arc<[CollectionRow]>,
    pub(super) keys: query::RowIndex,
    pub(super) catalog: Option<Arc<CatalogIndex>>,
    pub(super) source: Option<Arc<[CollectionRow]>>,
    pub(super) seen_facts: Option<Arc<MasteryFacts>>,
    pub(super) seen_verified: bool,
    pub(super) counts: ChecklistCounts,
    pub(super) group_progress: Arc<BTreeMap<ChecklistGroup, ChecklistCounts>>,
}

impl CollectionState {
    /// Discard account evidence and update an existing checklist even while another view is active.
    pub(super) fn clear_checklist_evidence(&mut self) {
        self.checklist_live_facts = None;
        if self.checklist.source.is_some() {
            self.rebuild_checklist();
        }
    }

    /// Rebuild the catalogue union only when the catalogue or enriched holdings change.
    pub(super) fn rebuild_checklist(&mut self) {
        let facts = if self.saved_display_at().is_some() {
            self.saved_facts.as_ref()
        } else {
            self.checklist_live_facts.as_ref()
        };
        let same_catalog = match (&self.checklist.catalog, &self.catalog) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        let same_facts = match (&self.checklist.seen_facts, facts) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        if same_catalog
            && same_facts
            && self.checklist.seen_verified == self.checklist_data_available()
            && self
                .checklist
                .source
                .as_ref()
                .is_some_and(|rows| Arc::ptr_eq(rows, &self.rows))
        {
            return;
        }
        let excluded = |path: &str| checklist_excluded(self.catalog.as_deref(), path);
        let held: HashSet<&str> = self.rows.iter().map(CollectionRow::catalog_path).collect();
        let mut union = self
            .rows
            .iter()
            .filter(|row| !excluded(row.catalog_path()))
            .cloned()
            .collect::<Vec<_>>();
        if let Some(catalog) = &self.catalog {
            for (path, metadata) in catalog.classified_items() {
                if !held.contains(path) && !excluded(path) {
                    union.push(CollectionRow {
                        id: path.to_owned(),
                        name: metadata.name().to_owned(),
                        category: metadata.category(),
                        image_name: metadata.image_name().map(str::to_owned),
                        ..CollectionRow::default()
                    });
                }
            }
        }
        let verified = self.checklist_data_available();
        for row in &mut union {
            let path = row.catalog_path();
            let modular = (warframe_acquisition::canonical_zaw_strike(path).is_some()
                || warframe_acquisition::is_kitgun_chamber(path)
                || warframe_acquisition::is_amp_prism(path))
            .then(|| facts.and_then(|facts| facts.modular_weapon_count(path)));
            if let Some(count) = modular {
                row.quantity = count.map_or(0, |(quantity, _)| quantity);
            }
            let metadata = self
                .catalog
                .as_ref()
                .and_then(|catalog| catalog.resolve(row.catalog_path()));
            project_category(row, self.catalog.as_deref());
            row.checklist_group = ChecklistGroup::for_item(
                row.category,
                self.catalog
                    .as_ref()
                    .and_then(|catalog| catalog.equipment_group(row.catalog_path())),
            );
            row.checklist_ownership = if !verified {
                ChecklistOwnership::Unknown
            } else if row.quantity > 0 {
                ChecklistOwnership::Owned
            } else if let Some(count) = modular {
                if count.is_some_and(|(_, complete)| complete) {
                    ChecklistOwnership::Unowned
                } else {
                    ChecklistOwnership::Unknown
                }
            } else if facts.is_some_and(|facts| {
                facts.checklist_absence_known(
                    row.catalog_path(),
                    row.category,
                    metadata.is_some_and(|item| item.inventory_suit()),
                ) || (row.category == Some(super::Category::PrimePart)
                    && facts.prime_parts_complete())
                    || self.catalog.as_ref().is_some_and(|catalog| {
                        (row.category == Some(super::Category::Mod)
                            && catalog.checklist_upgrade_mod(row.catalog_path())
                            && facts.upgrades_absence_known())
                            || catalog
                                .inventory_weapon_section(row.catalog_path())
                                .is_some_and(|section| facts.weapon_absence_known(section))
                            || catalog
                                .inventory_weapon_part_section(row.catalog_path())
                                .is_some_and(|section| facts.weapon_part_absence_known(section))
                    })
            }) {
                ChecklistOwnership::Unowned
            } else {
                ChecklistOwnership::Unknown
            };
            row.checklist_mastery = match metadata {
                Some(item) if !item.masterable() => ChecklistMastery::NotApplicable,
                Some(item) if verified && item.max_rank() > 0 => match (facts, item.category()) {
                    (Some(facts), Some(category)) => {
                        match mastery_rank(category, facts.xp(row.catalog_path()), item.max_rank())
                        {
                            Some(rank) if rank >= item.max_rank() => ChecklistMastery::Mastered,
                            Some(_) if facts.xp_complete() => ChecklistMastery::Unmastered,
                            _ => ChecklistMastery::Unknown,
                        }
                    }
                    _ => ChecklistMastery::Unknown,
                },
                _ => ChecklistMastery::Unknown,
            };
            // The checklist's mastery sort must use the same current evidence as its badge.
            row.mastered = row.checklist_mastery == ChecklistMastery::Mastered;
        }
        self.checklist.keys = query::RowIndex::new(&union);
        let mut group_progress = BTreeMap::<ChecklistGroup, ChecklistCounts>::new();
        let mut counts = ChecklistCounts::default();
        for row in &union {
            count_row(&mut counts, row);
            count_row(group_progress.entry(row.checklist_group).or_default(), row);
        }
        self.checklist.group_progress = Arc::new(group_progress);
        self.checklist.counts = counts;
        self.checklist.rows = union.into();
        self.checklist.catalog = self.catalog.clone();
        self.checklist.source = Some(Arc::clone(&self.rows));
        self.checklist.seen_facts = facts.cloned();
        self.checklist.seen_verified = verified;
        if self.query.catalogue {
            self.ordered = None;
        }
    }
}

fn checklist_excluded(catalog: Option<&CatalogIndex>, path: &str) -> bool {
    catalog.is_some_and(|catalog| {
        catalog.checklist_classification(path) == Some(ChecklistClassification::Excluded)
    })
}

fn project_category(row: &mut CollectionRow, catalog: Option<&CatalogIndex>) {
    match catalog.and_then(|catalog| catalog.checklist_classification(row.catalog_path())) {
        Some(ChecklistClassification::Resource) => row.category = Some(super::Category::Resource),
        Some(ChecklistClassification::Cosmetic) => row.category = None,
        _ => {}
    }
}

fn count_row(counts: &mut ChecklistCounts, row: &CollectionRow) {
    match row.checklist_ownership {
        ChecklistOwnership::Owned => counts.owned += 1,
        ChecklistOwnership::Unowned => counts.unowned += 1,
        ChecklistOwnership::Unknown => counts.unknown += 1,
    }
    match row.checklist_mastery {
        ChecklistMastery::Mastered => {
            counts.mastered += 1;
            counts.mastery_known += 1;
        }
        ChecklistMastery::Unmastered => counts.mastery_known += 1,
        ChecklistMastery::Unknown => counts.mastery_unknown += 1,
        ChecklistMastery::NotApplicable => counts.mastery_not_applicable += 1,
    }
}
