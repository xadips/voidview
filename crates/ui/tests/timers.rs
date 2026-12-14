//! Fixed-time worldstate dashboard tests, with no platform or network.
use crate::harness;
use std::sync::Arc;

use runtime::worldstate::WorldstateSlice;
use runtime::worldstate::data::{Window, parse};
use runtime::{Slices, access::AccessMode};
use slint::Model;
use ui::view::{Page, ViewContext, page};

const NOW: i64 = 1_794_941_225_000;
const FIXTURE: &[u8] = include_bytes!("../../warframe-worldstate/tests/fixtures/worldstate.json");

fn render(slice: WorldstateSlice, now: i64, mode: AccessMode) -> String {
    let mut slices = Slices {
        worldstate: Arc::new(slice),
        ..Slices::default()
    };
    Arc::make_mut(&mut slices.setup).mode = mode;
    let context = ViewContext {
        now: (now / 1_000) as u64,
        ..ViewContext::default()
    };
    let page = page(Page::Timers, &slices, &context);
    let mut text = page.note.to_string();
    for section in page.sections.iter() {
        text.push_str(&format!("\n{}", section.title));
        for row in section.rows.iter() {
            text.push_str(&format!("\n{}: {}", row.label, row.value));
        }
    }
    text
}

fn fixture() -> WorldstateSlice {
    WorldstateSlice {
        state: Some(Arc::new(parse(FIXTURE).unwrap())),
        fetched_at_ms: Some(NOW - 120_000),
        ..WorldstateSlice::default()
    }
}

#[test]
fn formula_timers_survive_missing_data_in_every_access_mode() {
    for mode in [AccessMode::Companion, AccessMode::Overlay, AccessMode::Full] {
        let text = render(WorldstateSlice::default(), NOW, mode);
        assert!(text.contains("unavailable or still loading"), "{text}");
        assert!(!text.contains("· Unavailable"), "{text}");
        assert!(text.contains("Earth: day"), "{text}");
        assert!(text.contains("Orb Vallis: cold"), "{text}");
        assert!(text.contains("DAILY · 00:00 UTC"), "{text}");
        assert!(
            text.contains("Cetus, Cambion Drift and Zariman require worldstate"),
            "{text}"
        );
        assert!(!text.contains("SORTIE:"), "{text}");
    }
}

#[test]
fn header_cycle_phases_and_current_arbitration_keep_evidence_distinct() {
    use runtime::arbitrations::{ArbitrationSlice, HOUR, Rotation, Schedule, Tiers};
    use runtime::worldstate::data::cycles;
    use std::collections::BTreeMap;

    let slice = fixture();
    let bounty = slice.state.as_ref().unwrap().bounty_end_ms;
    let rotation = Rotation {
        start: (NOW / 1000).div_euclid(HOUR) * HOUR,
        node: "FixtureNode".into(),
    };
    let mut arbitration = ArbitrationSlice {
        schedule: Some(Arc::new(Schedule {
            rotations: vec![rotation],
            source: "fixture".into(),
        })),
        ..Default::default()
    };
    let project = |arbitration: ArbitrationSlice| {
        let slices = Slices {
            worldstate: Arc::new(slice.clone()),
            arbitrations: Arc::new(arbitration),
            ..Default::default()
        };
        page(
            Page::Timers,
            &slices,
            &ViewContext {
                now: (NOW / 1000) as u64,
                ..Default::default()
            },
        )
    };
    let data = project(arbitration.clone());
    assert!(
        data.note.contains("api.warframe.com")
            && data.note.contains("cached")
            && data.note.contains("Fetched 2m 00s ago")
    );
    assert!(
        !data
            .sections
            .iter()
            .any(|section| section.title == "WORLDSTATE")
    );
    let cycles_section = data
        .sections
        .iter()
        .find(|section| section.title == "CYCLES")
        .unwrap();
    for cycle in cycles::all(NOW, bounty) {
        let row = cycles_section
            .rows
            .iter()
            .find(|row| row.label == cycle.kind.label())
            .unwrap();
        assert!(row.detail.contains(cycle.phase.label()));
        if matches!(
            cycle.phase,
            cycles::Phase::Day
                | cycles::Phase::Night
                | cycles::Phase::Warm
                | cycles::Phase::Cold
                | cycles::Phase::Fass
                | cycles::Phase::Vome
        ) {
            assert_eq!(row.phase_icon, cycle.phase.label());
        } else {
            assert_eq!(row.phase_icon, "");
        }
    }
    let tier = |data: ui::PageData| {
        data.sections
            .iter()
            .find(|section| section.title == "ARBITRATION")
            .unwrap()
            .rows
            .row_data(0)
            .unwrap()
            .arbitration_tier
            .to_string()
    };
    assert_eq!(tier(project(arbitration.clone())), "Tier unknown");
    arbitration.tiers = Some(Arc::new(Tiers::default()));
    assert_eq!(tier(project(arbitration.clone())), "Unrated");
    arbitration.tiers = Some(Arc::new(Tiers {
        nodes: BTreeMap::from([("FixtureNode".into(), "A".into())]),
    }));
    assert_eq!(tier(project(arbitration.clone())), "A");
    let current_detail = |data: ui::PageData| {
        data.sections
            .iter()
            .find(|section| section.title == "ARBITRATION")
            .unwrap()
            .rows
            .row_data(0)
            .unwrap()
            .detail
            .to_string()
    };
    assert_eq!(current_detail(project(arbitration.clone())), "FixtureNode");
    Arc::make_mut(arbitration.schedule.as_mut().unwrap()).rotations[0].node = "ClanNode7".into();
    assert_eq!(
        current_detail(project(arbitration.clone())),
        "Cholistan (Europa) · Dark Sector Excavation"
    );
    arbitration.schedule_error = Some("fixture failure".into());
    assert_eq!(
        current_detail(project(arbitration.clone())),
        "Cholistan (Europa) · Dark Sector Excavation · retained schedule"
    );
    Arc::make_mut(arbitration.schedule.as_mut().unwrap()).rotations[0].node = "SolNode148".into();
    assert_eq!(
        current_detail(project(arbitration.clone())),
        "Cerium (Ceres) · retained schedule"
    );
    Arc::make_mut(arbitration.schedule.as_mut().unwrap()).rotations[0].start -= HOUR;
    assert_eq!(tier(project(arbitration.clone())), "");
    arbitration.schedule = None;
    assert_eq!(tier(project(arbitration)), "");
}

