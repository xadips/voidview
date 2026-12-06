//! Headless Selling controls and unavailable states; the fake backend never uses a network.
use i_slint_backend_testing::{
    ElementHandle, TestingBackend, TestingBackendOptions, mock_elapsed_time,
};
use runtime::Runtime;
use runtime::access::{AccessMode, PersistedSetup, Preferences};
use runtime::collection::CollectionRow;
use runtime::fake::FakeBackend;
use runtime::selling::{Equipped, Listings};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, PhysicalSize};
use std::sync::Arc;
use std::time::{Duration, Instant};
#[cfg(feature = "live-checks")]
use ui::livecheck::{CheckKind, SELLING_CHECKS};
use ui::shell::{Shell, ShellOptions};
use ui::view::Page;

#[track_caller]
fn wait(shell: &Shell, predicate: impl Fn() -> bool) {
    let start = Instant::now();
    while !predicate() {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
        shell.pump();
    }
    shell.pump();
    mock_elapsed_time(Duration::from_millis(10));
}

fn save_snapshot(image: &slint::SharedPixelBuffer<slint::Rgba8Pixel>, name: &str) {
    if std::env::var_os("VOIDVIEW_TEST_SCREENSHOTS").is_none() {
        return;
    }
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-tests");
    std::fs::create_dir_all(&dir).unwrap();
    let file = std::io::BufWriter::new(std::fs::File::create(dir.join(name)).unwrap());
    let mut encoder = png::Encoder::new(file, image.width(), image.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(image.as_bytes())
        .unwrap();
}

#[test]
fn selling_controls_and_unavailable_states_are_visible_headlessly() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_game_rows(vec![CollectionRow {
                id: "/Lotus/Item".into(),
                name: "Item".into(),
                quantity: 2,
                ..Default::default()
            }]),
    );
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Market,
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.show().unwrap();
    assert!(ui.get_selling_currency_art_available());
    wait(&shell, || {
        runtime.snapshot().slices.selling.listings == Listings::Unavailable
    });
    assert!(ui.get_selling_status().contains("Inventory unavailable"));
    assert!(ui.get_selling_status().contains("item data unavailable"));
    ui.invoke_selling_inventory();
    wait(&shell, || {
        runtime.snapshot().slices.selling.inventory_verified
    });
    assert!(ui.get_selling_status().contains("item data unavailable"));
    assert_eq!(ui.get_selling_rows().row_count(), 0);
    ui.invoke_selling_duplicate(true);
    ui.invoke_selling_sort(true);
    ui.invoke_selling_rank(10);
    ui.invoke_selling_price(10);
    ui.invoke_selling_equipped(ui::EquippedFilter::Unequipped);
    wait(&shell, || {
        let s = runtime.snapshot().slices.selling;
        s.query.duplicates_only
            && s.query.highest_platinum
            && s.query.rank == Some(10)
            && s.query.min_platinum == 10
            && s.query.equipped == Equipped::Unequipped
    });
    assert_eq!(ui.get_selling_rank_index(), 11);
    ui.invoke_selling_price(0);
    wait(&shell, || {
        runtime.snapshot().slices.selling.query.min_platinum == 0
    });
    assert_eq!(runtime.snapshot().slices.selling.query.rank, Some(10));
    assert_eq!(
        runtime.snapshot().slices.selling.query.equipped,
        Equipped::Unequipped
    );
    ui.invoke_selling_price(10);
    ui.invoke_selling_equipped(ui::EquippedFilter::Any);
    wait(&shell, || {
        runtime.snapshot().slices.selling.query.equipped == Equipped::Any
    });
    assert_eq!(runtime.snapshot().slices.selling.query.rank, Some(10));
    assert_eq!(runtime.snapshot().slices.selling.query.min_platinum, 10);
    ui.invoke_selling_equipped(ui::EquippedFilter::Unequipped);
    wait(&shell, || {
        runtime.snapshot().slices.selling.query.equipped == Equipped::Unequipped
    });
    ui.invoke_selling_clear_rank();
    wait(&shell, || {
        runtime.snapshot().slices.selling.query.rank.is_none()
    });
    assert_eq!(runtime.snapshot().slices.selling.query.min_platinum, 10);
    ui.invoke_selling_rank(10);
    wait(&shell, || {
        runtime.snapshot().slices.selling.query.rank == Some(10)
    });
    #[cfg(feature = "live-checks")]
    assert_eq!(CheckKind::from_name("selling"), Some(CheckKind::Selling));
    #[cfg(feature = "live-checks")]
    assert_eq!(
        SELLING_CHECKS.iter().map(|c| c.id).collect::<Vec<_>>(),
        [
            "selling_signed_out",
            "selling_duplicates_ranks",
            "selling_tracked_set",
            "selling_layout"
        ]
    );
    // Exercise actual focus and activation, including clearing independently of the direct toggle.
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.window().take_snapshot().unwrap();
    let click = |label: &str| {
        ui.window().take_snapshot().unwrap();
        let item = ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap_or_else(|| panic!("missing {label}"));
        let pos = item.absolute_position();
        let size = item.size();
        assert!(
            size.width > 0.0
                && size.height > 0.0
                && pos.x >= 0.0
                && pos.x + size.width <= 900.0
                && pos.y + size.height <= 560.0,
            "{label}: {pos:?} {size:?}"
        );
        let p = LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0);
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position: p,
            button: PointerEventButton::Left,
        });
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position: p,
            button: PointerEventButton::Left,
        });
    };
    let press = |key: Key| {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    };
    click("Duplicates only");
    press(Key::Return); // pointer toggles off, Enter toggles back on
    wait(&shell, || {
        runtime.snapshot().slices.selling.query.duplicates_only
    });
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Space.into(),
    });
    for _ in 0..3 {
        ui.window().dispatch_event(WindowEvent::KeyPressRepeated {
            text: Key::Space.into(),
        });
    }
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Space.into(),
    });
    wait(&shell, || {
        !runtime.snapshot().slices.selling.query.duplicates_only
    });
    press(Key::Space);
    wait(&shell, || {
        runtime.snapshot().slices.selling.query.duplicates_only
    });
    press(Key::Tab); // Filters follows the direct toggle
    press(Key::Return);
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Rank filter")
            .next()
            .is_some()
    );
    assert!(
        ElementHandle::find_by_accessible_label(
            ui,
            "Active filters: Rank 10 · Min 10p · Unequipped"
        )
        .next()
        .is_some()
    );
    // The compact filter panel must leave the shell controls and results reachable.
    for scale in [1.0, 1.6] {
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
        ui.window().take_snapshot().unwrap();
        for label in [
            "Close",
            "Diagnostics",
            "Selling items. Use arrow keys, Page Up, Page Down, Home and End to scroll",
        ] {
            let item = ElementHandle::find_by_accessible_label(ui, label)
                .next()
                .unwrap_or_else(|| panic!("missing {label}"));
            let pos = item.absolute_position();
            let size = item.size();
            assert!(
                pos.x >= 0.0
                    && pos.y >= 0.0
                    && pos.x + size.width <= 900.0
                    && pos.y + size.height <= 560.0
                    && size.width > 0.0
                    && size.height > 0.0,
                "{label} at {scale}: {pos:?} {size:?}"
            );
        }
    }
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    click("Keep for crafting");
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Rank filter")
            .next()
            .is_none()
    );
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Close crafting options")
            .next()
            .is_some()
    );
    click("Filters");
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Rank filter")
            .next()
            .is_some()
    );
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Close crafting options")
            .next()
            .is_none()
    );
    let retries = std::rc::Rc::new(std::cell::Cell::new(0));
    let retried = retries.clone();
    ui.on_selling_retry_sets(move || retried.set(retried.get() + 1));
    ui.set_selling_category(6);
    ui.window().take_snapshot().unwrap();
    ui.set_selling_can_retry_sets(true);
    ui.set_selling_set_status("Public set data: 1 of 3 checked; 1 unavailable.".into());
    save_snapshot(
        &ui.window().take_snapshot().unwrap(),
        "selling-filters-1.0.png",
    );
    for label in [
        "Rank filter",
        "Minimum platinum",
        "Equipped filter",
        "Clear filters",
        "Retry set data",
    ] {
        let item = ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap();
        let pos = item.absolute_position();
        let size = item.size();
        assert!(
            pos.x >= 0.0
                && pos.x + size.width <= 900.0
                && pos.y >= 0.0
                && pos.y + size.height <= 560.0
                && size.width > 0.0
                && size.height > 0.0,
            "{label}: {pos:?} {size:?}"
        );
    }

    click("Retry set data");
    press(Key::Return);
    assert_eq!(retries.get(), 2);
    for key in [Key::Return, Key::Space] {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        for _ in 0..3 {
            ui.window()
                .dispatch_event(WindowEvent::KeyPressRepeated { text: key.into() });
        }
        assert_eq!(retries.get(), if key == Key::Return { 2 } else { 3 });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    }
    assert_eq!(retries.get(), 4);
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Return.into(),
    });
    click("Filters");
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Return.into(),
    });
    assert_eq!(retries.get(), 4, "losing focus cancels the held press");
    assert!(
        ElementHandle::find_by_accessible_label(
            ui,
            "Active filters: Rank 10 · Min 10p · Unequipped"
        )
        .next()
        .is_some()
    );
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Rank filter")
            .next()
            .is_none()
    );
    click("Filters");
    click("Retry set data");
    assert_eq!(retries.get(), 5);
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Space.into(),
    });
    click("Filters");
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Space.into(),
    });
    assert_eq!(
        retries.get(),
        5,
        "losing focus cancels the held space press"
    );
    click("Filters");
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.6 });
    ui.window().set_size(PhysicalSize::new(1440, 896));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    ui.window().take_snapshot().unwrap();
    ui.set_selling_can_retry_sets(true);
    ui.set_selling_set_status("Public set data: 1 of 3 checked; 1 unavailable.".into());
    save_snapshot(
        &ui.window().take_snapshot().unwrap(),
        "selling-filters-1.6.png",
    );
    for label in [
        "Rank filter",
        "Minimum platinum",
        "Equipped filter",
        "Clear filters",
        "Retry set data",
    ] {
        let item = ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap();
        let pos = item.absolute_position();
        let size = item.size();
        assert!(
            pos.x >= 0.0
                && pos.x + size.width <= 900.0
                && pos.y >= 0.0
                && pos.y + size.height <= 560.0
                && size.width > 0.0
                && size.height > 0.0,
            "{label} at 1.6: {pos:?} {size:?}"
        );
    }
    ui.set_selling_category(0);
    ui.set_selling_can_retry_sets(false);
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    ui.window().take_snapshot().unwrap();
    // Each selection can be reset through its own combo without altering the others.
    click("Rank filter");
    for _ in 0..11 {
        press(Key::UpArrow);
    }
    press(Key::Return);
    wait(&shell, || {
        runtime.snapshot().slices.selling.query.rank.is_none()
    });
    assert_eq!(runtime.snapshot().slices.selling.query.min_platinum, 10);
    assert_eq!(
        runtime.snapshot().slices.selling.query.equipped,
        Equipped::Unequipped
    );
    click("Filters"); // close the panel, then Tab to Clear
    press(Key::Tab);
    press(Key::Return);
    wait(&shell, || {
        let q = runtime.snapshot().slices.selling.query.clone();
        q.rank.is_none()
            && q.min_platinum == 0
            && q.equipped == Equipped::Any
            && q.duplicates_only
            && q.highest_platinum
    });
    click("Filters"); // open, then close it with the keyboard
    press(Key::Return);
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Rank filter")
            .next()
            .is_none()
    );

    click("Overlisted");
    assert_eq!(ui.get_selling_inventory_filters().row_data(0), Some(2));
    click("Safe to list");
    assert_eq!(ui.get_selling_inventory_filters().row_data(0), Some(1));
    click("Clear filters");
    assert_eq!(ui.get_selling_inventory_filters().row_data(0), Some(0));
    ui.hide().unwrap();
    runtime.shutdown();
}

