//! Small card component projection shared with the helper view.
use crate::{
    CraftIngredient, MasteryHelperArtwork, MasteryHelperCard, MasteryHelperPart,
    MasteryHelperPrice, MasteryHelperRoute,
};
use runtime::mastery_helper;
use runtime::mastery_helper::relics::{Availability, Routes};
use slint::{Model, ModelRc, VecModel};
use std::collections::BTreeMap;

fn empty_artwork() -> ModelRc<MasteryHelperArtwork> {
    ModelRc::new(VecModel::from(vec![MasteryHelperArtwork::default()]))
}

/// Keep existing delegates, focused controls and decoded images when unrelated slices change.
pub(super) fn same_cards(current: ModelRc<MasteryHelperCard>, next: &[MasteryHelperCard]) -> bool {
    current.row_count() == next.len()
        && current.iter().zip(next).all(|(a, b)| {
            a.path == b.path
                && a.name == b.name
                && a.status == b.status
                && a.details == b.details
                && a.state == b.state
                && a.show_state == b.show_state
                && a.foundry_in_details == b.foundry_in_details
                && a.action == b.action
                && a.estimate == b.estimate
                && a.rank_label == b.rank_label
                && a.remaining_label == b.remaining_label
                && a.cap_label == b.cap_label
                && a.rank_known == b.rank_known
                && a.rank_fraction == b.rank_fraction
                && a.cap_fraction == b.cap_fraction
                && a.cap_known == b.cap_known
                && a.image_url == b.image_url
                && a.has_recipe == b.has_recipe
                && a.parts.row_count() == b.parts.row_count()
                && a.parts.iter().zip(b.parts.iter()).all(|(x, y)| {
                    x.path == y.path
                        && x.quotable == y.quotable
                        && x.ingredient.name == y.ingredient.name
                        && x.ingredient.status == y.ingredient.status
                        && x.ingredient.availability == y.ingredient.availability
                        && x.ingredient.image_url == y.ingredient.image_url
                        && x.route_badge == y.route_badge
                        && x.route_accessible == y.route_accessible
                        && x.routes.row_count() == y.routes.row_count()
                        && x.routes.iter().zip(y.routes.iter()).all(|(u, v)| {
                            u.path == v.path
                                && u.name == v.name
                                && u.quantity == v.quantity
                                && u.image_url == v.image_url
                                && u.navigable == v.navigable
                        })
                })
        })
}

pub(super) fn artwork_url(
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    path: &str,
) -> String {
    catalog
        .and_then(|catalog| catalog.artwork_name(path))
        .map(|name| format!("{}{name}", runtime::collection::ARTWORK_BASE_URL))
        .unwrap_or_default()
}

