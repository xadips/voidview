//! Display-only inventory retained across profile verification.
use super::{Listings, SellingState};

impl SellingState {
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

pub(crate) fn on_game_lost(state: &mut SellingState) {
    state.evidence_lost = true;
}
pub(crate) fn on_inventory_result(state: &mut SellingState, success: bool) {
    state.evidence_lost = !success;
}
