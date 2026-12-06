use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use runtime::collection::CollectionSlice;
use runtime::crafting::{CraftBranch, CraftItem, CraftNode, Projector};
use slint::{Model, ModelRc, VecModel};

use crate::{CraftCard, CraftIngredient, MainWindow};

mod card_layout;
mod card_projection;
mod tree;
use card_projection::build_cards;
use tree::{append_branches, link_controls};

#[derive(Default)]
pub(super) struct CraftView {
    selected: Option<String>,
    external_name: Option<String>,
    tree_height: f32,
    tree_offset: f32,
    tree_backward: bool,
    // Paths whose disclosure state differs from the recipe/ingredient default.
    toggled: BTreeSet<String>,
    warm_source: Option<(
        Arc<warframe_acquisition::CatalogIndex>,
        Arc<warframe_acquisition::CraftCatalog>,
        runtime::collection::CollectionQuery,
    )>,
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
    let selection = runtime::crafting::catalogue_query(
        source.overlay_data.catalog.as_deref(),
        source
            .craft_catalog
            .as_ref()
            .map(|recipes| recipes.index.as_ref()),
        query,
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
        let blueprint = image_url(Some(catalog), &branch.blueprint.path);
        if !blueprint.is_empty() {
            urls.push(blueprint);
        }
        for node in &branch.ingredients {
            let url = image_url(Some(catalog), &node.item.path);
            if !url.is_empty() {
                urls.push(url);
            }
        }
    }
}

fn grouped(value: u32) -> String {
    let digits = value.to_string();
    let mut result = String::with_capacity(digits.len() + (digits.len() - 1) / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            result.push(',');
        }
        result.push(digit);
    }
    result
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

