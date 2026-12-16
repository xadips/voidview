use super::*;

#[test]
fn shell_warms_foundry_before_opening_it() {
    use runtime::collection::CraftCatalogRead;
    use warframe_acquisition::{CatalogIndex, CraftCatalog};

    crate::test_support::set_headless_platform(false);
    let mut items = (0..50)
        .map(|id| {
            serde_json::json!({
                "uniqueName": format!("/Lotus/Items/Resource{id}"),
                "name": format!("A Resource {id:02}"),
                "category": "Resources"
            })
        })
        .collect::<Vec<_>>();
    items.push(serde_json::json!({
        "uniqueName": "/Lotus/Powersuits/Test/Frame",
        "name": "Z Fixture frame",
        "type": "Warframe",
        "category": "Warframes",
        "masterable": true,
        "imageName": "fixture-frame.png",
        "components": [{
            "uniqueName": "/Lotus/Items/Resource1",
            "name": "Resource 1",
            "imageName": "resource-1.png"
        }]
    }));
    let catalog = Arc::new(
        CatalogIndex::from_wfcd_json(serde_json::to_vec(&items).unwrap().as_slice()).unwrap(),
    );
    let recipes = Arc::new(
        CraftCatalog::from_export(
            br#"{"ExportRecipes":[
            {"uniqueName":"/Lotus/Recipes/FrameBlueprint",
             "resultType":"/Lotus/Powersuits/Test/Frame",
             "num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,
             "ingredients":[{"ItemType":"/Lotus/Items/Resource1","ItemCount":1}]}
        ]}"#,
        )
        .unwrap(),
    );
    let fake = Arc::new(
        FakeBackend::new()
            .with_clock(100)
            .with_cached_catalog(catalog, 100)
            .with_cached_recipes(CraftCatalogRead {
                index: recipes,
                fetched_unix: 100,
                modified_unix: None,
                manifest: "ExportRecipes_en.json!fixture".into(),
            }),
    );
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
    let work = Rc::new(FakeWork::default());
    shell.set_test_loader(Box::new(Held(work.clone())));
    let ui = shell.window();
    ui.show().unwrap();
    until(&shell, || {
        work.requests
            .borrow()
            .iter()
            .any(|(url, _, _)| url.ends_with("fixture-frame.png"))
    });
    let url = format!("{}fixture-frame.png", runtime::collection::ARTWORK_BASE_URL);
    finish_request(&work, &url, pixel());
    let ingredient_url = format!("{}resource-1.png", runtime::collection::ARTWORK_BASE_URL);
    until(&shell, || {
        work.requests
            .borrow()
            .iter()
            .any(|(name, live, _)| name == &ingredient_url && live.get())
    });
    finish_request(&work, &ingredient_url, pixel());
    until(&shell, || {
        work.requests
            .borrow()
            .iter()
            .any(|(name, live, _)| name == &ingredient_url && !live.get())
    });
    assert_eq!(ui.get_page(), Page::Collection.index() as i32);
    let before = work.requests.borrow().len();
    ui.set_page(Page::Foundry.index() as i32);
    ui.invoke_page_changed(Page::Foundry.index() as i32);
    assert_eq!(ui.get_craft_cards().row_count(), 1);
    assert!(
        ui.get_craft_cards()
            .row_data(0)
            .unwrap()
            .ingredients
            .iter()
            .any(|item| item.image_url.as_str() == ingredient_url && item.has_image)
    );
    assert_eq!(work.requests.borrow().len(), before);
    until(&shell, || ui.get_craft_cards().row_count() == 1);
    until(&shell, || {
        ui.get_collection_cards()
            .row_data(0)
            .is_some_and(|card| card.has_image)
    });
    assert_eq!(
        work.requests
            .borrow()
            .iter()
            .filter(|(name, _, _)| name == &url)
            .count(),
        1
    );
    ui.hide().unwrap();
    runtime.shutdown();
}

