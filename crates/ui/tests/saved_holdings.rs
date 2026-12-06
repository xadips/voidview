//! Cached holdings appear in Full and are withdrawn from hidden views on downgrade.
use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
use runtime::{
    BackendError, Runtime,
    access::{AccessIntent, AccessMode, PersistedSetup, Preferences},
    collection::{Category, CollectionIntent, CollectionRow, RefreshState, fake_session},
    fake::FakeBackend,
    rivens::{SavedRivens, data::RivenClass},
};
use slint::{ComponentHandle, Model};
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};
use ui::{
    shell::{Shell, ShellOptions},
    view::Page,
};
use warframe_acquisition::{RelicRewardIndex, RivenHoldings, RivenRow};

fn until(shell: &Shell, condition: impl Fn() -> bool) {
    let start = Instant::now();
    loop {
        shell.pump();
        if condition() {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn saved_rivens_and_relics_are_visible_in_full_and_withdrawn_when_hidden() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();

    let mut tables = Vec::new();
    for (name, path) in [("Lith A1", "A"), ("Lith B1", "B")] {
        for (suffix, tier) in [
            ("I", "Intact"),
            ("E", "Exceptional"),
            ("F", "Flawless"),
            ("R", "Radiant"),
        ] {
            tables.push(serde_json::json!({
                "uniqueName": format!("/Lotus/Types/Game/Projections/{path}{suffix}"),
                "name": format!("{name} {tier}"),
                "rewards": [{"item": {"name": "Part"}, "chance": 100}]
            }));
        }
    }
    let index = RelicRewardIndex::from_wfcd_json(&serde_json::to_vec(&tables).unwrap()).unwrap();
    let mut saved = fake_session::inventory();
    saved.rows = vec![CollectionRow {
        id: "/Lotus/Types/Game/Projections/AI".into(),
        quantity: 3,
        category: Some(Category::Relic),
        ..Default::default()
    }];
    let captured =
        u64::try_from(saved.meta.as_ref().unwrap().observed_at().unix_seconds()).unwrap();
    let riven = RivenRow::new(RivenClass::Rifle.item_type(), Some(serde_json::json!({
        "compat": "/Lotus/Weapons/Tenno/Rifle/Rifle", "lim": 0, "lvl": 8, "lvlReq": 12,
        "rerolls": 3, "pol": "AP_ATTACK",
        "buffs": [{"Tag": "WeaponCritChanceMod", "Value": 0.1}, {"Tag": "WeaponCritDamageMod", "Value": 0.2}],
        "curses": []
    }).to_string()));
    let holdings = RivenHoldings::with_coverage(vec![riven], BTreeMap::new(), true);
    let backend = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_saved_read(saved)
            .with_cached_relic_catalog(index, 10)
            .with_clock(10),
    );
    backend.set_saved_rivens(Some(
        SavedRivens::from_holdings(&holdings, captured, 1).unwrap(),
    ));
    backend.fail_inventory(Some(BackendError::Unavailable("fixture".into())));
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
    ui.show().unwrap();

    until(&shell, || {
        shell.slices().collection.saved_relic_holdings.is_some()
            && shell.slices().rivens.inventory_saved_at.is_some()
            && ui.get_relic_browse_cards().row_count() == 1
    });
    assert!(
        ui.get_relic_browse_status()
            .contains("Saved inventory · captured")
    );
    assert!(ui.get_relic_browse_status().contains("lower bounds"));
    assert_eq!(
        ui.get_relic_browse_cards().row_data(0).unwrap().ownership,
        "Observed 3"
    );
    assert_eq!(ui.get_relic_browse_owned(), 1);
    ui.invoke_relic_browse_set_owned(0);
    assert_eq!(ui.get_relic_browse_cards().row_count(), 2);
    assert_eq!(
        ui.get_relic_browse_cards().row_data(1).unwrap().ownership,
        "Observed 0"
    );
    ui.invoke_relic_browse_set_owned(1);
    ui.invoke_relic_set_view(1);
    assert!(ui.get_relic_status().contains("Saved inventory · captured"));
    assert!(
        ui.get_relic_rows()
            .row_data(0)
            .unwrap()
            .intact_owned
            .contains("≥3")
    );
    assert_eq!(ui.get_relic_rows().row_count(), 1);
    ui.invoke_relic_set_owned(0);
    assert!(
        ui.get_relic_rows()
            .row_data(1)
            .unwrap()
            .intact_owned
            .contains("≥0")
    );

    runtime.dispatch(CollectionIntent::RefreshInventory);
    until(&shell, || {
        shell.slices().collection.inventory == RefreshState::Failed
    });
    assert!(ui.get_relic_status().contains("refresh failed"));
    assert!(
        ui.get_relic_rows()
            .row_data(0)
            .unwrap()
            .intact_owned
            .contains("≥3")
    );

    ui.set_page(Page::Rivens.index() as i32);
    ui.invoke_page_changed(Page::Rivens.index() as i32);
    assert!(!ui.get_riven_public());
    assert_eq!(ui.get_riven_rows().row_count(), 1);
    assert!(ui.get_riven_status().contains("Saved inventory · captured"));
    assert!(ui.get_riven_status().contains("refresh failed"));

    ui.set_page(Page::Timers.index() as i32);
    ui.invoke_page_changed(Page::Timers.index() as i32);
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    until(&shell, || {
        shell.slices().setup.mode == AccessMode::Companion
            && shell.slices().collection.saved_relic_holdings.is_none()
            && !shell.slices().rivens.inventory
    });
    assert!(ui.get_riven_public());
    assert_eq!(ui.get_riven_rows().row_count(), 0);
    assert_eq!(ui.get_relic_browse_cards().row_count(), 2);
    assert_eq!(ui.get_relic_browse_owned(), 0);
    ui.set_page(Page::Relics.index() as i32);
    ui.invoke_page_changed(Page::Relics.index() as i32);
    ui.invoke_relic_set_view(0);
    assert_eq!(ui.get_relic_browse_cards().row_count(), 2);
    assert_eq!(ui.get_relic_rows().row_count(), 2);
    assert!(
        ui.get_relic_browse_cards()
            .iter()
            .all(|card| card.ownership == "Owned unknown")
    );
    assert!(
        ui.get_relic_rows()
            .iter()
            .all(|card| card.status.contains("Owned unknown"))
    );
    ui.set_page(Page::Rivens.index() as i32);
    ui.invoke_page_changed(Page::Rivens.index() as i32);
    assert!(ui.get_riven_public());
    assert_eq!(ui.get_riven_rows().row_count(), 0);
    ui.set_page(Page::Relics.index() as i32);
    ui.invoke_page_changed(Page::Relics.index() as i32);
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Full));
    until(&shell, || {
        shell.slices().collection.saved_relic_holdings.is_some() && ui.get_relic_browse_owned() == 1
    });
    assert_eq!(ui.get_relic_browse_cards().row_count(), 1);
    assert_eq!(
        ui.get_relic_browse_cards().row_data(0).unwrap().ownership,
        "Observed 3"
    );
    ui.hide().unwrap();
    runtime.shutdown();
}