#[test]
fn fixture_shows_rotations_and_retained_failure() {
    let mut slice = fixture();
    slice.status.last_error = Some("HTTP 503".into());
    let text = render(slice, NOW, AccessMode::Companion);
    for expected in [
        "retained data",
        "HTTP 503",
        "Fetched 2m 00s ago",
        "Cetus: night",
        "SORTIE: Kela De Thaym",
        "BARO: Baro Ki'Teer",
        "starts in",
        "PRIME RESURGENCE: Varzia",
        "ends in",
        "ALERTS",
        "VOID FISSURES",
        "INVASIONS",
        "NIGHTWAVE",
    ] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }
}

#[test]
fn circuit_displays_both_reward_paths_and_expires_at_reset() {
    let mut slice = fixture();
    let state = Arc::make_mut(slice.state.as_mut().unwrap());
    let circuit = state.circuit.as_mut().unwrap();
    circuit.weapons = vec!["AckAndBrunt".into(), "NamiSolo".into()];
    let slices = Slices {
        worldstate: Arc::new(slice.clone()),
        ..Slices::default()
    };
    let project = |now| {
        page(
            Page::Timers,
            &slices,
            &ViewContext {
                now: now / 1_000,
                ..ViewContext::default()
            },
        )
    };
    let data = project(NOW as u64);
    let circuit = data
        .sections
        .iter()
        .find(|section| section.title == "CIRCUIT")
        .unwrap();
    assert_eq!(
        circuit
            .circuit_normal
            .iter()
            .map(|reward| reward.name.to_string())
            .collect::<Vec<_>>(),
        ["Gara", "Khora", "Revenant"]
    );
    assert_eq!(
        circuit
            .circuit_steel
            .iter()
            .map(|reward| reward.name.to_string())
            .collect::<Vec<_>>(),
        ["Ack & Brunt", "Nami Solo"]
    );
    assert!(circuit.circuit_clock.starts_with("ends in"));
    let expired = project(1_795_392_000_000);
    assert!(
        !expired
            .sections
            .iter()
            .any(|section| section.title == "CIRCUIT")
    );
}

