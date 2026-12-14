//! Offline Worldstate activity projection and interaction checks.
use crate::harness;
use runtime::{
    Slices,
    worldstate::{
        WorldstateSlice,
        data::{Fissure, Invasion, InvasionSide, Reward, Window, Worldstate},
    },
};
use slint::Model;
use std::sync::Arc;
use ui::view::{Page, ViewContext, page};

const NOW: i64 = 1_794_941_225_000;

fn fissure(name: &str, tier: u8, hard: bool, storm: bool, start: i64, end: i64) -> Fissure {
    Fissure {
        window: Window {
            activation_ms: start,
            expiry_ms: end,
        },
        node: name.into(),
        mission_type: "Rescue".into(),
        enemy: "Corpus".into(),
        tier: "fixture".into(),
        tier_num: tier,
        hard,
        storm,
    }
}
fn invasion(node: &str, infested: bool, goal: i64, percent: f64) -> Invasion {
    Invasion {
        activation_ms: NOW,
        node: node.into(),
        attacker: InvasionSide {
            faction: if infested { "Infested" } else { "Grineer" }.into(),
            reward: Reward {
                credits: 5000,
                items: vec!["Fieldron".into()],
            },
        },
        defender: InvasionSide {
            faction: "Corpus".into(),
            reward: Reward::default(),
        },
        vs_infestation: infested,
        count: 0,
        goal,
        completed: false,
        completion_percent: percent,
    }
}
fn world() -> Worldstate {
    let mut world = Worldstate::default();
    for i in 0..6 {
        world.fissures.push(fissure(
            &format!("Node {i} (Earth)"),
            i + 1,
            false,
            false,
            NOW,
            NOW + 61_000,
        ));
    }
    world
        .fissures
        .push(fissure("Steel (Mars)", 2, true, false, NOW, NOW + 30_000));
    world
        .fissures
        .push(fissure("Storm (Venus)", 3, true, true, NOW, NOW + 30_000));
    world
        .fissures
        .push(fissure("Expired", 1, false, false, NOW - 5000, NOW));
    world
        .fissures
        .push(fissure("Future", 1, false, false, NOW + 1000, NOW + 5000));
    let mut unknown = fissure("Unknown (Void)", 0, false, false, NOW, NOW + 5000);
    unknown.enemy.clear();
    unknown.tier.clear();
    world.fissures.push(unknown);
    let mut novel = fissure("Novel (Void)", 0, false, false, NOW, NOW + 5000);
    novel.tier = "Future era".into();
    world.fissures.push(novel);
    world.invasions = vec![
        invasion("Contested", false, 100, 75.0),
        invasion("Outbreak", true, 100, 25.0),
        invasion("Bad goal", false, 0, 0.0),
    ];
    let mut future = invasion("Future invasion", false, 100, 50.0);
    future.activation_ms = NOW + 1;
    let mut completed = invasion("Completed invasion", false, 100, 50.0);
    completed.completed = true;
    world.invasions.extend([future, completed]);
    world
}
fn project(world: Worldstate, error: bool, now: i64) -> ui::PageData {
    let mut slice = WorldstateSlice {
        state: Some(Arc::new(world)),
        fetched_at_ms: Some(NOW - 120_000),
        ..Default::default()
    };
    if error {
        slice.status.last_error = Some("offline".into());
    }
    page(
        Page::Timers,
        &Slices {
            worldstate: Arc::new(slice),
            ..Default::default()
        },
        &ViewContext {
            now: (now / 1000) as u64,
            ..Default::default()
        },
    )
}

