//! Build a deterministic fake session without reading the game or writing to persistent storage.
//! It is available in every access mode; ownership filters still require a mode that reads
//! inventory.
use local_store::SnapshotMeta;
use warframe_domain::{CatalogItem, Category, InventoryEntry, ItemId};

use super::{CollectionRow, InventoryRead, apply_read};
use crate::core::Ctx;
use crate::intent::{IntentError, Outcome};
use crate::model::{BackendError, BackendHealth, HealthSlice, HealthState};

/// The build the fake snapshot claims; with [`SnapshotMeta::fake`] it fixes the stamp (2000-01-01).
pub const FAKE_BUILD: &str = "fake-build";

pub(crate) const CAPTURE_MESSAGE: &str = "Fake session; capture not connected";
pub(crate) const CATALOG_MESSAGE: &str = "Fake session; live catalog not connected";
pub(crate) const MARKET_MESSAGE: &str = "Fake session; live market not connected";

const BUSY: &str = "an inventory read is running; try again when it has finished";

fn entry(
    id: &str,
    name: &str,
    category: Category,
    quantity: u32,
    mastered: bool,
    equipped: Option<u32>,
) -> CollectionRow {
    let item = CatalogItem::new(ItemId::new(id).expect("fixed fake id"), name, category)
        .expect("fixed fake item");
    CollectionRow::from(
        &InventoryEntry::new(item, quantity)
            .with_mastered(mastered)
            .with_equipped(equipped),
    )
}

/// The fake inventory, the same on every call: six entries, one mastered, one mod with a copy in
/// a build so the copy filters have something to show.
pub fn inventory() -> InventoryRead {
    InventoryRead {
        rows: vec![
            entry(
                "saryn-prime-chassis",
                "Saryn Prime Chassis",
                Category::PrimePart,
                2,
                false,
                Some(0),
            ),
            entry(
                "lith-a1",
                "Lith A1 Relic",
                Category::Relic,
                7,
                false,
                Some(0),
            ),
            entry("rhino", "Rhino", Category::Frame, 1, true, None),
            entry("braton", "Braton", Category::Weapon, 3, true, None),
            entry(
                "lex-prime-receiver",
                "Lex Prime Receiver",
                Category::PrimePart,
                1,
                false,
                Some(0),
            ),
            entry("serration", "Serration", Category::Mod, 3, false, Some(1)),
        ],
        meta: Some(SnapshotMeta::fake(FAKE_BUILD).expect("fixed fake metadata")),
        ..InventoryRead::default()
    }
}

/// Replaces the collection with [`inventory`] and marks the integrations the fake does not have.
///
/// Refused while a real inventory read runs: its result would land on top and the running state
/// would be wrong in between.
pub(super) fn load(state: &mut super::CollectionState, ctx: &mut Ctx<'_>) -> Outcome {
    if state.inventory == super::RefreshState::Running {
        return Outcome::Failed(IntentError::Backend(BackendError::Refused(BUSY)));
    }
    apply_read(state, inventory(), ctx);
    state.live_read = false;
    state.facts = None;
    state.clear_checklist_evidence();
    // The fake account has no rivens, and the real account's must not sit beside its rows.
    state.rivens = None;
    state.saved_rivens = None;
    state.saved_facts = Some(Default::default());
    state.saved_rivens_generation = state.saved_rivens_generation.wrapping_add(1);
    state.fake_session = true;
    ctx.update_health(|health| {
        for (row, message) in [
            (&mut health.capture, CAPTURE_MESSAGE),
            (&mut health.catalog, CATALOG_MESSAGE),
            (&mut health.market, MARKET_MESSAGE),
        ] {
            // A row the access mode switched off is not the fake's to turn back on.
            if row.state != HealthState::Off {
                *row = BackendHealth::new(HealthState::Degraded, message);
            }
        }
    });
    state.publish(ctx);
    Outcome::Done
}

/// Clears the rows `load` degraded, once a real snapshot has replaced the fake one: a row
/// still carrying the fake session's message goes back to idle; every other row is left alone.
///
/// The catalogue row is rewritten by every inventory read anyway; the capture and market rows
/// are not, so this is what returns them.
pub fn reset_health(health: &mut HealthSlice) {
    for (row, message) in [
        (&mut health.capture, CAPTURE_MESSAGE),
        (&mut health.catalog, CATALOG_MESSAGE),
        (&mut health.market, MARKET_MESSAGE),
    ] {
        if row.state == HealthState::Degraded && row.message == message {
            *row = BackendHealth::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inventory_is_the_same_every_time() {
        let (first, second) = (inventory(), inventory());
        assert_eq!(first.rows, second.rows);
        assert_eq!(first.meta, second.meta);
        assert_eq!(first.rows.len(), 6);
        assert!(first.meta.as_ref().unwrap().is_fake());
    }

    #[test]
    fn reset_clears_only_rows_that_still_carry_the_fake_message() {
        let mut health = HealthSlice {
            capture: BackendHealth::new(HealthState::Degraded, CAPTURE_MESSAGE),
            catalog: BackendHealth::new(HealthState::Degraded, "Using cached WFCD catalog"),
            market: BackendHealth::new(HealthState::Degraded, MARKET_MESSAGE),
            ..HealthSlice::default()
        };

        reset_health(&mut health);

        assert_eq!(health.capture, BackendHealth::default());
        assert_eq!(health.market, BackendHealth::default());
        assert_eq!(
            health.catalog.message, "Using cached WFCD catalog",
            "a real degraded row is not the fake's"
        );
    }

    #[test]
    fn reset_leaves_a_ready_row_with_the_fake_text_alone() {
        let mut health = HealthSlice {
            market: BackendHealth::new(HealthState::Ready, MARKET_MESSAGE),
            ..HealthSlice::default()
        };
        reset_health(&mut health);
        assert_eq!(health.market.state, HealthState::Ready);
    }
}