// Public listings and the price cache are both fixtures; the transport rejects every other route.
struct PublicListings;
impl warframe_market::MarketTransport for PublicListings {
    fn send(
        &self,
        request: warframe_market::MarketRequest,
    ) -> Result<warframe_market::MarketResponse, warframe_market::MarketError> {
        if request.method != warframe_market::Method::Get
            || !request.url.ends_with("/v2/items")
            || request.token.is_some()
        {
            return Err(warframe_market::MarketError::Unreachable);
        }
        Ok(warframe_market::MarketResponse {
            status: 200,
            authorization: None,
            body: br#"{"data":[{"id":"mod","slug":"primed_continuity","gameRef":"/Lotus/Upgrades/Mods/Primed","maxRank":10,"i18n":{"en":{"name":"Primed Continuity"}}},{"id":"arcane","slug":"arcane_velocity","gameRef":"/Lotus/Upgrades/Arcanes/Velocity","maxRank":5,"i18n":{"en":{"name":"Arcane Velocity"}}}]}"#.to_vec(),
        })
    }
}

#[test]
fn ranked_duplicates_are_priced_sorted_and_shown_by_the_real_shell() {
    use runtime::collection::Category;
    use warframe_acquisition::PriceTable;
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let prices = PriceTable::from_dump_json(br#"{"Primed Continuity":[{"order_type":"sell","median":12,"mod_rank":0},{"order_type":"sell","median":130,"mod_rank":5}],"Arcane Velocity":[{"order_type":"sell","median":5,"mod_rank":0},{"order_type":"sell","median":180,"mod_rank":5}]}"#, "2026-01-01").unwrap();
    let rows = [
        (
            "Primed Continuity",
            "/Lotus/Upgrades/Mods/Primed",
            Category::Mod,
            None,
            21,
            Some(0),
            10,
        ),
        (
            "Primed Continuity",
            "/Lotus/Upgrades/Mods/Primed",
            Category::Mod,
            Some(5),
            1,
            Some(1),
            10,
        ),
        (
            "Primed Continuity",
            "/Lotus/Upgrades/Mods/Primed",
            Category::Mod,
            Some(2),
            1,
            None,
            10,
        ),
        (
            "Arcane Velocity",
            "/Lotus/Upgrades/Arcanes/Velocity",
            Category::Arcane,
            None,
            1,
            Some(0),
            5,
        ),
        (
            "Arcane Velocity",
            "/Lotus/Upgrades/Arcanes/Velocity",
            Category::Arcane,
            Some(5),
            1,
            Some(1),
            5,
        ),
    ]
    .into_iter()
    .map(
        |(name, id, category, rank, quantity, equipped, max_rank)| CollectionRow {
            id: format!("{}{}", id, rank.map_or(String::new(), |n| format!("#{n}"))),
            name: name.into(),
            quantity,
            rank,
            max_rank: Some(max_rank),
            category: Some(category),
            equipped,
            image_name: Some("cached.png".into()),
            ..Default::default()
        },
    )
    .collect();
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_game_rows(rows)
            .with_cached_prices(prices)
            .with_market_transport(PublicListings),
    );
    let runtime = Runtime::start(fake.backends()).unwrap();
    let art_root = tempfile::tempdir().unwrap();
    let art_paths = platform::paths::Paths::under(art_root.path());
    super::collection::seed_cached_art(&art_paths);
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Market,
            artwork: true,
            paths: Some(art_paths),
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.show().unwrap();
    assert!(ui.get_selling_currency_art_available());
    wait(&shell, || {
        runtime.snapshot().slices.selling.listings == Listings::Available
    });
    ui.invoke_selling_inventory();
    wait(&shell, || {
        runtime.snapshot().slices.selling.inventory_verified
    });
    ui.invoke_selling_duplicate(true);
    ui.invoke_selling_sort(true);
    wait(&shell, || {
        let s = runtime.snapshot().slices.selling;
        s.query.duplicates_only
            && s.query.highest_platinum
            && s.rows.len() == 3
            && ui.get_selling_rows().row_count() == 3
    });
    wait(&shell, || {
        mock_elapsed_time(Duration::from_millis(10));
        ui.get_selling_rows()
            .row_data(0)
            .is_some_and(|card| card.portrait.size().width > 0)
    });
    ui.set_market_show_orders(true);
    shell.pump();
    ui.set_page(Page::Relics.index() as i32);
    shell.pump();
    ui.set_page(Page::Market.index() as i32);
    ui.set_market_show_orders(false);
    wait(&shell, || {
        mock_elapsed_time(Duration::from_millis(10));
        ui.get_selling_rows()
            .row_data(0)
            .is_some_and(|card| card.portrait.size().width > 0)
    });
    let cards = ui.get_selling_rows();
    assert_eq!(cards.row_data(0).unwrap().rank, "0");
    assert_eq!(
        (
            cards.row_data(0).unwrap().name.as_str(),
            cards.row_data(0).unwrap().price.as_str()
        ),
        ("Primed Continuity", "12")
    );
    assert_eq!(
        (
            cards.row_data(1).unwrap().name.as_str(),
            cards.row_data(1).unwrap().price.as_str()
        ),
        ("Arcane Velocity", "5")
    );
    assert_eq!(cards.row_data(2).unwrap().ownership, "Equipped unknown");
    let find = |label: &str| {
        ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap_or_else(|| panic!("missing {label}"))
    };
    if std::env::var_os("VOIDVIEW_TEST_SCREENSHOTS").is_some() {
        for (width, height) in [(900, 560), (1280, 800)] {
            ui.window().set_size(PhysicalSize::new(width, height));
            ui.window().dispatch_event(WindowEvent::Resized {
                size: LogicalSize::new(width as f32, height as f32),
            });
            save_snapshot(
                &ui.window().take_snapshot().unwrap(),
                &format!("selling-duplicates-any-{width}.png"),
            );
        }
    }
    ui.invoke_selling_equipped(ui::EquippedFilter::Unequipped);
    wait(&shell, || ui.get_selling_rows().row_count() == 2);
    ui.window().take_snapshot().unwrap();
    ui.invoke_selling_equipped(ui::EquippedFilter::Equipped);
    wait(&shell, || {
        ui.get_selling_rows().row_count() == 2
            && ui
                .get_selling_rows()
                .row_data(0)
                .is_some_and(|row| row.price == "180")
    });
    let cards = ui.get_selling_rows();
    let first = cards.row_data(0).unwrap();
    assert_eq!(
        (
            first.name.as_str(),
            first.rank.as_str(),
            first.price.as_str(),
            first.ownership.as_str()
        ),
        ("Arcane Velocity", "5", "180", "1 equipped")
    );
    assert_eq!(cards.row_data(1).unwrap().price, "130");
    for (width, height) in [(900, 560), (1280, 800)] {
        ui.window().set_size(PhysicalSize::new(width, height));
        ui.window().dispatch_event(WindowEvent::Resized {
            size: LogicalSize::new(width as f32, height as f32),
        });
        save_snapshot(
            &ui.window().take_snapshot().unwrap(),
            &format!("selling-duplicates-equipped-{width}.png"),
        );
        let row = find(first.accessible_detail.as_str());
        for label in ["Rank 5", "Owned count 1", "180 platinum per copy"] {
            let item = find(label);
            let pos = item.absolute_position();
            let size = item.size();
            let row_pos = row.absolute_position();
            let row_size = row.size();
            assert!(
                pos.x >= row_pos.x
                    && pos.x + size.width <= row_pos.x + row_size.width
                    && pos.y >= row_pos.y
                    && pos.y + size.height <= row_pos.y + row_size.height,
                "{label} must belong to arcane row at {width}: {pos:?} {size:?}"
            );
        }
        for label in ["Refresh item list", "Refresh inventory"] {
            let item = find(label);
            let pos = item.absolute_position();
            let size = item.size();
            assert!(
                size.width > 0.0
                    && size.height > 0.0
                    && pos.x >= 0.0
                    && pos.y >= 0.0
                    && pos.x + size.width <= width as f32
                    && pos.y + size.height <= height as f32,
                "{label} must be visible at {width}: {pos:?} {size:?}"
            );
        }
    }
    ui.hide().unwrap();
    runtime.shutdown();
}
