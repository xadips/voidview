//! Headless Browse/Planner interaction and responsive card layout.
use crate::harness;
use crate::harness::press;
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use runtime::{
    BackendError, Runtime,
    access::{AccessIntent, AccessMode},
    collection::{Category, CollectionRow, InventoryRead, RelicCatalogRead},
    fake::FakeBackend,
};
use slint::{
    ComponentHandle, LogicalSize, Model, PhysicalSize,
    platform::{Key, WindowEvent},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use ui::{
    shell::{Shell, ShellOptions},
    view::Page,
};
use warframe_acquisition::{CatalogLoadSource, RelicRewardIndex};

fn save(ui: &ui::MainWindow, name: &str) {
    if std::env::var_os("VOIDVIEW_TEST_SCREENSHOTS").is_none()
        && std::env::var_os("VOIDVIEW_AGENT_LOG_DIR").is_none()
    {
        return;
    }
    let image = ui.window().take_snapshot().unwrap();
    let directory = std::env::var_os("VOIDVIEW_AGENT_LOG_DIR").map_or_else(
        || {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/test-output/relic-browser")
        },
        std::path::PathBuf::from,
    );
    harness::write_png(&image, &directory.join(format!("{name}.png")));
}

fn assert_filter_value(ui: &ui::MainWindow, label: &str, value: &str) {
    ui.window().take_snapshot().unwrap();
    let filter = ElementHandle::find_by_accessible_label(ui, label)
        .next()
        .unwrap();
    assert_eq!(filter.accessible_value().as_deref(), Some(value));
}

#[test]
fn browser_searches_all_drops_and_preserves_planner_at_minimum_and_wide_sizes() {
    harness::set_headless_platform(false);
    let mut tables = Vec::new();
    for number in 0..30 {
        for (suffix, tier) in [
            ("A", "Intact"),
            ("B", "Exceptional"),
            ("C", "Flawless"),
            ("D", "Radiant"),
        ] {
            let mut rewards =
                vec![serde_json::json!({"item":{"name":format!("Part {number}")},"chance":100})];
            if number == 28 {
                let chances = match tier {
                    "Intact" => [2.0, 11.0, 11.0, 25.33, 25.33, 25.33],
                    "Exceptional" => [4.0, 13.0, 13.0, 23.33, 23.33, 23.33],
                    "Flawless" => [6.0, 17.0, 17.0, 20.0, 20.0, 20.0],
                    _ => [10.0, 20.0, 20.0, 16.67, 16.67, 16.67],
                };
                rewards = [
                    "Part 28",
                    "Dual Kamas Prime Blade",
                    "Citrine Prime Neuroptics Blueprint",
                    "Common A",
                    "Common B",
                    "2X Forma Blueprint",
                ]
                .into_iter()
                .zip(chances)
                .map(|(name, chance)| serde_json::json!({"item":{"name":name},"chance":chance}))
                .collect();
            }
            if number == 27 {
                rewards.extend(
                    (1..7).map(
                        |n| serde_json::json!({"item":{"name":format!("Common 27 item {n}")}}),
                    ),
                );
            }
            if number == 29 {
                rewards.extend(
                    (1..8).map(|n| {
                        let name = if n == 7 {
                            "7X special reward with a deliberately long title that must remain readable when focused".to_owned()
                        } else {
                            format!("{n}X special reward")
                        };
                        serde_json::json!({"item":{"name":name}})
                    }),
                );
            }
            tables.push(serde_json::json!({
                "uniqueName":format!("/Lotus/Types/Game/Projections/{number}{suffix}"),
                "name":format!("Lith {number:02} {tier}"),
                "imageName":"RelicLith.png",
                "missions": if number == 28 {
                    (0..60).map(|i| format!("Void/Node {i} (Capture) · 6.25%")).collect::<Vec<_>>()
                } else { Vec::new() },
                "rewards":rewards
            }));
        }
    }
    let index = RelicRewardIndex::from_wfcd_json(&serde_json::to_vec(&tables).unwrap()).unwrap();
    let backend = Arc::new(
        FakeBackend::new()
            .with_cached_relic_catalog(index.clone(), 10)
            .with_clock(10),
    );
    let runtime = Runtime::start(backend.backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Relics,
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.show().unwrap();
    assert_eq!(ui.get_relic_browse_owned(), 0);
    assert!(!ui.get_relic_browse_ownership_available());
    let deadline = Instant::now() + Duration::from_secs(10);
    while ui.get_relic_browse_cards().row_count() != 24 {
        assert!(Instant::now() < deadline, "relic catalogue did not load");
        std::thread::sleep(Duration::from_millis(5));
        shell.pump();
    }
    assert_eq!(ui.get_relic_view(), 0);
    assert_eq!(
        ui.get_relic_browse_cards().row_data(0).unwrap().name,
        "Lith 00"
    );
    assert!(ui.get_relic_browse_can_next());
    ui.window().take_snapshot().unwrap();
    let search = ElementHandle::find_by_accessible_label(ui, "Search relics or rewards")
        .next()
        .unwrap();
    let position = search.absolute_position();
    let size = search.size();
    let position = slint::LogicalPosition::new(
        position.x + size.width / 2.0,
        position.y + size.height / 2.0,
    );
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: slint::platform::PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: slint::platform::PointerEventButton::Left,
    });
    for ch in "Part 28".chars() {
        ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: ch.to_string().into(),
        });
        ui.window().dispatch_event(WindowEvent::KeyReleased {
            text: ch.to_string().into(),
        });
    }
    assert!(ui.get_relic_browse_search_pending());
    assert_eq!(ui.get_relic_browse_cards().row_count(), 24);
    for _ in 0..7 {
        press(ui, Key::Backspace);
    }
    for ch in "Lith 28".chars() {
        ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: ch.to_string().into(),
        });
        ui.window().dispatch_event(WindowEvent::KeyReleased {
            text: ch.to_string().into(),
        });
    }
    mock_elapsed_time(Duration::from_millis(200));
    assert_eq!(ui.get_relic_browse_search_text(), "Lith 28");
    assert_eq!(
        ui.get_relic_browse_cards().row_data(0).unwrap().name,
        "Lith 28"
    );
    assert!(!ui.get_relic_browse_search_pending());
    for _ in 0..7 {
        press(ui, Key::Backspace);
    }
    mock_elapsed_time(Duration::from_millis(200));
    assert_eq!(ui.get_relic_browse_search_text(), "");
    assert_eq!(ui.get_relic_browse_cards().row_count(), 24);
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: "x".into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
    ui.window()
        .dispatch_event(WindowEvent::KeyReleased { text: "x".into() });
    assert!(ui.get_relic_browse_search_pending());
    ui.invoke_relic_set_view(1);
    mock_elapsed_time(Duration::from_millis(200));
    assert!(!ui.get_relic_browse_search_pending());
    ui.invoke_relic_set_view(0);
    assert_eq!(ui.get_relic_browse_search_text(), "");
    assert_eq!(ui.get_relic_browse_cards().row_count(), 24);
    assert_filter_value(ui, "Browse relic ownership", "All relics");
    assert!(!ui.get_relic_browse_ownership_available());
    backend.script_relic_catalog(Err(BackendError::Unavailable("fixture failure".into())));
    ui.invoke_relic_refresh_data();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !shell.slices().collection.relic_freshness.failed {
        assert!(Instant::now() < deadline, "failed refresh was not reported");
        std::thread::sleep(Duration::from_millis(5));
        shell.pump();
    }
    assert_eq!(ui.get_relic_browse_cards().row_count(), 24);
    assert!(
        ui.get_relic_browse_status()
            .contains("using last validated catalogue")
    );
    assert!(!ui.get_relic_browse_status().contains("fixture failure"));
    let revision = ui.get_relic_browse_scroll_revision();
    ui.window().take_snapshot().unwrap();
    let next = ElementHandle::find_by_accessible_label(ui, "Next Relic Browse page")
        .next()
        .unwrap();
    let next_position = next.absolute_position();
    let next_point = slint::LogicalPosition::new(next_position.x + 20.0, next_position.y + 10.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: next_point,
        button: slint::platform::PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: next_point,
        button: slint::platform::PointerEventButton::Left,
    });
    assert_ne!(ui.get_relic_browse_scroll_revision(), revision);
    assert_eq!(
        ui.get_relic_browse_page_label(),
        "25–30 of 30 · Page 2 of 2"
    );
    assert_eq!(
        ui.get_relic_browse_page_label(),
        "25–30 of 30 · Page 2 of 2"
    );
    assert!(!ui.get_relic_browse_can_next());
    assert_eq!(
        ui.get_relic_browse_cards().row_data(5).unwrap().name,
        "Lith 29"
    );
    ui.invoke_relic_browse_set_owned(1);
    assert_filter_value(ui, "Browse relic ownership", "All relics");
    assert_eq!(
        ui.get_relic_browse_page_label(),
        "25–30 of 30 · Page 2 of 2"
    );
    assert!(
        ui.get_relic_browse_status()
            .contains("Ownership unavailable")
    );
    ui.invoke_relic_browse_search("no matching relic".into());
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(ui, "No relics match this search.")
            .next()
            .is_some()
    );
    ElementHandle::find_by_accessible_label(ui, "CLEAR SEARCH")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    assert_eq!(ui.get_relic_browse_search_text(), "");
    assert_eq!(ui.get_relic_browse_cards().row_count(), 24);
    ui.invoke_relic_browse_search("Common".into());
    assert_eq!(ui.get_relic_browse_cards().row_count(), 2);
    let odd_card = ui.get_relic_browse_cards().row_data(0).unwrap();
    let other_card = ui.get_relic_browse_cards().row_data(1).unwrap();
    assert_eq!(odd_card.rewards.row_count(), 7);
    assert_eq!(other_card.rewards.row_count(), 6);
    ui.window().set_size(PhysicalSize::new(900, 850));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 850.0),
    });
    ui.window().take_snapshot().unwrap();
    let odd_element =
        ElementHandle::find_by_accessible_label(ui, odd_card.accessible_detail.as_str())
            .next()
            .unwrap();
    let odd_tiles = odd_element
        .query_descendants()
        .match_id("RewardTile::root")
        .find_all();
    assert_eq!(odd_tiles.len(), 7);
    let first = odd_tiles[0].absolute_position();
    let last = odd_tiles[6].absolute_position();
    assert!((first.x - last.x).abs() < 1.0 && first.y < last.y);
    assert!((odd_tiles[0].size().width - odd_tiles[6].size().width).abs() < 1.0);
    ui.set_density_preference(2);
    ui.window().take_snapshot().unwrap();
    let odd_element =
        ElementHandle::find_by_accessible_label(ui, odd_card.accessible_detail.as_str())
            .next()
            .unwrap();
    let odd_tiles = odd_element
        .query_descendants()
        .match_id("RewardTile::root")
        .find_all();
    assert_eq!(odd_tiles.len(), 7, "no interactive empty reward slot");
    assert!((odd_tiles[0].absolute_position().x - odd_tiles[6].absolute_position().x).abs() < 1.0);
    for (scale, densities) in [(1.0, &[0, 2][..]), (1.6, &[1][..])] {
        ui.window().dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        ui.window().set_size(PhysicalSize::new(
            (900.0 * scale) as u32,
            (560.0 * scale) as u32,
        ));
        ui.window().dispatch_event(WindowEvent::Resized {
            size: LogicalSize::new(900.0, 560.0),
        });
        for &density in densities {
            ui.set_density_preference(density);
            ui.window().take_snapshot().unwrap();
            let first =
                ElementHandle::find_by_accessible_label(ui, odd_card.accessible_detail.as_str())
                    .next()
                    .unwrap();
            let card_pos = first.absolute_position();
            let tiles = first
                .query_descendants()
                .match_id("RewardTile::root")
                .find_all();
            assert!(tiles.len() >= 2);
            let left = tiles[0].absolute_position();
            let right = tiles[1].absolute_position();
            assert!(left.x < right.x && (left.y - right.y).abs() < 1.0);
            assert!(right.x + tiles[1].size().width <= card_pos.x + first.size().width + 0.01);
            if scale == 1.0 {
                save(ui, &format!("relic-browser-900-density-{density}"));
            }
        }
    }
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    ui.set_density_preference(0);
    ui.invoke_relic_browse_search("Lith 28".into());
    let card = ui.get_relic_browse_cards().row_data(0).unwrap();
    assert_eq!(card.rewards.row_count(), 6);
    assert_eq!(
        card.rewards
            .iter()
            .map(|reward| reward.rarity_code)
            .collect::<Vec<_>>(),
        [1, 1, 1, 2, 2, 3]
    );
    ui.window().take_snapshot().unwrap();
    let card_element = ElementHandle::find_by_accessible_label(ui, card.accessible_detail.as_str())
        .next()
        .unwrap();
    let tiles = card_element
        .query_descendants()
        .match_id("RewardTile::root")
        .find_all();
    assert_eq!(tiles.len(), 6);
    for row in tiles.as_chunks::<2>().0 {
        let left = row[0].absolute_position();
        let right = row[1].absolute_position();
        assert!(left.x < right.x && (left.y - right.y).abs() < 1.0);
    }
    for reward in card.rewards.iter().take(2) {
        assert!(
            ElementHandle::find_by_accessible_label(ui, reward.name.as_str())
                .next()
                .is_some(),
            "every reward name is present at rest"
        );
    }
    save(ui, "relic-browser-six-drops-900");
    ui.window().set_size(PhysicalSize::new(1500, 850));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(1500.0, 850.0),
    });
    let snapshot = ui.window().take_snapshot().unwrap();
    let card_element = ElementHandle::find_by_accessible_label(ui, card.accessible_detail.as_str())
        .next()
        .unwrap();
    let tiles = card_element
        .query_descendants()
        .match_id("RewardTile::root")
        .find_all();
    assert_eq!(tiles.len(), 6);
    for row in tiles.as_chunks::<2>().0 {
        let left = row[0].absolute_position();
        let right = row[1].absolute_position();
        assert!(left.x < right.x && (left.y - right.y).abs() < 1.0);
    }
    for name in [
        "Dual Kamas Prime Blade",
        "Citrine Prime Neuroptics Blueprint",
    ] {
        let label = ElementHandle::find_by_accessible_label(ui, name)
            .next()
            .unwrap();
        let text = label.query_descendants().match_id("Label::t").find_all();
        assert_eq!(text.len(), 1);
        if name == "Citrine Prime Neuroptics Blueprint" {
            assert!(text[0].size().height > 20.0, "long name wraps");
        }
        assert!(text[0].size().height <= label.size().height, "{name} fits");
    }
    harness::click(ui, "Show relic sources for Lith 28");
    ui.window().take_snapshot().unwrap();
    let sources = ElementHandle::find_by_accessible_label(
        ui,
        "Relic sources for Lith 28. Use arrow keys, Page Up, Page Down, Home and End to scroll",
    )
    .next()
    .expect("expanded sources are keyboard scrollable");
    assert!(sources.size().height <= 140.0);
    assert_eq!(
        ElementHandle::find_by_accessible_label(ui, "2X Forma Blueprint, Common · 25.33% Intact")
            .count(),
        1
    );
    harness::click(ui, "Hide relic sources for Lith 28");
    ui.window().take_snapshot().unwrap();
    save(ui, "relic-browser-six-drops-1500");
    for (index, expected) in [
        (0, [182, 129, 89]),
        (3, [171, 180, 193]),
        (5, [216, 176, 74]),
    ] {
        let position = tiles[index].absolute_position();
        let offset = (((position.y + 39.0) as usize * snapshot.width() as usize)
            + (position.x + 6.0) as usize)
            * 4;
        assert_eq!(
            &snapshot.as_bytes()[offset..offset + 3],
            &expected,
            "rarity swatch {index}"
        );
    }
    let rich_height = card_element.size().height;
    let rich_tile_height = tiles[0].size().height;
    ui.set_density_preference(2);
    let compact_image = ui.window().take_snapshot().unwrap();
    let compact_card = ElementHandle::find_by_accessible_label(ui, card.accessible_detail.as_str())
        .next()
        .unwrap();
    let compact_tiles = compact_card
        .query_descendants()
        .match_id("RewardTile::root")
        .find_all();
    assert_eq!(compact_tiles.len(), 6);
    assert!(
        ElementHandle::find_by_accessible_label(ui, "2X Forma Blueprint, Common · 25.33% Intact")
            .next()
            .is_some(),
        "compact accessibility keeps reward quantity and rarity"
    );
    assert!(
        compact_card.size().height < rich_height,
        "compact card is shorter"
    );
    assert!(
        compact_tiles[0].size().height < rich_tile_height,
        "compact row is shorter"
    );
    for (index, expected) in [
        (0, [182, 129, 89]),
        (3, [171, 180, 193]),
        (5, [216, 176, 74]),
    ] {
        let reward = card.rewards.row_data(index).unwrap();
        let name = ElementHandle::find_by_accessible_label(ui, reward.name.as_str())
            .next()
            .unwrap();
        let p = name.absolute_position();
        let tile = compact_tiles[index].absolute_position();
        if reward.name == "Citrine Prime Neuroptics Blueprint" {
            assert!(
                name.size().height > 20.0 && name.size().height < 40.0,
                "compact name wraps within two lines"
            );
        }
        assert!(
            (p.x - tile.x - 8.0).abs() < 1.0,
            "name uses the art-free row width"
        );
        let offset = (((p.y + name.size().height + 3.0) as usize * compact_image.width() as usize)
            + (p.x + 2.0) as usize)
            * 4;
        assert_eq!(
            &compact_image.as_bytes()[offset..offset + 3],
            &expected,
            "compact rarity underline {index}"
        );
    }
    let height_before_art = compact_card.size().height;
    card.rewards.row_data(0).unwrap().artwork.set_row_data(
        0,
        ui::RelicBrowseArtwork {
            image: slint::Image::from_rgba8(slint::SharedPixelBuffer::new(1, 1)),
            has_image: true,
        },
    );
    ui.window().take_snapshot().unwrap();
    assert_eq!(
        compact_card.size().height,
        height_before_art,
        "late artwork does not reflow compact rows"
    );
    save(ui, "relic-compact-six-drops-1500");
    ui.invoke_relic_browse_search("Part 28".into());
    ui.window().take_snapshot().unwrap();
    let exact = ui
        .get_relic_browse_cards()
        .row_data(0)
        .unwrap()
        .rewards
        .row_data(0)
        .unwrap();
    let label = format!("{}, {}, Exact match", exact.name, exact.rarity);
    let tile = ElementHandle::find_by_accessible_label(ui, &label)
        .next()
        .expect("compact exact match is accessible");
    let p = tile.absolute_position();
    let point = slint::LogicalPosition::new(p.x + 10.0, p.y + 10.0);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position: point });
    ui.window().take_snapshot().unwrap();
    let detail = format!("{} · {} · Exact match", exact.name, exact.rarity);
    assert!(
        ElementHandle::find_by_accessible_label(ui, &detail)
            .next()
            .is_some(),
        "compact hover names rarity and match"
    );
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: point,
        button: slint::platform::PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: point,
        button: slint::platform::PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(10.0, 10.0),
    });
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(ui, &detail)
            .next()
            .is_some(),
        "focused compact reward retains full detail"
    );
    press(ui, Key::Tab);
    ui.window().take_snapshot().unwrap();
    let next = ui
        .get_relic_browse_cards()
        .row_data(0)
        .unwrap()
        .rewards
        .row_data(1)
        .unwrap();
    let next_detail = format!("{} · {}", next.name, next.rarity);
    assert!(
        ElementHandle::find_by_accessible_label(ui, &next_detail)
            .next()
            .is_some(),
        "Tab reaches the next compact reward and names its rarity"
    );
    ui.set_density_preference(0);
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(ui, &next_detail)
            .next()
            .is_some(),
        "focused detail survives returning to Auto"
    );
    ui.invoke_relic_browse_search("Lith 28".into());
    ui.set_density_preference(0);
    ui.window().take_snapshot().unwrap();
    let restored = ElementHandle::find_by_accessible_label(ui, card.accessible_detail.as_str())
        .next()
        .unwrap();
    assert!(
        (restored.size().height - rich_height).abs() < 1.0,
        "Auto restores rich layout immediately"
    );
    ui.set_density_preference(1);
    ui.window().take_snapshot().unwrap();
    let spacious_name = ElementHandle::find_by_accessible_label(
        ui,
        card.rewards.row_data(0).unwrap().name.as_str(),
    )
    .next()
    .unwrap();
    let spacious_card =
        ElementHandle::find_by_accessible_label(ui, card.accessible_detail.as_str())
            .next()
            .unwrap();
    let spacious_tile = spacious_card
        .query_descendants()
        .match_id("RewardTile::root")
        .find_all()
        .remove(0);
    assert!(
        (spacious_name.absolute_position().x - spacious_tile.absolute_position().x - 40.0).abs()
            < 1.0,
        "Spacious restores artwork gutter"
    );
    ui.set_density_preference(0);
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    ui.invoke_relic_browse_search("  7x SPECIAL ".into());
    assert_eq!(ui.get_relic_browse_page_label(), "1 relic");
    let card = ui.get_relic_browse_cards().row_data(0).unwrap();
    assert_eq!(card.name, "Lith 29");
    assert!(
        card.rewards
            .iter()
            .any(|reward| reward.name.starts_with("7X special reward"))
    );
    assert_eq!(card.rewards.row_count(), 8);
    assert_eq!(card.ownership, "Owned unknown");
    assert_eq!(card.rewards.row_data(0).unwrap().match_kind, 1);
    assert!(ui.get_relic_browse_status().starts_with("1 relic ·"));

    for (width, height, scale) in [(900, 560, 1.0), (900, 560, 1.6), (1500, 850, 1.0)] {
        ui.window().dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        ui.window().set_size(PhysicalSize::new(
            (width as f32 * scale) as u32,
            (height as f32 * scale) as u32,
        ));
        ui.window().dispatch_event(WindowEvent::Resized {
            size: LogicalSize::new(width as f32, height as f32),
        });
        mock_elapsed_time(Duration::from_millis(50));
        let image = ui.window().take_snapshot().unwrap();

        let match_text = card.rewards.row_data(0).unwrap().name;
        let match_label = ElementHandle::find_by_accessible_label(ui, match_text.as_str())
            .next()
            .expect("matching reward is named without hover or focus");
        if width == 1500 {
            assert!(
                match_label.size().height > 20.0,
                "long reward wraps in a narrow card"
            );
            let text = match_label
                .query_descendants()
                .match_id("Label::t")
                .find_all();
            assert_eq!(text.len(), 1);
            assert!(
                text[0].size().height <= match_label.size().height,
                "the full name fits"
            );
        }
        assert!(match_label.absolute_position().x + match_label.size().width <= width as f32);
        assert!(
            ElementHandle::find_by_accessible_label(ui, "Rarity unknown · Match")
                .next()
                .is_some()
        );

        let filter = ElementHandle::find_by_accessible_label(ui, "Browse relic ownership")
            .next()
            .unwrap();
        let position = filter.absolute_position();
        let size = filter.size();
        assert!(position.x >= 0.0 && position.x + size.width <= width as f32);
        assert!(position.y >= 0.0 && position.y + size.height <= height as f32);
        let element = ElementHandle::find_by_accessible_label(ui, card.accessible_detail.as_str())
            .next()
            .unwrap();
        assert!(
            element.absolute_position().y < 260.0,
            "a filtered card stays near the toolbar at width {width}: {:?}",
            element.absolute_position()
        );
        let tiles = element
            .query_descendants()
            .match_id("RewardTile::root")
            .find_all();
        assert!(tiles.len() >= 2, "visible rewards are rendered");
        for row in tiles.as_chunks::<2>().0 {
            let left = row[0].absolute_position();
            let right = row[1].absolute_position();
            assert!(left.x < right.x && (left.y - right.y).abs() < 1.0);
        }
        if width == 900 && scale == 1.0 {
            let first_position = tiles[0].absolute_position();
            let offset = (((first_position.y + 39.0) as usize * image.width() as usize)
                + (first_position.x + 6.0) as usize)
                * 4;
            assert_eq!(
                &image.as_bytes()[offset..offset + 3],
                &[107, 112, 121],
                "unknown rarity uses a neutral swatch"
            );
            let point =
                slint::LogicalPosition::new(first_position.x + 20.0, first_position.y + 20.0);
            ui.window()
                .dispatch_event(WindowEvent::PointerMoved { position: point });
            ui.window().take_snapshot().unwrap();
            assert!(
                ElementHandle::find_by_accessible_label(ui, "7X special reward with a deliberately long title that must remain readable when focused · Rarity unknown")
                    .next()
                    .is_some(),
                "hover shows the reward"
            );
            ui.window().dispatch_event(WindowEvent::PointerPressed {
                position: point,
                button: slint::platform::PointerEventButton::Left,
            });
            ui.window().dispatch_event(WindowEvent::PointerReleased {
                position: point,
                button: slint::platform::PointerEventButton::Left,
            });
            ui.window().dispatch_event(WindowEvent::PointerMoved {
                position: slint::LogicalPosition::new(20.0, 20.0),
            });
            for _ in 0..6 {
                press(ui, Key::Tab);
            }
            ui.window().take_snapshot().unwrap();
            let detail = "6X special reward · Rarity unknown";
            let detail_element = ElementHandle::find_by_accessible_label(ui, detail)
                .next()
                .expect("focused reward remains readable");
            assert!(
                detail_element.absolute_position().y >= 0.0
                    && detail_element.absolute_position().y + detail_element.size().height
                        <= height as f32
            );
            let focused =
                ElementHandle::find_by_accessible_label(ui, "6X special reward, Rarity unknown")
                    .next()
                    .unwrap();
            let viewport = ElementHandle::find_by_accessible_label(
                ui,
                "Relic catalogue. Use arrow keys, Page Up, Page Down, Home and End to scroll",
            )
            .next()
            .unwrap();
            assert!(
                focused.absolute_position().y >= viewport.absolute_position().y
                    && focused.absolute_position().y + focused.size().height
                        <= viewport.absolute_position().y + viewport.size().height,
                "focus reveals a tile below the viewport: {:?}",
                focused.absolute_position()
            );
            let reward = card.rewards.row_data(6).unwrap();
            let image = slint::Image::from_rgba8(slint::SharedPixelBuffer::new(1, 1));
            reward.artwork.set_row_data(
                0,
                ui::RelicBrowseArtwork {
                    image,
                    has_image: true,
                },
            );
            ui.window().take_snapshot().unwrap();
            assert!(
                ElementHandle::find_by_accessible_label(ui, detail)
                    .next()
                    .is_some(),
                "late artwork preserves focus"
            );
            save(ui, "relic-browser-focus-eight-drops-900");
            press(ui, Key::Tab);
            ui.window().take_snapshot().unwrap();
            let last = ElementHandle::find_by_accessible_label(
                ui,
                "Part 29, Rarity unknown · 100.00% Intact",
            )
            .next()
            .expect("last reward is reachable by keyboard");
            assert!(
                last.absolute_position().y >= viewport.absolute_position().y
                    && last.absolute_position().y + last.size().height
                        <= viewport.absolute_position().y + viewport.size().height
            );
            ui.invoke_relic_browse_search("Lith 28".into());
            ui.window().take_snapshot().unwrap();
            assert!(
                ElementHandle::find_by_accessible_label(ui, detail)
                    .next()
                    .is_none(),
                "old detail is cleared when results change"
            );
            ui.invoke_relic_browse_search("  7x SPECIAL ".into());
        }
        let _ = image;
        save(ui, &format!("relic-browser-{width}-{scale}"));
    }

    ui.invoke_relic_browse_search("PART 28".into());
    let exact = ui.get_relic_browse_cards().row_data(0).unwrap();
    assert_eq!(exact.rewards.row_data(0).unwrap().match_kind, 2);
    assert_eq!(exact.rewards.row_data(0).unwrap().name, "Part 28");
    ui.invoke_relic_browse_search("art 28".into());
    let partial = ui
        .get_relic_browse_cards()
        .iter()
        .find(|card| card.name == "Lith 28")
        .unwrap();
    assert_eq!(partial.rewards.row_data(0).unwrap().match_kind, 1);
    ui.invoke_relic_browse_search("Lith 28".into());
    assert!(
        ui.get_relic_browse_cards()
            .row_data(0)
            .unwrap()
            .rewards
            .iter()
            .all(|reward| reward.match_kind == 0)
    );
    ui.invoke_relic_browse_search("special reward".into());
    let multiple = ui.get_relic_browse_cards().row_data(0).unwrap();
    assert_eq!(
        multiple
            .rewards
            .iter()
            .filter(|reward| reward.match_kind == 1)
            .count(),
        7
    );
    ui.invoke_relic_browse_search("1x special reward".into());
    let exact = ui.get_relic_browse_cards().row_data(0).unwrap();
    assert_eq!(exact.rewards.row_data(0).unwrap().name, "1X special reward");
    assert_eq!(exact.rewards.row_data(0).unwrap().match_kind, 2);
    assert_eq!(
        exact
            .rewards
            .iter()
            .filter(|reward| reward.match_kind > 0)
            .count(),
        1
    );

    ui.invoke_relic_browse_search("Lith 2".into());
    let three: Vec<_> = ui
        .get_relic_browse_cards()
        .iter()
        .skip(7)
        .take(3)
        .map(|mut card| {
            let rewards: Vec<_> = card.rewards.iter().take(2).collect();
            card.rewards = slint::ModelRc::new(slint::VecModel::from(rewards));
            card
        })
        .collect();
    assert_eq!(three.len(), 3);
    ui.set_relic_browse_cards(slint::ModelRc::new(slint::VecModel::from(three.clone())));
    for (width, height, scale, densities) in [
        (900, 850, 1.0, &[0, 2][..]),
        (900, 850, 1.6, &[1, 2][..]),
        (1200, 850, 1.0, &[0, 2][..]),
        (1600, 850, 1.0, &[1][..]),
    ] {
        ui.window().dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        ui.window().set_size(PhysicalSize::new(
            (width as f32 * scale) as u32,
            (height as f32 * scale) as u32,
        ));
        ui.window().dispatch_event(WindowEvent::Resized {
            size: LogicalSize::new(width as f32, height as f32),
        });
        for &density in densities {
            ui.set_density_preference(density);
            ui.window().take_snapshot().unwrap();
            let cards: Vec<_> = three
                .iter()
                .map(|card| {
                    ElementHandle::find_by_accessible_label(ui, card.accessible_detail.as_str())
                        .next()
                        .unwrap()
                })
                .collect();
            let first = cards[0].absolute_position();
            let second = cards[1].absolute_position();
            let third = cards[2].absolute_position();
            let expected = match (width, density) {
                (900, 2) => 2,
                (900, _) => 1,
                (1200, 2) => 3,
                (1200, _) => 2,
                _ => 3,
            };
            match expected {
                1 => assert!(
                    (first.x - second.x).abs() < 1.0 && first.y < second.y && second.y < third.y
                ),
                2 => assert!(
                    first.x < second.x
                        && (first.y - second.y).abs() < 1.0
                        && (first.x - third.x).abs() < 1.0
                        && first.y < third.y
                ),
                3 => assert!(
                    first.x < second.x && second.x < third.x && (first.y - third.y).abs() < 1.0
                ),
                _ => unreachable!(),
            }
            for card in &cards {
                let tiles = card
                    .query_descendants()
                    .match_id("RewardTile::root")
                    .find_all();
                assert_eq!(tiles.len(), 2);
                let left = tiles[0].absolute_position();
                let right = tiles[1].absolute_position();
                assert!(left.x < right.x && (left.y - right.y).abs() < 1.0);
                assert!(
                    right.x + tiles[1].size().width
                        <= card.absolute_position().x + card.size().width + 0.01
                );
            }
            if scale == 1.0 {
                save(ui, &format!("relic-adaptive-{width}-density-{density}"));
            }
        }
    }
    ui.invoke_relic_browse_search("".into());
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    ui.window().set_size(PhysicalSize::new(1500, 850));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(1500.0, 850.0),
    });
    ui.window().take_snapshot().unwrap();
    save(ui, "relic-browser-unfiltered-1500");
    let positions: Vec<_> = (0..3)
        .map(|i| {
            let card = ui.get_relic_browse_cards().row_data(i).unwrap();
            ElementHandle::find_by_accessible_label(ui, card.accessible_detail.as_str())
                .next()
                .unwrap()
                .absolute_position()
        })
        .collect();
    assert!(positions[0].x < positions[1].x && positions[1].x < positions[2].x);
    assert!((positions[0].y - positions[2].y).abs() < 1.0);

    let first = ui.get_relic_browse_cards().row_data(0).unwrap();
    let first_element =
        ElementHandle::find_by_accessible_label(ui, first.accessible_detail.as_str())
            .next()
            .unwrap();
    let thumb = ElementHandle::find_by_element_id(ui, "VerticalScrollBar::thumb")
        .next()
        .expect("overflow shows a scrollbar");
    let thumb_position = thumb.absolute_position();
    let thumb_size = thumb.size();
    let start = slint::LogicalPosition::new(
        thumb_position.x + thumb_size.width / 2.0,
        thumb_position.y + thumb_size.height / 2.0,
    );
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: start,
        button: slint::platform::PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerMoved {
        position: slint::LogicalPosition::new(start.x, start.y + 80.0),
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: slint::LogicalPosition::new(start.x, start.y + 80.0),
        button: slint::platform::PointerEventButton::Left,
    });
    ui.window().take_snapshot().unwrap();
    assert!(
        first_element.absolute_position().y < positions[0].y,
        "drag scrolls the catalogue"
    );
    ui.invoke_relic_browse_search("".into());
    ui.window().take_snapshot().unwrap();
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: slint::LogicalPosition::new(600.0, 450.0),
        delta_x: 0.0,
        delta_y: -240.0,
    });
    ui.window().take_snapshot().unwrap();
    let moved = first_element.absolute_position();
    assert!(moved.y < positions[0].y, "wheel scrolls the catalogue");
    ui.invoke_relic_browse_search("Lith 0".into());
    ui.window().take_snapshot().unwrap();
    let first = ui.get_relic_browse_cards().row_data(0).unwrap();
    let reset = ElementHandle::find_by_accessible_label(ui, first.accessible_detail.as_str())
        .next()
        .unwrap()
        .absolute_position();
    assert!(
        (reset.y - positions[0].y).abs() < 1.0,
        "search restores the top of the grid: before {:?}, moved {:?}, reset {:?}",
        positions[0],
        moved,
        reset
    );

    ElementHandle::find_by_accessible_label(ui, "Planner")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    assert_eq!(ui.get_relic_view(), 1);
    assert_eq!(ui.get_relic_owned(), 0);
    assert_filter_value(ui, "Relic ownership", "All relics");
    ui.invoke_relic_set_owned(0);
    assert_filter_value(ui, "Relic ownership", "All relics");
    ui.invoke_relic_set_players(3);
    ui.invoke_relic_set_era(1);
    press(ui, Key::LeftArrow);
    assert_eq!(ui.get_relic_view(), 0);
    assert_eq!(ui.get_relic_browse_owned(), 0);
    assert_filter_value(ui, "Browse relic ownership", "All relics");
    press(ui, Key::RightArrow);
    assert_eq!(ui.get_relic_view(), 1);
    assert_eq!(ui.get_relic_players(), 3);
    assert_eq!(ui.get_relic_era(), 1);
    assert_filter_value(ui, "Relic ownership", "All relics");
    ui.invoke_relic_set_owned(1);
    assert_filter_value(ui, "Relic ownership", "All relics");
    ui.invoke_relic_set_owned(0);
    assert_filter_value(ui, "Relic ownership", "All relics");

    ui.invoke_relic_set_view(0);
    ui.invoke_relic_browse_search("Lith 29".into());
    let (_, facts) = warframe_acquisition::InventoryJsonDecoder::default()
        .decode_with_facts(
            br#"{
            "LastInventorySync":1,
            "MiscItems":[{"ItemType":"/Lotus/Types/Game/Projections/29A","ItemCount":2}]
        }"#,
        )
        .unwrap();
    backend.set_game_read(InventoryRead {
        rows: vec![CollectionRow {
            id: "/Lotus/Types/Game/Projections/29A".into(),
            quantity: 2,
            category: Some(Category::Relic),
            ..Default::default()
        }],
        facts: Some(facts),
        ..Default::default()
    });
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Full));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !shell.slices().collection.ownership_verified {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        shell.pump();
    }
    ui.invoke_relic_refresh_inventory();
    let deadline = Instant::now() + Duration::from_secs(10);
    while ui.get_relic_browse_cards().row_data(0).unwrap().ownership != "Owned 2" {
        assert!(
            Instant::now() < deadline,
            "live relic counts did not arrive"
        );
        std::thread::sleep(Duration::from_millis(5));
        shell.pump();
    }
    ui.invoke_relic_browse_search("".into());
    ui.invoke_relic_browse_set_owned(1);
    assert_eq!(ui.get_relic_browse_cards().row_count(), 1);
    assert_eq!(
        ui.get_relic_browse_cards().row_data(0).unwrap().name,
        "Lith 29"
    );
    ui.invoke_relic_browse_search("Part 28".into());
    assert_eq!(ui.get_relic_browse_cards().row_count(), 0);
    ui.invoke_relic_browse_set_owned(0);
    assert_eq!(ui.get_relic_browse_cards().row_count(), 1);
    assert_eq!(
        ui.get_relic_browse_cards().row_data(0).unwrap().name,
        "Lith 28"
    );
    ui.invoke_relic_browse_search("Lith 29".into());
    ui.invoke_relic_browse_set_owned(1);
    ui.invoke_relic_set_view(1);
    ui.invoke_relic_next();
    assert!(
        ui.get_relic_rows()
            .iter()
            .any(|row| row.intact_owned.contains("2"))
    );
    ui.set_page(Page::Collection.index() as i32);
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    let deadline = Instant::now() + Duration::from_secs(10);
    while shell.slices().collection.relic_holdings.is_some() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        shell.pump();
    }
    assert_eq!(ui.get_relic_browse_cards().row_count(), 1);
    assert_eq!(ui.get_relic_browse_owned(), 0);
    ui.set_page(Page::Relics.index() as i32);
    ui.invoke_page_changed(Page::Relics.index() as i32);
    ui.invoke_relic_set_view(0);
    assert_eq!(
        ui.get_relic_browse_cards().row_data(0).unwrap().ownership,
        "Owned unknown"
    );
    assert!(
        ui.get_relic_rows()
            .iter()
            .all(|row| row.status.contains("Owned unknown"))
    );
    let (_, facts) = warframe_acquisition::InventoryJsonDecoder::default()
        .decode_with_facts(
            br#"{"LastInventorySync":1,"MiscItems":[
                {"ItemType":"/Lotus/Types/Items/MiscItems/OrokinCell","ItemCount":2}
            ]}"#,
        )
        .unwrap();
    backend.set_game_read(InventoryRead {
        rows: vec![CollectionRow {
            id: "/Lotus/Types/Items/MiscItems/OrokinCell".into(),
            quantity: 2,
            category: Some(Category::Resource),
            ..Default::default()
        }],
        facts: Some(facts),
        ..Default::default()
    });
    ui.invoke_relic_browse_search("".into());
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Full));
    let deadline = Instant::now() + Duration::from_secs(10);
    // The holdings above are withdrawn before the Companion mode is published, so the mode can
    // still read as the old Full here. Reads are accepted once ownership is verified again.
    while !shell.slices().collection.ownership_verified {
        assert!(Instant::now() < deadline, "Full access was not restored");
        std::thread::sleep(Duration::from_millis(5));
        shell.pump();
    }
    ui.invoke_relic_refresh_inventory();
    while !ui.get_relic_browse_ownership_available() {
        assert!(
            Instant::now() < deadline,
            "verified empty holdings did not arrive"
        );
        std::thread::sleep(Duration::from_millis(5));
        shell.pump();
    }
    assert_eq!(ui.get_relic_browse_owned(), 1);
    assert_eq!(ui.get_relic_browse_cards().row_count(), 0);
    assert!(ui.get_relic_browse_status().starts_with("0 owned relics"));
    ui.hide().unwrap();
    runtime.shutdown();

    let cold = Arc::new(FakeBackend::new().with_item_data().with_clock(10));
    let runtime = Runtime::start(cold.backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Relics,
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.show().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while ui.get_relic_browse_catalogue_loading() {
        assert!(
            Instant::now() < deadline,
            "initial empty catalogue refresh did not settle"
        );
        std::thread::sleep(Duration::from_millis(5));
        shell.pump();
    }
    assert_eq!(ui.get_relic_browse_owned(), 0);
    assert!(!ui.get_relic_browse_catalogue_available());
    assert!(!ui.get_relic_browse_status().starts_with("0 relics"));
    let load = ElementHandle::find_by_accessible_label(ui, "Load relic catalogue")
        .next()
        .expect("single public catalogue load action");
    assert_eq!(load.accessible_enabled(), Some(true));
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Refresh inventory")
            .next()
            .is_none()
    );
    cold.script_relic_catalog(Ok(RelicCatalogRead {
        index: Arc::new(index),
        source: CatalogLoadSource::Network,
        fetched_unix: 10,
        snapshot_date: None,
        requires_refresh: false,
    }));
    load.invoke_accessible_default_action();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ui.get_relic_browse_catalogue_available() {
        assert!(
            Instant::now() < deadline,
            "catalogue load action did not load fixtures"
        );
        std::thread::sleep(Duration::from_millis(5));
        shell.pump();
    }
    assert_eq!(ui.get_relic_browse_cards().row_count(), 24);
    assert_eq!(ui.get_relic_browse_owned(), 0);
    ui.hide().unwrap();
    runtime.shutdown();
}
