use super::routes::{RelicView, summarize};
use super::tree::{TreeContext, append_branches, link_controls};
use super::*;
use crate::CraftTreeLine;
use runtime::collection::{CollectionRow, RelicHoldings};
use runtime::crafting::CraftNode;
use runtime::mastery_helper::relics;
use std::collections::BTreeMap;
use warframe_acquisition::{CatalogIndex, RelicRewardIndex};

const FRAME: &str = "/Lotus/Powersuits/Test/TestPrime";
const FRAME_BP: &str = "/Lotus/Types/Recipes/TestPrimeBlueprint";
const CHASSIS: &str = "/Lotus/Types/Recipes/TestPrimeChassisComponent";
const CHASSIS_BP: &str = "/Lotus/Types/Recipes/TestPrimeChassisBlueprint";
const CELL: &str = "/Lotus/Types/Items/MiscItems/OrokinCell";
const INTACT: &str = "/Lotus/Types/Game/Projections/A1Bronze";
const RADIANT: &str = "/Lotus/Types/Game/Projections/A1Gold";

struct Fixture {
    catalog: CatalogIndex,
    drops: BTreeMap<String, String>,
    index: RelicRewardIndex,
}

fn fixture() -> Fixture {
    let catalog = CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Powersuits/Test/TestPrime","name":"Test Prime","type":"Warframe","category":"Warframes","masterable":true,"components":[
        {"uniqueName":"/Lotus/Types/Recipes/TestPrimeBlueprint","name":"Blueprint","tradable":true,"ducats":45},
        {"uniqueName":"/Lotus/Types/Recipes/TestPrimeChassisComponent","name":"Chassis","tradable":true,"ducats":15}]},
      {"uniqueName":"/Lotus/Types/Items/MiscItems/OrokinCell","name":"Orokin Cell","type":"Resource","category":"Resources"}
    ]"#).unwrap();
    let index = RelicRewardIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Types/Game/Projections/A1Bronze","name":"Lith A1 Intact","imageName":"Lith.png","rewards":[
        {"chance":50,"item":{"name":"Test Prime Chassis Blueprint"}},{"chance":50,"item":{"name":"Test Prime Blueprint"}}]},
      {"uniqueName":"/Lotus/Types/Game/Projections/A1Gold","name":"Lith A1 Radiant","rewards":[
        {"chance":50,"item":{"name":"Test Prime Chassis Blueprint"}},{"chance":50,"item":{"name":"Test Prime Blueprint"}}]}
    ]"#).unwrap();
    let drops = relics::droppable_rewards(&catalog, Some(&index));
    Fixture {
        catalog,
        drops,
        index,
    }
}

fn holdings(rows: &[(&str, u32)]) -> RelicHoldings {
    RelicHoldings {
        absence_known: true,
        rows: rows
            .iter()
            .map(|(path, quantity)| CollectionRow {
                id: (*path).into(),
                quantity: *quantity,
                ..Default::default()
            })
            .collect::<Vec<_>>()
            .into(),
    }
}

fn item(path: &str, name: &str) -> CraftItem {
    CraftItem {
        path: path.into(),
        name: name.into(),
        required: 1,
        held: Some(0),
        held_complete: true,
        pending: None,
        pending_complete: false,
    }
}

fn branch(blueprint: (&str, &str), ingredients: Vec<CraftNode>) -> CraftBranch {
    CraftBranch {
        blueprint: item(blueprint.0, blueprint.1),
        reusable: false,
        always_available: false,
        output: 1,
        credits: 100,
        duration_seconds: 60,
        ingredients,
        incomplete: false,
    }
}

fn node(path: &str, name: &str, recipes: Vec<CraftBranch>) -> CraftNode {
    CraftNode {
        item: item(path, name),
        blueprint_held: None,
        blueprint_held_complete: false,
        recipes,
        incomplete: false,
    }
}

fn prime_tree() -> Vec<CraftBranch> {
    vec![branch(
        (FRAME_BP, "Test Prime Blueprint"),
        vec![
            node(
                CHASSIS,
                "Test Prime Chassis",
                vec![branch((CHASSIS_BP, "Chassis Blueprint"), vec![])],
            ),
            node(CELL, "Orokin Cell", vec![]),
        ],
    )]
}