#[test]
fn shell_publishes_foundry_portrait_and_ingredient_from_loader() {
    use runtime::collection::CraftCatalogRead;
    use warframe_acquisition::{CatalogIndex, CraftCatalog};

    crate::test_support::set_headless_platform(false);
    let catalog = Arc::new(CatalogIndex::from_wfcd_json(br#"[
            {"uniqueName":"/Lotus/Powersuits/Ninja/Ninja","name":"Ash","type":"Warframe","category":"Warframes","masterable":true,"imageName":"Ash.png"},
            {"uniqueName":"/Lotus/Types/Items/MiscItems/OrokinCell","name":"Orokin Cell","category":"Resources","imageName":"ComponentCell.png"}
        ]"#).unwrap());
    let recipes = Arc::new(
        CraftCatalog::from_export(
            br#"{"ExportRecipes":[{
            "uniqueName":"/Lotus/Recipes/AshBlueprint","resultType":"/Lotus/Powersuits/Ninja/Ninja",
            "num":1,"consumeOnUse":true,"buildPrice":100,"buildTime":60,
            "ingredients":[{"ItemType":"/Lotus/Types/Items/MiscItems/OrokinCell","ItemCount":1}]
        }]}"#,
        )
        .unwrap(),
    );
    let fake = Arc::new(
        FakeBackend::new()
            .with_clock(100)
            .with_cached_catalog(catalog, 100)
            .with_cached_recipes(CraftCatalogRead {
                index: recipes,
                fetched_unix: 100,
                modified_unix: None,
                manifest: "ExportRecipes_en.json!fixture".into(),
            }),
    );
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
    let work = Rc::new(FakeWork::default());
    shell.set_test_loader(Box::new(Held(work.clone())));
    let ui = shell.window();
    ui.show().unwrap();
    until(&shell, || {
        shell.slices().collection.craft_catalog.is_some()
            && ui.get_collection_cards().row_count() == 2
    });
    let ash = format!("{}Ash.png", runtime::collection::ARTWORK_BASE_URL);
    let cell = format!("{}ComponentCell.png", runtime::collection::ARTWORK_BASE_URL);
    until(&shell, || {
        work.requests
            .borrow()
            .iter()
            .any(|(url, live, _)| url == &ash && live.get())
    });
    finish_request(&work, &ash, pixel());
    until(&shell, || {
        ui.get_collection_cards()
            .iter()
            .any(|card| card.name == "Ash" && card.has_image)
    });
    ui.set_page(Page::Foundry.index() as i32);
    ui.invoke_page_changed(Page::Foundry.index() as i32);
    until(&shell, || {
        work.requests
            .borrow()
            .iter()
            .any(|(url, live, _)| url == &cell && live.get())
    });
    finish_request(&work, &cell, pixel());
    until(&shell, || {
        ui.get_craft_cards().row_data(0).is_some_and(|card| {
            card.ingredients
                .iter()
                .any(|row| row.image_url == cell && row.has_image)
        })
    });
    ui.hide().unwrap();
    runtime.shutdown();
}

#[test]
fn shell_warms_next_page_while_a_visible_image_is_held() {
    use warframe_acquisition::CatalogIndex;

    crate::test_support::set_headless_platform(false);
    let items = (0..96)
        .map(|id| {
            serde_json::json!({
                "uniqueName": format!("/Lotus/Items/Resource{id:03}"),
                "name": format!("Resource {id:03}"),
                "category": "Resources",
                "imageName": format!("resource-{id:03}.png")
            })
        })
        .collect::<Vec<_>>();
    let catalog =
        Arc::new(CatalogIndex::from_wfcd_json(&serde_json::to_vec(&items).unwrap()).unwrap());
    let fake = Arc::new(
        FakeBackend::new()
            .with_clock(100)
            .with_cached_catalog(catalog, 100),
    );
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
    let work = Rc::new(FakeWork::default());
    shell.set_test_loader(Box::new(Held(work.clone())));
    let ui = shell.window();
    ui.show().unwrap();
    let supplied = RefCell::new(HashSet::new());
    until(&shell, || {
        for (url, live, result) in work.requests.borrow().iter() {
            if live.get() && result.borrow().is_none() && !url.ends_with("resource-000.png") {
                *result.borrow_mut() = Some(pixel());
                supplied.borrow_mut().insert(url.clone());
            }
        }
        (48..60).all(|id| {
            let name = format!("resource-{id:03}.png");
            work.requests
                .borrow()
                .iter()
                .rev()
                .find(|(url, _, _)| url.ends_with(&name))
                .is_some_and(|(url, live, result)| {
                    supplied.borrow().contains(url) && !live.get() && result.borrow().is_none()
                })
        })
    });
    assert_eq!(shell.slices().collection.query.page, 1);
    assert!(work.requests.borrow().iter().any(|(url, live, result)| {
        url.ends_with("resource-000.png") && live.get() && result.borrow().is_none()
    }));
    let requested = |id: usize| {
        let name = format!("resource-{id:03}.png");
        work.requests
            .borrow()
            .iter()
            .filter(|(url, _, _)| url.ends_with(&name))
            .count()
    };
    let before = (48..60).map(requested).collect::<Vec<_>>();
    assert!(before.iter().all(|count| *count >= 1));
    let previous_page = ui.get_collection_cards();
    assert!(!ui.get_collection_can_previous() && ui.get_collection_can_next());
    ui.invoke_collection_next();
    assert!(ui.get_collection_cards() == previous_page);
    assert_eq!(
        ui.get_collection_cards().row_data(0).unwrap().name,
        "Resource 000"
    );
    assert!(ui.get_collection_can_previous() && !ui.get_collection_can_next());
    ui.invoke_collection_previous();
    assert!(!ui.get_collection_can_previous() && ui.get_collection_can_next());
    assert!(ui.get_collection_cards() == previous_page);
    ui.invoke_collection_next();
    assert!(ui.get_collection_can_previous() && !ui.get_collection_can_next());
    until(&shell, || {
        shell.slices().collection.query.page == 2
            && ui
                .get_collection_cards()
                .row_data(0)
                .is_some_and(|card| card.name == "Resource 048")
    });
    let cards = ui.get_collection_cards();
    assert_eq!(cards.row_count(), 48);
    assert_eq!(cards.row_data(0).unwrap().name, "Resource 048");
    assert_eq!(
        cards.iter().take(12).filter(|card| card.has_image).count(),
        12
    );
    assert_eq!((48..60).map(requested).collect::<Vec<_>>(), before);
    ui.hide().unwrap();
    runtime.shutdown();
}

