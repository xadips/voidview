//! Market sets for ordinary equipment, including separate blueprint and crafted variants.
use std::collections::{BTreeMap, HashSet};

use warframe_acquisition::{ComponentKind, CraftCatalog, Recipe};
use warframe_market::{Listing, MarketError, MarketItems, MarketSet};

use super::{Inputs, SellingRow, SetComponent, SetEvidence, selling_row};
use crate::collection::CollectionRow;

const AMBASSADOR_PATH: &str = "/Lotus/Weapons/Corpus/LongGuns/CrpArSniper/CrpArSniperRifle";

fn unsupported_ambassador_variant(path: &str, slug: Option<&str>, variant: Option<&str>) -> bool {
    path == AMBASSADOR_PATH && slug == Some("ambassador_set") && variant == Some("crafted")
}

pub(super) fn candidates(
    catalog: &warframe_acquisition::CatalogIndex,
    items: &MarketItems,
) -> Vec<(String, String)> {
    let mut seen_ids = HashSet::new();
    let mut candidates: Vec<_> = items
        .shapes()
        .filter_map(|(id, shape)| {
            if !shape.is_set {
                return None;
            }
            let path = items.catalog_path(id)?;
            catalog.helper_recipe(path)?;
            let valid = if shape.subtypes.is_empty() {
                items
                    .set_listing_variant(path, None)
                    .is_some_and(|listing| listing.item_id == id)
            } else {
                shape.subtypes.iter().any(|variant| {
                    items
                        .set_listing_variant(path, Some(variant))
                        .is_some_and(|listing| listing.item_id == id)
                })
            };
            if !valid {
                return None;
            }
            let slug = items.set_slug(id)?;
            seen_ids
                .insert(id.to_owned())
                .then(|| (id.to_owned(), slug.to_owned()))
        })
        .collect();
    candidates.sort_by(|a, b| a.1.cmp(&b.1));
    candidates
}

/// The physical inventory path for a recipe slot. A unique public crafting recipe establishes
/// the connection between a crafted component and its separately named blueprint.
fn inventory_path<'a>(
    slot: &'a warframe_acquisition::RecipeComponent,
    subtype: Option<&str>,
    crafts: Option<&'a CraftCatalog>,
) -> Option<&'a str> {
    if subtype != Some("blueprint") || slot.kind == ComponentKind::Blueprint {
        return Some(&slot.path);
    }
    let [recipe] = crafts?.recipes(&slot.path) else {
        return None;
    };
    Some(&recipe.blueprint)
}

fn member_listing<'a>(
    items: &'a MarketItems,
    slot: &warframe_acquisition::RecipeComponent,
    subtype: Option<&str>,
    crafts: Option<&CraftCatalog>,
) -> Option<Listing<'a>> {
    if slot.kind == ComponentKind::Ingredient {
        return None;
    }
    if slot.kind == ComponentKind::Blueprint || subtype.is_none() {
        return items.holding_listing(&slot.path);
    }
    let subtype = subtype?;
    let direct = items.component_listing_variant(&slot.path, subtype);
    let alias = match crafts.map(|crafts| crafts.recipes(&slot.path)) {
        Some([recipe]) => items.component_listing_variant(&recipe.blueprint, subtype),
        _ => None,
    };
    match (direct, alias) {
        (Some(a), Some(b)) if a.item_id != b.item_id => None,
        (Some(listing), _) | (_, Some(listing)) => Some(listing),
        _ => None,
    }
}

