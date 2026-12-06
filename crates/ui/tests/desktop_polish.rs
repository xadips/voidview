//! Software-rendered dashboard snapshots with fixture data.
use std::sync::Arc;

use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
use runtime::worldstate::WorldstateSlice;
use slint::{ComponentHandle, Model, ModelRc, PhysicalSize, VecModel};
use ui::view::{Page, ViewContext, pages};

fn save(ui: &ui::MainWindow, name: &str, width: u32, height: u32) {
    ui.window().set_size(PhysicalSize::new(width, height));
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::Resized {
            size: slint::LogicalSize::new(width as f32, height as f32),
        });
    let image = ui.window().take_snapshot().unwrap();
    if std::env::var_os("VOIDVIEW_TEST_SCREENSHOTS").is_none() {
        return;
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../../target/test-output/desktop-polish/{name}-{width}.png"
    ));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = std::fs::File::create(path).unwrap();
    let mut encoder = png::Encoder::new(file, image.width(), image.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(image.as_bytes())
        .unwrap();
}

fn click(ui: &ui::MainWindow, label: &str) {
    let control = i_slint_backend_testing::ElementHandle::find_by_accessible_label(ui, label)
        .next()
        .unwrap_or_else(|| panic!("missing control {label}"));
    let p = control.absolute_position();
    let size = control.size();
    let position = slint::LogicalPosition::new(p.x + size.width / 2.0, p.y + size.height / 2.0);
    for event in [
        slint::platform::WindowEvent::PointerPressed {
            position,
            button: slint::platform::PointerEventButton::Left,
        },
        slint::platform::WindowEvent::PointerReleased {
            position,
            button: slint::platform::PointerEventButton::Left,
        },
    ] {
        ui.window().dispatch_event(event);
    }
}

