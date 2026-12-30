//! Display-only inventory retained across profile verification.
use std::sync::Arc;

use super::{Inputs, Listings, SellingState};
use crate::collection::CollectionRow;

#[derive(Clone)]
pub(crate) struct ProfilePreview {
    pub(crate) rows: Arc<[CollectionRow]>,
    pub(crate) at: u64,
}

impl SellingState {
    pub(crate) fn existing_profile_preview(&self) -> Option<ProfilePreview> {
        self.profile_preview.clone()
    }

    pub(crate) fn set_profile_preview(&mut self, preview: Option<ProfilePreview>) {
        self.profile_preview = preview;
        self.seen = None;
    }

    /// Retain the public catalogue while discarding profile-scoped state and workers.
    pub(crate) fn retain_public(&self) -> Self {
        Self {
            items: self.items.clone(),
            status: if self.items.is_some() {
                Listings::Available
            } else {
                Listings::NotRequested
            },
            ..Self::default()
        }
    }
}

pub(super) fn apply<'a>(inputs: Inputs<'a>, preview: Option<&'a ProfilePreview>) -> Inputs<'a> {
    Inputs {
        rows: preview.map_or(inputs.rows, |preview| &preview.rows),
        catalog: inputs.catalog,
        crafts: inputs.crafts,
        prices: inputs.prices,
        verified: preview.is_none() && inputs.verified,
        saved_at: preview.map(|preview| preview.at).or(inputs.saved_at),
    }
}

pub(crate) fn on_game_lost(state: &mut SellingState) {
    state.evidence_lost = true;
}
pub(crate) fn on_inventory_result(state: &mut SellingState, success: bool) {
    state.evidence_lost = !success;
}