#[test]
fn circuit_rewards_use_cached_inventory_and_distinguish_adapters_from_weapons() {
    use runtime::collection::{CollectionRow, MasteryHelperHoldings};
    use warframe_acquisition::{CatalogIndex, InventoryJsonDecoder};

    let catalog = Arc::new(CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Powersuits/Gara/Gara","name":"Gara","type":"Warframe","category":"Warframes","masterable":true},
      {"uniqueName":"/Lotus/Powersuits/Khora/Khora","name":"Khora","type":"Warframe","category":"Warframes","masterable":true},
      {"uniqueName":"/Lotus/Powersuits/Revenant/Revenant","name":"Revenant","type":"Warframe","category":"Warframes","masterable":true},
      {"uniqueName":"/Lotus/Powersuits/Revenant/RevenantPrime","name":"Revenant Prime","type":"Warframe","category":"Warframes","masterable":true},
      {"uniqueName":"/Lotus/Weapons/VIPRifle","name":"Braton Vandal","type":"Rifle","category":"Primary","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Boltor","name":"Boltor","type":"Rifle","category":"Primary","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Mk1Furis","name":"Mk1-Furis","type":"Pistol","category":"Secondary","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Afuris","name":"Afuris","type":"Pistol","category":"Secondary","masterable":true}
    ]"#).unwrap());
    let (inventory, facts) = InventoryJsonDecoder::with_catalog(&catalog).decode_with_facts(br#"{
      "LastInventorySync":1,
      "Suits":[{"ItemType":"/Lotus/Powersuits/Gara/Gara"},{"ItemType":"/Lotus/Powersuits/Revenant/RevenantPrime"}],
      "LongGuns":[{"ItemType":"/Lotus/Weapons/VIPRifle","Features":512}, {"ItemType":"/Lotus/Weapons/Boltor","Features":512}],
      "Pistols":[{"ItemType":"/Lotus/Weapons/Mk1Furis","Features":512}, {"ItemType":"/Lotus/Weapons/Afuris","Features":512}],"Melee":[],
      "MiscItems":[{"ItemType":"/Lotus/Types/Items/MiscItems/IncarnonAdapters/Melee/AckAndBruntIncarnonUnlocker","ItemCount":1}],
      "Recipes":[],"PendingRecipes":[],
      "XPInfo":[{"ItemType":"/Lotus/Powersuits/Khora/Khora","XP":900000}]
    }"#).unwrap();
    let holdings = MasteryHelperHoldings {
        rows: inventory
            .entries()
            .iter()
            .map(CollectionRow::from)
            .collect::<Vec<_>>()
            .into(),
        facts: Arc::new(facts),
    };
    let mut world = fixture();
    Arc::make_mut(world.state.as_mut().unwrap())
        .circuit
        .as_mut()
        .unwrap()
        .weapons = vec![
        "AckAndBrunt".into(),
        "Braton".into(),
        "Bo".into(),
        "Furis".into(),
    ];
    let mut slices = Slices {
        worldstate: Arc::new(world),
        ..Default::default()
    };
    let collection = Arc::make_mut(&mut slices.collection);
    collection.overlay_data.catalog = Some(catalog);
    collection.saved_mastery_helper_holdings = Some(holdings.clone());
    let project = |slices: &Slices| {
        let page = page(
            Page::Timers,
            slices,
            &ViewContext {
                now: (NOW / 1_000) as u64,
                ..Default::default()
            },
        );
        page.sections
            .iter()
            .find(|section| section.title == "CIRCUIT")
            .unwrap()
    };
    let section = project(&slices);
    let frames: Vec<_> = section.circuit_normal.iter().collect();
    assert!(frames[0].owned && !frames[0].mastered);
    assert!(!frames[1].owned && frames[1].mastered);
    assert!(!frames[2].owned && !frames[2].mastered);
    let weapons: Vec<_> = section.circuit_steel.iter().collect();
    assert!(weapons[0].owned && !weapons[0].installed);
    assert!(!weapons[1].owned && weapons[1].installed);
    assert!(!weapons[2].owned && !weapons[2].installed);
    assert!(!weapons[3].owned && weapons[3].installed);

    let collection = Arc::make_mut(&mut slices.collection);
    collection.saved_mastery_helper_holdings = None;
    collection.mastery_helper_holdings = Some(holdings);
    let section = project(&slices);
    assert!(section.circuit_normal.row_data(0).unwrap().owned);
    assert!(section.circuit_steel.row_data(1).unwrap().installed);

    Arc::make_mut(&mut slices.collection).mastery_helper_holdings = None;
    let section = project(&slices);
    assert!(
        section
            .circuit_normal
            .iter()
            .all(|reward| !reward.owned && !reward.mastered)
    );
    assert!(
        section
            .circuit_steel
            .iter()
            .all(|reward| !reward.owned && !reward.installed)
    );
}

#[test]
fn teshin_offer_remains_visible_without_worldstate() {
    let text = render(
        WorldstateSlice::default(),
        1_796_601_600_000,
        AccessMode::Companion,
    );
    assert!(
        text.contains("TESHIN: Zaw Riven Mod · 75 Steel Essence"),
        "{text}"
    );
    assert!(text.contains("rotation estimate"), "{text}");
}

#[test]
fn circuit_tiles_render_and_collapse_independently() {
    use i_slint_backend_testing::ElementHandle;
    use slint::platform::WindowEvent;
    use slint::{ComponentHandle, LogicalSize, ModelRc, PhysicalSize, VecModel};
    use ui::view::pages;

    harness::set_headless_platform(false);
    let slices = Slices {
        worldstate: Arc::new(fixture()),
        ..Slices::default()
    };
    let context = ViewContext {
        now: (NOW / 1_000) as u64,
        ..ViewContext::default()
    };
    let ui = ui::MainWindow::new().unwrap();
    ui.set_pages(ModelRc::new(VecModel::from(pages(&slices, &context))));
    ui.set_page(Page::Timers.index() as i32);
    let weak = ui.as_weak();
    ui.on_dashboard_toggle(move |index| {
        let ui = weak.unwrap();
        ui.set_dashboard_hidden(ui.get_dashboard_hidden() ^ (1 << index));
    });
    ui.show().unwrap();
    ui.window().set_size(PhysicalSize::new(2400, 1300));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(2400.0, 1300.0),
    });
    let image = ui.window().take_snapshot().unwrap();
    if std::env::var_os("VOIDVIEW_TEST_SCREENSHOTS").is_some() {
        harness::write_png(
            &image,
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/test-output/circuit-wide.png"),
        );
    }
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "Normal: Gara")
            .next()
            .is_some()
    );
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "Steel Path: Strun")
            .next()
            .is_some()
    );
    harness::click(&ui, "Minimize CIRCUIT");
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "Normal: Gara")
            .next()
            .is_none()
    );
    harness::click(&ui, "Expand CIRCUIT");
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "Normal: Gara")
            .next()
            .is_some()
    );
    ui.hide().unwrap();
}

