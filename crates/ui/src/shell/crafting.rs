use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use runtime::collection::CollectionSlice;
use runtime::crafting::{CraftBranch, CraftItem, CraftNode, Projector};
use slint::{Model, ModelRc, VecModel};

use crate::present::{fallback_glyph, grouped, item_artwork_url};
use crate::{CraftCard, CraftIngredient, MainWindow};

mod card_layout;
mod card_projection;
mod navigation;
pub(in crate::shell) mod routes;
mod tree;
use card_projection::build_cards;
use routes::{RelicCache, RelicView};
use tree::{TreeContext, append_branches, link_controls};

#[derive(Default)]
pub(super) struct CraftView {
    selected: Option<String>,
    external_name: Option<String>,
    tree_height: f32,
    tree_offset: f32,
    tree_backward: bool,
    // Paths whose disclosure state differs from the recipe/ingredient default.
    toggled: BTreeSet<String>,
    // Tree line ids whose owned relic list is expanded; reset with the recipe.
    route_open: BTreeSet<String>,
    relic_cache: RelicCache,
    counted: bool,
    // Relics Browse was opened from this recipe: keep it selected while the page is away.
    return_pending: bool,
    return_offset: f32,
    restore_offset: f32,
    warm_source: Option<(
        Arc<warframe_acquisition::CatalogIndex>,
        Arc<warframe_acquisition::CraftCatalog>,
        runtime::collection::CollectionQuery,
    )>,
    warm_holdings: Option<runtime::collection::MasteryHelperHoldings>,
    warm_current: Vec<String>,
    warm_projection: Option<FoundryProjection>,
}

struct FoundryProjection {
    query: runtime::collection::CollectionQuery,
    rows: Arc<[runtime::collection::CollectionRow]>,
    matching: usize,
    page_count: usize,
    total_entries: usize,
    nearby_art: Arc<[String]>,
}

/// A read-only Foundry query over the full public catalogue, independent of Collection paging.
pub(super) fn foundry_slice(
    source: &CollectionSlice,
    query: &runtime::collection::CollectionQuery,
) -> CollectionSlice {
    use runtime::collection::PAGE_SIZE;
    let mut result = source.clone();
    let selection = runtime::crafting::catalogue_query_with_holdings(
        source.overlay_data.catalog.as_deref(),
        source
            .craft_catalog
            .as_ref()
            .map(|recipes| recipes.index.as_ref()),
        query,
        crate::collection::helper_holdings(source),
    );
    result.matching = selection.matching();
    result.page_count = selection.page_count;
    result.query = selection.query().clone();
    let rows = selection.rows();
    let mut nearby = Vec::new();
    if let (Some(catalog), Some(recipes)) = (&source.overlay_data.catalog, &source.craft_catalog) {
        let projector = Projector::new(&recipes.index, Some(catalog), None);
        for offset in 0..2 {
            for page in [
                result.query.page.checked_add(1),
                result.query.page.checked_sub(1),
            ]
            .into_iter()
            .flatten()
            {
                if page == 0 || page > result.page_count {
                    continue;
                }
                let index = (page - 1) * PAGE_SIZE + offset;
                if let Some(row) = rows.get(index) {
                    append_warm_card(&mut nearby, row, catalog, &projector);
                }
            }
        }
    }
    nearby.extend(
        CollectionSlice::nearby_artwork(rows.len(), result.query.page, |index| rows.get(index))
            .iter()
            .cloned(),
    );
    result.nearby_art = nearby.into();
    result.rows = selection.page_rows().to_vec().into();
    result.total_entries = selection.total_entries;
    result
}

