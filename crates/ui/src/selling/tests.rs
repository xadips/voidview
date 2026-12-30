use super::*;
use i_slint_backend_testing::ElementHandle;
use runtime::collection::CollectionRow;
use runtime::selling::{SellingQuery, SellingRow, SetProgress};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, PhysicalSize};
use std::sync::Arc;

fn update_fixture(ui: &MainWindow, slice: &SellingSlice) {
    update_fixture_with(ui, slice, None);
}

fn update_fixture_with(
    ui: &MainWindow,
    slice: &SellingSlice,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) {
    update_fixture_state(ui, slice, catalog, false);
}

fn update_fixture_state(
    ui: &MainWindow,
    slice: &SellingSlice,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    updating: bool,
) {
    let market = runtime::market::MarketSlice::default();
    let favorites = HashSet::new();
    let evidence = evidence::Evidence::default();
    let quotes = inventory::QuoteCache::default();
    update_status(ui, slice, 100, updating);
    update(
        ui,
        inventory::Inputs {
            slice,
            market: &market,
            evidence: &evidence,
            favorites: &favorites,
            holdings: None,
            quotes: &quotes,
            now: 0,
        },
        Filters {
            category: ui.get_selling_category(),
            sort: 1,
            ..Default::default()
        },
        &mut 1,
        catalog,
        updating,
    );
}