fn project(
    fixture: &Fixture,
    tree: &[CraftBranch],
    owned: Option<&RelicHoldings>,
    toggled: &[&str],
    open: &[&str],
) -> Vec<CraftTreeLine> {
    let routes = relics::query(&fixture.catalog, Some(&fixture.index), owned);
    let toggled = toggled.iter().map(|id| (*id).to_owned()).collect();
    let open = open.iter().map(|id| (*id).to_owned()).collect();
    let mut lines = Vec::new();
    append_branches(
        &mut lines,
        tree,
        "",
        FRAME,
        0,
        &TreeContext {
            toggled: &toggled,
            catalog: Some(&fixture.catalog),
            relics: Some(RelicView {
                catalog: &fixture.catalog,
                drops: &fixture.drops,
                routes: &routes,
                open: &open,
            }),
        },
    );
    link_controls(&mut lines);
    lines
}

fn badge<'a>(lines: &'a [CraftTreeLine], name: &str) -> &'a str {
    lines
        .iter()
        .find(|line| line.name == name)
        .unwrap_or_else(|| panic!("{name} row"))
        .route_badge
        .as_str()
}

#[test]
fn ingredients_and_the_top_blueprint_are_badged_but_not_their_own_nested_blueprint() {
    let fixture = fixture();
    let owned = holdings(&[(INTACT, 3), (RADIANT, 1)]);
    let lines = project(&fixture, &prime_tree(), Some(&owned), &["/r0/i0"], &[]);
    assert_eq!(badge(&lines, "Test Prime Blueprint"), "×4");
    assert_eq!(badge(&lines, "Test Prime Chassis"), "×4");
    assert_eq!(
        badge(&lines, "Orokin Cell"),
        "",
        "no relic drops a resource"
    );
    assert_eq!(
        badge(&lines, "Chassis Blueprint"),
        "",
        "the ingredient row already carries the badge"
    );
    let chassis = lines
        .iter()
        .find(|l| l.name == "Test Prime Chassis")
        .unwrap();
    assert_eq!(
        chassis.route_accessible,
        "Relics for Test Prime Chassis; 4 owned relics"
    );
    assert!(
        lines.iter().all(|line| line.kind == 0),
        "lists start closed"
    );
}

#[test]
fn unavailable_holdings_read_as_a_question_mark_and_other_recipes_have_no_badges() {
    let fixture = fixture();
    let lines = project(&fixture, &prime_tree(), None, &[], &[]);
    assert_eq!(badge(&lines, "Test Prime Chassis"), "?");
    assert!(lines.iter().any(|line| line.route_accessible
        == "Relics for Test Prime Chassis; owned relic count unavailable"));
    let plain = vec![branch(
        ("/Lotus/Types/Recipes/PlainBlueprint", "Plain Blueprint"),
        vec![node(CELL, "Orokin Cell", vec![])],
    )];
    let lines = project(&fixture, &plain, Some(&holdings(&[(INTACT, 3)])), &[], &[]);
    assert!(
        lines
            .iter()
            .all(|line| line.route_badge.is_empty() && line.action == 0)
    );
}

#[test]
fn relic_rows_exist_only_while_the_disclosure_is_open() {
    let fixture = fixture();
    let owned = holdings(&[(INTACT, 3), (RADIANT, 1)]);
    let closed = project(&fixture, &prime_tree(), Some(&owned), &[], &[]);
    let open = project(&fixture, &prime_tree(), Some(&owned), &[], &["/r0/i0"]);
    assert_eq!(open.len(), closed.len() + 2);
    let rows: Vec<_> = open.iter().filter(|line| line.kind == 1).collect();
    assert_eq!(
        rows.iter()
            .map(|r| (r.name.as_str(), r.status.as_str(), r.action))
            .collect::<Vec<_>>(),
        [
            ("Lith A1 Intact", "3 owned", 2),
            ("Lith A1 Radiant", "1 owned", 2)
        ]
    );
    assert_eq!(rows[0].route_path, INTACT);
    assert_eq!(
        rows[0].image_url.as_str().rsplit('/').next(),
        Some("Lith.png")
    );
    let position = open
        .iter()
        .position(|l| l.name == "Test Prime Chassis")
        .unwrap();
    assert_eq!(open[position + 1].kind, 1, "rows follow their part");
    assert!(open[position].route_open);
}