fn image_url(catalog: Option<&warframe_acquisition::CatalogIndex>, path: &str) -> String {
    catalog
        .and_then(|catalog| catalog.artwork_name(path))
        .map(|name| format!("{}{name}", runtime::collection::ARTWORK_BASE_URL))
        .unwrap_or_default()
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
        image_url: image_url(catalog, &item.path).into(),
        fallback: if item.path.ends_with("Blueprint") {
            "BP"
        } else {
            "◇"
        }
        .into(),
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

fn decision_summary(branch: &CraftBranch) -> String {
    let mut counts = [0_usize; 4];
    counts[blueprint_availability(branch) as usize] += 1;
    for node in &branch.ingredients {
        counts[availability(&node.item) as usize] += 1;
    }
    let extra = if branch.incomplete {
        " · additional requirements unknown"
    } else {
        ""
    };
    format!(
        "{} ready · {} missing · {} unknown{extra}",
        counts[1],
        counts[2] + counts[3],
        counts[0]
    )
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
                && old.summary == new.summary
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
            self.warm_current.clear();
            self.warm_projection = None;
            return;
        };
        if self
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
        self.selected = Some(path.to_owned());
        self.external_name = None;
        self.toggled.clear();
    }

    pub fn open_external(&mut self, path: &str, name: &str) {
        self.selected = Some(path.to_owned());
        self.external_name = Some(name.to_owned());
        self.toggled.clear();
    }

    pub fn close(&mut self) {
        self.selected = None;
        self.external_name = None;
        self.toggled.clear();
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
            && self
                .selected
                .as_ref()
                .is_some_and(|id| !rows.iter().any(|row| row.id == *id))
        {
            self.close();
        }
        let recipes = if collection.craft_catalog.is_none() {
            "Recipe catalogue unavailable. Refresh item data."
        } else if collection.recipes_freshness.failed {
            "Recipe refresh failed. Showing the last validated recipes."
        } else {
            "Digital Extremes recipes"
        };
        let inventory = if collection.saved_mastery_helper_holdings.is_some() {
            crate::collection::saved_notice(collection, now)
        } else if collection.mastery_helper_holdings.is_some() {
            "Live inventory".to_owned()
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
        let (cards, card_height) =
            build_cards(rows, &projector, collection.overlay_data.catalog.as_deref());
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
            &self.toggled,
            collection.overlay_data.catalog.as_deref(),
        );
        link_controls(&mut lines);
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
mod tests {
    use super::*;
    use crate::CraftTreeLine;
    use runtime::collection::Category;
    use runtime::collection::{ChecklistGroup, CollectionQuery, CraftCatalogRead};
    use std::sync::Arc;
    use warframe_acquisition::{CatalogIndex, CraftCatalog};

    fn fixture_item(name: &str, required: u32, held: Option<u32>, complete: bool) -> CraftItem {
        CraftItem {
            path: name.to_owned(),
            name: name.to_owned(),
            required,
            held,
            held_complete: complete,
            pending: None,
            pending_complete: false,
        }
    }

    fn fixture_branch(name: &str, ingredients: Vec<runtime::crafting::CraftNode>) -> CraftBranch {
        CraftBranch {
            blueprint: fixture_item(&format!("{name} Blueprint"), 1, None, false),
            reusable: false,
            always_available: false,
            output: 1,
            credits: 25_000,
            duration_seconds: 259_200,
            ingredients,
            incomplete: false,
        }
    }

    fn fixture_node(name: &str, held: Option<u32>, complete: bool) -> runtime::crafting::CraftNode {
        runtime::crafting::CraftNode {
            item: fixture_item(name, 2, held, complete),
            blueprint_held: Some(1),
            blueprint_held_complete: false,
            recipes: vec![fixture_branch(&format!("{name} child"), Vec::new())],
            incomplete: false,
        }
    }

    #[test]
    fn tree_keeps_direct_requirements_visible_and_tracks_each_expansion() {
        let mut unknown = fixture_node("Unknown", None, false);
        unknown
            .recipes
            .push(fixture_branch("Unknown alternative", Vec::new()));
        let tree = vec![
            fixture_branch(
                "First",
                vec![
                    fixture_node("Exact", Some(2), true),
                    fixture_node("Lower bound", Some(3), false),
                    unknown,
                    fixture_node("Partial", Some(1), false),
                    fixture_node("Missing", Some(1), true),
                ],
            ),
            fixture_branch("Second", vec![fixture_node("Sibling", Some(0), true)]),
        ];
        let mut view = CraftView::default();
        view.open("frame");
        let render = |view: &CraftView| {
            let mut lines = Vec::new();
            append_branches(&mut lines, &tree, "", "", 0, &view.toggled, None);
            lines
        };
        let lines = render(&view);
        assert_eq!(
            lines.len(),
            10,
            "both options and all direct requirements are visible"
        );
        for (name, availability, status) in [
            ("Exact", 1, "Have 2 / 2"),
            ("Lower bound", 1, "Have at least 3 / 2"),
            ("Unknown", 0, "Held unknown · need 2"),
            ("Partial", 0, "Have at least 1 · need 2"),
            ("Missing", 2, "Missing 1 · have 1 / 2"),
        ] {
            let row = lines.iter().find(|line| line.name == name).unwrap();
            assert!(row.expandable && !row.expanded, "{name}");
            assert_eq!(row.availability, availability, "{name}");
            assert_eq!(row.status, format!("Built parts · {status}"), "{name}");
            assert_eq!(row.blueprint_status, "Blueprint held at least 1");
        }
        assert_eq!(lines[0].status, "Makes 1 · 25,000 credits · 3 days");
        view.toggle("/r0/i2");
        view.toggle("/r1/i0");
        let lines = render(&view);
        assert!(lines.iter().any(|line| line.id == "/r0/i2/r0"));
        assert!(lines.iter().any(|line| line.id == "/r0/i2/r1"));
        assert!(lines.iter().any(|line| line.id == "/r1/i0/r0"));
        assert!(
            !lines
                .iter()
                .find(|line| line.name == "Exact")
                .unwrap()
                .expanded
        );
        view.toggle("/r0/i2/r0");
        view.toggle("/r0/i2");
        view.toggle("/r0/i2");
        let lines = render(&view);
        assert!(
            !lines
                .iter()
                .find(|line| line.id == "/r0/i2/r0")
                .unwrap()
                .expanded,
            "child heading retains its own state when its parent is reopened"
        );
        assert!(
            lines
                .iter()
                .find(|line| line.id == "/r0/i2/r1")
                .unwrap()
                .expanded,
            "collapsing one recipe does not collapse its alternative"
        );
        assert!(
            lines
                .iter()
                .find(|line| line.id == "/r1/i0")
                .unwrap()
                .expanded
        );
        view.close();
        view.open("frame");
        assert!(
            !render(&view)
                .iter()
                .find(|line| line.name == "Unknown")
                .unwrap()
                .expanded,
            "reopening restores the default"
        );
    }

    #[test]
    fn tree_uses_scrubbed_inventory_evidence_for_disclosure_and_labels() {
        use runtime::collection::{CollectionRow, MasteryHelperHoldings};
        use warframe_acquisition::InventoryJsonDecoder;

        let recipes = CraftCatalog::from_export(br#"{"ExportRecipes":[
            {"uniqueName":"/Lotus/Recipes/FrameBP","resultType":"/Lotus/Frame/Test","num":1,"consumeOnUse":true,"buildPrice":1000,"buildTime":3600,"ingredients":[
                {"ItemType":"/Lotus/Weapons/Exact","ItemCount":1,"ProductCategory":"Pistols"},
                {"ItemType":"/Lotus/Items/Observed","ItemCount":2,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Items/Unknown","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Weapons/Missing","ItemCount":1,"ProductCategory":"Pistols"}]},
            {"uniqueName":"/Lotus/Recipes/ExactBP","resultType":"/Lotus/Weapons/Exact","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]},
            {"uniqueName":"/Lotus/Recipes/ObservedBP","resultType":"/Lotus/Items/Observed","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]},
            {"uniqueName":"/Lotus/Recipes/UnknownBP","resultType":"/Lotus/Items/Unknown","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]},
            {"uniqueName":"/Lotus/Recipes/MissingBP","resultType":"/Lotus/Weapons/Missing","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]}
        ]}"#).unwrap();
        let (inventory, facts) = InventoryJsonDecoder::default()
            .decode_with_facts(
                br#"{
            "LastInventorySync":1,
            "Pistols":[{"ItemType":"/Lotus/Weapons/Exact"}],
            "MiscItems":[{"ItemType":"/Lotus/Items/Observed","ItemCount":3},{"ItemType":null}],
            "Recipes":[
                {"ItemType":"/Lotus/Recipes/ExactBP","ItemCount":1},
                {"ItemType":"/Lotus/Recipes/ObservedBP","ItemCount":1},
                {"ItemType":"/Lotus/Recipes/UnknownBP","ItemCount":1},
                {"ItemType":"/Lotus/Recipes/MissingBP","ItemCount":1}
            ],"PendingRecipes":[]
        }"#,
            )
            .unwrap();
        let holdings = MasteryHelperHoldings {
            rows: inventory
                .entries()
                .iter()
                .map(CollectionRow::from)
                .collect::<Vec<_>>()
                .into(),
            facts: Arc::new(facts),
        };
        let projector = Projector::new(&recipes, None, Some(&holdings));
        let tree = projector.tree("/Lotus/Frame/Test");
        let mut lines = Vec::new();
        append_branches(&mut lines, &tree, "", "", 0, &BTreeSet::new(), None);
        link_controls(&mut lines);
        assert_eq!(lines[0].status, "Makes 1 · 1,000 credits · 1 hour");
        assert_eq!(lines[0].next_disclosure, 5, "skip the blueprint row");
        assert_eq!(lines[0].last_disclosure, 11);
        assert_eq!(lines[2].previous_disclosure, 1);
        assert_eq!(lines[5].next_disclosure, 0, "wrap to Close");
        let (cards, _) = build_cards(
            &[runtime::collection::CollectionRow {
                id: "/Lotus/Frame/Test".into(),
                category: Some(Category::Frame),
                ..Default::default()
            }],
            &projector,
            None,
        );
        for (name, status, availability) in [
            ("Exact", "Built parts · Have 1 / 1", 1),
            ("Observed", "Built parts · Have at least 3 / 2", 1),
            ("Unknown", "Built parts · Held unknown · need 1", 0),
            ("Missing", "Built parts · Held 0 · need 1", 2),
        ] {
            let row = lines.iter().find(|line| line.name == name).unwrap();
            assert_eq!(
                (row.status.as_str(), row.availability),
                (status, availability)
            );
            assert_eq!(row.blueprint_status, "Blueprint held 1");
            assert!(row.expandable && !row.expanded);

            if let Some(card) = cards[0].ingredients.iter().find(|row| row.name == name) {
                assert_eq!(
                    (card.status.as_str(), card.availability),
                    (status, availability)
                );
                assert_eq!(card.blueprint_status, row.blueprint_status);
            }
        }
        let shown: Vec<_> = cards[0]
            .compact_ingredients
            .iter()
            .map(|row| row.name.to_string())
            .collect();
        assert!(shown.contains(&"Missing".to_owned()));
        assert!(!shown.contains(&"Unknown".to_owned()));
        assert!(!shown.contains(&"Exact".to_owned()));
    }

    #[test]
    fn summaries_count_each_alternative_and_keep_partial_shortages_unknown() {
        let mut first = fixture_branch(
            "First",
            vec![
                fixture_node("Ready lower bound", Some(2), false),
                fixture_node("Missing", Some(1), true),
                fixture_node("Unknown", Some(1), false),
            ],
        );
        assert_eq!(decision_summary(&first), "1 ready · 1 missing · 2 unknown");
        let all_saved = fixture_branch("Saved", vec![fixture_node("Saved zero", Some(0), false)]);
        assert_eq!(
            decision_summary(&all_saved),
            "0 ready · 1 missing · 1 unknown"
        );
        let mixed = fixture_branch(
            "Mixed",
            vec![
                fixture_node("Saved zero", Some(0), false),
                fixture_node("Confirmed", Some(0), true),
            ],
        );
        assert_eq!(decision_summary(&mixed), "0 ready · 2 missing · 1 unknown");
        first.incomplete = true;
        assert_eq!(
            decision_summary(&first),
            "1 ready · 1 missing · 2 unknown · additional requirements unknown"
        );
        let mut alternative =
            fixture_branch("Alternative", vec![fixture_node("Ready", Some(2), true)]);
        alternative.always_available = true;
        assert_eq!(
            decision_summary(&alternative),
            "2 ready · 0 missing · 0 unknown"
        );

        let recipes = CraftCatalog::from_export(br#"{"ExportRecipes":[
            {"uniqueName":"/Lotus/Recipes/A","resultType":"/Lotus/Frame/Test","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[{"ItemType":"/Lotus/Items/First","ItemCount":1,"ProductCategory":"MiscItems"}]},
            {"uniqueName":"/Lotus/Recipes/B","resultType":"/Lotus/Frame/Test","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[{"ItemType":"/Lotus/Items/Second","ItemCount":1,"ProductCategory":"MiscItems"}]}
        ]}"#).unwrap();
        let (snapshot, facts) = warframe_acquisition::InventoryJsonDecoder::default()
            .decode_with_facts(br#"{"LastInventorySync":1,"MiscItems":[{"ItemType":"/Lotus/Items/First","ItemCount":1}],"Recipes":[{"ItemType":"/Lotus/Recipes/A","ItemCount":1}],"PendingRecipes":[]}"#)
            .unwrap();
        let holdings = runtime::collection::MasteryHelperHoldings {
            rows: snapshot
                .entries()
                .iter()
                .map(runtime::collection::CollectionRow::from)
                .collect::<Vec<_>>()
                .into(),
            facts: Arc::new(facts),
        };
        let projector = Projector::new(&recipes, None, Some(&holdings));
        let (cards, _) = build_cards(
            &[runtime::collection::CollectionRow {
                id: "/Lotus/Frame/Test".into(),
                category: Some(Category::Frame),
                ..Default::default()
            }],
            &projector,
            None,
        );
        assert_eq!(
            cards[0].summary,
            "Option 1: 2 ready · 0 missing · 0 unknown\nOption 2: 0 ready · 2 missing · 0 unknown"
        );
        assert!(cards[0].more.contains("Option 1 shown"));
        assert!(cards[0].accessible_detail.contains("Option 2"));
        let full: Vec<_> = cards[0].ingredients.iter().collect();
        assert_eq!(full.len(), 6);
        assert!(full[0].heading && full[0].name.contains("Option 1"));
        assert!(full[3].heading && full[3].name.contains("Option 2"));
        assert!(full.iter().any(|row| row.name == "First"));
        assert!(full.iter().any(|row| row.name == "Second"));
        assert_eq!(full.iter().filter(|row| !row.heading).count(), 4);
        assert!(cards[0].compact_ingredients.row_count() <= 2);
    }

    #[test]
    fn long_recipe_keeps_the_last_requirement_and_blueprint_in_full_card() {
        let recipes = CraftCatalog::from_export(br#"{"ExportRecipes":[
            {"uniqueName":"/Lotus/Recipes/LongBlueprint","resultType":"/Lotus/Frame/Long","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[
                {"ItemType":"/Lotus/Items/First","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Items/Second","ItemCount":2,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Items/Third","ItemCount":3,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Items/Fourth","ItemCount":4,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Items/Fifth","ItemCount":5,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Items/Last","ItemCount":6,"ProductCategory":"MiscItems"}]}
        ]}"#).unwrap();
        let projector = Projector::new(&recipes, None, None);
        let (cards, _) = build_cards(
            &[runtime::collection::CollectionRow {
                id: "/Lotus/Frame/Long".into(),
                category: Some(Category::Frame),
                ..Default::default()
            }],
            &projector,
            None,
        );
        let card = &cards[0];
        assert_eq!(card.ingredients.row_count(), 8); // heading, six ingredients, blueprint
        let last = card
            .ingredients
            .iter()
            .find(|row| row.name == "Last")
            .unwrap();
        assert!(last.status.contains("unknown") && last.status.contains('6'));
        assert!(
            card.ingredients
                .iter()
                .any(|row| row.name.contains("Blueprint"))
        );
        assert_eq!(card.compact_ingredients.row_count(), 2);
        assert!(card.more.contains("+5 more"));
        assert!(card.full_height > card.compact_height);
    }

    #[test]
    fn saved_ash_component_with_blueprint_precedes_other_missing_requirements() {
        let recipes = CraftCatalog::from_export(br#"{"ExportRecipes":[
            {"uniqueName":"/Lotus/Recipes/AshBlueprint","resultType":"/Lotus/Powersuits/Ninja/Ninja","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[
                {"ItemType":"/Lotus/Items/OrokinCell","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Weapons/Synthetic","ItemCount":1,"ProductCategory":"Pistols"},
                {"ItemType":"/Lotus/Types/Recipes/WarframeRecipes/AshChassisComponent","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Types/Recipes/WarframeRecipes/AshHelmetComponent","ItemCount":1,"ProductCategory":"MiscItems"},
                {"ItemType":"/Lotus/Types/Recipes/WarframeRecipes/AshSystemsComponent","ItemCount":1,"ProductCategory":"MiscItems"}]},
            {"uniqueName":"/Lotus/Types/Recipes/WarframeRecipes/AshHelmetBlueprint","resultType":"/Lotus/Types/Recipes/WarframeRecipes/AshHelmetComponent","num":1,"consumeOnUse":true,"buildPrice":1,"buildTime":1,"ingredients":[]}
        ]}"#).unwrap();
        let (snapshot, facts) = warframe_acquisition::InventoryJsonDecoder::default().decode_with_facts(br#"{"LastInventorySync":1,"Pistols":[],"MiscItems":[],"Recipes":[{"ItemType":"/Lotus/Types/Recipes/WarframeRecipes/AshHelmetBlueprint","ItemCount":1}],"PendingRecipes":[]}"#).unwrap();
        let mut legacy: serde_json::Value =
            serde_json::from_slice(&facts.encode_snapshot().unwrap()).unwrap();
        legacy.as_object_mut().unwrap().remove("foundry");
        legacy["coverage"]["weapon_parts"] = false.into();
        legacy["coverage"]["weapon_blueprints"] = false.into();
        let holdings = runtime::collection::MasteryHelperHoldings {
            rows: snapshot
                .entries()
                .iter()
                .map(runtime::collection::CollectionRow::from)
                .collect::<Vec<_>>()
                .into(),
            facts: Arc::new(
                warframe_acquisition::MasteryFacts::decode_snapshot(
                    &serde_json::to_vec(&legacy).unwrap(),
                )
                .unwrap(),
            ),
        };
        let projector = Projector::new(&recipes, None, Some(&holdings));
        let (cards, _) = build_cards(
            &[runtime::collection::CollectionRow {
                id: "/Lotus/Powersuits/Ninja/Ninja".into(),
                category: Some(Category::Frame),
                ..Default::default()
            }],
            &projector,
            None,
        );
        let first = cards[0].compact_ingredients.row_data(0).unwrap();
        assert_eq!(first.name, "Ash Helmet Component");
        assert_eq!(first.status, "Built parts · Held 0 · need 1");
        assert_eq!(first.availability, 3);
        assert_eq!(first.blueprint_status, "Blueprint held at least 1");
        assert_eq!(cards[0].summary, "0 ready · 5 missing · 1 unknown");
        assert_eq!(
            cards[0].compact_ingredients.row_data(1).unwrap().name,
            "Synthetic"
        );
        assert!(cards[0].accessible_detail.contains("Orokin Cell"));
        assert!(cards[0].accessible_detail.contains("Ash Systems Component"));
        assert!(cards[0].accessible_detail.contains(
            "Ash Helmet Component  Built parts · Held 0 · need 1 · Blueprint held at least 1"
        ));
        let mut lines = Vec::new();
        append_branches(
            &mut lines,
            &projector.tree("/Lotus/Powersuits/Ninja/Ninja"),
            "",
            "/Lotus/Powersuits/Ninja/Ninja",
            0,
            &BTreeSet::new(),
            None,
        );
        let ash = lines
            .iter()
            .find(|line| line.name == "Ash Helmet Component")
            .unwrap();
        assert_eq!(ash.status, "Built parts · Held 0 · need 1");
        assert_eq!(ash.availability, 3);
    }

    #[test]
    fn recipe_time_and_quantities_remain_exact_and_readable() {
        for (seconds, expected) in [
            (0, "0 seconds"),
            (1, "1 second"),
            (60, "1 minute"),
            (3_600, "1 hour"),
            (259_200, "3 days"),
            (90_061, "1 day 1 hour 1 minute 1 second"),
            (172_922, "2 days 2 minutes 2 seconds"),
        ] {
            assert_eq!(duration(seconds), expected);
        }
        assert_eq!(grouped(u32::MAX), "4,294,967,295");
        let mut item = fixture_item("Resource", 1_250_000, Some(3_100), true);
        item.pending = Some(1_234);
        item.pending_complete = false;
        assert_eq!(
            quantity(&item),
            "Missing 1,246,900 · have 3,100 / 1,250,000 · at least 1,234 in Foundry"
        );
        item.held = Some(1_250_001);
        item.held_complete = false;
        assert_eq!(
            quantity(&item),
            "Have at least 1,250,001 / 1,250,000 · at least 1,234 in Foundry"
        );
    }

    #[test]
    fn ingredient_art_requests_visible_rows_and_reuses_cache_in_tree() {
        use crate::collection::{ArtLoader, ArtTicket, CollectionView};
        use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
        use std::cell::RefCell;

        #[derive(Default)]
        struct Work {
            requests: RefCell<Vec<String>>,
            result: Rc<RefCell<Option<thumbnails::Outcome>>>,
        }
        struct Loader(Rc<Work>);
        struct Ticket(Rc<RefCell<Option<thumbnails::Outcome>>>);
        impl ArtTicket for Ticket {
            fn result(&self) -> Option<thumbnails::Outcome> {
                self.0.borrow_mut().take()
            }
        }
        impl ArtLoader for Loader {
            fn request(&self, url: &str) -> Result<Box<dyn ArtTicket>, thumbnails::Error> {
                self.0.requests.borrow_mut().push(url.to_owned());
                Ok(Box::new(Ticket(self.0.result.clone())))
            }
        }

        slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        })))
        .unwrap();
        let ui = MainWindow::new().unwrap();
        let mut collection = CollectionView::new(None);
        let work = Rc::new(Work::default());
        collection.set_test_loader(Box::new(Loader(work.clone())));
        collection.geometry(170.0, 190.0, 0.0);
        let url = "https://example.test/FixtureChassis.png";
        ui.set_craft_cards(ModelRc::new(VecModel::from(vec![CraftCard {
            ingredients: ModelRc::new(VecModel::from(vec![CraftIngredient {
                image_url: url.into(),
                ..Default::default()
            }])),
            ..Default::default()
        }])));
        let mut view = CraftView::default();
        view.tick_art(&ui, &mut collection);
        assert_eq!(&*work.requests.borrow(), &[url.to_owned()]);
        assert!(
            !ui.get_craft_cards()
                .row_data(0)
                .unwrap()
                .ingredients
                .row_data(0)
                .unwrap()
                .has_image
        );
        *work.result.borrow_mut() = Some(Ok(Arc::new(thumbnails::Thumbnail {
            width: 1,
            height: 1,
            rgba: vec![12, 34, 56, 255],
        })));
        view.tick_art(&ui, &mut collection);
        assert!(
            ui.get_craft_cards()
                .row_data(0)
                .unwrap()
                .ingredients
                .row_data(0)
                .unwrap()
                .has_image
        );
        ui.set_craft_tree(ModelRc::new(VecModel::from(vec![CraftTreeLine {
            image_url: url.into(),
            ..Default::default()
        }])));
        ui.set_craft_tree_open(true);
        view.tick_art(&ui, &mut collection);
        assert!(ui.get_craft_tree().row_data(0).unwrap().has_image);
        assert_eq!(
            work.requests.borrow().len(),
            1,
            "tree reuses the loaded image"
        );
    }

    #[test]
    fn cached_ingredients_are_attached_only_near_the_visible_region() {
        use crate::collection::{ArtLoader, ArtTicket, CollectionView};
        use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
        use std::cell::Cell;

        struct Loader(Rc<Cell<usize>>);
        struct Ticket;
        impl ArtTicket for Ticket {
            fn result(&self) -> Option<thumbnails::Outcome> {
                Some(Ok(Arc::new(thumbnails::Thumbnail {
                    width: 1,
                    height: 1,
                    rgba: vec![12, 34, 56, 255],
                })))
            }
        }
        impl ArtLoader for Loader {
            fn request(&self, _: &str) -> Result<Box<dyn ArtTicket>, thumbnails::Error> {
                self.0.set(self.0.get() + 1);
                Ok(Box::new(Ticket))
            }
        }
        slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        })))
        .unwrap();
        let ui = MainWindow::new().unwrap();
        let mut collection = CollectionView::new(None);
        let requests = Rc::new(Cell::new(0));
        collection.set_test_loader(Box::new(Loader(requests.clone())));
        collection.geometry(170.0, 190.0, 0.0);
        let url = "https://example.test/Fixture.png";
        let cards = (0..3)
            .map(|_| CraftCard {
                ingredients: ModelRc::new(VecModel::from(vec![CraftIngredient {
                    image_url: url.into(),
                    ..Default::default()
                }])),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        ui.set_craft_cards(ModelRc::new(VecModel::from(cards)));
        let mut view = CraftView::default();
        view.tick_art(&ui, &mut collection);
        view.tick_art(&ui, &mut collection);
        assert!(
            ui.get_craft_cards()
                .row_data(0)
                .unwrap()
                .ingredients
                .row_data(0)
                .unwrap()
                .has_image
        );
        assert!(
            !ui.get_craft_cards()
                .row_data(2)
                .unwrap()
                .ingredients
                .row_data(0)
                .unwrap()
                .has_image
        );
        collection.geometry(170.0, 190.0, 380.0);
        view.tick_art(&ui, &mut collection);
        assert!(
            ui.get_craft_cards()
                .row_data(2)
                .unwrap()
                .ingredients
                .row_data(0)
                .unwrap()
                .has_image
        );
        assert_eq!(requests.get(), 1);

        let tree = (0..5)
            .map(|_| CraftTreeLine {
                image_url: url.into(),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        ui.set_craft_tree(ModelRc::new(VecModel::from(tree)));
        ui.set_craft_tree_open(true);
        view.tree_height = 68.0;
        view.tick_art(&ui, &mut collection);
        assert!(ui.get_craft_tree().row_data(0).unwrap().has_image);
        assert!(!ui.get_craft_tree().row_data(4).unwrap().has_image);
        view.tree_offset = 272.0;
        view.tick_art(&ui, &mut collection);
        assert!(ui.get_craft_tree().row_data(4).unwrap().has_image);
        assert_eq!(requests.get(), 1);
    }

    #[test]
    fn large_visible_grid_converges_beyond_shared_cache_capacity() {
        use crate::collection::{ArtLoader, ArtTicket, CollectionView};
        use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
        use std::cell::Cell;

        struct ImmediateLoader(Rc<Cell<usize>>);
        struct ImmediateTicket;
        impl ArtTicket for ImmediateTicket {
            fn result(&self) -> Option<thumbnails::Outcome> {
                Some(Ok(Arc::new(thumbnails::Thumbnail {
                    width: 1,
                    height: 1,
                    rgba: vec![12, 34, 56, 255],
                })))
            }
        }
        impl ArtLoader for ImmediateLoader {
            fn request(&self, _: &str) -> Result<Box<dyn ArtTicket>, thumbnails::Error> {
                self.0.set(self.0.get() + 1);
                Ok(Box::new(ImmediateTicket))
            }
        }
        slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        })))
        .unwrap();
        let ui = MainWindow::new().unwrap();
        let count = Rc::new(Cell::new(0));
        let mut collection = CollectionView::new(None);
        collection.set_test_loader(Box::new(ImmediateLoader(count.clone())));
        collection.geometry(104.0 * 170.0, 190.0, 0.0);
        let cards = (0..104)
            .map(|card| CraftCard {
                ingredients: ModelRc::new(VecModel::from(
                    (0..5)
                        .map(|ingredient| CraftIngredient {
                            image_url: format!("https://example.test/{card}-{ingredient}.png")
                                .into(),
                            ..Default::default()
                        })
                        .collect::<Vec<_>>(),
                )),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        ui.set_craft_cards(ModelRc::new(VecModel::from(cards)));
        let mut view = CraftView::default();
        for _ in 0..8 {
            view.tick_art(&ui, &mut collection);
        }
        assert!(
            ui.get_craft_cards()
                .iter()
                .all(|card| card.ingredients.iter().all(|row| row.has_image))
        );
        let settled = count.get();
        view.tick_art(&ui, &mut collection);
        view.tick_art(&ui, &mut collection);
        assert_eq!(
            count.get(),
            settled,
            "attached images must not be requested again after cache eviction"
        );
    }

    #[test]
    fn availability_respects_partial_holdings_and_known_shortages() {
        let mut item = CraftItem {
            path: "/Lotus/Test".into(),
            name: "Test".into(),
            required: 5,
            held: None,
            held_complete: false,
            pending: None,
            pending_complete: false,
        };
        assert_eq!(availability(&item), 0);
        item.held = Some(3);
        assert_eq!(availability(&item), 0);
        item.held_complete = true;
        assert_eq!(availability(&item), 2);
        item.held = Some(0);
        assert_eq!(quantity(&item), "Held 0 · need 5");
        assert_eq!(availability(&item), 2);
        item.pending = Some(2);
        item.pending_complete = true;
        assert_eq!(quantity(&item), "Held 0 · need 5 · 2 in Foundry");
        item.pending_complete = false;
        assert_eq!(quantity(&item), "Held 0 · need 5 · at least 2 in Foundry");
        item.pending = None;
        item.held_complete = false;
        assert_eq!(quantity(&item), "Held 0 · need 5");
        assert_eq!(availability(&item), 3);
        item.held = Some(5);
        assert_eq!(availability(&item), 1);
        assert!(quantity(&item).contains("at least"));
    }

    #[test]
    fn foundry_search_and_paging_use_full_catalogue_without_mutating_collection() {
        let items = (0..55).map(|i| serde_json::json!({
            "uniqueName": format!("/Lotus/Powersuits/Test/Frame{i}"),
            "name": format!("Frame {i:02}"), "type": "Warframe", "category": "Warframes", "masterable": true,
            "imageName": format!("frame-{i}.png"),
            "components": [
                {"uniqueName": format!("/Lotus/Recipes/Frame{i}Blueprint"), "name": "Blueprint", "imageName": format!("blueprint-{i}.png")},
                {"uniqueName": format!("/Lotus/Items/Resource{i}"), "name": "Resource", "imageName": format!("resource-{i}.png")}
            ]
        })).collect::<Vec<_>>();
        let recipes = (0..55).map(|i| serde_json::json!({
            "uniqueName": format!("/Lotus/Recipes/Frame{i}Blueprint"),
            "resultType": format!("/Lotus/Powersuits/Test/Frame{i}"),
            "num": 1, "consumeOnUse": true, "buildPrice": 50, "buildTime": 5,
            "ingredients": [{"ItemType": format!("/Lotus/Items/Resource{i}"), "ItemCount":2,"ProductCategory":"MiscItems"}]
        })).collect::<Vec<_>>();
        let mut source = CollectionSlice::default();
        source.query.search = "collection query".into();
        source.overlay_data.catalog = Some(Arc::new(
            CatalogIndex::from_wfcd_json(serde_json::to_string(&items).unwrap().as_bytes())
                .unwrap(),
        ));
        source.craft_catalog = Some(CraftCatalogRead {
            index: Arc::new(
                CraftCatalog::from_export(
                    serde_json::json!({"ExportRecipes": recipes})
                        .to_string()
                        .as_bytes(),
                )
                .unwrap(),
            ),
            fetched_unix: 1,
            modified_unix: None,
            manifest: "ExportRecipes_en.json!fixture".into(),
        });
        let mut query = CollectionQuery {
            catalogue: true,
            checklist_group: Some(ChecklistGroup::Warframes),
            page: 2,
            ..CollectionQuery::default()
        };
        let mut view = CraftView::default();
        view.update_warm_art(&source, &query);
        let second_cached = view.projected(&source, &query);
        assert_eq!(second_cached.rows.len(), 7);
        view.update_warm_art(&source, &query);
        assert!(Arc::ptr_eq(
            &second_cached.rows,
            &view.projected(&source, &query).rows
        ));
        let mut changed_query = query.clone();
        changed_query.page = 1;
        view.update_warm_art(&source, &changed_query);
        assert_eq!(view.projected(&source, &changed_query).rows.len(), 48);
        assert!(
            view.warm_nearby()
                .iter()
                .any(|url| url.ends_with("resource-48.png"))
        );
        // Load page 2's first item and ingredient while page 1 is displayed.
        {
            use crate::collection::{ArtLoader, ArtTicket, CollectionView};
            use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
            use std::cell::RefCell;

            struct ImmediateLoader(Rc<RefCell<Vec<String>>>);
            struct ImmediateTicket;
            impl ArtTicket for ImmediateTicket {
                fn result(&self) -> Option<thumbnails::Outcome> {
                    Some(Ok(Arc::new(thumbnails::Thumbnail {
                        width: 1,
                        height: 1,
                        rgba: vec![12, 34, 56, 255],
                    })))
                }
            }
            impl ArtLoader for ImmediateLoader {
                fn request(&self, url: &str) -> Result<Box<dyn ArtTicket>, thumbnails::Error> {
                    self.0.borrow_mut().push(url.to_owned());
                    Ok(Box::new(ImmediateTicket))
                }
            }
            slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
                mock_time: true,
                threading: false,
                renderer_name: Some("software".into()),
            })))
            .unwrap();
            let ui = MainWindow::new().unwrap();
            let work = Rc::new(RefCell::new(Vec::new()));
            let mut collection = CollectionView::new(None);
            collection.set_test_loader(Box::new(ImmediateLoader(work.clone())));
            collection.geometry(170.0, 190.0, 0.0);
            collection.set_warm_urls(view.warm_nearby().iter().cloned());
            for _ in 0..4 {
                collection.tick_warm();
            }
            let ingredient_count = work
                .borrow()
                .iter()
                .filter(|url| url.ends_with("resource-48.png"))
                .count();
            assert_eq!(ingredient_count, 1);
            view.update_warm_art(&source, &query);
            let page = view.projected(&source, &query);
            collection.update(&ui, &page, &page.query, false, false, 0);
            view.update(&ui, &page, false, 0);
            view.tick_art(&ui, &mut collection);
            assert!(
                ui.get_craft_cards()
                    .row_data(0)
                    .unwrap()
                    .ingredients
                    .iter()
                    .any(|row| row.image_url.ends_with("resource-48.png") && row.has_image)
            );
            assert_eq!(
                work.borrow()
                    .iter()
                    .filter(|url| url.ends_with("resource-48.png"))
                    .count(),
                1
            );
        }
        view.update_warm_art(&source, &changed_query);
        let mut absent = source.clone();
        absent.craft_catalog = None;
        view.update_warm_art(&absent, &changed_query);
        assert!(view.warm_current().is_empty());
        assert!(view.projected(&absent, &changed_query).rows.is_empty());
        view.update_warm_art(&source, &changed_query);
        assert_eq!(view.projected(&source, &changed_query).rows.len(), 48);
        let second = foundry_slice(&source, &query);
        assert_eq!(second.matching, 55);
        assert_eq!(second.rows.len(), 7);
        assert_eq!(second.rows[0].name, "Frame 48");
        query.search = "frame 54".into();
        let filtered = foundry_slice(&source, &query);
        assert_eq!(filtered.matching, 1);
        assert_eq!(filtered.query.page, 1);
        assert_eq!(filtered.rows[0].name, "Frame 54");
        assert_eq!(source.query.search, "collection query");
        query.checklist_group = Some(ChecklistGroup::Primary);
        assert!(foundry_slice(&source, &query).rows.is_empty());
    }
}