pub(super) fn rows(
    inputs: &Inputs<'_>,
    items: &MarketItems,
    details: &std::collections::HashMap<String, Result<MarketSet, MarketError>>,
    paused: bool,
) -> Vec<SellingRow> {
    let Some(catalog) = inputs.catalog else {
        return Vec::new();
    };
    let counts: BTreeMap<&str, u32> = inputs
        .rows
        .iter()
        .map(|row| (row.id.as_str(), row.quantity))
        .collect();
    let mut result = Vec::new();
    for (id, shape) in items.shapes().filter(|(_, shape)| shape.is_set) {
        let Some(path) = items.catalog_path(id) else {
            continue;
        };
        // Prime projections already use the full tracked-set implementation.
        if catalog.recipe(path).is_some() {
            continue;
        }
        let Some(recipe) = catalog.helper_recipe(path) else {
            continue;
        };
        let variants: Vec<Option<&str>> = if shape.subtypes.is_empty() {
            vec![None]
        } else {
            shape.subtypes.iter().map(|s| Some(s.as_str())).collect()
        };
        for variant in variants {
            // In-game Ambassador components are tradable as blueprints only.
            if unsupported_ambassador_variant(path, items.set_slug(id), variant) {
                continue;
            }
            let Some(listing) = items.set_listing_variant(path, variant) else {
                continue;
            };
            if listing.item_id != id {
                continue;
            }
            if !recipe.components.iter().any(|slot| {
                member_listing(items, slot, variant, inputs.crafts.map(AsRef::as_ref)).is_some()
                    && inventory_path(slot, variant, inputs.crafts.map(AsRef::as_ref))
                        .and_then(|path| counts.get(path))
                        .is_some_and(|count| *count > 0)
            }) {
                continue;
            }
            let bundle = details.get(id).and_then(|value| value.as_ref().ok());
            let (evidence, components) = evidence(
                recipe,
                variant,
                bundle,
                items,
                inputs,
                &counts,
                paused
                    || items.set_slug(id).is_none()
                    || details.get(id).is_some_and(Result::is_err),
            );
            let base = CollectionRow {
                id: if items
                    .set_listing(path)
                    .is_some_and(|default| default.item_id == id && default.subtype == variant)
                {
                    format!("{path}#set")
                } else {
                    variant.map_or_else(
                        || format!("{path}#set"),
                        |variant| format!("{path}#set:{variant}"),
                    )
                },
                name: items.name(id).unwrap_or(&recipe.parent_name).to_owned(),
                image_name: catalog
                    .resolve(path)
                    .and_then(|item| item.image_name())
                    .map(str::to_owned),
                quantity: if let SetEvidence::Complete(n) = evidence {
                    n
                } else {
                    0
                },
                ..CollectionRow::default()
            };
            result.push(selling_row(
                &base,
                items,
                &listing,
                inputs.prices,
                evidence,
                components.into(),
            ));
        }
    }
    result
}