#[test]
fn cards_without_artwork_get_a_placeholder_and_catalogue_component_art() {
    crate::test_support::set_headless_platform(false);
    let ui = MainWindow::new().unwrap();
    init(&ui);
    let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(
        serde_json::json!([{
            "uniqueName": "/Lotus/Powersuits/Test/Frame",
            "name": "Frame", "type": "Warframe", "category": "Warframes",
            "masterable": true, "imageName": "frame.png",
            "components": [{
                "uniqueName": "/Lotus/Types/Recipes/FrameBlueprint",
                "name": "Blueprint", "imageName": "frame-blueprint.png"
            }]
        }])
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    let row = |id: &str, name: &str, category, image_name: Option<&str>| SellingRow {
        item: CollectionRow {
            id: id.into(),
            name: name.into(),
            quantity: 1,
            category: Some(category),
            image_name: image_name.map(Into::into),
            ..Default::default()
        },
        ..Default::default()
    };
    use runtime::collection::Category;
    let slice = SellingSlice {
        inventory_verified: true,
        listings: Listings::Available,
        has_listings: true,
        rows: Arc::from(vec![
            row(
                "/Lotus/Unknown/Blueprint",
                "Mystery Blueprint",
                Category::Blueprint,
                None,
            ),
            row("/Lotus/Unknown/Thing", "Mystery Thing", Category::Mod, None),
            row(
                "/Lotus/Types/Recipes/FrameBlueprint",
                "Frame Blueprint",
                Category::Blueprint,
                None,
            ),
            row(
                "/Lotus/Unknown/Own",
                "Own Art",
                Category::Mod,
                Some("own.png"),
            ),
        ]),
        ..SellingSlice::default()
    };
    update_fixture_with(&ui, &slice, Some(&catalog));
    let cards: Vec<_> = ui.get_selling_rows().iter().collect();
    let by_name = |name: &str| cards.iter().find(|card| card.name == name).unwrap();
    let blueprint = by_name("Mystery Blueprint");
    assert_eq!(
        (
            blueprint.portrait_url.as_str(),
            blueprint.portrait_fallback.as_str()
        ),
        ("", "BP")
    );
    assert_eq!(blueprint.portrait.size().width, 0);
    let thing = by_name("Mystery Thing");
    assert_eq!(
        (
            thing.portrait_url.as_str(),
            thing.portrait_fallback.as_str()
        ),
        ("", "◇")
    );
    assert!(
        by_name("Frame Blueprint")
            .portrait_url
            .ends_with("/frame-blueprint.png")
    );
    assert!(by_name("Own Art").portrait_url.ends_with("/own.png"));
    assert!(!by_name("Own Art").accessible_detail.is_empty());
}

#[test]
fn rows_show_rank_and_missing_estimates_separately() {
    crate::test_support::set_headless_platform(false);
    let ui = MainWindow::new().unwrap();
    init(&ui);
    assert!(ui.get_selling_currency_art_available());
    let mut slice = SellingSlice {
        inventory_verified: true,
        inventory_saved_at: None,
        listings: Listings::Available,
        has_listings: true,
        set_progress: None,
        query: SellingQuery::default(),
        rows: Arc::from(vec![
            SellingRow {
                item: CollectionRow {
                    name: "Primed Continuity".into(),
                    quantity: 1,
                    platinum: Some(130),
                    ..Default::default()
                },
                listing_rank: Some(10),
                ..Default::default()
            },
            SellingRow {
                item: CollectionRow {
                    name: "Other".into(),
                    quantity: 1,
                    ..Default::default()
                },
                ..Default::default()
            },
        ]),
        ..SellingSlice::default()
    };
    update_fixture(&ui, &slice);
    assert!(
        ui.get_selling_rows()
            .row_data(0)
            .unwrap()
            .rank
            .contains("10")
    );
    assert!(
        ui.get_selling_rows()
            .row_data(0)
            .unwrap()
            .price
            .contains("130")
    );
    assert!(
        ui.get_selling_rows()
            .row_data(1)
            .unwrap()
            .price
            .contains("—")
    );
    ui.set_selling_category(6);
    slice.rows = Arc::from(
        [
            SetEvidence::Incomplete,
            SetEvidence::Insufficient,
            SetEvidence::Pending,
            SetEvidence::Unavailable,
            SetEvidence::Complete(2),
        ]
        .into_iter()
        .map(|set| SellingRow {
            item: CollectionRow {
                name: "Example set".into(),
                platinum: Some(80),
                ..Default::default()
            },
            set,
            ..Default::default()
        })
        .collect::<Vec<_>>(),
    );
    update_fixture(&ui, &slice);
    let rows = ui.get_selling_rows();
    let shortfall = rows.row_data(0).unwrap();
    assert_eq!(shortfall.set_label, "Shortfall");
    assert!(
        shortfall
            .set_explanation
            .contains("verified component count")
    );
    let unknown = rows.row_data(1).unwrap();
    assert_eq!(unknown.set_label, "Count unknown");
    assert!(unknown.set_explanation.contains("count is unknown"));
    let pending = rows.row_data(2).unwrap();
    assert_eq!(pending.set_label, "Set data loading");
    let unavailable = rows.row_data(3).unwrap();
    assert_eq!(unavailable.set_label, "Set data unavailable");
    assert!(
        unavailable
            .set_explanation
            .contains("Public set component data is unavailable")
    );
    assert_eq!(shortfall.count, "—");
    assert_eq!(unknown.count, "—");
    assert_eq!(pending.count, "—");
    assert_eq!(unavailable.count, "—");
    let complete = rows.row_data(4).unwrap();
    assert_eq!(complete.count, "2");
    assert_eq!(complete.count_label, "Complete sets 2");
    assert!(complete.accessible_detail.contains("80 platinum per set"));
    assert!(
        shortfall
            .accessible_detail
            .contains("Verified shortfall, 0 complete sets")
    );
    for card in [&unknown, &pending, &unavailable] {
        assert!(
            card.accessible_detail
                .contains("Complete set count unknown")
        );
    }
    for card in [&shortfall, &unknown, &pending, &unavailable, &complete] {
        assert!(card.accessible_detail.contains(card.count_label.as_str()));
        assert_eq!(card.ownership, "Equipment not tracked");
        assert!(card.accessible_detail.contains("Equipment not tracked"));
    }
    slice.set_progress = Some(SetProgress {
        catalogue_available: true,
        checked: 1,
        total: 3,
        failed: 0,
        paused: false,
    });
    update_fixture(&ui, &slice);
    assert!(ui.get_selling_set_status().contains("loading"));
    assert!(!ui.get_selling_can_retry_sets());
    slice.set_progress.as_mut().unwrap().failed = 1;
    update_fixture(&ui, &slice);
    assert!(ui.get_selling_set_status().contains("unavailable"));
    assert!(ui.get_selling_can_retry_sets());

    // Refreshing unrelated status preserves the actual row component, its expanded
    // explanation and its keyboard focus. A real change still replaces the row data.
    ui.set_pages(ModelRc::new(VecModel::from(vec![crate::PageData {
        route: "market".into(),
        title: "MARKET".into(),
        ..Default::default()
    }])));
    ui.set_page(0);
    ui.show().unwrap();
    ui.window().take_snapshot().unwrap();
    for label in [
        shortfall.accessible_detail.as_str(),
        unknown.accessible_detail.as_str(),
        "Verified shortfall, 0 complete sets",
        "Complete set count unknown",
        "Complete sets 2",
    ] {
        assert!(
            ElementHandle::find_by_accessible_label(&ui, label)
                .next()
                .is_some(),
            "missing accessibility label: {label}"
        );
    }
    let detail = ElementHandle::find_by_accessible_label(&ui, "Explain Shortfall: Example set")
        .next()
        .unwrap();
    let pos = detail.absolute_position();
    let size = detail.size();
    let position = LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().take_snapshot().unwrap();
    let explanation = "A verified component count is below the quantity required for one set.";
    assert!(
        ElementHandle::find_by_accessible_label(&ui, explanation)
            .next()
            .is_some()
    );
    slice.listings = Listings::Unavailable;
    update_fixture(&ui, &slice);
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(&ui, explanation)
            .next()
            .is_some()
    );
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Return.into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Return.into(),
    });
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(&ui, explanation)
            .next()
            .is_none(),
        "Details retained keyboard focus after refresh"
    );
    let mut changed = slice.rows.to_vec();
    changed[0].item.platinum = Some(80);
    slice.rows = changed.into();
    update_fixture(&ui, &slice);
    assert_eq!(ui.get_selling_rows().row_data(0).unwrap().price, "80");
    ui.hide().unwrap();
}
#[test]
fn complete_set_totals_only_value_a_shared_component_once() {
    use runtime::selling::SetComponent;

    let entry = |id: &str, price| Entry {
        row: SellingRow {
            item: CollectionRow {
                id: id.into(),
                platinum: Some(price),
                quantity: 1,
                ..Default::default()
            },
            set: SetEvidence::Complete(1),
            set_components: Arc::from([SetComponent {
                item_id: "shared-component".into(),
                subtype: None,
                units_per_set: 2,
                owned: 2,
            }]),
            ..Default::default()
        },
        key: None,
        orders: Vec::new(),
        listed: None,
        evidence: Default::default(),
        favorite: false,
        stock: Stock::default(),
        book: None,
    };
    let cards = [entry("set-a", 20), entry("set-b", 50)];
    assert_eq!(
        totals(&cards, true),
        "2 sets · Est. complete-set value 50p · Shared parts counted once"
    );
}

