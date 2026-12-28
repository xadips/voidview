//! Bounded, local suggestions for free-text item filters.
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use runtime::Slices;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::State;
use crate::{ItemAutocomplete, MainWindow};

#[derive(Default)]
pub(super) struct Autocomplete {
    catalog: Option<Arc<warframe_acquisition::CatalogIndex>>,
    relics: Option<Arc<warframe_acquisition::RelicRewardIndex>>,
    weapons: Arc<[String]>,
    orders: Arc<[runtime::market::OrderRow]>,
    listable: Arc<[runtime::market::ListableRow]>,
    market_items: Arc<[runtime::market::MarketItemOption]>,
    holdings: Option<Arc<[runtime::collection::CollectionRow]>>,
    order_index: Index,
    inventory_index: Index,
    items_index: Index,
    relic_index: Index,
    weapon_index: Index,
}

#[derive(Default)]
struct Index(Vec<(String, String)>);
impl Index {
    fn new(names: impl IntoIterator<Item = String>) -> Self {
        let mut names: Vec<_> = names
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .map(|s| (s.to_lowercase(), s))
            .collect();
        names.sort();
        names.dedup_by(|a, b| a.0 == b.0);
        Self(names)
    }
    fn query(&self, query: &str) -> Vec<SharedString> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let mut matches: Vec<_> = self
            .0
            .iter()
            .filter_map(|(lower, name)| lower.find(&query).map(|pos| (pos != 0, pos, name)))
            .collect();
        matches.sort_unstable();
        matches
            .into_iter()
            .take(8)
            .map(|(_, _, name)| name.as_str().into())
            .collect()
    }
}
impl Autocomplete {
    pub(super) fn refresh(&mut self, slices: &Slices) {
        let catalog = slices.collection.overlay_data.catalog.as_ref();
        let relics = slices.collection.relic_catalog.as_ref().map(|r| &r.index);
        let catalog_changed = !same(&self.catalog, catalog);
        let relic_changed = !same(&self.relics, relics);
        if catalog_changed {
            self.items_index = Index::new(
                catalog
                    .into_iter()
                    .flat_map(|c| c.classified_items().map(|(_, m)| m.name().to_owned())),
            );
            self.catalog = catalog.cloned();
        }
        if catalog_changed || relic_changed {
            let rows = runtime::relics::browse_with_catalog(
                relics.map(AsRef::as_ref),
                catalog.map(AsRef::as_ref),
                None,
                "",
            );
            self.relic_index = Index::new(rows.into_iter().flat_map(|row| {
                std::iter::once(row.name).chain(row.drops.into_iter().map(|d| d.name))
            }));
            self.relics = relics.cloned();
        }
        if !Arc::ptr_eq(&self.orders, &slices.market.orders) {
            self.order_index = Index::new(
                slices
                    .market
                    .orders
                    .iter()
                    .filter_map(|row| row.name.clone()),
            );
            self.orders = slices.market.orders.clone();
        }
        let holdings = slices
            .collection
            .mastery_helper_holdings
            .as_ref()
            .or(slices.collection.saved_mastery_helper_holdings.as_ref())
            .map(|h| &h.rows);
        if !Arc::ptr_eq(&self.listable, &slices.market.listable_details)
            || !Arc::ptr_eq(&self.market_items, &slices.market.item_options)
            || !same(&self.holdings, holdings)
        {
            let known: HashSet<_> = slices
                .market
                .item_options
                .iter()
                .map(|item| item.name.as_str())
                .collect();
            let held = holdings
                .into_iter()
                .flat_map(|rows| rows.iter())
                .filter(|row| row.quantity > 0 && known.contains(row.name.as_str()))
                .map(|row| row.name.clone());
            self.inventory_index = Index::new(
                slices
                    .market
                    .listable_details
                    .iter()
                    .map(|row| row.name.clone())
                    .chain(held),
            );
            self.listable = slices.market.listable_details.clone();
            self.market_items = slices.market.item_options.clone();
            self.holdings = holdings.cloned();
        }
        if !Arc::ptr_eq(&self.weapons, &slices.rivens.weapons) {
            self.weapon_index = Index::new(slices.rivens.weapons.iter().cloned());
            self.weapons = slices.rivens.weapons.clone();
        }
    }
    fn query(&self, scope: &str, text: &str) -> ModelRc<SharedString> {
        let index = match scope {
            "orders" => &self.order_index,
            "inventory" => &self.inventory_index,
            "relic" => &self.relic_index,
            "riven" => &self.weapon_index,
            _ => &self.items_index,
        };
        ModelRc::from(Rc::new(VecModel::from(index.query(text))))
    }
}
fn same<T: ?Sized>(old: &Option<Arc<T>>, new: Option<&Arc<T>>) -> bool {
    match (old, new) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}
pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let state = Rc::downgrade(state);
    ui.global::<ItemAutocomplete>()
        .on_suggestions(move |scope, text| {
            state
                .upgrade()
                .map(|state| {
                    state
                        .autocomplete
                        .borrow()
                        .query(scope.as_str(), text.as_str())
                })
                .unwrap_or_default()
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranking_is_case_insensitive_deduplicated_and_bounded() {
        let index = Index::new(
            [
                "Prime Braton",
                "braton prime",
                "Braton Prime",
                "Braton",
                "Broken Braton",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        let got: Vec<_> = index
            .query("BRA")
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            got,
            ["Braton", "Braton Prime", "Prime Braton", "Broken Braton"]
        );
        assert!(index.query("  ").is_empty());
        let many = Index::new((0..20).map(|i| format!("Item {i}")));
        assert_eq!(many.query("item").len(), 8);
    }
    #[test]
    fn saved_owned_suggestions_follow_catalog_and_holdings_changes() {
        let mut slices = Slices::default();
        Arc::make_mut(&mut slices.market).item_options = vec![runtime::market::MarketItemOption {
            item_id: "braton".into(),
            name: "Braton Prime".into(),
            slug: None,
            max_rank: None,
            default_rank: 0,
            subtypes: Arc::from([]),
            per_trade: None,
            is_set: false,
        }]
        .into();
        let collection = Arc::make_mut(&mut slices.collection);
        collection.saved_mastery_helper_holdings =
            Some(runtime::collection::MasteryHelperHoldings {
                rows: vec![
                    runtime::collection::CollectionRow {
                        name: "Braton Prime".into(),
                        quantity: 1,
                        ..Default::default()
                    },
                    runtime::collection::CollectionRow {
                        name: "Untradable".into(),
                        quantity: 1,
                        ..Default::default()
                    },
                ]
                .into(),
                facts: Arc::default(),
            });
        let mut index = Autocomplete::default();
        index.refresh(&slices);
        assert_eq!(index.inventory_index.query("braton")[0], "Braton Prime");
        assert!(index.inventory_index.query("untradable").is_empty());
        Arc::make_mut(&mut slices.collection).saved_mastery_helper_holdings = None;
        index.refresh(&slices);
        assert!(index.inventory_index.query("braton").is_empty());
    }
}