fn append_warm_card(
    urls: &mut Vec<String>,
    row: &runtime::collection::CollectionRow,
    catalog: &warframe_acquisition::CatalogIndex,
    projector: &Projector<'_>,
) {
    urls.extend(row.image_url());
    for branch in projector.summary(row.catalog_path()) {
        let blueprint = item_artwork_url(Some(catalog), &branch.blueprint.path);
        if !blueprint.is_empty() {
            urls.push(blueprint);
        }
        for node in &branch.ingredients {
            let url = item_artwork_url(Some(catalog), &node.item.path);
            if !url.is_empty() {
                urls.push(url);
            }
        }
    }
}

fn duration(seconds: u32) -> String {
    let mut remaining = seconds;
    let mut parts = Vec::new();
    for (unit, name) in [
        (86_400, "day"),
        (3_600, "hour"),
        (60, "minute"),
        (1, "second"),
    ] {
        let count = remaining / unit;
        remaining %= unit;
        if count > 0 {
            parts.push(format!(
                "{} {name}{}",
                grouped(count),
                if count == 1 { "" } else { "s" }
            ));
        }
    }
    if parts.is_empty() {
        "0 seconds".to_owned()
    } else {
        parts.join(" ")
    }
}

fn quantity(item: &CraftItem) -> String {
    let required = grouped(item.required);
    let held = match item.held {
        Some(count) if item.held_complete && count >= item.required => {
            format!("Have {} / {required}", grouped(count))
        }
        Some(0) => format!("Held 0 · need {required}"),
        Some(count) if item.held_complete => format!(
            "Missing {} · have {} / {required}",
            grouped(item.required - count),
            grouped(count)
        ),
        Some(count) if count >= item.required => {
            format!("Have at least {} / {required}", grouped(count))
        }
        Some(count) => format!("Have at least {} · need {required}", grouped(count)),
        None => format!("Held unknown · need {required}"),
    };
    match item.pending {
        Some(count) if count > 0 && item.pending_complete => {
            format!("{held} · {} in Foundry", grouped(count))
        }
        Some(count) if count > 0 => format!("{held} · at least {} in Foundry", grouped(count)),
        _ => held,
    }
}

fn availability(item: &CraftItem) -> i32 {
    match item.held {
        Some(count) if count >= item.required => 1,
        Some(_) if item.held_complete => 2,
        Some(0) => 3,
        _ => 0,
    }
}

fn component_blueprint_status(node: &CraftNode) -> String {
    node.blueprint_held.map_or_else(String::new, |count| {
        if node.blueprint_held_complete {
            format!("Blueprint held {}", grouped(count))
        } else {
            format!("Blueprint held at least {}", grouped(count))
        }
    })
}

fn component_quantity(node: &CraftNode) -> String {
    let status = quantity(&node.item);
    if node.blueprint_held.is_some() {
        format!("Built parts · {status}")
    } else {
        status
    }
}