#[test]
fn dashboard_fixture_renders_at_minimum_and_wide_sizes() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let state = runtime::worldstate::data::parse(include_bytes!(
        "../../warframe-worldstate/tests/fixtures/worldstate.json"
    ))
    .unwrap();
    let slices = runtime::Slices {
        worldstate: Arc::new(WorldstateSlice {
            state: Some(Arc::new(state)),
            ..Default::default()
        }),
        arbitrations: Arc::new(runtime::arbitrations::ArbitrationSlice {
            schedule: Some(Arc::new(runtime::arbitrations::Schedule {
                rotations: vec![runtime::arbitrations::Rotation {
                    start: 1_794_941_225 / 3600 * 3600,
                    node: "SolNode1".into(),
                }],
                source: "browse.wf".into(),
            })),
            ..Default::default()
        }),
        ..Default::default()
    };
    let context = ViewContext {
        now: 1_794_941_225,
        ..Default::default()
    };
    let ui = ui::MainWindow::new().unwrap();
    ui.set_pages(ModelRc::new(VecModel::from(pages(&slices, &context))));
    ui.set_riven_public(true);
    ui.set_riven_rows(ModelRc::new(VecModel::from(vec![ui::RivenCard {
        weapon: "Braton".into(),
        title_affix: "".into(),
        polarity_mark: "".into(),
        grade_summary: "".into(),
        summary: "Primary · community build".into(),
        details: "Build 1: CD/MS/DMG + CORRO/VIRAL\nHarmless: ZOOM, REC".into(),
        lines: 2,
        stats: ModelRc::default(),
    }])));
    ui.set_riven_public_status(
        "base values available (1000 weapons) · community sheet available (500 rows)".into(),
    );
    ui.set_riven_status(
        "Inventory unavailable. Select Full access in Settings and refresh inventory".into(),
    );
    ui.set_setup_configured(true);
    ui.set_setup_can_confirm(true);
    ui.set_setup_riven_overlay(true);
    ui.set_setup_kiosk_overlay(false);
    ui.set_setup_relic_overlay(true);
    ui.set_setup_mastery(true);
    ui.set_collection_summary("215 of 600 owned · 120 mastered".into());
    ui.set_collection_catalogue_age("Catalogue current".into());
    ui.set_collection_inventory_age("Inventory retained".into());
    ui.set_collection_category_labels(ModelRc::new(VecModel::from(
        [
            "All",
            "Warframes",
            "Primary",
            "Secondary",
            "Melee",
            "Archwings",
            "Other weapons",
            "Companions",
            "Prime parts",
            "Relics",
            "Resources",
            "Blueprints",
            "Vehicles",
            "Mods",
            "Arcanes",
        ]
        .into_iter()
        .map(Into::into)
        .collect::<Vec<_>>(),
    )));
    ui.set_collection_page_label("Page 1 of 30".into());
    ui.set_collection_cards(ModelRc::new(VecModel::from(vec![ui::CollectionCard {
        name: "Excalibur".into(),
        detail: "Warframe · mastered".into(),
        accessible_detail: "Warframe, mastered".into(),
        mastered: true,
        ..Default::default()
    }])));
    ui.set_arbitrations_upcoming_page("1 / 2".into());
    ui.set_arbitrations_past_page("1 / 2".into());
    ui.set_arbitrations_tier_known(true);
    ui.set_arbitrations_current("Kappa (Sedna) · S".into());
    ui.set_arbitrations_countdown("Ends in 28:41".into());
    ui.set_arbitrations_status(
        "Source browse.wf · coverage 2024–2029 · Tiers from Arbitration Goons".into(),
    );
    ui.set_arbitrations_upcoming(ModelRc::new(VecModel::from(vec![ui::ArbitrationRow {
        time: "2026-11-22 20:00 UTC".into(),
        node: "Kappa (Sedna)".into(),
        tier: "S".into(),
    }])));
    ui.set_arbitrations_past(ModelRc::new(VecModel::from(vec![ui::ArbitrationRow {
        time: "2026-11-22 18:00 UTC".into(),
        node: "Ceres".into(),
        tier: "A".into(),
    }])));
    ui.show().unwrap();
    let weak = ui.as_weak();
    ui.on_dashboard_toggle(move |index| {
        if let Some(ui) = weak.upgrade() {
            ui.set_dashboard_hidden(ui.get_dashboard_hidden() ^ (1 << index));
        }
    });
    let weak = ui.as_weak();
    ui.on_collection_category(move |index| {
        if let Some(ui) = weak.upgrade() {
            ui.set_collection_category_index(index);
        }
    });
    let weak = ui.as_weak();
    ui.on_arbitrations_set_tier(move |index| {
        if let Some(ui) = weak.upgrade() {
            let filter = if index == 0 {
                0
            } else {
                ui.get_arbitrations_tier() ^ (1 << (index - 1))
            };
            ui.set_arbitrations_tier(filter);
        }
    });
    for width in [900, 1350] {
        let height = if width == 900 { 560 } else { 850 };
        for (page, name) in [
            (Page::Timers, "timers"),
            (Page::Diagnostics, "diagnostics"),
            (Page::Setup, "settings"),
            (Page::Rivens, "rivens"),
            (Page::Collection, "collection"),
        ] {
            ui.set_page(page.index() as i32);
            ui.set_arbitrations_open(false);
            save(&ui, name, width, height);
            if page == Page::Timers {
                let data = ui.get_pages().row_data(Page::Timers.index()).unwrap();
                let header = format!("Timers. {}", data.note);
                assert!(
                    i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, &header)
                        .next()
                        .is_some()
                );
                let cycles = data
                    .sections
                    .iter()
                    .find(|section| section.title == "CYCLES")
                    .unwrap();
                for row in cycles
                    .preview
                    .iter()
                    .filter(|row| !row.phase_icon.is_empty())
                {
                    let label = format!("{} phase", row.phase_icon);
                    assert!(
                        i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                            &ui, &label
                        )
                        .next()
                        .is_some(),
                        "missing cycle icon {label}"
                    );
                }
                assert!(
                    i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                        &ui,
                        "Arbitration tier unknown"
                    )
                    .next()
                    .is_some()
                );
                let minimize = i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &ui,
                    "Minimize CYCLES",
                )
                .next()
                .expect("visible timer section control");
                assert!(minimize.size().width <= 34.0);
                assert_eq!(minimize.accessible_expanded(), Some(true));
                click(&ui, "Minimize CYCLES");
                assert_eq!(ui.get_dashboard_hidden(), 1);
                let expand = i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                    &ui,
                    "Expand CYCLES",
                )
                .next()
                .expect("collapsed timer section control");
                assert_eq!(expand.accessible_expanded(), Some(false));
                for event in [
                    slint::platform::WindowEvent::KeyPressed {
                        text: slint::platform::Key::Return.into(),
                    },
                    slint::platform::WindowEvent::KeyReleased {
                        text: slint::platform::Key::Return.into(),
                    },
                ] {
                    ui.window().dispatch_event(event);
                }
                assert_eq!(ui.get_dashboard_hidden() & 1, 0);
                assert!(
                    i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                        &ui,
                        "Minimize CYCLES",
                    )
                    .next()
                    .is_some()
                );
            }
        }
        if width == 900 {
            click(&ui, "Category: All");
            ui.window().take_snapshot().unwrap();
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                &ui,
                "Category: Primary",
            )
            .next()
            .expect("picker contains Primary")
            .invoke_accessible_default_action();
            assert_eq!(ui.get_collection_category_index(), 2);
            click(&ui, "Category: Primary");
            ui.window().take_snapshot().unwrap();
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::KeyPressed {
                    text: "Arcanes".into(),
                });
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::KeyReleased {
                    text: "Arcanes".into(),
                });
            ui.window().take_snapshot().unwrap();
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                &ui,
                "Category: Arcanes",
            )
            .next()
            .expect("search finds Arcanes")
            .invoke_accessible_default_action();
            assert_eq!(ui.get_collection_category_index(), 14);
            click(&ui, "Category: Arcanes");
            ui.window().take_snapshot().unwrap();
            i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, "Category: All")
                .next()
                .expect("picker contains All")
                .invoke_accessible_default_action();
            assert_eq!(ui.get_collection_category_index(), 0);
        } else {
            click(&ui, "Category: Primary");
            assert_eq!(ui.get_collection_category_index(), 2);
            for (key, expected) in [
                (slint::platform::Key::RightArrow, 3),
                (slint::platform::Key::End, 14),
                (slint::platform::Key::Home, 0),
            ] {
                ui.window()
                    .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: key.into() });
                ui.window()
                    .dispatch_event(slint::platform::WindowEvent::KeyReleased { text: key.into() });
                assert_eq!(ui.get_collection_category_index(), expected);
                if expected == 15 {
                    let last_tab =
                        i_slint_backend_testing::ElementHandle::find_by_accessible_label(
                            &ui,
                            "Category: Arcanes",
                        )
                        .next()
                        .unwrap();
                    assert!(last_tab.absolute_position().x + last_tab.size().width <= width as f32);
                }
            }
        }
        ui.set_page(Page::Timers.index() as i32);
        ui.set_arbitrations_open(true);
        save(&ui, "arbitrations", width, height);
        click(&ui, "FILTERS ▼");
        click(&ui, "S");
        click(&ui, "A");
        assert_eq!(ui.get_arbitrations_tier(), 3);
        save(&ui, "arbitrations-filters", width, height);
        ui.set_arbitrations_tier(0);
    }
    ui.set_page(Page::Collection.index() as i32);
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 1.6 });
    ui.window().set_size(PhysicalSize::new(1440, 896));
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::Resized {
            size: slint::LogicalSize::new(900.0, 560.0),
        });
    ui.window().take_snapshot().unwrap();
    click(&ui, "Category: All");
    ui.window().take_snapshot().unwrap();
    i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, "Category: Primary")
        .next()
        .expect("fractional picker contains Primary")
        .invoke_accessible_default_action();
    assert_eq!(ui.get_collection_category_index(), 2);
    let picker =
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, "Category: Primary")
            .next()
            .unwrap();
    assert!(picker.absolute_position().x + picker.size().width <= 900.0);
    ui.set_page(Page::Timers.index() as i32);
    ui.set_arbitrations_open(false);
    ui.window().take_snapshot().unwrap();
    assert!(
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(
            &ui,
            "Arbitration tier unknown"
        )
        .next()
        .is_some()
    );
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    let unavailable = pages(&runtime::Slices::default(), &context);
    let header = format!("Timers. {}", unavailable[Page::Timers.index()].note);
    assert!(!header.contains("· Unavailable"));
    ui.set_pages(ModelRc::new(VecModel::from(unavailable)));
    save(&ui, "timers-unavailable", 900, 560);
    let header = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, &header)
        .next()
        .expect("unavailable worldstate header");
    assert!(header.absolute_position().x + header.size().width <= 900.0);
    ui.hide().unwrap();
}