#[test]
fn fixture_keeps_activity_evidence_and_boundaries() {
    let result = project(world(), true, NOW);
    assert!(result.note.contains("retained data") && result.note.contains("offline"));
    let fissures = result
        .sections
        .iter()
        .find(|s| s.title == "VOID FISSURES")
        .unwrap();
    assert_eq!(fissures.fissures_normal.row_count(), 8);
    assert_eq!(fissures.fissures_steel.row_count(), 1);
    assert_eq!(fissures.fissures_storm.row_count(), 1);
    assert_eq!(fissures.fissures_normal.row_data(5).unwrap().tier, "Omnia");
    assert_eq!(
        fissures.fissures_normal.row_data(0).unwrap().remaining,
        "1m 1s"
    );
    let missing = fissures.fissures_normal.row_data(6).unwrap();
    assert_eq!(missing.tier, "Unknown tier");
    assert_eq!(missing.faction, "Unknown");
    let novel = fissures.fissures_normal.row_data(7).unwrap();
    assert_eq!(novel.tier, "Future era");
    assert_eq!(novel.tier_number, 0);
    assert!(
        fissures
            .fissures_storm
            .row_data(0)
            .unwrap()
            .storm_steel_path
    );
    let invasions = result
        .sections
        .iter()
        .find(|s| s.title == "INVASIONS")
        .unwrap()
        .invasions;
    assert_eq!(invasions.row_count(), 3);
    let first = invasions.row_data(0).unwrap();
    assert_eq!(first.progress_label, "Attacker share · 75%");
    assert_eq!(first.progress, 0.75);
    assert_eq!(first.attacker_reward, "5000 credits, Fieldron");
    assert_eq!(first.defender_reward, "No listed reward");
    assert_eq!(
        invasions.row_data(1).unwrap().progress_label,
        "Defender progress · 75%"
    );
    let invalid = invasions.row_data(2).unwrap();
    assert!(!invalid.progress_known);
    assert_eq!(invalid.progress_label, "Progress unavailable");
    let later = project(world(), false, NOW + 61_000);
    let expired = later
        .sections
        .iter()
        .find(|s| s.title == "VOID FISSURES")
        .unwrap();
    assert_eq!(expired.fissures_normal.row_count(), 0);
}

#[test]
fn tabs_and_cards_survive_publication_and_collapse() {
    use i_slint_backend_testing::ElementHandle;
    use slint::{
        ComponentHandle, LogicalPosition, LogicalSize, ModelRc, PhysicalSize, VecModel,
        platform::{Key, PointerEventButton, WindowEvent},
    };
    use ui::view::pages;
    harness::set_headless_platform(false);
    let slices = Slices {
        worldstate: Arc::new(WorldstateSlice {
            state: Some(Arc::new(world())),
            ..Default::default()
        }),
        ..Default::default()
    };
    let context = ViewContext {
        now: (NOW / 1000) as u64,
        ..Default::default()
    };
    let mut page_data = pages(&slices, &context);
    let timer = &mut page_data[Page::Timers.index()];
    let activities: Vec<_> = timer
        .sections
        .iter()
        .filter(|s| s.title == "VOID FISSURES" || s.title == "INVASIONS")
        .collect();
    timer.sections = ModelRc::new(VecModel::from(activities));
    let ui = ui::MainWindow::new().unwrap();
    let weak = ui.as_weak();
    ui.on_dashboard_more(move |index| {
        if let Some(ui) = weak.upgrade() {
            ui.set_dashboard_all(ui.get_dashboard_all() ^ (1 << index));
        }
    });
    let weak = ui.as_weak();
    ui.on_dashboard_toggle(move |index| {
        if let Some(ui) = weak.upgrade() {
            ui.set_dashboard_hidden(ui.get_dashboard_hidden() ^ (1 << index));
        }
    });
    ui.set_pages(ModelRc::new(VecModel::from(page_data)));
    ui.set_page(Page::Timers.index() as i32);
    ui.show().unwrap();
    let click = |label: &str| {
        let target = ElementHandle::find_by_accessible_label(&ui, label)
            .next()
            .unwrap_or_else(|| panic!("missing {label}"));
        let p = target.absolute_position();
        let s = target.size();
        let position = LogicalPosition::new(p.x + s.width / 2.0, p.y + s.height / 2.0);
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
    };
    let has = |label: &str| {
        ElementHandle::find_by_accessible_label(&ui, label)
            .next()
            .is_some()
    };
    for (width, scale) in [(900.0, 1.0), (1350.0, 1.0), (900.0, 1.6)] {
        ui.window().dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        ui.window().set_size(PhysicalSize::new(
            (width * scale) as u32,
            (560.0 * scale) as u32,
        ));
        ui.window().dispatch_event(WindowEvent::Resized {
            size: LogicalSize::new(width, 560.0),
        });
        let snapshot = ui.window().take_snapshot().unwrap();
        if let Ok(directory) = std::env::var("VOIDVIEW_ACTIVITY_SNAPSHOTS") {
            harness::write_png(
                &snapshot,
                std::path::Path::new(&format!("{directory}/timer-{width}-{scale}.png")),
            );
        }
        let track = ElementHandle::find_by_element_id(&ui, "InvasionTile::progress-track")
            .next()
            .unwrap();
        let fill = ElementHandle::find_by_element_id(&ui, "InvasionTile::progress-fill")
            .next()
            .unwrap();
        assert!(
            (track.absolute_position().x - fill.absolute_position().x).abs() < 0.1,
            "progress fill starts at the track edge"
        );
        assert!(
            (fill.size().width / track.size().width - 0.75).abs() < 0.01,
            "progress fill depicts its labeled fraction"
        );
        let tab = ElementHandle::find_by_accessible_label(&ui, "Normal fissures")
            .next()
            .unwrap();
        assert!(
            tab.size().width > 20.0 && tab.size().height >= 25.0,
            "tab usable at {width} scale {scale}"
        );
        assert!(has(
            "Lith Rescue, node faction Corpus, Node 0 (Earth), 1m 1s remaining"
        ));
    }
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    ui.window().take_snapshot().unwrap();
    assert!(!has(
        "Omnia Rescue, node faction Corpus, Node 5 (Earth), 1m 1s remaining"
    ));
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(300.0, 300.0),
        delta_x: 0.0,
        delta_y: -400.0,
    });
    ui.window().take_snapshot().unwrap();
    click("Show all VOID FISSURES");
    assert_eq!(ui.get_dashboard_all(), 1 << 8, "Show all callback");
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(300.0, 300.0),
        delta_x: 0.0,
        delta_y: -400.0,
    });
    ui.window().take_snapshot().unwrap();
    assert!(has(
        "Omnia Rescue, node faction Corpus, Node 5 (Earth), 1m 1s remaining"
    ));
    ui.set_dashboard_all(0);
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position: LogicalPosition::new(300.0, 300.0),
        delta_x: 0.0,
        delta_y: 400.0,
    });
    ui.window().take_snapshot().unwrap();
    click("Steel Path fissures");
    assert!(has(
        "Meso Rescue, node faction Corpus, Steel (Mars), 30s remaining"
    ));
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: Key::RightArrow.into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: Key::RightArrow.into(),
    });
    assert!(has(
        "Neo Rescue, Steel Path, node faction Corpus, Storm (Venus), 30s remaining"
    ));
    let refreshed: Vec<_> = ui.get_pages().iter().collect();
    ui.set_pages(ModelRc::new(VecModel::from(refreshed)));
    assert!(has(
        "Neo Rescue, Steel Path, node faction Corpus, Storm (Venus), 30s remaining"
    ));
    click("Minimize VOID FISSURES");
    assert!(!has("Storms fissures"));
    ui.set_dashboard_hidden(0);
    assert!(has(
        "Neo Rescue, Steel Path, node faction Corpus, Storm (Venus), 30s remaining"
    ));
    ui.hide().unwrap();
}