fn evidence(
    recipe: &Recipe,
    variant: Option<&str>,
    bundle: Option<&MarketSet>,
    items: &MarketItems,
    inputs: &Inputs<'_>,
    counts: &BTreeMap<&str, u32>,
    unavailable: bool,
) -> (SetEvidence, Vec<SetComponent>) {
    let crafts = inputs.crafts.map(AsRef::as_ref);
    let full_read = inputs.verified || inputs.saved_at.is_some();
    let Some(bundle) = bundle else {
        return (
            if unavailable {
                SetEvidence::Unavailable
            } else {
                SetEvidence::Pending
            },
            Vec::new(),
        );
    };
    let mut required = BTreeMap::<&str, u32>::new();
    for member in &bundle.members {
        if member.quantity == 0 {
            return (SetEvidence::Insufficient, Vec::new());
        }
        let count = required.entry(&member.item_id).or_default();
        *count = count.saturating_add(member.quantity);
    }
    let mut components = Vec::new();
    let mut copies = u32::MAX;
    let mut missing = false;
    let mut insufficient = false;
    for (id, units_per_set) in required {
        let mut slots = recipe.components.iter().filter_map(|slot| {
            let listing = member_listing(items, slot, variant, crafts)?;
            (listing.item_id == id).then_some((slot, listing.subtype))
        });
        let Some((slot, component_subtype)) = slots.next() else {
            missing = true;
            continue;
        };
        if slots.next().is_some() {
            missing = true;
            continue;
        }
        let Some(path) = inventory_path(slot, variant, crafts) else {
            missing = true;
            continue;
        };
        let owned = match counts.get(path).copied() {
            Some(owned) => owned,
            None if full_read => 0,
            None => {
                missing = true;
                continue;
            }
        };
        copies = copies.min(owned / units_per_set);
        insufficient |= owned < units_per_set;
        components.push(SetComponent {
            item_id: id.to_owned(),
            subtype: component_subtype.map(str::to_owned),
            units_per_set,
            owned,
        });
    }
    let state = if insufficient {
        SetEvidence::Incomplete
    } else if missing || components.is_empty() {
        SetEvidence::Insufficient
    } else {
        SetEvidence::Complete(copies)
    };
    (state, components)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use warframe_acquisition::{CatalogIndex, CraftCatalog};
    use warframe_market::SetMember;

    const ROOT: &str = "/Lotus/Weapons/Corpus/Rifle";
    const BP: &str = "/Lotus/Types/Recipes/Weapons/RifleBlueprint";
    const BARREL: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/RifleBarrel";
    const STOCK: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/RifleStock";
    const BARREL_BP: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/RifleBarrelBlueprint";
    const STOCK_BP: &str = "/Lotus/Types/Recipes/Weapons/WeaponParts/RifleStockBlueprint";

    fn catalog() -> Arc<CatalogIndex> {
        Arc::new(CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Weapons/Corpus/Rifle","name":"Example","type":"Rifle","category":"Primary","masterable":true,"components":[
          {"uniqueName":"/Lotus/Types/Recipes/Weapons/RifleBlueprint","name":"Blueprint","tradable":false},
          {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/RifleBarrel","name":"Barrel","tradable":false},
          {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/RifleStock","name":"Stock","tradable":false}
        ]}]"#).unwrap())
    }

    fn crafts() -> Arc<CraftCatalog> {
        Arc::new(CraftCatalog::from_export(br#"{"ExportRecipes":[
          {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/RifleBarrelBlueprint","resultType":"/Lotus/Types/Recipes/Weapons/WeaponParts/RifleBarrel","num":1,"consumeOnUse":true,"buildPrice":0,"buildTime":1,"ingredients":[]},
          {"uniqueName":"/Lotus/Types/Recipes/Weapons/WeaponParts/RifleStockBlueprint","resultType":"/Lotus/Types/Recipes/Weapons/WeaponParts/RifleStock","num":1,"consumeOnUse":true,"buildPrice":0,"buildTime":1,"ingredients":[]}
        ]}"#).unwrap())
    }

    fn items(typed: bool) -> MarketItems {
        items_with_alias(typed, false)
    }

    fn items_with_alias(typed: bool, alias: bool) -> MarketItems {
        let subtypes = if typed {
            r#", "subtypes":["blueprint","crafted"]"#
        } else {
            ""
        };
        let json = format!(
            r#"{{"data":[
          {{"id":"set","slug":"example_set","gameRef":"{ROOT}","tags":["set"]{subtypes},"i18n":{{"en":{{"name":"Example Set"}}}}}},
          {{"id":"bp","slug":"example_blueprint","gameRef":"{BP}","i18n":{{"en":{{"name":"Example Blueprint"}}}}}},
          {{"id":"barrel","slug":"example_barrel","gameRef":"{BARREL}"{subtypes},"i18n":{{"en":{{"name":"Example Barrel"}}}}}},
          {{"id":"stock","slug":"example_stock","gameRef":"{STOCK}"{subtypes},"i18n":{{"en":{{"name":"Example Stock"}}}}}}
        ]}}"#
        );
        let json = if alias {
            json.replace(BARREL, BARREL_BP)
        } else {
            json
        };
        MarketItems::from_response(json.as_bytes()).unwrap()
    }

    fn bundle(ids: &[&str]) -> std::collections::HashMap<String, Result<MarketSet, MarketError>> {
        [(
            "set".into(),
            Ok(MarketSet {
                members: ids
                    .iter()
                    .map(|id| SetMember {
                        item_id: (*id).into(),
                        quantity: 1,
                    })
                    .collect(),
            }),
        )]
        .into()
    }

    fn project(
        held: &[(&str, u32)],
        items: &MarketItems,
        details: &std::collections::HashMap<String, Result<MarketSet, MarketError>>,
        typed: bool,
    ) -> Vec<SellingRow> {
        let catalog = catalog();
        let crafts = crafts();
        let held_rows: Arc<[CollectionRow]> = held
            .iter()
            .map(|(id, quantity)| CollectionRow {
                id: (*id).to_owned(),
                quantity: *quantity,
                ..Default::default()
            })
            .collect();
        rows(
            &Inputs {
                rows: &held_rows,
                catalog: Some(&catalog),
                crafts: typed.then_some(&crafts),
                prices: None,
                verified: true,
                saved_at: None,
            },
            items,
            details,
            false,
        )
    }

    #[test]
    fn ambassador_projects_only_blueprint_set_with_default_identity() {
        let component = "/Lotus/Types/Recipes/Weapons/WeaponParts/CrpArSniperBarrel";
        let blueprint = "/Lotus/Types/Recipes/Weapons/WeaponParts/AmbassadorBarrelBlueprint";
        let catalog_json = format!(
            r#"[{{"uniqueName":"{AMBASSADOR_PATH}","name":"Ambassador","type":"Rifle","category":"Primary","masterable":true,"components":[{{"uniqueName":"/Lotus/Types/Recipes/Weapons/CrpArSniperBlueprint","name":"Blueprint","tradable":false}},{{"uniqueName":"{component}","name":"Barrel","tradable":false}}]}}]"#
        );
        let catalog = Arc::new(CatalogIndex::from_wfcd_json(catalog_json.as_bytes()).unwrap());
        let craft_json = format!(
            r#"{{"ExportRecipes":[{{"uniqueName":"{blueprint}","resultType":"{component}","num":1,"consumeOnUse":true,"buildPrice":0,"buildTime":1,"ingredients":[]}}]}}"#
        );
        let crafts = Arc::new(CraftCatalog::from_export(craft_json.as_bytes()).unwrap());
        let items_json = format!(
            r#"{{"data":[{{"id":"set","slug":"ambassador_set","gameRef":"{AMBASSADOR_PATH}","tags":["set"],"subtypes":["blueprint","crafted"],"i18n":{{"en":{{"name":"Ambassador Set"}}}}}},{{"id":"barrel","slug":"ambassador_barrel","gameRef":"{component}","subtypes":["blueprint","crafted"],"i18n":{{"en":{{"name":"Barrel"}}}}}}]}}"#
        );
        let items = MarketItems::from_response(items_json.as_bytes()).unwrap();
        let held: Arc<[CollectionRow]> = [
            CollectionRow {
                id: blueprint.into(),
                quantity: 1,
                ..Default::default()
            },
            CollectionRow {
                id: component.into(),
                quantity: 1,
                ..Default::default()
            },
        ]
        .into();
        let details = bundle(&["barrel"]);
        let projected = rows(
            &Inputs {
                rows: &held,
                catalog: Some(&catalog),
                crafts: Some(&crafts),
                prices: None,
                verified: true,
                saved_at: None,
            },
            &items,
            &details,
            false,
        );
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].item.id, format!("{AMBASSADOR_PATH}#set"));
        assert_eq!(projected[0].listing_subtype.as_deref(), Some("blueprint"));
    }

    #[test]
    fn ambassador_crafted_components_are_not_tradable() {
        assert!(unsupported_ambassador_variant(
            AMBASSADOR_PATH,
            Some("ambassador_set"),
            Some("crafted")
        ));
        assert!(!unsupported_ambassador_variant(
            AMBASSADOR_PATH,
            Some("ambassador_set"),
            Some("blueprint")
        ));
        assert!(!unsupported_ambassador_variant(
            ROOT,
            Some("example_set"),
            Some("crafted")
        ));
        assert!(!unsupported_ambassador_variant(
            AMBASSADOR_PATH,
            Some("other_set"),
            Some("crafted")
        ));
    }

    #[test]
    fn untyped_nonprime_set_counts_public_parts_without_requiring_craft_blueprint() {
        let items = items(false);
        let details = bundle(&["barrel", "stock"]);
        let rows = project(&[(BARREL, 2), (STOCK, 1)], &items, &details, false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].set, SetEvidence::Complete(1));
        assert_eq!(rows[0].item.id, format!("{ROOT}#set"));
    }

    #[test]
    fn typed_set_resolves_market_blueprint_alias_to_both_physical_variants() {
        let items = items_with_alias(true, true);
        let details = bundle(&["bp", "barrel", "stock"]);
        let rows = project(
            &[
                (BP, 2),
                (BARREL_BP, 1),
                (STOCK_BP, 1),
                (BARREL, 1),
                (STOCK, 1),
            ],
            &items,
            &details,
            true,
        );
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.set == SetEvidence::Complete(1)));
        for row in rows {
            let barrel = row
                .set_components
                .iter()
                .find(|c| c.item_id == "barrel")
                .unwrap();
            assert_eq!(barrel.subtype.as_deref(), row.listing_subtype.as_deref());
        }
    }

    #[test]
    fn selling_derivation_discovers_owned_nonprime_set_and_fetch_candidate() {
        let catalog = catalog();
        let crafts = crafts();
        let items = Arc::new(items(true));
        let held: Arc<[CollectionRow]> = [(BARREL_BP, 2), (STOCK_BP, 5)]
            .into_iter()
            .map(|(id, quantity)| CollectionRow {
                id: id.into(),
                quantity,
                ..Default::default()
            })
            .collect();
        let mut state = super::super::SellingState {
            items: Some(items),
            status: super::super::Listings::Available,
            ..Default::default()
        };
        Arc::make_mut(&mut state.set_details).extend(bundle(&["bp", "barrel", "stock"]));
        super::super::on_derived(
            &mut state,
            Inputs {
                rows: &held,
                catalog: Some(&catalog),
                crafts: Some(&crafts),
                prices: None,
                verified: true,
                saved_at: None,
            },
            &mut Vec::new(),
        );
        let set = state
            .published
            .as_ref()
            .unwrap()
            .rows
            .iter()
            .find(|row| row.listing_id == "set")
            .unwrap();
        assert_eq!(set.set, SetEvidence::Incomplete);
        assert_eq!(set.listing_subtype.as_deref(), Some("blueprint"));
        assert_eq!(
            state.set_candidates,
            vec![("set".into(), "example_set".into())]
        );
    }

    #[test]
    fn typed_set_matches_blueprints_and_crafted_parts_separately() {
        let items = items(true);
        let details = bundle(&["bp", "barrel", "stock"]);
        let pending = project(
            &[(BARREL_BP, 2), (STOCK_BP, 5)],
            &items,
            &Default::default(),
            true,
        );
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].set, SetEvidence::Pending);
        assert_eq!(pending[0].listing_subtype.as_deref(), Some("blueprint"));
        let rows = project(&[(BARREL_BP, 2), (STOCK_BP, 5)], &items, &details, true);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].set, SetEvidence::Incomplete);
        assert_eq!(rows[0].listing_subtype.as_deref(), Some("blueprint"));
        assert_eq!(
            rows[0]
                .set_components
                .iter()
                .find(|c| c.item_id == "bp")
                .unwrap()
                .owned,
            0
        );
        let rows = project(
            &[
                (BP, 2),
                (BARREL_BP, 2),
                (STOCK_BP, 1),
                (BARREL, 1),
                (STOCK, 1),
            ],
            &items,
            &details,
            true,
        );
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(row.set, SetEvidence::Complete(1));
            let main = row
                .set_components
                .iter()
                .find(|c| c.item_id == "bp")
                .unwrap();
            assert_eq!(main.subtype, None);
            let part = row
                .set_components
                .iter()
                .find(|c| c.item_id == "barrel")
                .unwrap();
            assert_eq!(part.subtype.as_deref(), row.listing_subtype.as_deref());
        }
    }
}