#[test]
fn imminent_circuit_jump_expands_and_reveals_its_card() {
    use i_slint_backend_testing::ElementHandle;
    use slint::platform::WindowEvent;
    use slint::{ComponentHandle, LogicalSize, ModelRc, PhysicalSize, VecModel};
    use ui::view::pages;

    harness::set_headless_platform(false);
    let mut worldstate = fixture();
    let state = Arc::make_mut(worldstate.state.as_mut().unwrap());
    state.circuit.as_mut().unwrap().window.expiry_ms = NOW + 1_000;
    let slices = Slices {
        worldstate: Arc::new(worldstate),
        ..Default::default()
    };
    let context = ViewContext {
        now: (NOW / 1_000) as u64,
        ..Default::default()
    };
    let data = pages(&slices, &context);
    let cue = &data[Page::Timers.index()].timer_next;
    assert_eq!(cue.section, ui::TimerSection::Circuit);
    assert_eq!(
        data[Page::Timers.index()]
            .sections
            .row_data(cue.section_index as usize)
            .unwrap()
            .title,
        "CIRCUIT"
    );
    let label = format!("{}. Open event", cue.text);
    let ui = ui::MainWindow::new().unwrap();
    ui.set_pages(ModelRc::new(VecModel::from(data)));
    ui.set_page(Page::Timers.index() as i32);
    ui.set_dashboard_hidden(1 << 16);
    ui.on_timer_target_current(|_| true);
    let weak = ui.as_weak();
    ui.on_dashboard_toggle(move |index| {
        let ui = weak.unwrap();
        ui.set_dashboard_hidden(ui.get_dashboard_hidden() ^ (1 << index));
    });
    ui.show().unwrap();
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    ui.window().take_snapshot().unwrap();
    ElementHandle::find_by_accessible_label(&ui, &label)
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    for _ in 0..10 {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(35));
        ui.window().take_snapshot().unwrap();
    }
    assert_eq!(ui.get_dashboard_hidden() & (1 << 16), 0);
    let header = ElementHandle::find_by_accessible_label(&ui, "Minimize CIRCUIT")
        .next()
        .unwrap();
    let y = header.absolute_position().y;
    assert!(
        y >= 40.0 && y + header.size().height <= 560.0,
        "Circuit header visible: {y}"
    );
    ui.hide().unwrap();
}

#[test]
fn activity_windows_switch_at_boundaries_and_expired_rows_disappear() {
    let mut slice = fixture();
    let state = Arc::make_mut(slice.state.as_mut().unwrap());
    let sortie = state.sortie.as_mut().unwrap();
    sortie.window = Window {
        activation_ms: NOW + 60_000,
        expiry_ms: NOW + 120_000,
    };
    let before = render(slice.clone(), NOW, AccessMode::Companion);
    assert!(
        before.contains("Kela De Thaym (Grineer) · starts in 1m"),
        "{before}"
    );
    let active = render(slice.clone(), NOW + 60_000, AccessMode::Companion);
    assert!(
        active.contains("Kela De Thaym (Grineer) · ends in 1m"),
        "{active}"
    );
    let expired = render(slice, NOW + 120_000, AccessMode::Companion);
    assert!(!expired.contains("Kela De Thaym"), "{expired}");
    assert!(
        !expired.contains("Enemy Physical Enhancement: Puncture"),
        "{expired}"
    );
}

#[test]
fn failed_first_fetch_does_not_claim_cached_activities() {
    let mut slice = WorldstateSlice::default();
    slice.status.last_error = Some("offline".into());
    let text = render(slice, NOW, AccessMode::Companion);
    assert!(
        text.contains("unavailable after a refresh failure"),
        "{text}"
    );
    assert!(!text.contains("· Unavailable"), "{text}");
    assert!(text.contains("offline"), "{text}");
    assert!(!text.contains("VOID FISSURES"), "{text}");
}