#[test]
fn complete_set_totals_distinguish_variants_and_share_common_parts() {
    use runtime::selling::SetComponent;

    let entry = |variant: &str, quantity, price, common_owned| Entry {
        row: SellingRow {
            item: CollectionRow {
                id: format!("set-{variant}"),
                platinum: Some(price),
                quantity,
                ..Default::default()
            },
            set: SetEvidence::Complete(quantity),
            set_components: Arc::from([
                SetComponent {
                    item_id: "part".into(),
                    subtype: Some(variant.into()),
                    units_per_set: 1,
                    owned: quantity,
                },
                SetComponent {
                    item_id: "main-blueprint".into(),
                    subtype: None,
                    units_per_set: 1,
                    owned: common_owned,
                },
            ]),
            ..Default::default()
        },
        key: None,
        orders: Vec::new(),
        listed: None,
        evidence: Default::default(),
        favorite: false,
        stock: Stock::default(),
        book: None,
    };
    let cards = [entry("blueprint", 2, 20, 3), entry("crafted", 1, 30, 3)];
    let portraits = HashMap::new();
    assert_eq!(
        inventory_card(&cards[0], &portraits, None, None).stock,
        "2 complete sets"
    );
    assert_eq!(
        inventory_card(&cards[1], &portraits, None, None).stock,
        "1 complete set"
    );
    assert_eq!(
        totals(&cards, true),
        "2 sets · Est. complete-set value 70p · Shared parts counted once"
    );
    let cards = [entry("blueprint", 2, 20, 2), entry("crafted", 1, 30, 2)];
    assert_eq!(
        totals(&cards, true),
        "2 sets · Est. complete-set value 50p · Shared parts counted once"
    );
}