#[test]
fn a_part_with_no_owned_relic_offers_only_the_browse_search() {
    let fixture = fixture();
    let owned = holdings(&[]);
    let lines = project(&fixture, &prime_tree(), Some(&owned), &[], &["/r0/b"]);
    assert_eq!(badge(&lines, "Test Prime Blueprint"), "×0");
    let find: Vec<_> = lines.iter().filter(|line| line.kind == 2).collect();
    assert_eq!(find.len(), 1);
    assert_eq!(find[0].action, 3);
    assert_eq!(
        find[0].route_path, "Test Prime Blueprint",
        "the reward name Browse searches"
    );
    assert_eq!(find[0].name, "No owned relic drops this part");
    assert!(lines.iter().all(|line| line.kind != 1));
    let unavailable = project(&fixture, &prime_tree(), None, &[], &["/r0/b"]);
    assert!(unavailable.iter().all(|line| line.kind != 1));
    assert_eq!(
        unavailable.iter().find(|l| l.kind == 2).unwrap().name,
        "Owned relics unavailable"
    );
}

#[test]
fn keyboard_traversal_is_a_consistent_cycle_with_relic_rows() {
    let fixture = fixture();
    let owned = holdings(&[(INTACT, 3), (RADIANT, 1)]);
    for open in [&[][..], &["/r0/i0"][..], &["/r0/b", "/r0/i0"][..]] {
        let lines = project(&fixture, &prime_tree(), Some(&owned), &["/r0/i0"], open);
        let next = |code: i32| -> i32 {
            let row = if code < 0 {
                (-code - 1) as usize
            } else {
                ((code - 1) / 2) as usize
            };
            let line = &lines[row];
            match code {
                c if c < 0 => line.action_next,
                c if c % 2 == 1 => line.next_disclosure,
                _ => line.wiki_next,
            }
        };
        let previous = |code: i32| -> i32 {
            let row = if code < 0 {
                (-code - 1) as usize
            } else {
                ((code - 1) / 2) as usize
            };
            let line = &lines[row];
            match code {
                c if c < 0 => line.action_previous,
                c if c % 2 == 1 => line.previous_disclosure,
                _ => line.wiki_previous,
            }
        };
        let mut seen = Vec::new();
        let mut code = 1;
        while code != 0 {
            seen.push(code);
            assert!(seen.len() <= lines.len() * 3, "Tab must wrap to Close");
            let following = next(code);
            if following != 0 {
                assert_eq!(previous(following), code, "Backtab undoes Tab at {code}");
            }
            code = following;
        }
        assert_eq!(lines[0].last_disclosure, *seen.last().unwrap());
        let actions = lines.iter().filter(|line| line.action != 0).count();
        assert_eq!(seen.iter().filter(|c| **c < 0).count(), actions);
        for code in seen.iter().filter(|code| **code < 0) {
            assert_ne!(lines[(-code - 1) as usize].action, 0);
        }
        // Existing disclosure and Wiki encodings are untouched.
        for (row, line) in lines.iter().enumerate().filter(|(_, l)| l.expandable) {
            assert!(seen.contains(&(row as i32 * 2 + 1)), "{}", line.name);
        }
    }
}

#[test]
fn summaries_report_incomplete_coverage_like_the_helper() {
    let fixture = fixture();
    let routes = relics::query(
        &fixture.catalog,
        Some(&fixture.index),
        Some(&RelicHoldings {
            absence_known: false,
            ..holdings(&[(INTACT, 2)])
        }),
    );
    let summary = summarize(&routes, CHASSIS);
    assert_eq!(summary.badge, "×2");
    assert_eq!(
        summary.evidence,
        "2 observed relics; inventory coverage incomplete"
    );
    assert!(summary.available);
}

#[test]
fn view_toggles_reset_with_the_recipe_and_survive_returning() {
    let mut view = CraftView::default();
    view.open("frame");
    view.toggle_routes("/r0/i0");
    assert!(view.route_open.contains("/r0/i0"));
    view.tree_offset = 136.0;
    view.begin_return();
    view.tree_offset = 0.0;
    assert!(view.return_pending());
    assert!(view.finish_return());
    assert_eq!(view.restore_offset, 136.0);
    assert!(
        view.route_open.contains("/r0/i0"),
        "the list survives the detour"
    );
    assert!(!view.finish_return());
    view.close();
    assert!(view.route_open.is_empty() && view.restore_offset == 0.0);
}