pub(super) fn part_card(
    part: &mastery_helper::MissingComponent,
    routes: &Routes,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> MasteryHelperPart {
    let unique = routes
        .for_component(&part.path)
        .iter()
        .map(|route| (route.path.as_str(), route))
        .collect::<BTreeMap<_, _>>();
    let count = unique
        .values()
        .fold(0_u32, |total, route| total.saturating_add(route.count));
    let (badge, evidence) = match routes.availability {
        Availability::Available {
            ownership_complete, ..
        } => {
            let mut evidence = if ownership_complete {
                format!("{count} owned relics")
            } else {
                format!("{count} observed relics; inventory coverage incomplete")
            };
            let unresolved = routes.unresolved_for_component(&part.path);
            if !unresolved.is_empty() {
                evidence.push_str("; route coverage incomplete for ");
                evidence.push_str(
                    &unresolved
                        .iter()
                        .take(3)
                        .copied()
                        .collect::<Vec<_>>()
                        .join(", "),
                );
                if unresolved.len() > 3 {
                    evidence.push_str(&format!(" and {} more", unresolved.len() - 3));
                }
            }
            (format!("×{count}"), evidence)
        }
        _ => ("?".to_owned(), "owned relic count unavailable".to_owned()),
    };
    let route_rows = unique
        .values()
        .map(|route| MasteryHelperRoute {
            path: route.path.clone().into(),
            name: route.relic.clone().into(),
            quantity: format!(
                "{} {}",
                route.count,
                if route.count_complete {
                    "owned"
                } else {
                    "observed"
                }
            )
            .into(),
            image_url: route
                .image_name
                .as_ref()
                .map_or_else(String::new, |name| {
                    format!("{}{name}", runtime::collection::ARTWORK_BASE_URL)
                })
                .into(),
            artwork: empty_artwork(),
            navigable: route.navigable,
        })
        .collect::<Vec<_>>();
    let availability = match part.held {
        Some(count) if count >= part.required => 1,
        Some(_) if part.held_complete => 2,
        _ => 0,
    };
    let held = match part.held {
        Some(count) if part.held_complete => count.to_string(),
        Some(count) => format!("at least {count}"),
        None => "?".to_owned(),
    };
    let mut status = format!("{held} / {} held", part.required);
    if part.in_foundry > 0 {
        let lower_bound = if part.foundry_complete {
            ""
        } else {
            "at least "
        };
        status.push_str(&format!(" · {lower_bound}{} in Foundry", part.in_foundry));
    } else if !part.foundry_complete {
        status.push_str(" · Foundry unknown");
    }
    if part.tradable && part.missing != Some(0) {
        match part.unit_price {
            Some(price) => status.push_str(&format!(" · cached estimate {price} Platinum each")),
            None => status.push_str(" · cached estimate unavailable"),
        }
    }
    MasteryHelperPart {
        path: part.path.clone().into(),
        quotable: part.tradable,
        quote: ModelRc::new(VecModel::from(vec![MasteryHelperPrice {
            visible: part.tradable,
            label: "Price when visible".into(),
            detail: "PC, crossplay off".into(),
            accessible: format!("{}: price when visible; PC, crossplay off", part.name).into(),
        }])),
        artwork: empty_artwork(),
        route_badge: badge.into(),
        route_accessible: format!("Relics for {}; {evidence}", part.name).into(),
        routes: ModelRc::new(VecModel::from(route_rows)),
        ingredient: CraftIngredient {
            name: part.name.clone().into(),
            status: status.into(),
            availability,
            image_url: artwork_url(catalog, &part.path).into(),
            fallback: if part.path.ends_with("Blueprint") {
                "BP"
            } else {
                "◇"
            }
            .into(),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::collection::{CollectionRow, RelicHoldings};
    use warframe_acquisition::{CatalogIndex, ComponentKind, RelicRewardIndex};

    #[test]
    fn route_badges_deduplicate_refinement_paths_and_report_coverage() {
        const BLADE: &str = "/Lotus/Types/Recipes/TestGunPrimeBlade";
        const INTACT: &str = "/Lotus/Types/Game/Projections/A1Bronze";
        const RADIANT: &str = "/Lotus/Types/Game/Projections/A1Gold";
        let catalog = CatalogIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Weapons/TestGunPrime","name":"Test Gun Prime","type":"Rifle","category":"Primary","masterable":true,"components":[
            {"uniqueName":"/Lotus/Types/Recipes/TestGunPrimeBlueprint","name":"Blueprint","tradable":true,"ducats":45},
            {"uniqueName":"/Lotus/Types/Recipes/TestGunPrimeBlade","name":"Blade","itemCount":2,"tradable":true,"ducats":15}]}
        ]"#).unwrap();
        let index = RelicRewardIndex::from_wfcd_json(br#"[
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","imageName":"Lith.png","rewards":[{"chance":100,"item":{"name":"Test Gun Prime Blade"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","imageName":"Lith.png","rewards":[{"chance":100,"item":{"name":"Test Gun Prime Blade"}}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/A1Gold","name":"Lith A1 Radiant","rewards":[{"chance":100,"item":{"name":"Test Gun Prime Blade"}}]}
        ]"#).unwrap();
        let part = mastery_helper::MissingComponent {
            path: BLADE.into(),
            name: "Test Gun Prime Blade".into(),
            kind: ComponentKind::Part,
            required: 2,
            held: Some(0),
            held_complete: true,
            in_foundry: 0,
            foundry_complete: true,
            missing: Some(2),
            unit_price: None,
            tradable: true,
        };
        let holdings = |complete: bool, with_rows: bool| RelicHoldings {
            absence_known: complete,
            rows: if with_rows {
                [(INTACT, 2), (INTACT, 3), (RADIANT, 1)]
                    .iter()
                    .map(|(path, quantity)| CollectionRow {
                        id: (*path).into(),
                        quantity: *quantity,
                        ..Default::default()
                    })
                    .collect::<Vec<_>>()
                    .into()
            } else {
                Vec::new().into()
            },
        };
        let card = |complete, with_rows| {
            let routes = mastery_helper::relics::query(
                &catalog,
                Some(&index),
                Some(&holdings(complete, with_rows)),
            );
            part_card(&part, &routes, Some(&catalog))
        };
        let known = card(true, true);
        assert_eq!(known.route_badge, "×6");
        assert_eq!(known.routes.row_count(), 2);
        let intact = known.routes.iter().find(|r| r.path == INTACT).unwrap();
        assert_eq!(intact.quantity, "5 owned");
        assert!(intact.image_url.ends_with("Lith.png"));
        assert!(known.routes.iter().any(|r| r.path == RADIANT));
        assert_eq!(card(false, true).route_badge, "×6");
        assert_eq!(card(true, false).route_badge, "×0");
        assert_eq!(card(false, false).route_badge, "×0");
        let unavailable =
            mastery_helper::relics::query(&catalog, None, Some(&holdings(true, true)));
        assert_eq!(
            part_card(&part, &unavailable, Some(&catalog)).route_badge,
            "?"
        );
    }
}