#[test]
fn activity_status_distinguishes_fresh_cached_stale_and_failed() {
    for (refreshed, age, failed, unverified) in [
        (true, 30_000, false, false),
        (false, 30_000, false, true),
        (true, 120_000, false, true),
        (true, 30_000, true, true),
    ] {
        let mut slice = WorldstateSlice {
            state: Some(Arc::new(Worldstate::default())),
            fetched_at_ms: Some(NOW - age),
            ..Default::default()
        };
        slice.status.refreshed = refreshed;
        if failed {
            slice.status.last_error = Some("offline".into());
        }
        let result = page(
            Page::Timers,
            &Slices {
                worldstate: Arc::new(slice),
                ..Default::default()
            },
            &ViewContext {
                now: (NOW / 1000) as u64,
                ..Default::default()
            },
        );
        for title in ["VOID FISSURES", "INVASIONS"] {
            let section = result.sections.iter().find(|s| s.title == title).unwrap();
            assert_eq!(section.rows.row_count(), usize::from(unverified), "{title}");
            if unverified {
                assert!(
                    section
                        .rows
                        .row_data(0)
                        .unwrap()
                        .value
                        .contains("unverified")
                );
            }
        }
    }
}

#[test]
fn worldstate_fetch_age_uses_shared_hour_format() {
    let result = project(
        Worldstate::default(),
        true,
        NOW + 14 * 3_600_000 + 57 * 60_000,
    );
    assert!(
        result.note.contains("Fetched 14h 59m ago"),
        "{}",
        result.note
    );
}