#[test]
fn keyboard_scrolls_the_page_and_keeps_actions_reachable() {
    use i_slint_backend_testing::ElementHandle;
    use slint::platform::{Key, PointerEventButton, WindowEvent};
    use slint::{ComponentHandle, LogicalPosition, LogicalSize, ModelRc, PhysicalSize, VecModel};
    use std::cell::Cell;
    use ui::view::pages;

    harness::set_headless_platform(false);
    let slices = Slices {
        worldstate: Arc::new(fixture()),
        ..Slices::default()
    };
    let context = ViewContext {
        now: (NOW / 1_000) as u64,
        ..ViewContext::default()
    };
    let mut data = pages(&slices, &context);
    data[Page::Timers.index()].action = "TEST ACTION".into();
    let ui = ui::MainWindow::new().unwrap();
    let target_current = std::rc::Rc::new(Cell::new(true));
    let is_current = target_current.clone();
    ui.on_timer_target_current(move |_| is_current.get());
    let pages_model = std::rc::Rc::new(VecModel::from(data));
    ui.set_pages(ModelRc::from(pages_model.clone()));
    ui.set_page(Page::Timers.index() as i32);
    let actions = std::rc::Rc::new(Cell::new(0));
    let called = actions.clone();
    ui.on_page_action(move |_| called.set(called.get() + 1));
    ui.show().unwrap();
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    ui.window().take_snapshot().unwrap();
    let title = ElementHandle::find_by_element_id(&ui, "PageView::page-title")
        .next()
        .expect("timer page title");
    let press = |key: Key| {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    };
    let click_action = || {
        let action = ElementHandle::find_by_accessible_label(&ui, "TEST ACTION")
            .next()
            .expect("action");
        let pos = action.absolute_position();
        let size = action.size();
        let position = LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0);
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
    };
    click_action();
    assert_eq!(actions.get(), 1, "scroll focus must not block page actions");
    press(Key::Return);
    assert_eq!(
        actions.get(),
        2,
        "the page action remains keyboard operable"
    );
    let start = title.absolute_position().y;
    let thumb = ElementHandle::find_by_element_id(&ui, "VerticalScrollBar::thumb")
        .next()
        .expect("overflow shows a Timers scrollbar");
    let thumb_position = thumb.absolute_position();
    let thumb_size = thumb.size();
    let point = LogicalPosition::new(
        thumb_position.x + thumb_size.width / 2.0,
        thumb_position.y + thumb_size.height / 2.0,
    );
    let end = LogicalPosition::new(point.x, point.y + 80.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: point,
        button: PointerEventButton::Left,
    });
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position: end });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: end,
        button: PointerEventButton::Left,
    });
    assert!(title.absolute_position().y < start, "drag scrolls Timers");
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(500.0, 300.0),
        delta_x: 0.0,
        delta_y: 10000.0,
    });
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(500.0, 300.0),
        delta_x: 0.0,
        delta_y: -120.0,
    });
    assert!(
        title.absolute_position().y < start,
        "pointer scrolling remains available"
    );
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(500.0, 300.0),
        delta_x: 0.0,
        delta_y: 120.0,
    });
    // Tab to the scroll region from the action, proving the new focus stop is keyboard reachable.
    for _ in 0..48 {
        press(Key::Tab);
        press(Key::PageDown);
        if title.absolute_position().y < start - 20.0 {
            break;
        }
    }
    let down = title.absolute_position().y;
    assert!(
        down < start - 20.0,
        "Page Down must scroll the page: {start} -> {down}"
    );
    press(Key::Home);
    assert!(
        (title.absolute_position().y - start).abs() < 1.0,
        "Home returns to the top"
    );
    press(Key::End);
    let end = title.absolute_position().y;
    assert!(
        end <= down,
        "End reaches the bottom: start={start}, down={down}, end={end}"
    );
    press(Key::PageUp);
    assert!(
        title.absolute_position().y > end,
        "Page Up scrolls towards the top"
    );
    press(Key::Home);
    press(Key::DownArrow);
    assert!(title.absolute_position().y < start, "Down arrow scrolls");
    press(Key::UpArrow);
    assert!(
        (title.absolute_position().y - start).abs() < 1.0,
        "Up arrow returns to the top"
    );
    // The next-change control stays focused as the seconds are republished.
    press(Key::Home);
    let cue = ElementHandle::find_by_accessible_label(
        &ui,
        &format!(
            "{}. Open event",
            ui.get_pages()
                .row_data(Page::Timers.index())
                .unwrap()
                .timer_next
                .text
        ),
    )
    .next()
    .expect("next-change control");
    let pos = cue.absolute_position();
    let size = cue.size();
    let point = LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: point,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: point,
        button: PointerEventButton::Left,
    });
    let after_jump = title.absolute_position().y;
    let mut refreshed: Vec<_> = ui.get_pages().iter().collect();
    refreshed[Page::Timers.index()] = page(
        Page::Timers,
        &slices,
        &ViewContext {
            now: context.now + 1,
            ..ViewContext::default()
        },
    );
    pages_model.set_row_data(
        Page::Timers.index(),
        refreshed[Page::Timers.index()].clone(),
    );
    ui.window().take_snapshot().unwrap();
    assert!(
        (title.absolute_position().y - after_jump).abs() < 1.0,
        "timer publication preserves jump scroll"
    );
    press(Key::Return);

    // A new countdown publication for the same page must preserve the current scroll position.
    press(Key::End);
    let before_refresh = title.absolute_position().y;
    assert!(
        before_refresh < start - 20.0,
        "fixture must be scrolled before publication"
    );
    let mut refreshed: Vec<_> = ui.get_pages().iter().collect();
    refreshed[Page::Timers.index()].register = "SLICES  WORLDSTATE e9  HEALTH e0".into();
    pages_model.set_row_data(
        Page::Timers.index(),
        refreshed[Page::Timers.index()].clone(),
    );
    ui.window().take_snapshot().unwrap();
    assert!(
        (title.absolute_position().y - before_refresh).abs() < 1.0,
        "same-page publication must not reset scrolling"
    );

    ui.set_page(Page::Rewards.index() as i32);
    ui.window().take_snapshot().unwrap();
    let rewards_note = ui.get_pages().row_data(Page::Rewards.index()).unwrap().note;
    let rewards_content = ElementHandle::find_by_accessible_label(&ui, &rewards_note)
        .next()
        .expect("Rewards note");
    assert!(
        (0.0..160.0).contains(&rewards_content.absolute_position().y),
        "Rewards must open at the top after leaving a scrolled Timers page"
    );
    assert!(
        ElementHandle::find_by_accessible_label(
            &ui,
            "Timers. Use arrow keys, Page Up, Page Down, Home and End to scroll"
        )
        .next()
        .is_none(),
        "the extra focus stop is disabled on other pages"
    );
    ui.set_page(Page::Timers.index() as i32);
    ui.window().take_snapshot().unwrap();
    let title = ElementHandle::find_by_element_id(&ui, "PageView::page-title")
        .next()
        .expect("returned timer page title");
    let reentered = title.absolute_position().y;
    assert!(
        (reentered - start).abs() < 1.0,
        "Timers opens at the top after returning from another page"
    );
    for _ in 0..48 {
        press(Key::Tab);
        press(Key::PageDown);
        if title.absolute_position().y < reentered - 20.0 {
            break;
        }
    }
    assert!(
        title.absolute_position().y < reentered - 20.0,
        "scroll still works after returning to Timers"
    );
    // A collapsed Steel Path group reveals a ninth card, not just its section header.
    use runtime::worldstate::data::{Fissure, Worldstate};
    let mut late = Worldstate::default();
    for index in 0..10 {
        late.fissures.push(Fissure {
            window: Window {
                activation_ms: NOW - 60_000,
                expiry_ms: NOW + if index == 8 { 30_000 } else { 300_000 },
            },
            node: format!("Fixture {index}"),
            mission_type: "Survival".into(),
            enemy: "Corpus".into(),
            tier: "Lith".into(),
            tier_num: 1,
            hard: true,
            storm: false,
        });
    }
    let weak = ui.as_weak();
    ui.on_dashboard_toggle(move |index| {
        if let Some(ui) = weak.upgrade() {
            ui.set_dashboard_hidden(ui.get_dashboard_hidden() ^ (1 << index));
        }
    });
    let weak = ui.as_weak();
    ui.on_dashboard_more(move |index| {
        if let Some(ui) = weak.upgrade() {
            ui.set_dashboard_all(ui.get_dashboard_all() ^ (1 << index));
        }
    });
    ui.set_page(Page::Rewards.index() as i32);
    ui.window().take_snapshot().unwrap();
    ui.set_page(Page::Timers.index() as i32);
    ui.window().take_snapshot().unwrap();
    let cycle_toggle = ElementHandle::find_by_accessible_label(&ui, "Minimize CYCLES")
        .next()
        .unwrap();
    let pos = cycle_toggle.absolute_position();
    let size = cycle_toggle.size();
    let point = LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position: point,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position: point,
        button: PointerEventButton::Left,
    });
    assert_ne!(ui.get_dashboard_hidden() & 1, 0);
    let mut refreshed: Vec<_> = ui.get_pages().iter().collect();
    refreshed[Page::Timers.index()] = page(
        Page::Timers,
        &slices,
        &ViewContext {
            now: context.now + 1,
            ..ViewContext::default()
        },
    );
    pages_model.set_row_data(
        Page::Timers.index(),
        refreshed[Page::Timers.index()].clone(),
    );
    ui.window().take_snapshot().unwrap();
    press(Key::Return);
    assert_eq!(
        ui.get_dashboard_hidden() & 1,
        0,
        "focused collapse control survives timer publication"
    );
    let late_slices = Slices {
        worldstate: Arc::new(WorldstateSlice {
            state: Some(Arc::new(late.clone())),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut updated: Vec<_> = ui.get_pages().iter().collect();
    updated[Page::Timers.index()] = page(Page::Timers, &late_slices, &context);
    pages_model.set_row_data(Page::Timers.index(), updated[Page::Timers.index()].clone());
    ui.window().take_snapshot().unwrap();
    ElementHandle::find_by_accessible_label(&ui, "Minimize VOID FISSURES")
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    let label = format!(
        "{}. Open event",
        ui.get_pages()
            .row_data(Page::Timers.index())
            .unwrap()
            .timer_next
            .text
    );
    ElementHandle::find_by_accessible_label(&ui, &label)
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    let mut ticked: Vec<_> = ui.get_pages().iter().collect();
    ticked[Page::Timers.index()] = page(
        Page::Timers,
        &late_slices,
        &ViewContext {
            now: context.now + 1,
            ..Default::default()
        },
    );
    pages_model.set_row_data(Page::Timers.index(), ticked[Page::Timers.index()].clone());
    ui.window().take_snapshot().unwrap();
    for _ in 0..10 {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(35));
        ui.window().take_snapshot().unwrap();
    }
    assert_eq!(ui.get_dashboard_hidden() & (1 << 8), 0, "fissures expanded");
    assert_ne!(ui.get_dashboard_all() & (1 << 8), 0, "all fissures shown");
    let cards = i_slint_backend_testing::ElementQuery::from_root(&ui)
        .match_inherits("FissureTile")
        .find_all();
    eprintln!(
        "cards {:?}",
        cards
            .iter()
            .map(|card| (card.accessible_label(), card.absolute_position().y))
            .collect::<Vec<_>>()
    );
    let card = ElementHandle::find_by_accessible_label(
        &ui,
        "Lith Survival, node faction Corpus, Fixture 8, 29s remaining",
    )
    .next()
    .expect("ninth Steel Path card is expanded");
    let y = card.absolute_position().y;
    assert!(
        y >= 40.0 && y + card.size().height <= 560.0,
        "target card visible: {y}"
    );
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(500.0, 300.0),
        delta_x: 0.0,
        delta_y: 120.0,
    });
    ui.window().take_snapshot().unwrap();
    let manual = card.absolute_position().y;
    assert!(manual > y, "wheel moves away from target");
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(200));
    ui.window().take_snapshot().unwrap();
    assert!(
        (card.absolute_position().y - manual).abs() < 1.0,
        "one-shot reveal does not override manual scrolling"
    );
    // A removed earlier row moves the target; removing the target replaces it.
    // Neither may send a pending reveal to a different row or the bottom.
    for removed in [0, 8] {
        ui.set_dashboard_hidden(0);
        ui.set_dashboard_all(0);
        ui.set_page(Page::Rewards.index() as i32);
        ui.window().take_snapshot().unwrap();
        let mut updated: Vec<_> = ui.get_pages().iter().collect();
        updated[Page::Timers.index()] = page(Page::Timers, &late_slices, &context);
        pages_model.set_row_data(Page::Timers.index(), updated[Page::Timers.index()].clone());
        ui.set_page(Page::Timers.index() as i32);
        ui.window().take_snapshot().unwrap();
        let initial = ui
            .get_pages()
            .row_data(Page::Timers.index())
            .unwrap()
            .timer_next;
        ElementHandle::find_by_accessible_label(&ui, &format!("{}. Open event", initial.text))
            .next()
            .unwrap()
            .invoke_accessible_default_action();
        let mut changed = late.clone();
        changed.fissures.remove(removed);
        let changed_slices = Slices {
            worldstate: Arc::new(WorldstateSlice {
                state: Some(Arc::new(changed)),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut updated: Vec<_> = ui.get_pages().iter().collect();
        updated[Page::Timers.index()] = page(Page::Timers, &changed_slices, &context);
        assert_ne!(
            initial.identity,
            updated[Page::Timers.index()].timer_next.identity
        );
        pages_model.set_row_data(Page::Timers.index(), updated[Page::Timers.index()].clone());
        ui.window().take_snapshot().unwrap();
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(35));
        ui.window().take_snapshot().unwrap();
        let thumb = ElementHandle::find_by_element_id(&ui, "VerticalScrollBar::thumb")
            .next()
            .unwrap();
        let stopped = thumb.absolute_position().y;
        for _ in 0..10 {
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(35));
            ui.window().take_snapshot().unwrap();
        }
        assert!(
            (thumb.absolute_position().y - stopped).abs() < 1.0,
            "changed target cancels reveal: removed {removed}; scrollbar {stopped} -> {}",
            thumb.absolute_position().y
        );
        assert!(
            ElementHandle::find_by_accessible_label(&ui, "Event changed. Check the next event.")
                .next()
                .is_some()
        );
    }
    // An already stale selection is rejected before beginning the search.
    ui.set_page(Page::Rewards.index() as i32);
    ui.window().take_snapshot().unwrap();
    ui.set_page(Page::Timers.index() as i32);
    ui.window().take_snapshot().unwrap();
    target_current.set(false);
    let current = ui
        .get_pages()
        .row_data(Page::Timers.index())
        .unwrap()
        .timer_next;
    let title = ElementHandle::find_by_element_id(&ui, "PageView::page-title")
        .next()
        .unwrap();
    let start = title.absolute_position().y;
    ElementHandle::find_by_accessible_label(&ui, &format!("{}. Open event", current.text))
        .next()
        .unwrap()
        .invoke_accessible_default_action();
    ui.window().take_snapshot().unwrap();
    assert!((title.absolute_position().y - start).abs() < 1.0);
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "Event changed. Check the next event.")
            .next()
            .is_some()
    );
    ui.hide().unwrap();
}