fn ingredient(
    item: &CraftItem,
    status: String,
    available: i32,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> CraftIngredient {
    CraftIngredient {
        name: item.name.clone().into(),
        status: status.into(),
        availability: available,
        image_url: item_artwork_url(catalog, &item.path).into(),
        fallback: fallback_glyph(&item.path).into(),
        ..Default::default()
    }
}

fn blueprint_quantity(branch: &CraftBranch) -> String {
    if branch.always_available {
        return "Always available".to_owned();
    }
    let mut status = quantity(&branch.blueprint);
    if branch.reusable {
        status.push_str(" · reusable");
    }
    status
}

fn blueprint_availability(branch: &CraftBranch) -> i32 {
    if branch.always_available {
        1
    } else {
        availability(&branch.blueprint)
    }
}

fn branch_summary(branch: &CraftBranch) -> String {
    let blueprint_status = blueprint_quantity(branch);
    let mut lines = vec![format!("{}  {blueprint_status}", branch.blueprint.name)];
    lines.extend(branch.ingredients.iter().map(|node| {
        let blueprint = component_blueprint_status(node);
        let suffix = if blueprint.is_empty() {
            String::new()
        } else {
            format!(" · {blueprint}")
        };
        format!("{}  {}{suffix}", node.item.name, component_quantity(node))
    }));
    if branch.incomplete {
        lines.push("Additional requirements unknown".into());
    }
    lines.join("\n")
}

fn ingredient_priority(node: &CraftNode, row: &CraftIngredient) -> u8 {
    match row.availability {
        3 if node.blueprint_held.is_some_and(|count| count > 0) => 0,
        2 if !row.blueprint_status.is_empty() => 1,
        2 => 2,
        3 => 3,
        0 => 4,
        _ => 5,
    }
}

fn same_cards(current: ModelRc<CraftCard>, next: &[CraftCard]) -> bool {
    current.row_count() == next.len()
        && current.iter().zip(next).all(|(old, new)| {
            old.path == new.path
                && old.name == new.name
                && old.owned == new.owned
                && old.mastered == new.mastered
                && old.accessible_detail == new.accessible_detail
                && old.more == new.more
                && old.has_recipe == new.has_recipe
                && old.full_height == new.full_height
                && old.compact_height == new.compact_height
                && old.full_y.iter().eq(new.full_y.iter())
                && old.full_end.iter().eq(new.full_end.iter())
                && old.compact_y.iter().eq(new.compact_y.iter())
                && old.compact_end.iter().eq(new.compact_end.iter())
                && same_ingredients(&old.ingredients, &new.ingredients)
                && same_ingredients(&old.compact_ingredients, &new.compact_ingredients)
        })
}

fn same_ingredients(old: &ModelRc<CraftIngredient>, new: &ModelRc<CraftIngredient>) -> bool {
    old.row_count() == new.row_count()
        && old.iter().zip(new.iter()).all(|(a, b)| {
            a.heading == b.heading
                && a.name == b.name
                && a.status == b.status
                && a.blueprint_status == b.blueprint_status
                && a.availability == b.availability
                && a.route_badge == b.route_badge
                && a.route_accessible == b.route_accessible
                && a.image_url == b.image_url
        })
}

fn displayed_ingredients(card: &CraftCard, compact: bool) -> &ModelRc<CraftIngredient> {
    if compact && card.compact_ingredients.row_count() > 0 {
        &card.compact_ingredients
    } else {
        &card.ingredients
    }
}

impl CraftView {
    /// Re-project only when the public catalogues or Foundry query change.
    pub(super) fn update_warm_art(
        &mut self,
        source: &CollectionSlice,
        query: &runtime::collection::CollectionQuery,
    ) {
        let (Some(catalog), Some(recipes)) = (&source.overlay_data.catalog, &source.craft_catalog)
        else {
            self.warm_source = None;
            self.warm_holdings = None;
            self.warm_current.clear();
            self.warm_projection = None;
            return;
        };
        let holdings = crate::collection::helper_holdings(source);
        let same_holdings = match (self.warm_holdings.as_ref(), holdings) {
            (None, None) => true,
            (Some(old), Some(new)) => {
                Arc::ptr_eq(&old.rows, &new.rows) && Arc::ptr_eq(&old.facts, &new.facts)
            }
            _ => false,
        };
        if same_holdings
            && self
                .warm_source
                .as_ref()
                .is_some_and(|(old_catalog, old_recipes, old_query)| {
                    Arc::ptr_eq(old_catalog, catalog)
                        && Arc::ptr_eq(old_recipes, &recipes.index)
                        && old_query == query
                })
        {
            return;
        }
        self.warm_source = Some((catalog.clone(), recipes.index.clone(), query.clone()));
        self.warm_holdings = holdings.cloned();
        let projected = foundry_slice(source, query);
        let projector = Projector::new(&recipes.index, Some(catalog), None);
        let mut current = Vec::new();
        for row in projected.rows.iter().take(6) {
            append_warm_card(&mut current, row, catalog, &projector);
        }
        self.warm_current = current;
        self.warm_projection = Some(FoundryProjection {
            query: projected.query,
            rows: projected.rows,
            matching: projected.matching,
            page_count: projected.page_count,
            total_entries: projected.total_entries,
            nearby_art: projected.nearby_art,
        });
    }

    pub(super) fn projected(
        &self,
        source: &CollectionSlice,
        query: &runtime::collection::CollectionQuery,
    ) -> CollectionSlice {
        let Some(projection) = &self.warm_projection else {
            return foundry_slice(source, query);
        };
        let mut result = source.clone();
        result.query = projection.query.clone();
        result.rows = Arc::clone(&projection.rows);
        result.matching = projection.matching;
        result.page_count = projection.page_count;
        result.total_entries = projection.total_entries;
        result.nearby_art = Arc::clone(&projection.nearby_art);
        result
    }

    pub(super) fn warm_current(&self) -> &[String] {
        &self.warm_current
    }

    pub(super) fn warm_nearby(&self) -> &[String] {
        self.warm_projection
            .as_ref()
            .map_or(&[], |projection| projection.nearby_art.as_ref())
    }

    pub fn tick_art(
        &mut self,
        ui: &MainWindow,
        collection: &mut crate::collection::CollectionView,
    ) {
        let tree_open = ui.get_craft_tree_open();
        let cards = ui.get_craft_cards();
        let compact = ui.get_density_preference() == 2;
        let tree = ui.get_craft_tree();
        let card_range = collection.visible_range(cards.row_count());
        let initial = if collection.first_projection_pending() {
            0..cards.row_count().min(6)
        } else {
            0..0
        };
        let first = ((self.tree_offset.max(0.0) / 68.0) as usize).saturating_sub(1);
        let count = (self.tree_height.max(68.0) / 68.0).ceil() as usize + 2;
        let tree_range =
            first.min(tree.row_count())..first.saturating_add(count).min(tree.row_count());
        let mut urls = Vec::new();
        if tree_open {
            for index in tree_range.clone() {
                if let Some(row) = tree.row_data(index)
                    && !row.has_image
                    && !row.image_url.is_empty()
                {
                    urls.push(row.image_url.to_string());
                }
            }
        } else {
            for index in initial.clone().chain(card_range.clone()) {
                if let Some(card) = cards.row_data(index) {
                    for row in displayed_ingredients(&card, compact).iter() {
                        if !row.has_image && !row.image_url.is_empty() {
                            urls.push(row.image_url.to_string());
                        }
                    }
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        urls.retain(|url| seen.insert(url.clone()));
        collection.set_extra_art(urls, tree_open);
        let mut ahead = Vec::new();
        if tree_open {
            let range = if self.tree_backward {
                tree_range.start.saturating_sub(6)..tree_range.start
            } else {
                tree_range.end..tree_range.end.saturating_add(6).min(tree.row_count())
            };
            for index in range {
                if let Some(row) = tree.row_data(index)
                    && !row.has_image
                    && !row.image_url.is_empty()
                {
                    ahead.push(row.image_url.to_string());
                }
            }
        } else {
            for index in collection.lookahead_range(cards.row_count()) {
                if let Some(card) = cards.row_data(index) {
                    for row in displayed_ingredients(&card, compact).iter() {
                        if !row.has_image && !row.image_url.is_empty() {
                            ahead.push(row.image_url.to_string());
                        }
                    }
                }
            }
        }
        collection.set_extra_warm(ahead);
        collection.tick(ui);

        if tree_open {
            for index in tree_range {
                if let Some(mut row) = tree.row_data(index)
                    && !row.has_image
                    && let Some(image) = collection.cached_art(row.image_url.as_str())
                {
                    row.image = image;
                    row.has_image = true;
                    tree.set_row_data(index, row);
                }
            }
        } else {
            for index in initial.chain(card_range) {
                if let Some(card) = cards.row_data(index) {
                    let rows = displayed_ingredients(&card, compact);
                    for (index, mut row) in rows.iter().enumerate() {
                        if !row.has_image
                            && let Some(image) = collection.cached_art(row.image_url.as_str())
                        {
                            row.image = image;
                            row.has_image = true;
                            rows.set_row_data(index, row);
                        }
                    }
                }
            }
        }
    }

    pub fn open(&mut self, path: &str) {
        self.reset_recipe();
        self.selected = Some(path.to_owned());
    }

    pub fn open_external(&mut self, path: &str, name: &str) {
        self.reset_recipe();
        self.selected = Some(path.to_owned());
        self.external_name = Some(name.to_owned());
    }

    pub fn close(&mut self) {
        self.reset_recipe();
        self.selected = None;
    }

    fn reset_recipe(&mut self) {
        self.external_name = None;
        self.toggled.clear();
        self.route_open.clear();
        self.return_pending = false;
        self.restore_offset = 0.0;
    }

    pub fn toggle_routes(&mut self, id: &str) {
        if !self.route_open.remove(id) {
            self.route_open.insert(id.to_owned());
        }
    }

    /// Relics Browse takes over the window; remember where in the recipe to come back to.
    pub fn begin_return(&mut self) {
        self.return_pending = true;
        self.return_offset = self.tree_offset;
    }

    pub fn return_pending(&self) -> bool {
        self.return_pending
    }

    pub fn clear_return(&mut self) {
        self.return_pending = false;
    }

    /// Reopen the same recipe at the same scroll offset.
    pub fn finish_return(&mut self) -> bool {
        let pending = std::mem::take(&mut self.return_pending);
        if pending {
            self.restore_offset = self.return_offset;
        }
        pending
    }

    pub fn toggle(&mut self, id: &str) {
        if !self.toggled.remove(id) {
            self.toggled.insert(id.to_owned());
        }
    }

    pub fn update(
        &mut self,
        ui: &MainWindow,
        collection: &CollectionSlice,
        pending: bool,
        now: u64,
    ) {
        let rows = if pending {
            &[][..]
        } else {
            &collection.rows[..]
        };
        if self.external_name.is_none()
            && !self.return_pending
            && self
                .selected
                .as_ref()
                .is_some_and(|id| !rows.iter().any(|row| row.id == *id))
        {
            self.close();
        }
        let recipes = if collection.craft_catalog.is_none() {
            "Recipe catalogue unavailable. Use Data freshness → Refresh item data."
        } else if collection.recipes_freshness.failed {
            "Recipe refresh failed. Showing the last validated recipes."
        } else {
            "Digital Extremes recipes"
        };
        let inventory = if collection.saved_mastery_helper_holdings.is_some() {
            crate::collection::saved_notice(collection, now)
        } else if collection.mastery_helper_holdings.is_some() {
            "Live inventory".to_owned()
        } else if collection.inventory == runtime::collection::RefreshState::Running {
            "Updating inventory…".to_owned()
        } else {
            "Inventory unavailable".to_owned()
        };
        let mut status = format!("{recipes} · {inventory}");
        let detail = ui.get_collection_status();
        if !detail.is_empty() && detail.trim_end_matches('.') != inventory {
            status.push_str(" · ");
            status.push_str(detail.as_str());
        }
        ui.set_craft_status(status.into());

        let Some(read) = collection.craft_catalog.as_ref() else {
            let cards = card_projection::unavailable_cards(rows);
            ui.set_craft_card_height(200.0);
            if !same_cards(ui.get_craft_cards(), &cards) {
                ui.set_craft_cards(ModelRc::from(Rc::new(slint::VecModel::from(cards))));
            }
            ui.set_craft_tree(ModelRc::default());
            ui.set_craft_tree_open(false);
            return;
        };
        let projector = Projector::new(
            &read.index,
            collection.overlay_data.catalog.as_deref(),
            crate::collection::helper_holdings(collection),
        );
        let catalog = collection.overlay_data.catalog.as_deref();
        let inputs = self.relic_cache.inputs(collection);
        // Counts come only from the relic holdings. Withdrawing them collapses every open list;
        // the badge then reads "?" and a disclosure opened afterwards lists no relics.
        let counted = inputs.as_ref().is_some_and(|inputs| {
            matches!(
                inputs.routes.availability,
                runtime::mastery_helper::relics::Availability::Available { .. }
            )
        });
        if self.counted && !counted {
            self.route_open.clear();
        }
        self.counted = counted;
        let relics = inputs
            .as_ref()
            .zip(catalog)
            .map(|(inputs, catalog)| RelicView {
                catalog,
                drops: &inputs.drops,
                routes: &inputs.routes,
                open: &self.route_open,
            });
        let (cards, card_height) = build_cards(rows, &projector, catalog, relics.as_ref());
        ui.set_craft_card_height(card_height);
        if !same_cards(ui.get_craft_cards(), &cards) {
            ui.set_craft_cards(ModelRc::from(Rc::new(slint::VecModel::from(cards))));
        }

        let Some(selected) = self.selected.as_ref() else {
            ui.set_craft_tree(ModelRc::default());
            ui.set_craft_tree_open(false);
            return;
        };
        let row = rows.iter().find(|row| row.id == *selected);
        let Some((path, name)) = row
            .map(|row| (row.catalog_path(), row.name.as_str()))
            .or_else(|| {
                self.external_name
                    .as_deref()
                    .map(|name| (selected.as_str(), name))
            })
        else {
            return;
        };
        let tree = projector.tree(path);
        let mut lines = Vec::new();
        append_branches(
            &mut lines,
            &tree,
            "",
            path,
            0,
            &TreeContext {
                toggled: &self.toggled,
                catalog,
                relics,
            },
        );
        link_controls(&mut lines);
        ui.set_craft_tree_restore_offset(self.restore_offset);
        ui.set_craft_tree_title(name.into());
        ui.set_craft_tree(ModelRc::from(Rc::new(slint::VecModel::from(lines))));
        ui.set_craft_tree_open(true);
    }
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<super::State>) {
    let weak = Rc::downgrade(state);
    ui.on_craft_card_geometry(move |columns, height, offset| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            let geometry = card_layout::geometry(
                &ui.get_craft_cards(),
                columns as usize,
                height,
                offset,
                ui.get_density_preference() == 2,
            );
            if state.collection_geometry.replace(geometry) != geometry {
                state.invalidate_artwork();
            }
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_craft_tree_geometry(move |height, offset| {
        if let Some(state) = weak.upgrade() {
            let mut view = state.crafting.borrow_mut();
            if view.tree_height != height || view.tree_offset != offset {
                view.tree_height = height;
                if offset != view.tree_offset {
                    view.tree_backward = offset < view.tree_offset;
                }
                view.tree_offset = offset;
                drop(view);
                state.invalidate_artwork();
            }
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_craft_open(move |path| {
        if let Some(state) = weak.upgrade() {
            state.crafting.borrow_mut().open(path.as_str());
            if let Some(ui) = state.ui.upgrade() {
                state.refresh(&ui, &[]);
            }
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_craft_close(move || {
        if let Some(state) = weak.upgrade() {
            state.crafting.borrow_mut().close();
            if let Some(ui) = state.ui.upgrade() {
                if ui.get_mastery_helper_return_available() {
                    state.return_to_mastery_helper(&ui);
                } else {
                    state.refresh(&ui, &[]);
                }
            }
        }
    });
    navigation::wire(ui, state);
    let weak = Rc::downgrade(state);
    ui.on_craft_toggle(move |id| {
        if let Some(state) = weak.upgrade() {
            state.crafting.borrow_mut().toggle(id.as_str());
            if let Some(ui) = state.ui.upgrade() {
                state.refresh(&ui, &[]);
            }
        }
    });
}

#[cfg(test)]
mod relic_tests;
#[cfg(test)]
mod tests;
