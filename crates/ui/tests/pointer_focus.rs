//! Blank pointer input must not highlight an unrelated scrolling region.
use i_slint_backend_testing::{ElementHandle, TestingBackend, TestingBackendOptions};
use slint::{
    ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, VecModel,
    platform::{Key, PointerEventButton, WindowEvent},
};
use ui::view::{Page, ViewContext, pages};

fn click(ui: &ui::MainWindow, point: LogicalPosition) {
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position: point });
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: point,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: point,
        button: PointerEventButton::Left,
    });
}
fn tab(ui: &ui::MainWindow) {
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::Tab.into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::Tab.into(),
    });
}
fn has_ring(ui: &ui::MainWindow, region: &ElementHandle) -> bool {
    let image = ui.window().take_snapshot().unwrap();
    let p = region.absolute_position();
    let s = region.size();
    let x = (p.x + 1.0) as usize;
    let y = (p.y + s.height / 2.0) as usize;
    let i = (y * image.width() as usize + x) * 4;
    image.as_bytes()[i..i + 3] == [216, 176, 74]
}
fn save(ui: &ui::MainWindow, name: &str) {
    let Some(dir) = std::env::var_os("VOIDVIEW_POINTER_FOCUS_LOG") else {
        return;
    };
    let image = ui.window().take_snapshot().unwrap();
    let path = std::path::PathBuf::from(dir).join(format!("{name}.png"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut encoder = png::Encoder::new(
        std::fs::File::create(path).unwrap(),
        image.width(),
        image.height(),
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(image.as_bytes())
        .unwrap();
}

#[test]
fn blank_clicks_do_not_highlight_scroll_regions() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let ui = ui::MainWindow::new().unwrap();
    let mut page_data = pages(&runtime::Slices::default(), &ViewContext::default());
    page_data[Page::Rewards.index()].sections = ModelRc::new(VecModel::from(
        (0..16)
            .map(|i| ui::SectionData {
                title: format!("Fixture section {i}").into(),
                rows: ModelRc::new(VecModel::from(vec![ui::Stat {
                    label: "Fixture row".into(),
                    value: "Value".into(),
                    ..Default::default()
                }])),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    ));
    ui.set_pages(ModelRc::new(VecModel::from(page_data)));
    ui.set_collection_cards(ModelRc::new(VecModel::from(
        (0..2)
            .map(|i| ui::CollectionCard {
                name: format!("Fixture item {i}").into(),
                accessible_detail: "fixture".into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    ui.set_relic_browse_cards(ModelRc::new(VecModel::from(
        (0..2)
            .map(|i| ui::RelicBrowseCard {
                name: format!("Fixture relic {i}").into(),
                accessible_detail: format!("Fixture relic {i}").into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    ui.set_riven_rows(ModelRc::new(VecModel::from(
        (0..2)
            .map(|i| ui::RivenCard {
                weapon: format!("Fixture Riven {i}").into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    ui.window().set_size(PhysicalSize::new(1200, 800));
    ui.show().unwrap();
    let mut failures = Vec::new();
    for (page, label, name) in [
        (
            Page::Collection,
            "Collection grid. Use arrow keys, Page Up, Page Down, Home and End to scroll",
            "collection",
        ),
        (
            Page::Relics,
            "Relic catalogue. Use arrow keys, Page Up, Page Down, Home and End to scroll",
            "relics",
        ),
        (
            Page::Rivens,
            "Owned Rivens. Use arrow keys, Page Up, Page Down, Home and End to scroll",
            "rivens",
        ),
        (
            Page::Market,
            "Selling items. Use arrow keys, Page Up, Page Down, Home and End to scroll",
            "selling",
        ),
        (
            Page::Diagnostics,
            "Diagnostics. Use arrow keys, Page Up, Page Down, Home and End to scroll",
            "diagnostics",
        ),
        (
            Page::Timers,
            "Timers. Use arrow keys, Page Up, Page Down, Home and End to scroll",
            "timers",
        ),
        (
            Page::Rewards,
            "Rewards. Use arrow keys, Page Up, Page Down, Home and End to scroll",
            "rewards",
        ),
        (
            Page::Market,
            "Market account. Use arrow keys, Page Up, Page Down, Home and End to scroll",
            "market",
        ),
    ] {
        ui.set_market_account_open(name == "market");
        ui.set_market_show_orders(name == "market");
        ui.set_page(page.index() as i32);
        ui.window().take_snapshot().unwrap();
        let region = ElementHandle::find_by_accessible_label(&ui, label)
            .next()
            .expect(label);
        let p = region.absolute_position();
        let s = region.size();
        // Rewards content is capped at 836px; its right gutter is always blank.
        let blank_x = if name == "rewards" {
            p.x + s.width - 30.0
        } else {
            p.x + s.width / 2.0
        };
        let blank = LogicalPosition::new(blank_x, p.y + s.height - 30.0);
        click(&ui, blank);
        let after = has_ring(&ui, &region);
        eprintln!("{name} blank click ring={after}");
        save(&ui, &format!("{name}-blank"));
        if after {
            failures.push(name);
        }
        if ["collection", "relics", "rivens"].contains(&name) {
            let card = match name {
                "collection" => {
                    ElementHandle::find_by_accessible_label(&ui, "Fixture item 0, fixture")
                        .next()
                        .unwrap()
                }
                "relics" => ElementHandle::find_by_accessible_label(&ui, "Fixture relic 0")
                    .next()
                    .unwrap(),
                _ => ElementHandle::find_by_element_id(&ui, "RivenTile::root")
                    .next()
                    .unwrap(),
            };
            let cp = card.absolute_position();
            let cs = card.size();
            for point in [
                LogicalPosition::new(cp.x + cs.width / 2.0, cp.y + cs.height / 2.0),
                LogicalPosition::new(cp.x + cs.width + 2.0, cp.y + 10.0),
            ] {
                click(&ui, point);
                assert!(
                    !has_ring(&ui, &region),
                    "{name} decorative card or gap focuses the pane"
                );
            }
        }
        // Rivens and Selling use the same KeyboardScroll as Relics, while Timers uses the
        // same page scroller as Diagnostics. Their blank clicks are checked above.
        if ["rivens", "selling", "timers"].contains(&name) {
            continue;
        }
        // A genuine keyboard focus must still expose its ring, then pointer input dismiss it.
        let mut got_ring = false;
        for _ in 0..40 {
            tab(&ui);
            if has_ring(&ui, &region) {
                got_ring = true;
                break;
            }
        }
        eprintln!("{name} keyboard ring={got_ring}");
        if !got_ring {
            failures.push("keyboard");
            continue;
        }
        save(&ui, &format!("{name}-keyboard"));
        click(&ui, blank);
        let after_keyboard = has_ring(&ui, &region);
        eprintln!("{name} blank after keyboard ring={after_keyboard}");
        save(&ui, &format!("{name}-after-keyboard"));
        if after_keyboard {
            failures.push("after keyboard");
        }
        if name == "market" {
            let email = ElementHandle::find_by_accessible_label(&ui, "Account email")
                .next()
                .unwrap();
            let p = email.absolute_position();
            click(&ui, LogicalPosition::new(p.x + 12.0, p.y + 12.0));
            ui.window()
                .dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
            ui.window()
                .dispatch_event(WindowEvent::KeyReleased { text: "x".into() });
            assert_eq!(
                ui.get_market_email(),
                "x",
                "email accepts pointer focus and typing"
            );
        }
    }
    assert!(failures.is_empty(), "unexpected focus: {failures:?}");

    // Use an overflowing catalogue and a gap between cards to verify actual scrolling,
    // independently of whether a focus outline is drawn.
    ui.set_relic_browse_cards(ModelRc::new(VecModel::from(
        (0..24)
            .map(|i| ui::RelicBrowseCard {
                name: format!("Fixture relic {i}").into(),
                accessible_detail: format!("Fixture relic {i}").into(),
                ..Default::default()
            })
            .collect::<Vec<_>>(),
    )));
    ui.set_page(Page::Relics.index() as i32);
    ui.window().take_snapshot().unwrap();
    let first = ElementHandle::find_by_accessible_label(&ui, "Fixture relic 0")
        .next()
        .unwrap();
    let next = ElementHandle::find_by_accessible_label(&ui, "Fixture relic 1")
        .next()
        .unwrap();
    let first_pos = first.absolute_position();
    let first_size = first.size();
    let next_pos = next.absolute_position();
    assert!(
        next_pos.x > first_pos.x + first_size.width,
        "fixture has a card gap"
    );
    let gap = LogicalPosition::new(
        (first_pos.x + first_size.width + next_pos.x) / 2.0,
        first_pos.y + 10.0,
    );
    click(&ui, gap);
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::End.into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::End.into(),
    });
    ui.window().take_snapshot().unwrap();
    assert!(
        first.absolute_position().y < first_pos.y,
        "click then End scrolls the relic catalogue"
    );
    ui.hide().unwrap();
}