#[test]
fn next_change_uses_boundaries_ties_and_available_evidence() {
    use runtime::worldstate::data::{Fissure, Worldstate};
    let fissure = |node: &str, expiry_ms| Fissure {
        window: Window {
            activation_ms: NOW - 60_000,
            expiry_ms,
        },
        node: node.into(),
        mission_type: "Survival".into(),
        enemy: "Corpus".into(),
        tier: "Lith".into(),
        tier_num: 1,
        hard: false,
        storm: false,
    };
    let mut state = Worldstate::default();
    state.fissures.push(fissure("Alpha (Earth)", NOW + 30_000));
    state.fissures.push(fissure("Beta (Mars)", NOW + 30_000));
    let mut slice = WorldstateSlice {
        state: Some(Arc::new(state)),
        fetched_at_ms: Some(NOW - 120_000),
        ..Default::default()
    };
    slice.status.last_error = Some("offline".into());
    let project = |slice: WorldstateSlice, now: i64| {
        let slices = Slices {
            worldstate: Arc::new(slice),
            ..Default::default()
        };
        page(
            Page::Timers,
            &slices,
            &ViewContext {
                now: (now / 1000) as u64,
                ..Default::default()
            },
        )
    };
    let before = project(slice.clone(), NOW);
    let cue = before.timer_next;
    assert_eq!(cue.section, ui::TimerSection::Fissures);
    assert_eq!(cue.tab, 0);
    assert_eq!(cue.row, 0);
    assert_eq!(
        cue.text,
        "Next: Lith fissure at Alpha (Earth) ends in 30s · +1 simultaneous"
    );
    assert!(before.note.contains("retained data") && before.note.contains("Fetched 2m 00s ago"));
    let mut replacement = slice.clone();
    Arc::make_mut(replacement.state.as_mut().unwrap()).fissures[0].mission_type = "Defense".into();
    let replacement = project(replacement, NOW).timer_next;
    assert_eq!(
        replacement.text, cue.text,
        "the displayed cue alone cannot identify a replacement"
    );
    assert_ne!(
        replacement.identity, cue.identity,
        "same-position same-title replacement changes identity"
    );
    assert_eq!(
        project(slice.clone(), NOW + 1_000).timer_next.identity,
        cue.identity,
        "seconds do not alter identity"
    );
    assert!(
        project(slice.clone(), NOW + 29_000)
            .timer_next
            .text
            .contains("in 1s")
    );
    assert!(
        !project(slice, NOW + 30_000)
            .timer_next
            .text
            .contains("Alpha")
    );
    let missing = project(WorldstateSlice::default(), NOW);
    assert!(!missing.timer_next.text.contains("fissure"));
    assert!(missing.note.contains("unavailable or still loading"));
}