#[test]
fn viewport_window_is_published_and_covers_more_than_the_first_rows() {
    crate::test_support::set_headless_platform(false);
    let ui = MainWindow::new().unwrap();
    init(&ui);
    ui.set_pages(ModelRc::new(VecModel::from(vec![crate::PageData {
        route: "market".into(),
        title: "MARKET".into(),
        ..Default::default()
    }])));
    ui.set_page(0);
    ui.set_selling_catalogue_ready(true);
    ui.window().set_size(slint::LogicalSize::new(1100.0, 950.0));
    ui.set_selling_rows(ModelRc::new(VecModel::from(
        (0..48)
            .map(|n| SellingCard {
                name: format!("n{n}").into(),
                id: n.to_string().into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    ui.show().unwrap();
    slint::platform::update_timers_and_animations();
    // The art tick falls back to eight rows when the page publishes no window.
    assert!(ui.get_selling_viewport_size() > 8);
    assert_eq!(ui.get_selling_viewport_start(), 0);
}

#[test]
fn inventory_cards_fit_with_fixture_art() {
    crate::test_support::set_headless_platform(false);
    let ui = MainWindow::new().unwrap();
    init(&ui);
    ui.set_pages(ModelRc::new(VecModel::from(vec![crate::PageData {
        route: "market".into(),
        title: "MARKET".into(),
        ..Default::default()
    }])));
    ui.set_page(0);
    ui.set_selling_catalogue_ready(true);
    ui.set_selling_can_refresh_inventory(true);
    ui.set_market_linked(true);
    ui.set_market_presence_name("Offline".into());
    ui.set_selling_totals(
        "4 variants · Est. Platinum 255p (8/18 priced) · Redeemable Ducats 590".into(),
    );
    ui.set_selling_rows(ModelRc::new(VecModel::from(
        [
            (
                "Acceltra Prime Blueprint",
                "AcceltraPrime.png",
                "3 to list",
                1,
                "35",
                "100",
                "5",
            ),
            (
                "Ash Prime Systems",
                "Ash.png",
                "2 overlisted",
                2,
                "30",
                "45",
                "2",
            ),
            (
                "Axi Relic",
                "RelicAxiA.png",
                "Stock unknown",
                0,
                "20",
                "",
                "1",
            ),
            (
                "Orokin Cell",
                "ComponentCell.png",
                "0 to list",
                0,
                "—",
                "",
                "10",
            ),
        ]
        .into_iter()
        .map(
            |(name, _file, stock, tone, price, ducats, count)| SellingCard {
                id: name.into(),
                listing_source: name.into(),
                accessible_detail: format!("Inventory fixture: {name}").into(),
                name: name.into(),
                count: count.into(),
                count_label: format!("Owned count {count}").into(),
                portrait: Default::default(),
                stock: stock.into(),
                stock_tone: tone,
                breakdown: match stock {
                    "3 to list" => "Unequipped: 5 · Committed incl. hidden: 1 · Reserved: 1",
                    "2 overlisted" => "Unequipped: 2 · Committed incl. hidden: 4 · Reserved: 0",
                    "0 to list" => "Unequipped: 0 · Committed incl. hidden: 0 · Reserved: 0",
                    _ => "Unequipped: unknown · Committed incl. hidden: 0 · Reserved: 0",
                }
                .into(),
                price: price.into(),
                ducats: ducats.into(),
                vault: if tone == 1 {
                    "Unvaulted"
                } else if tone == 2 {
                    "Vaulted"
                } else {
                    ""
                }
                .into(),
                parent: if tone == 1 {
                    "Resulting item owned or mastered"
                } else if tone == 2 {
                    "Resulting item unowned and unmastered"
                } else {
                    ""
                }
                .into(),
                order_summary: if tone == 2 {
                    "Hidden Sell 2 × 13p ›"
                } else {
                    ""
                }
                .into(),
                order_summary_hint: "Hidden sell order".into(),
                ownership: "Equipment not tracked".into(),
                best_sell: "14p".into(),
                best_buy: "9p".into(),
                favorite: tone == 1,
                ..Default::default()
            },
        )
        .collect::<Vec<_>>(),
    )));
    ui.show().unwrap();
    let find = |name| {
        ElementHandle::find_by_accessible_label(&ui, name)
            .next()
            .unwrap_or_else(|| panic!("missing accessibility label {name}"))
    };
    let resize = |width, height| {
        ui.window().set_size(PhysicalSize::new(width, height));
        ui.window().dispatch_event(WindowEvent::Resized {
            size: LogicalSize::new(width as f32, height as f32),
        });
    };
    let save = |name: &str| {
        let image = ui.window().take_snapshot().unwrap();
        let Some(path) = std::env::var_os("VOIDVIEW_INVENTORY_SNAPSHOTS") else {
            return;
        };
        let path = std::path::PathBuf::from(path);
        std::fs::create_dir_all(&path).unwrap();
        let file = std::io::BufWriter::new(std::fs::File::create(path.join(name)).unwrap());
        let mut png = png::Encoder::new(file, image.width(), image.height());
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header()
            .unwrap()
            .write_image_data(image.as_bytes())
            .unwrap();
    };
    resize(1280, 800);
    save("inventory-cards-wide.png");
    let first = find("Inventory fixture: Acceltra Prime Blueprint").absolute_position();
    let third = find("Inventory fixture: Axi Relic").absolute_position();
    assert_eq!(first.y, third.y);
    assert!(first.x < third.x);
    let width = find("Inventory fixture: Acceltra Prime Blueprint")
        .size()
        .width;
    let last_width = find("Inventory fixture: Orokin Cell").size().width;
    find("Explain missing price: Orokin Cell");
    assert!((width - last_width).abs() <= 1.0);
    resize(900, 560);
    save("inventory-cards-compact.png");
    let second = find("Inventory fixture: Ash Prime Systems").absolute_position();
    let third = find("Inventory fixture: Axi Relic").absolute_position();
    assert!(second.y < third.y);
    for label in [
        "Owned count 5",
        "35 platinum per copy",
        "Refresh item list",
        "Refresh inventory",
        "4 variants · Est. Platinum 255p (8/18 priced) · Redeemable Ducats 590",
    ] {
        let item = find(label);
        let pos = item.absolute_position();
        let size = item.size();
        assert!(pos.x >= 0.0 && pos.x + size.width <= 900.0);
        assert!(pos.y >= 0.0 && pos.y + size.height <= 560.0);
    }
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.6 });
    ui.window().set_size(PhysicalSize::new(1440, 896));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    save("inventory-cards-compact-1.6.png");
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    resize(1280, 800);
    ui.window().take_snapshot().unwrap();
    let filter = find("Filters");
    let pos = filter.absolute_position();
    let size = filter.size();
    let position = LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    save("inventory-filters-wide.png");
    let groups =
        find("Inventory filter groups. Use arrow keys, Page Up, Page Down, Home and End to scroll");
    let bottom = groups.absolute_position().y + groups.size().height;
    let refinement = find("Refinement: Radiant");
    let ducats = find("Ducats: Redeemable");
    for group in [refinement, ducats] {
        assert!(group.absolute_position().y + group.size().height <= bottom);
    }
    resize(900, 560);
    save("inventory-filters-compact.png");
    ui.hide().unwrap();
}

#[test]
fn missing_catalogue_does_not_report_zero_inventory_value() {
    crate::test_support::set_headless_platform(false);
    let ui = MainWindow::new().unwrap();
    update_fixture(&ui, &SellingSlice::default());
    assert_eq!(ui.get_selling_page_label(), "Inventory unavailable");
    let mut slice = SellingSlice {
        inventory_saved_at: Some(1),
        listings: Listings::Unavailable,
        ..SellingSlice::default()
    };
    update_fixture(&ui, &slice);
    assert_eq!(
        ui.get_selling_totals(),
        "Totals unavailable · Refresh item list"
    );
    assert_eq!(ui.get_selling_page_label(), "Items unavailable");
    slice.has_listings = true;
    update_fixture(&ui, &slice);
    assert_eq!(
        ui.get_selling_totals(),
        "0 variants · Est. Platinum 0p · Redeemable Ducats 0"
    );
    assert!(ui.get_selling_status().contains("Using previous data"));
}

#[test]
fn sculpture_cards_show_owned_count_and_open_market_without_guessing_stars() {
    use runtime::collection::Category;
    crate::test_support::set_headless_platform(false);
    let ui = MainWindow::new().unwrap();
    init(&ui);
    ui.set_pages(ModelRc::new(VecModel::from(vec![crate::PageData {
        route: "market".into(),
        title: "MARKET".into(),
        ..Default::default()
    }])));
    ui.set_page(0);
    ui.window().set_size(LogicalSize::new(900.0, 560.0));
    let sculpture = SellingRow {
        item: CollectionRow {
            id: "/Lotus/Types/Items/FusionTreasures/OroFusexC".into(),
            name: "Ayatan Orta Sculpture".into(),
            category: Some(Category::Resource),
            quantity: 2,
            ..Default::default()
        },
        listing_slug: Some("ayatan_orta_sculpture".into()),
        ..Default::default()
    };
    let slice = SellingSlice {
        inventory_verified: true,
        listings: Listings::Available,
        has_listings: true,
        rows: Arc::from([sculpture]),
        ..SellingSlice::default()
    };
    update_fixture(&ui, &slice);
    let card = ui.get_selling_rows().row_data(0).unwrap();
    assert_eq!(card.count, "2");
    assert_eq!(card.variant, "Star counts unknown");
    assert!(card.accessible_detail.contains("Star counts unknown"));
    assert_eq!(
        card.external_url,
        "https://warframe.market/items/ayatan_orta_sculpture"
    );
    assert_eq!(card.listing_source, "");
    assert_eq!(card.stock, "");
    assert_eq!(card.price, "");
    ui.show().unwrap();
    slint::platform::update_timers_and_animations();
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "Open market for Ayatan Orta Sculpture")
            .next()
            .is_some()
    );
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "Sell listings for Ayatan Orta Sculpture")
            .next()
            .is_none()
    );
}

