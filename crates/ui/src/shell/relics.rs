use super::{Page, State};
use crate::{MainWindow, RelicCard};
use runtime::Slices;
use runtime::collection::{CollectionIntent, CollectionSlice, RefreshState, RelicHoldings};
use runtime::relics::{self, Currency, Query, Sort, VaultFilter};
use slint::ModelRc;
use std::rc::Rc;

const PAGE_SIZE: usize = 25;
const ERAS: [&str; 7] = ["", "Lith", "Meso", "Neo", "Axi", "Requiem", "Vanguard"];

fn value_and_gain(value: Option<f64>, gain: Option<f64>) -> (String, String) {
    let Some(value) = value else {
        return ("—".into(), String::new());
    };
    let gain = gain
        .filter(|gain| gain.abs() > 0.005)
        .map_or_else(String::new, |gain| format!("({gain:+.2})"));
    (format!("{value:.2}"), gain)
}

fn card(row: &relics::Row) -> RelicCard {
    let (owned, ownership): ([String; 4], &str) = match row.owned {
        Some(counts) if counts.iter().any(Option::is_some) => (
            counts.map(|count| match count {
                None => "? owned".to_owned(),
                Some(count) if count.complete => format!("{} owned", count.count),
                Some(count) => format!("≥{} owned", count.count),
            }),
            "",
        ),
        _ => (std::array::from_fn(|_| String::new()), " · Owned unknown"),
    };
    let refinement = if row.unrefinable {
        " · Unrefinable"
    } else {
        ""
    };
    let availability = match row.vaulted {
        Some(true) => "Vaulted",
        Some(false) => "Unvaulted",
        None => "Availability unknown",
    };
    let numbers: [(String, String); 4] =
        std::array::from_fn(|i| value_and_gain(row.values[i], row.gains[i]));
    let detail: Vec<String> = ["Intact", "Exceptional", "Flawless", "Radiant"]
        .into_iter()
        .enumerate()
        .map(|(index, name)| {
            let (value, gain) = &numbers[index];
            [name, value.as_str(), gain.as_str(), owned[index].as_str()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    RelicCard {
        name: row.name.clone().into(),
        status: format!("{availability}{refinement}{ownership}").into(),
        intact: numbers[0].0.clone().into(),
        exceptional: numbers[1].0.clone().into(),
        flawless: numbers[2].0.clone().into(),
        radiant: numbers[3].0.clone().into(),
        intact_gain: numbers[0].1.clone().into(),
        exceptional_gain: numbers[1].1.clone().into(),
        flawless_gain: numbers[2].1.clone().into(),
        radiant_gain: numbers[3].1.clone().into(),
        intact_owned: owned[0].clone().into(),
        exceptional_owned: owned[1].clone().into(),
        flawless_owned: owned[2].clone().into(),
        radiant_owned: owned[3].clone().into(),
        detail: format!(
            "{}; {availability}{refinement}{ownership}; {}",
            row.name,
            detail.join("; ")
        )
        .into(),
    }
}

pub(super) fn holdings(collection: &CollectionSlice) -> Option<&RelicHoldings> {
    collection
        .relic_holdings
        .as_ref()
        .or(collection.saved_relic_holdings.as_ref())
}

pub(super) fn ownership_status(
    collection: &CollectionSlice,
    now: u64,
    full_access: bool,
    updating: bool,
) -> String {
    if collection.relic_holdings.is_none()
        && let Some(held) = &collection.saved_relic_holdings
    {
        let age = collection
            .snapshot
            .as_ref()
            .and_then(|meta| u64::try_from(meta.observed_at().unix_seconds()).ok())
            .map_or_else(
                || "age unknown".to_owned(),
                |at| format!("captured {} ago", crate::view::age(now, at)),
            );
        let coverage = if held.absence_known {
            ""
        } else {
            " · partial inventory, counts are lower bounds"
        };
        let refresh = match (updating, collection.inventory) {
            (true, _) => " · inventory refreshing",
            (false, state) => match state {
                RefreshState::Running => " · inventory refreshing",
                RefreshState::Failed => " · inventory refresh failed",
                RefreshState::Idle => "",
            },
        };
        format!("Saved inventory · {age}{coverage}{refresh}")
    } else {
        match &collection.relic_holdings {
            None if updating => "Updating inventory…".to_owned(),
            None if full_access => "Ownership unavailable · refresh inventory".to_owned(),
            None => "Ownership unavailable · select Full access in Settings".to_owned(),
            Some(_) if updating => {
                "Updating inventory… · showing last observed holdings".to_owned()
            }
            Some(held) if !held.absence_known => {
                "Partial inventory · counts are lower bounds".to_owned()
            }
            Some(_) => "Live inventory verified".to_owned(),
        }
    }
}

impl State {
    pub(super) fn refresh_relics_page(&self, ui: &MainWindow, slices: &runtime::Slices, now: u64) {
        if ui.get_page() == Page::Relics.index() as i32
            || (self.relic_had_holdings.get() && holdings(&slices.collection).is_none())
        {
            self.refresh_relics(ui, slices, now);
        }
    }

    pub(super) fn refresh_relics(&self, ui: &MainWindow, slices: &Slices, now: u64) {
        let collection = &slices.collection;
        ui.set_relic_browse_ownership_available(holdings(collection).is_some());
        let had_holdings = self
            .relic_had_holdings
            .replace(holdings(collection).is_some());
        let withdrawing = had_holdings && holdings(collection).is_none();
        if ui.get_relic_view() == 0 || withdrawing {
            self.refresh_relic_browser(ui, slices, now);
        } else {
            self.collection
                .borrow_mut()
                .set_relic_wanted(Default::default());
        }
        if ui.get_relic_view() != 1 && !withdrawing {
            return;
        }
        let mut query = self.relic_query.borrow().clone();
        query.owned_only &= holdings(collection).is_some();
        let rows = collection
            .relic_catalog
            .as_ref()
            .map_or_else(Vec::new, |index| {
                relics::query(
                    &index.index,
                    collection.overlay_data.catalog.as_deref(),
                    collection.overlay_data.prices.as_deref(),
                    holdings(collection),
                    &query,
                )
            });
        let pages = rows.len().div_ceil(PAGE_SIZE).max(1);
        let page = self.relic_page.get().min(pages - 1);
        self.relic_page.set(page);
        let cards: Vec<_> = rows
            .iter()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .map(card)
            .collect();
        ui.set_relic_rows(ModelRc::from(Rc::new(slint::VecModel::from(cards))));
        let availability = if collection.relic_catalog.is_some() {
            format!("{} relics", rows.len())
        } else {
            "Relic catalogue unavailable. Refresh data to load it".into()
        };
        let ownership = ownership_status(
            collection,
            now,
            slices.setup.mode == runtime::AccessMode::Full,
            super::freshness::inventory_updating(slices),
        )
        .replace(
            "partial inventory, counts are lower bounds",
            "partial, lower-bound counts",
        );
        ui.set_relic_status(
            format!(
                "{availability} · {ownership} · Vault availability: where known · — incomplete"
            )
            .into(),
        );
        ui.set_relic_page_label(
            crate::view::page_range(rows.len(), page, PAGE_SIZE, "relic", "relics").into(),
        );
        ui.set_relic_can_previous(page > 0);
        ui.set_relic_can_next(page + 1 < pages);
        ui.set_relic_era(
            ERAS.iter()
                .position(|e| query.era.as_deref().unwrap_or("") == *e)
                .unwrap_or(0) as i32,
        );
        ui.set_relic_owned(i32::from(query.owned_only));
        ui.set_relic_vault(match query.vault {
            VaultFilter::All => 0,
            VaultFilter::Available => 1,
            VaultFilter::Vaulted => 2,
        });
        ui.set_relic_currency(i32::from(query.currency == Currency::Ducats));
        ui.set_relic_players(i32::from(query.players.clamp(1, 4) - 1));
        ui.set_relic_sort(match query.sort {
            Sort::Name => 0,
            Sort::Owned => 1,
            Sort::Intact => 2,
            Sort::Exceptional => 3,
            Sort::Flawless => 4,
            Sort::Radiant => 5,
        });
    }
    fn edit_relics(&self, edit: impl FnOnce(&mut Query)) {
        edit(&mut self.relic_query.borrow_mut());
        self.relic_page.set(0);
        if let Some(ui) = self.ui.upgrade() {
            self.refresh(&ui, &[]);
        }
    }
    fn relic_page(&self, delta: isize) {
        self.relic_page
            .set(self.relic_page.get().saturating_add_signed(delta));
        if let Some(ui) = self.ui.upgrade() {
            self.refresh(&ui, &[]);
        }
    }
}
pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_relic_set_view(move |view| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            ui.set_relic_browse_search_pending(false);
            ui.set_relic_view(view.clamp(0, 1));
            state.refresh(&ui, &[]);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_set_era(move |v| {
        if let Some(s) = weak.upgrade() {
            s.edit_relics(|q| {
                q.era = usize::try_from(v)
                    .ok()
                    .and_then(|i| ERAS.get(i))
                    .filter(|s| !s.is_empty())
                    .map(|s| (*s).to_owned())
            });
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_set_owned(move |v| {
        if let Some(s) = weak.upgrade()
            && holdings(&s.slices.borrow().collection).is_some()
        {
            s.edit_relics(|q| q.owned_only = v == 1);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_set_vault(move |v| {
        if let Some(s) = weak.upgrade() {
            s.edit_relics(|q| {
                q.vault = match v {
                    1 => VaultFilter::Available,
                    2 => VaultFilter::Vaulted,
                    _ => VaultFilter::All,
                }
            });
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_set_currency(move |v| {
        if let Some(s) = weak.upgrade() {
            s.edit_relics(|q| {
                q.currency = if v == 1 {
                    Currency::Ducats
                } else {
                    Currency::Platinum
                }
            });
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_set_players(move |v| {
        if let Some(s) = weak.upgrade() {
            s.edit_relics(|q| q.players = u8::try_from(v + 1).unwrap_or(1).clamp(1, 4));
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_set_sort(move |v| {
        if let Some(s) = weak.upgrade() {
            s.edit_relics(|q| {
                q.sort = match v {
                    1 => Sort::Owned,
                    2 => Sort::Intact,
                    3 => Sort::Exceptional,
                    4 => Sort::Flawless,
                    5 => Sort::Radiant,
                    _ => Sort::Name,
                }
            });
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_previous(move || {
        if let Some(s) = weak.upgrade() {
            s.relic_page(-1);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_next(move || {
        if let Some(s) = weak.upgrade() {
            s.relic_page(1);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_refresh_data(move || {
        if let Some(s) = weak.upgrade() {
            s.runtime.dispatch(CollectionIntent::RefreshItemData);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_relic_refresh_inventory(move || {
        if let Some(s) = weak.upgrade() {
            s.runtime.dispatch(CollectionIntent::RefreshInventory);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::relics::{OwnedCount, Row};
    use std::sync::Arc;

    #[test]
    fn saved_relics_keep_partial_counts_and_capture_age() {
        let mut collection = CollectionSlice::default();
        collection.snapshot = runtime::collection::fake_session::inventory().meta;
        let captured = u64::try_from(
            collection
                .snapshot
                .as_ref()
                .unwrap()
                .observed_at()
                .unix_seconds(),
        )
        .unwrap();
        collection.saved_relic_holdings = Some(RelicHoldings {
            rows: Arc::from([]),
            absence_known: false,
        });
        collection.relic_holdings = Some(RelicHoldings {
            rows: Arc::from([]),
            absence_known: true,
        });
        assert!(std::ptr::eq(
            holdings(&collection).unwrap(),
            collection.relic_holdings.as_ref().unwrap(),
        ));
        collection.relic_holdings = None;
        assert!(
            ownership_status(&collection, captured + 120, true, true)
                .contains("inventory refreshing")
        );
        assert!(
            ownership_status(&collection, captured + 120, true, false)
                .contains("captured 2m 00s ago")
        );
        assert!(
            ownership_status(&collection, captured + 120, true, false).contains("lower bounds")
        );
        collection.inventory = RefreshState::Failed;
        assert!(
            ownership_status(&collection, captured + 120, true, false).contains("refresh failed")
        );

        let mut row = Row {
            name: "Lith A1".into(),
            vaulted: None,
            unrefinable: false,
            owned: Some([
                Some(OwnedCount {
                    count: 2,
                    complete: false,
                }),
                Some(OwnedCount {
                    count: 0,
                    complete: false,
                }),
                None,
                Some(OwnedCount {
                    count: 3,
                    complete: true,
                }),
            ]),
            values: [Some(999.99), Some(12.34), None, Some(15.0)],
            gains: [Some(1.234), Some(0.005), Some(2.0), Some(-0.1)],
        };
        let display = card(&row);
        assert_eq!(display.intact_owned, "≥2 owned");
        assert_eq!(display.exceptional_owned, "≥0 owned");
        assert_eq!(display.flawless_owned, "? owned");
        assert_eq!(display.radiant_owned, "3 owned");
        assert_eq!(display.intact, "999.99");
        assert_eq!(display.intact_gain, "(+1.23)");
        assert_eq!(display.exceptional_gain, "");
        assert_eq!(display.flawless_gain, "");
        assert_eq!(display.radiant_gain, "(-0.10)");
        assert!(display.detail.contains("Intact 999.99 (+1.23) ≥2 owned"));
        assert!(display.detail.contains("Flawless — ? owned"));
        row.owned = Some([None; 4]);
        let display = card(&row);
        assert!(display.status.contains("Owned unknown"));
        assert_eq!(display.intact_owned, "");
        assert!(!display.detail.contains("? owned"));
        collection.relic_holdings = collection.saved_relic_holdings.take();
        assert!(std::ptr::eq(
            holdings(&collection).unwrap(),
            collection.relic_holdings.as_ref().unwrap(),
        ));
        collection.relic_holdings = None;
        assert!(holdings(&collection).is_none());
    }
}