#[test]
fn shell_route_survives_held_art_query_navigation_and_geometry() {
    crate::test_support::set_headless_platform(false);
    let rows: Vec<_> = (0..130)
        .map(|n| CollectionRow {
            id: if n < 2 {
                format!("/Lotus/item/000#{n}")
            } else {
                format!("/Lotus/item/{n:03}")
            },
            name: if n < 2 {
                "Item 000".into()
            } else {
                format!("Item {n:03}")
            },
            quantity: (n % 3) as u32,
            rank: (n < 2).then_some(n as u32),
            max_rank: (n < 2).then_some(10),
            mastered: n == 4,
            image_name: Some(format!("{n:03}.png")),
            ..Default::default()
        })
        .collect();
    let mut saved = runtime::collection::fake_session::inventory();
    saved.rows = rows;
    let catalogue = Arc::new(warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/item/000","name":"Item 000","category":"Primary","type":"Rifle","masterable":true},{"uniqueName":"/Lotus/item/003","name":"Item 003","category":"Primary","type":"Rifle","masterable":false}]"#).unwrap());
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_saved_read(saved.clone())
            .with_catalog(catalogue),
    );
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
    let work = Rc::new(FakeWork::default());
    shell.set_test_loader(Box::new(Held(work.clone())));
    let ui = shell.window();
    ui.show().unwrap();
    until(&shell, || ui.get_collection_cards().row_count() == 48);
    settle(&shell);
    let cards = ui.get_collection_cards();
    let first = cards.row_data(0).unwrap();
    let second = cards.row_data(1).unwrap();
    assert_eq!(first.name, second.name);
    assert!(!ui.get_collection_compact());
    assert_eq!(first.detail, "Rank 0/10");
    assert!(second.detail.starts_with("Rank 1/10"), "{}", second.detail);
    assert!(cards.iter().all(
            |card| !card.detail.contains("unmastered") && !card.detail.contains("mastery n/a")
        ));
    assert!(cards.iter().all(|card| !card.mastered));
    assert!(
        cards
            .iter()
            .any(|card| card.badge == "×1" && card.accessible_detail.contains("1 held"))
    );
    assert!(
        cards
            .iter()
            .all(|card| !card.detail.contains("Ownership unknown"))
    );
    let slices = shell.slices();
    let broad_category = slices
        .collection
        .rows
        .iter()
        .find(|row| row.name == "Item 003")
        .unwrap();
    assert!(broad_category.category.is_some());
    assert_eq!(
        broad_category.mastery_order(),
        0,
        "broad category alone would infer mastery eligibility"
    );
    assert!(
        !cards
            .iter()
            .find(|card| card.name == "Item 003")
            .unwrap()
            .detail
            .contains("master")
    );

    // Reach the actual grid with Tab and send real key events through Slint.
    let key = |key: Key| {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    };
    for _ in 0..16 {
        if ui.get_collection_grid_focused() {
            break;
        }
        key(Key::Tab);
        settle(&shell);
    }
    assert!(ui.get_collection_grid_focused(), "grid is reachable by Tab");
    let grid = ElementHandle::find_by_accessible_label(
        ui,
        "Collection grid. Use arrow keys, Page Up, Page Down, Home and End to scroll",
    )
    .next()
    .expect("accessible grid");
    let image = ui.window().take_snapshot().unwrap();
    let x = (grid.absolute_position().x + grid.size().width / 2.0).round() as usize;
    let y = grid.absolute_position().y.round() as usize;
    let pixel = image.as_slice()[y * image.width() as usize + x];
    assert_ne!(
        [pixel.r, pixel.g, pixel.b],
        [0xd8, 0xb0, 0x4a],
        "keyboard focus must not outline the grid"
    );
    let right = (grid.absolute_position().x + grid.size().width).round() as usize;
    let bottom = (grid.absolute_position().y + grid.size().height).round() as usize;
    assert!(
        (y..bottom).any(|row| (right - 10..right - 2).any(|col| {
            let pixel = image.as_slice()[row * image.width() as usize + col];
            [pixel.r, pixel.g, pixel.b] == [0xd8, 0xb0, 0x4a]
        })),
        "keyboard focus highlights the scroll thumb"
    );
    work.busy.set(true);
    key(Key::PageDown);
    settle(&shell);
    assert!(ui.get_collection_scroll_offset() > 0.0);
    let busy_url = work
        .busy_url
        .borrow()
        .clone()
        .expect("visible request returned Busy");
    std::thread::sleep(Duration::from_millis(550));
    settle(&shell);
    assert!(
        work.requests
            .borrow()
            .iter()
            .any(|(url, _, _)| *url == busy_url),
        "busy visible requests are retried"
    );
    key(Key::PageUp);
    settle(&shell);
    assert_eq!(ui.get_collection_scroll_offset(), 0.0);
    key(Key::Home);
    settle(&shell);
    assert_eq!(ui.get_collection_scroll_offset(), 0.0);
    key(Key::End);
    settle(&shell);
    let end = ui.get_collection_scroll_offset();
    assert!(end > 0.0);
    key(Key::UpArrow);
    settle(&shell);
    assert!(ui.get_collection_scroll_offset() < end);
    key(Key::DownArrow);
    settle(&shell);
    assert_eq!(ui.get_collection_scroll_offset(), end);
    key(Key::LeftArrow);
    settle(&shell);
    assert!(ui.get_collection_scroll_offset() < end);
    key(Key::RightArrow);
    settle(&shell);
    assert_eq!(ui.get_collection_scroll_offset(), end);

    // Widening at the same query reduces the maximum scroll offset.
    let query_before = shell.slices().collection.query.clone();
    ui.window().set_size(slint::LogicalSize::new(2400.0, 700.0));
    settle(&shell);
    let grid = ElementHandle::find_by_accessible_label(
        ui,
        "Collection grid. Use arrow keys, Page Up, Page Down, Home and End to scroll",
    )
    .next()
    .unwrap();
    let columns = (grid.size().width / CARD_WIDTH).floor().max(1.0) as usize;
    let max_scroll =
        ((48usize.div_ceil(columns) as f32 * CARD_HEIGHT) - grid.size().height).max(0.0);
    assert!(
        ui.get_collection_scroll_offset() <= max_scroll + 1.0,
        "widened offset {} exceeds {}",
        ui.get_collection_scroll_offset(),
        max_scroll
    );
    assert_eq!(shell.slices().collection.query, query_before);
    assert!(
        ui.get_collection_scroll_offset() > 0.0,
        "the widened grid remains scrolled before the inventory shrinks"
    );

    // The same applied query can receive a much smaller inventory.
    let mut small = saved.clone();
    small.rows.truncate(5);
    fake.set_game_read(small);
    runtime.dispatch(runtime::collection::CollectionIntent::RefreshInventory);
    until(&shell, || {
        shell.slices().collection.total_entries == 5 && ui.get_collection_cards().row_count() == 5
    });
    settle(&shell);
    assert_eq!(shell.slices().collection.query, query_before);
    assert_eq!(ui.get_collection_scroll_offset(), 0.0);
    assert!(
        work.requests
            .borrow()
            .iter()
            .any(|(url, live, _)| live.get()
                && (0..5).any(|n| url.ends_with(&format!("{n:03}.png")))),
        "visible rows still request artwork after clamping"
    );
    fake.set_game_read(saved.clone());
    runtime.dispatch(runtime::collection::CollectionIntent::RefreshInventory);
    until(&shell, || {
        shell.slices().collection.total_entries == 130
            && ui.get_collection_cards().row_count() == 48
    });
    ui.window().set_size(slint::LogicalSize::new(1180.0, 760.0));
    key(Key::Home);
    settle(&shell);
    let requests = work
        .requests
        .borrow()
        .iter()
        .filter(|(_, live, _)| live.get())
        .count();
    assert!(
        requests > 0 && requests < 48,
        "visible and overscan only: {requests}"
    );
    let idle_model = ui.get_collection_cards();
    settle(&shell);
    assert_eq!(
        idle_model,
        ui.get_collection_cards(),
        "held work does not rebuild an idle model"
    );
    let old: Vec<_> = work
        .requests
        .borrow()
        .iter()
        .filter(|(_, live, _)| live.get())
        .map(|(_, live, result)| (live.clone(), result.clone()))
        .collect();
    // Genuine Flickable wheel events, then resize while all artwork is held.
    for n in 0..12 {
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(500.0, 500.0),
            delta_x: 0.0,
            delta_y: -190.0,
        });
        if n % 3 == 0 {
            ui.window()
                .set_size(slint::LogicalSize::new(900.0 + 40.0 * n as f32, 700.0));
        }
        settle(&shell);
    }
    assert!(ui.get_collection_scroll_offset() > 0.0);
    assert!(
        old.iter().any(|(live, _)| !live.get()),
        "offscreen tickets released"
    );
    for (_, result) in &old {
        *result.borrow_mut() = Some(crate::test_support::pixel([255, 0, 0, 255]));
    }
    ui.invoke_collection_search("Item 0".into());
    until(&shell, || {
        shell.slices().collection.query.search == "Item 0"
            && ui.get_collection_cards().row_count() == 48
    });
    settle(&shell);
    assert_eq!(ui.get_collection_scroll_offset(), 0.0);
    assert!(
        ui.get_collection_cards().iter().all(|card| !card.has_image),
        "late abandoned results cannot paint new rows"
    );
    ui.invoke_collection_next();
    until(&shell, || {
        shell.slices().collection.query.page == 2 && ui.get_collection_cards().row_count() == 48
    });
    assert!(
        ui.get_collection_cards()
            .row_data(0)
            .unwrap()
            .name
            .contains("048")
    );
    assert_eq!(ui.get_collection_scroll_offset(), 0.0);
    assert_eq!(ui.get_collection_search_text(), "Item 0");
    let visible_before_leaving = work
        .requests
        .borrow()
        .iter()
        .filter(|(url, live, _)| {
            live.get() && (48..60).any(|id| url.ends_with(&format!("{id:03}.png")))
        })
        .map(|(_, live, _)| live.clone())
        .collect::<Vec<_>>();
    assert!(!visible_before_leaving.is_empty());
    ui.set_page(Page::Rewards.index() as i32);
    settle(&shell);
    assert_eq!(
        ui.get_collection_cards().row_count(),
        0,
        "navigation releases resident card images"
    );
    assert!(
        visible_before_leaving.iter().all(|live| !live.get()),
        "navigation drops visible tickets"
    );
    ui.set_page(Page::Collection.index() as i32);
    settle(&shell);
    assert_eq!(ui.get_collection_search_text(), "Item 0");
    // Overflow the outcome log after a desired query. Reissuing that query must beat a
    // late published slice from an older request whose outcome fell out of the log.
    let observer = runtime.subscribe(|| {});
    ui.invoke_collection_search("Item 01".into());
    let mut last = None;
    for _ in 0..300 {
        last = Some(
            runtime.dispatch(runtime::collection::CollectionIntent::SetQuery(
                runtime::collection::CollectionQuery {
                    search: "interference".into(),
                    ..Default::default()
                },
            )),
        );
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if observer
            .changes()
            .outcomes
            .iter()
            .any(|(id, outcome)| Some(*id) == last && outcome.is_final())
        {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    until(&shell, || {
        shell.slices().collection.query.search == "Item 01"
            && ui.get_collection_cards().row_count() == 10
    });
    ui.invoke_collection_ownership(crate::OwnershipFilter::Owned);
    until(&shell, || {
        shell.slices().collection.query.ownership == runtime::collection::Ownership::Owned
    });
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    until(&shell, || {
        !shell.slices().collection.ownership_verified
            && shell.slices().collection.query.ownership == runtime::collection::Ownership::All
    });
    assert!(!ui.get_collection_verified());
    assert!(!shell.slices().mastery.available);
    let summary = ui.get_collection_summary().to_lowercase();
    assert!(
        summary.contains("mastered unknown") && !summary.contains("eligible"),
        "unavailable mastery must not claim an eligibility total: {summary}"
    );
    assert!(ui.get_collection_status().contains("Full access"));
    ui.window().set_size(slint::LogicalSize::new(900.0, 700.0));
    ui.invoke_collection_search("".into());
    until(&shell, || ui.get_collection_cards().row_count() == 48);
    for _ in 0..16 {
        if ui.get_collection_grid_focused() {
            break;
        }
        key(Key::Tab);
        settle(&shell);
    }
    assert!(ui.get_collection_grid_focused());
    key(Key::Home);
    settle(&shell);
    // Identical viewport and logical scroll position request the same artwork
    // regardless of whether private details make cards taller.
    let geometries = Rc::new(std::cell::RefCell::new(Vec::new()));
    let captured = geometries.clone();
    ui.on_collection_geometry(move |width, height, offset| {
        captured.borrow_mut().push((width, height, offset));
    });
    ui.set_collection_compact(false);
    settle(&shell);
    geometries.borrow_mut().clear();
    ui.set_collection_compact(true);
    settle(&shell);
    let compact_geometry = geometries.borrow_mut().pop().unwrap();
    geometries.borrow_mut().clear();
    ui.set_collection_compact(false);
    settle(&shell);
    let expanded_geometry = geometries.borrow_mut().pop().unwrap();
    assert!(compact_geometry.1 > 0.0);
    assert_eq!(compact_geometry, expanded_geometry);
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(500.0, 500.0),
        delta_x: 0.0,
        delta_y: -361.0,
    });
    settle(&shell);
    let expanded_scrolled = *geometries.borrow().last().unwrap();
    assert!(
        expanded_scrolled.2 > 0.0,
        "geometry={expanded_scrolled:?} visual={} focused={} cards={} compact={}",
        ui.get_collection_scroll_offset(),
        ui.get_collection_grid_focused(),
        ui.get_collection_cards().row_count(),
        ui.get_collection_compact()
    );
    geometries.borrow_mut().clear();
    ui.set_collection_compact(true);
    settle(&shell);
    let compact_scrolled = geometries.borrow_mut().pop().unwrap();
    assert_eq!(compact_scrolled.2, expanded_scrolled.2);
    ui.set_collection_compact(false);
    settle(&shell);
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(500.0, 500.0),
        delta_x: 0.0,
        delta_y: -1088.0,
    });
    settle(&shell);
    let expanded_fractional = *geometries.borrow().last().unwrap();
    assert_eq!(expanded_fractional.2, 1449.0);
    geometries.borrow_mut().clear();
    ui.set_collection_compact(true);
    settle(&shell);
    let compact_fractional = geometries.borrow_mut().pop().unwrap();
    assert_eq!(compact_fractional.2, expanded_fractional.2);
    geometries.borrow_mut().clear();
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(500.0, 500.0),
        delta_x: 0.0,
        delta_y: -100000.0,
    });
    settle(&shell);
    let compact_end = geometries.borrow_mut().pop().unwrap();
    geometries.borrow_mut().clear();
    ui.set_collection_compact(false);
    settle(&shell);
    let expanded_end = geometries.borrow_mut().pop().unwrap();
    assert_eq!(compact_end.2, expanded_end.2);
    geometries.borrow_mut().clear();
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(500.0, 500.0),
        delta_x: 0.0,
        delta_y: -100000.0,
    });
    settle(&shell);
    let expanded_end_key = geometries.borrow_mut().pop().unwrap();
    assert_eq!(compact_end.2, expanded_end_key.2);
    ui.hide().unwrap();
    drop(shell);
    runtime.shutdown();
}
