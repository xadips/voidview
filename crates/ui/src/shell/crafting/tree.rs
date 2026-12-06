use std::collections::BTreeSet;

use runtime::crafting::CraftBranch;

use super::{
    availability, blueprint_availability, blueprint_quantity, component_blueprint_status,
    component_quantity, duration, grouped, image_url,
};
use crate::CraftTreeLine;

fn line(
    id: String,
    name: String,
    status: String,
    depth: usize,
    expandable: bool,
    expanded: bool,
    heading: bool,
) -> CraftTreeLine {
    CraftTreeLine {
        id: id.into(),
        name: name.into(),
        status: status.into(),
        depth: i32::try_from(depth).unwrap_or(i32::MAX),
        expandable,
        expanded,
        heading,
        ..Default::default()
    }
}

pub(super) fn append_branches(
    output: &mut Vec<CraftTreeLine>,
    branches: &[CraftBranch],
    parent: &str,
    result_path: &str,
    depth: usize,
    toggled: &BTreeSet<String>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) {
    for (index, branch) in branches.iter().enumerate() {
        let key = format!("{parent}/r{index}");
        let expanded = !toggled.contains(&key);
        let title = if branches.len() > 1 {
            format!("To craft · option {}", index + 1)
        } else {
            "To craft · recipe".to_owned()
        };
        let mut detail = format!(
            "Makes {} · {} credits · {}",
            grouped(branch.output),
            grouped(branch.credits),
            duration(branch.duration_seconds)
        );
        if branch.incomplete {
            detail.push_str(" · additional requirements unknown");
        }
        output.push(line(
            key.clone(),
            title,
            detail,
            depth,
            true,
            expanded,
            true,
        ));
        if !expanded {
            continue;
        }
        let mut blueprint = line(
            String::new(),
            branch.blueprint.name.clone(),
            blueprint_quantity(branch),
            depth + 1,
            false,
            false,
            false,
        );
        blueprint.availability = blueprint_availability(branch);
        if blueprint.availability == 2 {
            let name = catalog
                .and_then(|catalog| catalog.resolve(result_path))
                .map(|item| item.name())
                .or_else(|| catalog.and_then(|catalog| catalog.component_name(result_path)))
                .unwrap_or("");
            blueprint.wiki_url = warframe_acquisition::CatalogIndex::audited_foundry_wiki_url(
                &branch.blueprint.path,
            )
            .map(str::to_owned)
            .or_else(|| wiki_url_for_path(result_path, name, catalog))
            .unwrap_or_default()
            .into();
        }
        blueprint.image_url = image_url(catalog, &branch.blueprint.path).into();
        blueprint.fallback = "BP".into();
        output.push(blueprint);
        for (ingredient_index, ingredient) in branch.ingredients.iter().enumerate() {
            let ingredient_key = format!("{key}/i{ingredient_index}");
            let expandable = !ingredient.recipes.is_empty();
            let expanded = toggled.contains(&ingredient_key);
            let mut status = component_quantity(ingredient);
            if ingredient.incomplete {
                status.push_str(" · nested requirements incomplete");
            }
            let mut row = line(
                ingredient_key.clone(),
                ingredient.item.name.clone(),
                status,
                depth + 1,
                expandable,
                expanded,
                false,
            );
            row.availability = availability(&ingredient.item);
            row.wiki_url = wiki_url(&ingredient.item, catalog)
                .unwrap_or_default()
                .into();
            row.blueprint_status = component_blueprint_status(ingredient).into();
            row.image_url = image_url(catalog, &ingredient.item.path).into();
            row.fallback = if ingredient.item.path.ends_with("Blueprint") {
                "BP"
            } else {
                "◇"
            }
            .into();
            output.push(row);
            if expandable && expanded {
                append_branches(
                    output,
                    &ingredient.recipes,
                    &ingredient_key,
                    &ingredient.item.path,
                    depth + 2,
                    toggled,
                    catalog,
                );
            }
        }
    }
}

fn wiki_url(
    item: &runtime::crafting::CraftItem,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> Option<String> {
    if availability(item) != 2 {
        return None;
    }
    wiki_url_for_path(&item.path, &item.name, catalog)
}

fn wiki_url_for_path(
    path: &str,
    name: &str,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> Option<String> {
    let page = match path {
        "/Lotus/Types/Recipes/WarframeRecipes/AshChassisComponent" => Some("Ash_chassis"),
        "/Lotus/Types/Items/MiscItems/Cryotic" => Some("Cryotic"),
        "/Lotus/Types/Items/MiscItems/Forma" => Some("Forma"),
        "/Lotus/Types/Items/MiscItems/Neurode" => Some("Neurodes"),
        "/Lotus/Types/Items/MiscItems/OrokinCell" => Some("Orokin_Cell"),
        _ => None,
    };
    if let Some(page) = page {
        return Some(format!("https://wiki.warframe.com/w/{page}"));
    }
    if let Some(url) = warframe_acquisition::CatalogIndex::audited_foundry_wiki_url(path) {
        return Some(url.to_owned());
    }
    let catalog = catalog?;
    if let Some(url) = catalog
        .component_owner_wiki_url(path)
        .or_else(|| catalog.item_wiki_url(path))
    {
        return Some(url.to_owned());
    }
    if catalog.resolve(path).is_none() && catalog.component_name(path).is_none() {
        return None;
    }
    let name = name.trim();
    if name.is_empty() || name.starts_with('/') {
        return None;
    }
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write;
            write!(encoded, "%{byte:02X}").unwrap();
        }
    }
    let fulltext = if catalog.is_wiki_search_item(path, name) {
        ""
    } else {
        "&fulltext=1"
    };
    Some(format!(
        "https://wiki.warframe.com/w/Special:Search?search={encoded}{fulltext}"
    ))
}

