//! Display-only collection retained while an ordinary refresh verifies its profile.
use std::sync::Arc;

use super::{CollectionQuery, CollectionRow, CollectionState, MasteryFacts, SnapshotMeta};

pub(crate) struct ProfilePreview {
    rows: Arc<[CollectionRow]>,
    query: CollectionQuery,
    snapshot: SnapshotMeta,
    facts: Option<Arc<MasteryFacts>>,
    rivens: Option<Arc<crate::rivens::SavedRivens>>,
}

impl CollectionState {
    pub(crate) fn profile_preview(&self) -> Option<ProfilePreview> {
        self.verified_snapshot_at()?;
        Some(ProfilePreview {
            rows: Arc::clone(&self.raw),
            query: self.query.clone(),
            snapshot: self.snapshot.clone()?,
            facts: self.saved_facts.clone().or_else(|| self.facts.clone()),
            rivens: self.saved_rivens.clone(),
        })
    }

    pub(crate) fn preview_query(&self) -> CollectionQuery {
        self.query.clone()
    }

    pub(crate) fn restore_query_on_read(&mut self, query: CollectionQuery) {
        self.pending_preview_query = Some(query);
    }

    pub(crate) fn has_profile_preview(&self) -> bool {
        self.profile_preview
    }

    pub(crate) fn restore_profile_preview(&mut self, preview: ProfilePreview) {
        self.profile_preview = true;
        self.snapshot = Some(preview.snapshot);
        self.saved_facts = preview.facts;
        self.saved_rivens = preview.rivens;
        self.read = true;
        self.display_saved = true;
        self.set_raw(preview.rows.to_vec());
        self.set_query(preview.query);
    }
}