#[test]
fn browse_only_sculptures_stay_out_of_safe_to_list() {
    use runtime::collection::Category;
    use runtime::market::{LinkState, MarketSlice};
    let rows = [
        (
            "sculpture",
            "Ayatan Orta Sculpture",
            Category::Resource,
            None,
        ),
        ("fish", "Fish", Category::Resource, Some("fish")),
        ("gem", "Cut Gem", Category::Resource, Some("gem")),
        ("riven", "Veiled Riven", Category::Mod, Some("riven")),
        (
            "galvanized",
            "Galvanized Mod",
            Category::Mod,
            Some("galvanized"),
        ),
    ]
    .into_iter()
    .map(|(id, name, category, listing)| SellingRow {
        item: CollectionRow {
            id: id.into(),
            name: name.into(),
            category: Some(category),
            quantity: 2,
            equipped: Some(0),
            ..Default::default()
        },
        listing_id: listing.unwrap_or_default().into(),
        listing_slug: (id == "sculpture").then(|| "ayatan_orta_sculpture".into()),
        listing_rank: (id == "galvanized").then_some(0),
        ..Default::default()
    })
    .collect::<Vec<_>>();
    let slice = SellingSlice {
        inventory_verified: true,
        rows: rows.into(),
        ..Default::default()
    };
    let market = MarketSlice {
        link: LinkState::Linked,
        fetched_at: Some(1),
        set_commitments: ["fish", "gem", "riven", "galvanized"]
            .into_iter()
            .map(|id| (id.into(), Some(0)))
            .collect::<Vec<_>>()
            .into(),
        ..Default::default()
    };
    let evidence = evidence::Evidence::default();
    let favorites = HashSet::new();
    let quotes = inventory::QuoteCache::default();
    let build = |stock| {
        inventory::build(
            inventory::Inputs {
                slice: &slice,
                market: &market,
                evidence: &evidence,
                favorites: &favorites,
                holdings: None,
                quotes: &quotes,
                now: 1,
            },
            Filters {
                stock,
                ..Default::default()
            },
        )
        .0
        .into_iter()
        .map(|entry| entry.row.item.id)
        .collect::<HashSet<_>>()
    };
    assert_eq!(
        build(0),
        ["sculpture", "fish", "gem", "riven", "galvanized"]
            .into_iter()
            .map(String::from)
            .collect()
    );
    assert_eq!(
        build(1),
        ["fish", "gem", "riven", "galvanized"]
            .into_iter()
            .map(String::from)
            .collect()
    );
}