/// Link the visible controls in traversal order. Zero represents Close;
/// odd indices are disclosure controls and even indices are Wiki controls.
pub(super) fn link_controls(lines: &mut [CraftTreeLine]) {
    let mut controls = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if line.expandable {
            controls.push((i, false));
        }
        if !line.wiki_url.is_empty() {
            controls.push((i, true));
        }
    }
    let code = |(i, wiki): (usize, bool)| (i as i32) * 2 + if wiki { 2 } else { 1 };
    for (position, &(i, wiki)) in controls.iter().enumerate() {
        let previous = position.checked_sub(1).map_or(0, |p| code(controls[p]));
        let next = controls.get(position + 1).copied().map_or(0, code);
        if wiki {
            lines[i].wiki_previous = previous;
            lines[i].wiki_next = next;
        } else {
            lines[i].previous_disclosure = previous;
            lines[i].next_disclosure = next;
        }
    }
    if let (Some(first), Some(last)) = (lines.first_mut(), controls.last()) {
        first.last_disclosure = code(*last);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::crafting::CraftItem;

    #[test]
    fn missing_blueprints_follow_the_exact_nested_recipe_result() {
        use runtime::crafting::{CraftBranch, CraftNode};
        fn item(path: &str, name: &str, held: Option<u32>) -> CraftItem {
            CraftItem {
                path: path.into(),
                name: name.into(),
                required: 1,
                held,
                held_complete: held.is_some(),
                pending: None,
                pending_complete: false,
            }
        }
        fn branch(path: &str) -> CraftBranch {
            CraftBranch {
                blueprint: item(path, "Blueprint", Some(0)),
                reusable: false,
                always_available: false,
                output: 1,
                credits: 0,
                duration_seconds: 0,
                ingredients: vec![],
                incomplete: false,
            }
        }
        let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[
            {"uniqueName":"/Lotus/Weapon/Root","name":"Root","type":"Rifle","category":"Primary","masterable":true,"wikiaUrl":"https://wiki.warframe.com/w/Root"},
            {"uniqueName":"/Lotus/Weapon/Nested","name":"Nested","type":"Rifle","category":"Primary","masterable":true,"wikiaUrl":"https://wiki.warframe.com/w/Nested"}
        ]"#).unwrap();
        let mut root = branch("/Lotus/Recipe/Root");
        root.ingredients.push(CraftNode {
            item: item("/Lotus/Weapon/Nested", "Nested", Some(0)),
            blueprint_held: None,
            blueprint_held_complete: false,
            recipes: vec![branch("/Lotus/Recipe/Nested")],
            incomplete: false,
        });
        let mut toggled = BTreeSet::new();
        toggled.insert("/r0/i0".into());
        let mut lines = Vec::new();
        append_branches(
            &mut lines,
            &[root.clone()],
            "",
            "/Lotus/Weapon/Root",
            0,
            &toggled,
            Some(&catalog),
        );
        let urls: Vec<_> = lines
            .iter()
            .filter(|line| line.name == "Blueprint")
            .map(|line| line.wiki_url.as_str())
            .collect();
        assert_eq!(
            urls,
            [
                "https://wiki.warframe.com/w/Root",
                "https://wiki.warframe.com/w/Nested"
            ]
        );
        for (held, always_available) in [(Some(1), false), (None, false), (Some(0), true)] {
            root.blueprint.held = held;
            root.blueprint.held_complete = held.is_some();
            root.always_available = always_available;
            let mut lines = Vec::new();
            append_branches(
                &mut lines,
                &[root.clone()],
                "",
                "/Lotus/Weapon/Root",
                0,
                &BTreeSet::new(),
                Some(&catalog),
            );
            assert!(lines[1].wiki_url.is_empty());
        }
    }

    #[test]
    fn ash_chassis_uses_its_verified_page_only_for_a_confirmed_shortage() {
        let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(
            br#"[{"uniqueName":"/Lotus/Items/OtherChassis","name":"Chassis","type":"Component","category":"Misc"}]"#,
        )
        .unwrap();
        let mut item = CraftItem {
            path: "/Lotus/Types/Recipes/WarframeRecipes/AshChassisComponent".into(),
            name: "Chassis".into(),
            required: 1,
            held: Some(0),
            held_complete: true,
            pending: None,
            pending_complete: false,
        };
        assert_eq!(
            wiki_url(&item, None).as_deref(),
            Some("https://wiki.warframe.com/w/Ash_chassis")
        );
        item.held = Some(1);
        assert_eq!(wiki_url(&item, Some(&catalog)), None);
        item.held = None;
        item.held_complete = false;
        assert_eq!(wiki_url(&item, Some(&catalog)), None);

        item.held = Some(0);
        item.held_complete = true;
        item.path = "/Lotus/Items/OtherChassis".into();
        assert_eq!(
            wiki_url(&item, Some(&catalog)).as_deref(),
            Some("https://wiki.warframe.com/w/Special:Search?search=Chassis&fulltext=1")
        );
    }

    #[test]
    fn equipment_part_opens_its_owner_article() {
        let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[
            {"uniqueName":"/Lotus/Weapon/Shedu","name":"Shedu","type":"Rifle","category":"Primary","masterable":true,"wikiaUrl":"https://wiki.warframe.com/w/Shedu","components":[
                {"uniqueName":"/Lotus/Types/Recipes/SheduBlueprint","name":"Blueprint"},
                {"uniqueName":"/Lotus/Types/Recipes/SheduBarrelComponent","name":"Barrel"}
            ]}
        ]"#).unwrap();
        let item = CraftItem {
            path: "/Lotus/Types/Recipes/SheduBarrelComponent".into(),
            name: "Barrel".into(),
            required: 1,
            held: Some(0),
            held_complete: true,
            pending: None,
            pending_complete: false,
        };
        assert_eq!(
            wiki_url(&item, Some(&catalog)).as_deref(),
            Some("https://wiki.warframe.com/w/Shedu")
        );
    }

    #[test]
    fn audited_material_uses_article_and_new_material_uses_exact_search() {
        let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[
            {"uniqueName":"/Lotus/Types/Items/Gems/Solaris/SolarisCommonOreBAlloyItem","name":"Axidrol Alloy","type":"Resource","category":"Resources"},
            {"uniqueName":"/Lotus/Types/Items/FutureResource","name":"Future Resource","type":"Resource","category":"Resources"}
        ]"#).unwrap();
        let item = CraftItem {
            path: "/Lotus/Types/Items/Gems/Solaris/SolarisCommonOreBAlloyItem".into(),
            name: "Axidrol Alloy".into(),
            required: 1,
            held: Some(0),
            held_complete: true,
            pending: None,
            pending_complete: false,
        };
        assert_eq!(
            wiki_url(&item, Some(&catalog)).as_deref(),
            Some("https://wiki.warframe.com/w/Axidrol_Alloy")
        );
        assert_eq!(
            wiki_url(&item, None).as_deref(),
            Some("https://wiki.warframe.com/w/Axidrol_Alloy")
        );
        let future = CraftItem {
            path: "/Lotus/Types/Items/FutureResource".into(),
            name: "Future Resource".into(),
            ..item
        };
        assert_eq!(
            wiki_url(&future, Some(&catalog)).as_deref(),
            Some("https://wiki.warframe.com/w/Special:Search?search=Future%20Resource")
        );
    }

    #[test]
    fn wiki_destinations_require_confirmed_shortages_and_named_items() {
        let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Items/Component","name":"Volt Prime Systems & Co","type":"Component","category":"Misc"}]"#).unwrap();
        let mut item = CraftItem {
            path: "/Lotus/Types/Items/MiscItems/Cryotic".into(),
            name: "Cryotic".into(),
            required: 2,
            held: Some(1),
            held_complete: true,
            pending: None,
            pending_complete: false,
        };
        assert_eq!(
            wiki_url(&item, None).as_deref(),
            Some("https://wiki.warframe.com/w/Cryotic")
        );
        item.held_complete = false;
        assert_eq!(wiki_url(&item, Some(&catalog)), None);
        item.held = None;
        item.pending = Some(1);
        item.pending_complete = true;
        assert_eq!(wiki_url(&item, Some(&catalog)), None);
        item.held = Some(2);
        item.held_complete = true;
        assert_eq!(wiki_url(&item, Some(&catalog)), None);
        item.held = Some(0);
        item.path = "/Lotus/Items/Component".into();
        item.name = "Volt Prime Systems & Co".into();
        assert_eq!(
            wiki_url(&item, Some(&catalog)).as_deref(),
            Some(
                "https://wiki.warframe.com/w/Special:Search?search=Volt%20Prime%20Systems%20%26%20Co&fulltext=1"
            )
        );
        item.path = "/Lotus/Unknown".into();
        assert_eq!(wiki_url(&item, Some(&catalog)), None);
        item.path = "/Lotus/Items/Component".into();
        item.name = "/Lotus/Raw".into();
        assert_eq!(wiki_url(&item, Some(&catalog)), None);
    }
}