#[test]
fn next_change_tracks_cycle_transition_and_sparse_alert_rows() {
    use runtime::worldstate::data::{Alert, Reward, Worldstate};
    let project = |slice: WorldstateSlice, now: i64| {
        let slices = Slices {
            worldstate: Arc::new(slice),
            ..Default::default()
        };
        page(
            Page::Timers,
            &slices,
            &ViewContext {
                now: (now / 1000) as u64,
                ..Default::default()
            },
        )
    };
    let edge = 14_400_000;
    let before = project(WorldstateSlice::default(), edge - 3_000);
    assert!(before.timer_next.text.contains("Earth → night in 3s"));
    let after = project(WorldstateSlice::default(), edge);
    assert!(!after.timer_next.text.contains("Earth → night"));
    let cycles = after
        .sections
        .iter()
        .find(|section| section.title == "CYCLES")
        .unwrap();
    assert!(cycles.rows.row_data(0).unwrap().detail.contains("night"));

    let mut state = Worldstate::default();
    for i in 0..10 {
        state.alerts.push(Alert {
            window: Window {
                activation_ms: NOW - 60_000,
                expiry_ms: if i == 0 {
                    NOW - 1_000
                } else if i == 9 {
                    NOW + 30_000
                } else {
                    NOW + 300_000
                },
            },
            node: format!("Fixture {i}"),
            mission_type: "Survival".into(),
            faction: "Corpus".into(),
            min_level: 1,
            max_level: 2,
            reward: Reward::default(),
        });
    }
    let projected = project(
        WorldstateSlice {
            state: Some(Arc::new(state)),
            ..Default::default()
        },
        NOW,
    );
    assert_eq!(projected.timer_next.section, ui::TimerSection::Alerts);
    assert_eq!(
        projected.timer_next.row, 8,
        "expired alerts are absent from projected rows"
    );
    let section = projected
        .sections
        .row_data(projected.timer_next.section_index as usize)
        .unwrap();
    assert_eq!(section.title, "ALERTS");
    assert!(
        section
            .rows
            .row_data(8)
            .unwrap()
            .value
            .contains("Fixture 9")
    );
}