#[test]
fn inventory_order_summary_distinguishes_sides_bulk_and_multiple_orders() {
    use runtime::market::{OrderRow, OrderSide};
    let mut order = OrderRow {
        order_id: "one".into(),
        name: Some("Canonical name".into()),
        side: OrderSide::Buy,
        platinum: 12,
        quantity: 6,
        per_trade: 3,
        visible: false,
        ..Default::default()
    };
    let project = |orders: Vec<&OrderRow>| {
        let entry = Entry {
            row: SellingRow {
                item: CollectionRow {
                    name: "Display name".into(),
                    ..Default::default()
                },
                ..Default::default()
            },
            key: None,
            orders,
            listed: Some(true),
            evidence: Default::default(),
            favorite: false,
            stock: Stock::default(),
            book: None,
        };
        inventory_card(&entry, &HashMap::new(), None, None)
    };
    let card = project(vec![&order]);
    assert_eq!(card.order_summary, "Hidden Buy 6 · 12p/3 ›");
    assert_eq!(card.order_id, "one");
    assert_eq!(card.order_name, "Canonical name");
    let sell = OrderRow {
        side: OrderSide::Sell,
        visible: true,
        ..order.clone()
    };
    let card = project(vec![&order, &sell]);
    assert_eq!(card.order_summary, "2 orders ›");
    assert_eq!(card.order_id, "");
    assert!(card.order_summary_hint.contains("Visibility varies"));
    order.per_trade = 1;
    order.side = OrderSide::Sell;
    order.visible = true;
    assert_eq!(project(vec![&order]).order_summary, "Sell 6 × 12p ›");
}

