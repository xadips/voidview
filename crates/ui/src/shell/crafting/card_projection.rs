use super::routes::RelicView;
use super::*;

/// Show the owned relic count of a part that some relic drops. Indicator only: no row grows.
fn mark_routes(row: &mut CraftIngredient, path: &str, relics: Option<&RelicView<'_>>) {
    let Some(part) = relics.and_then(|relics| relics.part(path)) else {
        return;
    };
    row.route_badge = part.summary.badge.into();
    row.route_accessible = part.summary.evidence.into();
}

fn entries(
    branch: &CraftBranch,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    relics: Option<&RelicView<'_>>,
) -> Vec<(u8, CraftIngredient)> {
    let mut rows = branch
        .ingredients
        .iter()
        .map(|node| {
            let mut row = ingredient(
                &node.item,
                component_quantity(node),
                availability(&node.item),
                catalog,
            );
            row.blueprint_status = component_blueprint_status(node).into();
            mark_routes(&mut row, &node.item.path, relics);
            (ingredient_priority(node, &row), row)
        })
        .collect::<Vec<_>>();
    let mut blueprint = ingredient(
        &branch.blueprint,
        blueprint_quantity(branch),
        blueprint_availability(branch),
        catalog,
    );
    mark_routes(&mut blueprint, &branch.blueprint.path, relics);
    rows.push((
        match blueprint.availability {
            2 => 2,
            3 => 3,
            0 => 4,
            _ => 5,
        },
        blueprint,
    ));
    rows.sort_by_key(|(priority, _)| *priority);
    rows
}

fn card(
    row: &runtime::collection::CollectionRow,
    branches: &[CraftBranch],
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    relics: Option<&RelicView<'_>>,
) -> CraftCard {
    let available = !branches.is_empty();
    let accessible_detail = if available {
        branches
            .iter()
            .enumerate()
            .map(|(index, branch)| {
                if branches.len() > 1 {
                    format!("Option {}\n{}", index + 1, branch_summary(branch))
                } else {
                    branch_summary(branch)
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        "Recipe unavailable".to_owned()
    };
    let summary = if available {
        branches
            .iter()
            .enumerate()
            .map(|(index, branch)| {
                if branches.len() > 1 {
                    format!("Option {}: {}", index + 1, decision_summary(branch))
                } else {
                    decision_summary(branch)
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        "Recipe unavailable".to_owned()
    };
    let mut full = Vec::new();
    let mut compact = Vec::new();
    let mut more = String::new();
    for (index, branch) in branches.iter().enumerate() {
        let label = if branches.len() > 1 {
            format!("Option {} · ", index + 1)
        } else {
            String::new()
        };
        full.push(CraftIngredient {
            heading: true,
            name: format!(
                "{label}Makes {} · {} credits · {}",
                grouped(branch.output),
                grouped(branch.credits),
                duration(branch.duration_seconds)
            )
            .into(),
            ..Default::default()
        });
        let mut rows = entries(branch, catalog, relics);
        if index == 0 {
            let hidden = rows.len().saturating_sub(2);
            compact.extend(rows.iter().take(2).map(|(_, row)| row.clone()));
            if hidden > 0 {
                more = format!("+{hidden} more in recipe");
            }
            if branches.len() > 1 {
                more = if more.is_empty() {
                    "Option 1 shown".to_owned()
                } else {
                    format!("Option 1 shown · {more}")
                };
            }
            if branch.incomplete {
                if !more.is_empty() {
                    more.push_str(" · ");
                }
                more.push_str("Requirements incomplete");
            }
        }
        full.extend(rows.drain(..).map(|(_, row)| row));
    }
    let summary_height = branches.iter().map(|_| 48).sum::<usize>().max(24);
    let full_rows = full
        .iter()
        .map(|row| if row.heading { 42 } else { 70 })
        .sum::<usize>();
    let full_height = (108 + summary_height + full_rows).max(200) as f32;
    let compact_height =
        (108 + summary_height + compact.len() * 50 + usize::from(!more.is_empty()) * 18).max(200)
            as f32;
    CraftCard {
        path: row.id.clone().into(),
        name: row.name.clone().into(),
        accessible_detail: format!("{summary}. {accessible_detail}").into(),
        summary: summary.into(),
        ingredients: ModelRc::new(VecModel::from(full)),
        compact_ingredients: ModelRc::new(VecModel::from(compact)),
        more: more.into(),
        has_recipe: available,
        full_height,
        compact_height,
        ..Default::default()
    }
}

pub(super) fn build_cards(
    rows: &[runtime::collection::CollectionRow],
    projector: &Projector<'_>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    relics: Option<&RelicView<'_>>,
) -> (Vec<CraftCard>, f32) {
    let mut cards = rows
        .iter()
        .map(|row| {
            let branches = projector.summary(row.catalog_path());
            card(row, &branches, catalog, relics)
        })
        .collect::<Vec<_>>();
    super::card_layout::place(&mut cards);
    let height = cards
        .iter()
        .map(|card| card.full_height)
        .fold(200.0, f32::max);
    (cards, height)
}

/// The catalogue can be unavailable on a cold entry; portraits still need viewport geometry.
pub(super) fn unavailable_cards(rows: &[runtime::collection::CollectionRow]) -> Vec<CraftCard> {
    let mut cards = rows
        .iter()
        .map(|row| CraftCard {
            path: row.id.clone().into(),
            name: row.name.clone().into(),
            summary: "Recipe catalogue unavailable".into(),
            accessible_detail: "Recipe catalogue unavailable".into(),
            full_height: 200.0,
            compact_height: 200.0,
            ..Default::default()
        })
        .collect::<Vec<_>>();
    super::card_layout::place(&mut cards);
    cards
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_unavailable_catalogue_still_projects_portrait_viewport_in_both_densities() {
        let rows = (0..5)
            .map(|index| runtime::collection::CollectionRow {
                id: format!("fixture-{index}"),
                ..Default::default()
            })
            .collect::<Vec<_>>();
        let cards = ModelRc::new(VecModel::from(unavailable_cards(&rows)));
        for compact in [false, true] {
            assert_eq!(
                super::super::card_layout::geometry(&cards, 2, 220.0, 0.0, compact),
                (340.0, 380.0, 0.0)
            );
            assert_eq!(
                super::super::card_layout::geometry(&cards, 2, 180.0, 410.0, compact),
                (340.0, 190.0, 380.0)
            );
        }
    }
}
