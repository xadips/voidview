use super::*;

impl CollectionView {
    pub(super) fn update_page(
        &mut self,
        ui: &MainWindow,
        collection: &CollectionSlice,
        query: &CollectionQuery,
        pending: bool,
    ) {
        let page_changed = self.shown_page != Some(ui.get_page());
        // Keep the last completed page while a newer query is being processed. A
        // page switch or an evidence change must publish the current slice immediately.
        if pending && query.catalogue && !collection.query.catalogue {
            if page_changed
                || self.shown.is_none()
                || self.verified != checklist_available(collection)
            {
                self.rows.clear();
                self.verified = checklist_available(collection);
                self.shown = None;
                self.shown_page = Some(ui.get_page());
                self.shown_counts = (0, 0, 0, 1);
                self.shown_category_count = 0;
                self.dirty = true;
                self.rows_dirty = true;
            }
        } else if !pending
            || page_changed
            || self.shown.is_none()
            || self.verified != checklist_available(collection)
        {
            if self.rows.as_slice() != collection.rows.as_ref()
                || self.verified != checklist_available(collection)
            {
                self.rows = collection.rows.to_vec();
                self.verified = checklist_available(collection);
                self.dirty = true;
                self.rows_dirty = true;
            }
            if page_changed || self.shown.as_ref() != Some(&collection.query) {
                self.shown = Some(collection.query.clone());
                self.offset = 0.0;
                self.scroll_forward = true;
                self.revision = self.revision.wrapping_add(1);
                ui.set_collection_scroll_revision(self.revision);
            }
            self.shown_page = Some(ui.get_page());
            self.shown_category_count =
                collection
                    .query
                    .checklist_group
                    .map_or(collection.total_entries, |group| {
                        collection
                            .checklist_group_progress
                            .get(&group)
                            .map_or(0, |counts| counts.owned + counts.unowned + counts.unknown)
                    });
            self.shown_counts = (
                collection.first_result(),
                collection.last_result(),
                collection.matching,
                collection.page_count,
            );
        }
    }
}

/// Display each held rank on its own card; a Mod or Arcane stack is rank zero.
pub(super) fn card_details(row: &CollectionRow, verified: bool) -> (String, String, String) {
    let owned = verified && row.checklist_ownership == ChecklistOwnership::Owned;
    let ownership = match (verified, row.checklist_ownership) {
        (true, ChecklistOwnership::Owned) => format!("{} held", row.quantity),
        (true, ChecklistOwnership::Unowned) => "Unowned".to_owned(),
        _ => String::new(),
    };
    let rank = row.rank_label().or_else(|| {
        (owned && row.is_unranked_upgrade()).then(|| match row.max_rank {
            Some(max) => format!("Rank 0/{max}"),
            None => "Rank 0".to_owned(),
        })
    });
    let detail = [rank.unwrap_or_default(), ownership]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let equipped = if owned {
        row.equipped
            .filter(|count| *count > 0)
            .map_or_else(String::new, |count| format!("{count} equipped"))
    } else {
        String::new()
    };
    let mut accessible_parts = Vec::new();
    if !detail.is_empty() {
        accessible_parts.push(detail.as_str());
    }
    if !equipped.is_empty() {
        accessible_parts.push(equipped.as_str());
    }
    if verified && row.checklist_mastery == ChecklistMastery::Mastered {
        accessible_parts.push("Mastered");
    } else if row.checklist_mastery == ChecklistMastery::Unknown {
        accessible_parts.push("Mastery unknown");
    }
    let accessible = accessible_parts.join(", ");
    (detail, equipped, accessible)
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::collection::Category;

    #[test]
    fn rank_and_counts_are_per_holding_and_do_not_invent_coverage() {
        let mut row = CollectionRow {
            category: Some(Category::Mod),
            quantity: 21,
            max_rank: Some(5),
            checklist_ownership: ChecklistOwnership::Owned,
            ..CollectionRow::default()
        };
        assert_eq!(card_details(&row, true).0, "Rank 0/5 · 21 held");
        row.rank = Some(5);
        row.quantity = 1;
        row.equipped = Some(1);
        let (detail, equipped, accessible) = card_details(&row, true);
        assert_eq!(detail, "Rank 5/5 · 1 held");
        assert_eq!(equipped, "1 equipped");
        assert!(accessible.contains("1 equipped"));
        row.max_rank = None;
        row.equipped = None;
        assert_eq!(card_details(&row, true).0, "Rank 5 · 1 held");
        assert_eq!(card_details(&row, true).1, "");
        row.checklist_ownership = ChecklistOwnership::Unknown;
        assert_eq!(card_details(&row, true).0, "Rank 5");
        assert_eq!(card_details(&row, true).1, "");
        row.checklist_ownership = ChecklistOwnership::Unowned;
        assert_eq!(card_details(&row, true).0, "Rank 5 · Unowned");
        assert_eq!(card_details(&row, false).0, "Rank 5");
        row.rank = None;
        row.checklist_ownership = ChecklistOwnership::Unknown;
        let (detail, _, accessible) = card_details(&row, true);
        assert_eq!(detail, "");
        assert!(!accessible.starts_with(','));
        row.checklist_ownership = ChecklistOwnership::Owned;
        assert_eq!(card_details(&row, false).0, "");
        row.category = Some(Category::PrimePart);
        row.rank = None;
        row.checklist_ownership = ChecklistOwnership::Owned;
        assert_eq!(card_details(&row, true).0, "1 held");
    }
}
