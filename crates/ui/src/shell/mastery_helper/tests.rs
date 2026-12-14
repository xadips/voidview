use super::*;

fn rank_forty_row() -> Row {
    Row {
        path: "/Lotus/Weapons/Fixture".into(),
        name: "Fixture".into(),
        category: Category::Weapon,
        vehicle: false,
        state: ItemState::ToLevel,
        rank: Some(35),
        rank_complete: true,
        max_rank: 40,
        rank_cap: Some((32, true)),
        remaining: Some(500),
        in_foundry: 0,
        foundry_complete: true,
        components: None,
        estimate: Estimate::Unavailable,
    }
}

#[test]
fn historical_credit_is_not_reduced_to_a_reset_copys_cap() {
    let mut row = rank_forty_row();
    let catalog = warframe_acquisition::CatalogIndex::default();
    let routes = runtime::mastery_helper::relics::query(&catalog, None, None);
    let display = card(&row, &routes, None, 0, None);
    assert!(!display.show_state);
    assert!(display.details.is_empty());
    assert!(display.action.contains("owned gear"));
    let text = mastery_details(&row);
    assert!(text.contains("500 Mastery remaining"));
    assert!(text.contains("0 available at current cap"));
    assert!(text.contains("500 after additional Forma"));
    row.rank_cap = Some((36, false));
    let text = mastery_details(&row);
    assert!(text.contains("at least 100 available"));
    assert!(text.contains("additional Forma gain unknown"));
    row.rank_complete = false;
    let text = mastery_details(&row);
    assert!(text.contains("Up to 500 Mastery remaining"));
    assert!(text.contains("gain at current cap and after Forma unknown"));
}

#[test]
fn legacy_voidrig_credit_keeps_the_split_conditional() {
    let mut row = rank_forty_row();
    row.name = "Voidrig".into();
    row.category = Category::Frame;
    row.rank = Some(30);
    row.remaining = Some(2000);
    let text = mastery_details(&row);
    assert!(text.contains("Up to 2000 rank-based Mastery remaining"));
    assert!(text.contains("up to 400 available at current cap"));
    assert!(text.contains("up to 1600 after additional Forma"));
    let catalog = warframe_acquisition::CatalogIndex::default();
    let routes = runtime::mastery_helper::relics::query(&catalog, None, None);
    assert!(
        card(&row, &routes, None, 0, None)
            .remaining_label
            .contains("Up to 2000")
    );
    row.rank_cap = Some((34, false));
    assert!(mastery_details(&row).contains("current-cap and Forma gains unknown"));
}

#[test]
fn part_colors_use_held_evidence_not_pending_builds() {
    let catalog = warframe_acquisition::CatalogIndex::default();
    let routes = runtime::mastery_helper::relics::query(&catalog, None, None);
    let mut part = runtime::mastery_helper::MissingComponent {
        path: "fixture".into(),
        name: "Barrel".into(),
        kind: warframe_acquisition::ComponentKind::Part,
        required: 2,
        held: Some(2),
        held_complete: false,
        in_foundry: 1,
        foundry_complete: true,
        missing: Some(0),
        unit_price: None,
        tradable: true,
        trade_unknown: false,
    };
    assert_eq!(part_card(&part, &routes, None).ingredient.availability, 1);
    part.held = Some(1);
    assert_eq!(part_card(&part, &routes, None).ingredient.availability, 0);
    part.held_complete = true;
    let card = part_card(&part, &routes, None);
    assert_eq!(card.ingredient.availability, 2);
    assert!(card.ingredient.status.contains("1 in Foundry"));
    part.held = None;
    assert_eq!(part_card(&part, &routes, None).ingredient.availability, 0);
}

#[test]
fn known_tracked_cost_is_conditional_when_parent_foundry_state_is_unknown() {
    let mut row = rank_forty_row();
    row.state = ItemState::Missing;
    row.foundry_complete = false;
    row.components = Some(Vec::new());
    row.estimate = Estimate::Complete(12);
    let catalog = warframe_acquisition::CatalogIndex::default();
    let routes = runtime::mastery_helper::relics::query(&catalog, None, None);
    let card = card(&row, &routes, None, 2, None);
    assert!(card.details.contains(
        "conditional tracked market parts: 12 Platinum; prices complete for tracked parts"
    ));
}

#[test]
fn crafting_requires_observed_quantities_for_all_direct_inputs() {
    let item = |path: &str, required, held| CraftItem {
        path: path.into(),
        name: path.into(),
        required,
        held,
        held_complete: false,
        pending: None,
        pending_complete: false,
    };
    let node = |held| runtime::crafting::CraftNode {
        item: item("part", 1, held),
        blueprint_held: None,
        blueprint_held_complete: false,
        recipes: Vec::new(),
        incomplete: false,
    };
    let mut branch = CraftBranch {
        blueprint: item("blueprint", 1, Some(1)),
        reusable: false,
        always_available: false,
        output: 1,
        credits: 100,
        duration_seconds: 10,
        ingredients: vec![node(Some(1)), node(Some(1))],
        incomplete: false,
    };
    assert!(!requirements_held(&branch));
    branch.ingredients = vec![node(Some(2)), node(Some(2))];
    assert!(requirements_held(&branch));
    branch.ingredients[0].incomplete = true;
    assert!(!requirements_held(&branch));
    branch.ingredients[0].incomplete = false;
    branch.blueprint.held = None;
    assert!(!requirements_held(&branch));
}