#[test]
fn inventory_refresh_shows_snapshot_or_loading() {
    crate::test_support::set_headless_platform(false);
    let ui = MainWindow::new().unwrap();
    let mut slice = SellingSlice::default();
    update_fixture_state(&ui, &slice, None, true);
    assert!(ui.get_selling_status().contains("Updating inventory…"));
    assert_eq!(ui.get_selling_page_label(), "Loading inventory…");
    assert_eq!(ui.get_selling_totals(), "Loading inventory…");
    slice.inventory_saved_at = Some(1);
    update_fixture_state(&ui, &slice, None, true);
    assert_eq!(ui.get_selling_page_label(), "Loading items…");
    slice.listings = Listings::Available;
    slice.has_listings = true;
    slice.rows = Arc::from([SellingRow {
        item: CollectionRow {
            id: "fixture".into(),
            name: "Fixture item".into(),
            quantity: 2,
            ..Default::default()
        },
        ..Default::default()
    }]);
    update_fixture_state(&ui, &slice, None, true);
    assert!(ui.get_selling_status().contains("Snapshot from"));
    assert!(
        ui.get_selling_rows()
            .iter()
            .any(|row| row.name == "Fixture item")
    );
    update_fixture(&ui, &slice);
    assert!(ui.get_selling_status().contains("Saved inventory"));
    assert!(!ui.get_selling_status().contains("Updating"));
}