#[test]
fn bounty_cycle_cues_change_at_reported_boundaries() {
    use runtime::worldstate::data::{Worldstate, cycles};
    let project = |bounty: i64, now: i64| {
        let slices = Slices {
            worldstate: Arc::new(WorldstateSlice {
                state: Some(Arc::new(Worldstate {
                    bounty_end_ms: Some(bounty),
                    ..Default::default()
                })),
                ..Default::default()
            }),
            ..Default::default()
        };
        page(
            Page::Timers,
            &slices,
            &ViewContext {
                now: (now / 1_000) as u64,
                ..Default::default()
            },
        )
    };
    for (bounty, boundary) in [
        (1_794_944_265_656, 1_794_944_280_000),
        (1_794_944_235_656, 1_794_944_220_000),
    ] {
        let before = project(bounty, boundary - 1_000);
        let cycle = cycles::zariman(boundary - 1_000, bounty);
        let section = before
            .sections
            .iter()
            .find(|section| section.title == "CYCLES")
            .unwrap();
        let row = section
            .rows
            .iter()
            .find(|row| row.label == "Zariman")
            .unwrap();
        assert!(row.detail.contains(cycle.phase.label()));
        assert!(
            before.timer_next.text.contains("in 1s"),
            "{}",
            before.timer_next.text
        );
        if boundary == 1_794_944_280_000 {
            assert!(
                before.timer_next.text.contains("Zariman"),
                "{}",
                before.timer_next.text
            );
        } else {
            assert!(
                before.timer_next.text.contains("+2 simultaneous"),
                "{}",
                before.timer_next.text
            );
        }
        let after = project(bounty, boundary);
        let section = after
            .sections
            .iter()
            .find(|section| section.title == "CYCLES")
            .unwrap();
        let row = section
            .rows
            .iter()
            .find(|row| row.label == "Zariman")
            .unwrap();
        assert!(row.detail.contains(cycle.next.label()));
        assert_ne!(before.timer_next.identity, after.timer_next.identity);
        assert!(!after.timer_next.text.contains("in 0s"));
    }
}
