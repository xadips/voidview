//! Display-only inventory retained across profile verification.
use super::{Listings, SellingQuery, SellingState};

impl SellingState {
    pub(crate) fn query_for_refresh(&self) -> SellingQuery {
        self.query.clone()
    }
    pub(crate) fn restore_refresh_query(&mut self, query: SellingQuery) {
        self.query = query;
        self.seen = None;
    }

    /// Retain the public catalogue while discarding profile-scoped state and workers.
    pub(crate) fn retain_public(&mut self) -> Self {
        Self {
            items: self.items.clone(),
            status: if self.status == Listings::Loading {
                Listings::Loading
            } else if self.items.is_some() {
                Listings::Available
            } else {
                Listings::NotRequested
            },
            waiting: std::mem::take(&mut self.waiting),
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
