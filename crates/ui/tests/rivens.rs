//! Owned Riven rendering and filtering through a synthetic runtime inventory.
use super::snapshot;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use i_slint_backend_testing::{
    ElementHandle, TestingBackend, TestingBackendOptions, mock_elapsed_time,
};
use runtime::Runtime;
use runtime::access::{AccessIntent, AccessMode, PersistedSetup, Preferences};
use runtime::collection::{CollectionIntent, InventoryRead};
use runtime::fake::FakeBackend;
use runtime::rivens::data::{RivenClass, RivenExport, Sheet, SheetTab, formula};
use runtime::rivens::fake::ScriptedRivenData;
use runtime::rivens::{RivenData, Stamped};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, PhysicalSize, VecModel,
};
use ui::shell::{Shell, ShellOptions};
use ui::view::Page;
use warframe_acquisition::{AcquisitionError, AcquisitionFailure, RivenHoldings, RivenRow};

fn row(weapon: &str, rolls: [f32; 2], polarity: &str) -> RivenRow {
    let text =
        serde_json::json!({"compat":weapon,"lim":0,"lvl":8,"lvlReq":12,"rerolls":3,"pol":polarity,
        "buffs":[{"Tag":"WeaponCritChanceMod","Value":formula::raw_roll(rolls[0])},
                 {"Tag":"WeaponCritDamageMod","Value":formula::raw_roll(rolls[1])}],
        "curses":[{"Tag":"WeaponRecoilReductionMod","Value":formula::raw_roll(0.0)}]})
        .to_string();
    RivenRow::new(RivenClass::Rifle.item_type(), Some(text))
}

fn save_snapshot(buffer: &slint::SharedPixelBuffer<slint::Rgba8Pixel>, scale: f32, name: &str) {
    let Some(directory) = std::env::var_os("VOIDVIEW_RIVEN_SNAPSHOTS") else {
        return;
    };
    let path = std::path::PathBuf::from(directory)
        .join(format!("rivens-{name}-{scale:.1}-{}.png", buffer.width()));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let mut encoder = png::Encoder::new(file, buffer.width(), buffer.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(buffer.as_bytes())
        .unwrap();
}

fn until(shell: &Shell, condition: impl Fn() -> bool) {
    let started = Instant::now();
    loop {
        shell.pump();
        if condition() {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn synthetic_rivens_render_filter_and_withdraw_when_hidden() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let data = ScriptedRivenData::new();
    data.set_clock(1000);
    let mut upgrades: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../riven/tests/fixtures/export_upgrades.json"
    ))
    .unwrap();
    let rifle = upgrades["ExportUpgrades"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|item| item["uniqueName"] == RivenClass::Rifle.item_type())
        .unwrap();
    for entry in rifle["upgradeEntries"].as_array_mut().unwrap() {
        let pair = match entry["tag"].as_str().unwrap() {
            "WeaponCritChanceMod" => Some(("crita", "cron")),
            "WeaponCritDamageMod" => Some(("acri", "tis")),
            _ => None,
        };
        if let Some((prefix, suffix)) = pair {
            entry["prefixTag"] = prefix.into();
            entry["suffixTag"] = suffix.into();
        }
    }
    let export = RivenExport::parse(
        &serde_json::to_vec(&upgrades).unwrap(),
        include_bytes!("../../riven/tests/fixtures/export_weapons.json"),
    )
    .unwrap();
    let sheet = Sheet::parse([(
        SheetTab::Primary,
        include_str!("../../riven/tests/fixtures/sheet_primary.csv"),
    )])
    .unwrap();
    data.set_cached_export(Some(Stamped {
        data: Arc::new(export),
        fetched_unix: 1000,
        export_modified_unix: [None; 2],
    }));
    data.set_cached_sheet(Some(Stamped {
        data: Arc::new(sheet),
        fetched_unix: 1000,
        export_modified_unix: [None; 2],
    }));
    let source: Arc<dyn RivenData> = data;
    let fake = Arc::new(
        FakeBackend::new()
            .with_setup(PersistedSetup {
                mode: AccessMode::Full,
                preferences: Preferences::default(),
            })
            .with_riven_data(source),
    );
    let mut read: InventoryRead = runtime::collection::fake_session::inventory();
    let mut veiled = BTreeMap::new();
    veiled.insert(
        "/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod".to_owned(),
        2,
    );
    read.rivens = Some(RivenHoldings::with_coverage(
        vec![
            row("/Lotus/Weapons/Tenno/Rifle/Rifle", [0.99, 0.97], "AP_ATTACK"),
            row("/Lotus/Weapons/Tenno/Rifle/Obscure", [0.4, 0.4], "AP_DEFENSE"),
            RivenRow::new(RivenClass::Rifle.item_type(), Some(serde_json::json!({
            "compat":"/Lotus/Weapons/Tenno/Rifle/UnknownFixture", "lim":0, "lvl":"invalid", "lvlReq":12, "rerolls":0, "pol":"unknown",
            "buffs":[{"Tag":"WeaponCritChanceMod","Value":formula::raw_roll(0.15)}, {"Tag":"WeaponFixtureUnknownMod","Value":formula::raw_roll(0.2)}], "curses":[]
        }).to_string())),
            RivenRow::new(
                RivenClass::Shotgun.item_type(),
                Some(
                    r#"{"challenge":{"Type":"/x/RandomizedKill","Progress":1,"Required":4}}"#
                        .into(),
                ),
            ),
            RivenRow::new(RivenClass::Rifle.item_type(), Some("{bad".into())),
        ],
        veiled,
        true,
    ));
    let original_read = read.clone();
    fake.set_game_read(read);
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Rivens,
            ..Default::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.show().unwrap();
    until(&shell, || shell.slices().setup.mode == AccessMode::Full);
    runtime.dispatch(CollectionIntent::RefreshInventory);
    until(&shell, || {
        ui.get_riven_rows().row_count() == 3
            && shell.slices().rivens.inventory
            && shell.slices().rivens.sheet.fetched_unix.is_some()
    });
    let braton = ui
        .get_riven_rows()
        .iter()
        .find(|row| row.weapon == "Braton")
        .unwrap();
    assert_eq!(braton.title_affix, "Critatis");
    assert!(braton.summary.contains("Rank 8 · 3 rerolls"));
    assert!(braton.grade_summary.contains("Roll strength: S"));
    assert!(braton.grade_summary.contains("Community build fit: Good"));
    assert_eq!(braton.polarity_mark, "V · Madurai");
    assert!(braton.details.contains("Critical Chance") && braton.details.contains("grade S"));
    assert!(!braton.details.contains("value unavailable"));
    assert!(!braton.details.contains("estimated"));
    let positive = braton.stats.row_data(0).unwrap();
    let negative = braton.stats.row_data(2).unwrap();
    assert!(!positive.curse && (positive.quality - 0.99).abs() < 0.001);
    assert!(negative.curse && (negative.quality - 1.0).abs() < 0.001);
    assert!(
        negative.text.starts_with('+'),
        "recoil curse has a positive sign"
    );
    assert!(negative.accessible_detail.contains("negative"));
    assert!(
        negative
            .accessible_detail
            .contains("grade S, roll quality 100 percent")
    );
    assert!(
        negative
            .accessible_detail
            .contains("low on the left to high on the right")
    );
    let obscure = ui
        .get_riven_rows()
        .iter()
        .find(|row| row.weapon == "Obscure Rifle")
        .unwrap();
    assert!(obscure.details.contains("estimated"));
    assert_eq!(obscure.polarity_mark, "D · Vazarin");
    let unknown = ui
        .get_riven_rows()
        .iter()
        .find(|row| row.weapon == "UnknownFixture")
        .unwrap();
    assert!(unknown.grade_summary.contains("weapon unknown"));
    assert!(unknown.details.contains("value unavailable"));
    assert!(unknown.summary.contains("Rank unavailable"));
    assert!(unknown.polarity_mark.is_empty());
    assert!(!unknown.details.contains("estimated"));
    assert!(!unknown.grade_summary.contains("Roll strength: S"));
    assert!(
        unknown
            .grade_summary
            .contains("Community build fit unavailable: weapon unknown")
    );
    assert!(ui.get_riven_pending().contains("2 Rifle veiled"));
    assert!(ui.get_riven_pending().contains("1 Shotgun revealed"));
    assert!(ui.get_riven_pending().contains("1 unreadable"));

    ui.invoke_riven_grade(1);
    until(&shell, || ui.get_riven_rows().row_count() == 1);
    assert_eq!(ui.get_riven_rows().row_data(0).unwrap().weapon, "Braton");
    ui.invoke_riven_search("Unmatched".into());
    until(&shell, || {
        ui.get_riven_status()
            .contains("0 observed matching of 3 readable")
    });
    assert_eq!(ui.get_riven_rows().row_count(), 0);
    ui.invoke_riven_search("Braton".into());
    until(&shell, || ui.get_riven_rows().row_count() == 1);
    ui.invoke_riven_grade(0);
    ui.invoke_riven_search("".into());
    until(&shell, || ui.get_riven_rows().row_count() == 3);
    for label in ["Previous Rivens page", "Next Rivens page"] {
        assert!(
            ElementHandle::find_by_accessible_label(ui, label)
                .next()
                .is_none()
        );
    }
    mock_elapsed_time(Duration::from_millis(10));
    for (width, height, scale) in [
        (900, 560, 1.0),
        (900, 560, 1.6),
        (1040, 800, 1.0),
        (1040, 800, 1.6),
        (1280, 800, 1.0),
        (1280, 800, 1.6),
        (1600, 900, 1.0),
        (1600, 900, 1.6),
    ] {
        let window = ui.window();
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        window.set_size(PhysicalSize::new(
            (width as f32 * scale) as u32,
            (height as f32 * scale) as u32,
        ));
        window.dispatch_event(WindowEvent::Resized {
            size: slint::LogicalSize::new(width as f32, height as f32),
        });
        mock_elapsed_time(Duration::from_millis(10));
        window.take_snapshot().unwrap();
        let image = window.take_snapshot().unwrap();
        let label = format!(
            "{} {}; {}; {} · Polarity: {}; {}",
            braton.weapon,
            braton.title_affix,
            braton.grade_summary,
            braton.summary,
            braton.polarity_mark,
            braton.details
        );
        let item = ElementHandle::find_by_accessible_label(ui, &label)
            .next()
            .unwrap();
        assert_eq!(
            item.accessible_role(),
            Some(i_slint_backend_testing::AccessibleRole::ListItem)
        );
        if width == 900 {
            assert!(item.size().width > 600.0, "minimum width uses one column");
        }
        if width == 1040 {
            assert!(
                item.size().width < 500.0,
                "near-minimum paired cards use two columns"
            );
        }
        let positive_row = ElementHandle::find_by_accessible_label(ui, &positive.accessible_detail)
            .next()
            .unwrap();
        let negative_row = ElementHandle::find_by_accessible_label(ui, &negative.accessible_detail)
            .next()
            .unwrap();
        assert_eq!(positive_row.size(), negative_row.size());
        assert!(positive_row.size().height >= 46.0);
        let track = negative_row
            .query_descendants()
            .match_id("RivenStatRow::track")
            .find_all();
        let marker = negative_row
            .query_descendants()
            .match_id("RivenStatRow::marker")
            .find_all();
        let track = track.first().expect("roll track");
        let marker = marker.first().expect("roll marker");
        for (id, description) in [
            ("RivenStatRow::direction-label", "negative direction"),
            ("RivenStatRow::stat-label", "negative value"),
            ("RivenStatRow::grade-label", "negative grade"),
            ("RivenStatRow::quality-label", "quality scale"),
        ] {
            let labels = negative_row.query_descendants().match_id(id).find_all();
            let label = labels.first().expect(description);
            snapshot::assert_text_ink(&image, label, 0, scale, description, false);
        }
        assert!(
            (marker.absolute_position().x + marker.size().width
                - track.absolute_position().x
                - track.size().width
                + 2.0)
                .abs()
                < 1.0 / scale
        );
        for (index, description) in [
            (0, "Braton"),
            (1, "affix"),
            (2, "roll strength and community fit"),
        ] {
            snapshot::assert_text_ink(&image, &item, index, scale, description, false);
        }
        let labels = item.query_descendants().match_id("Label::t").find_all();
        let weapon_title = labels.first().expect("weapon title label");
        let affix_title = labels.get(1).expect("Riven affix label");
        let weapon_title_end = weapon_title.absolute_position().x + weapon_title.size().width;
        let affix_title_start = affix_title.absolute_position().x;
        assert!(
            affix_title_start >= weapon_title_end && affix_title_start - weapon_title_end <= 10.0,
            "weapon and affix labels stay adjacent at the left of the card"
        );
        let metadata = labels.get(3).expect("rank and polarity metadata label");
        let metadata_position = metadata.absolute_position();
        let metadata_size = metadata.size();
        let card_position = item.absolute_position();
        let card_size = item.size();
        assert!(
            metadata_position.x >= card_position.x
                && metadata_position.x + metadata_size.width <= card_position.x + card_size.width
                && metadata_position.y >= card_position.y
                && metadata_position.y + metadata_size.height <= card_position.y + card_size.height,
            "rank, rerolls and polarity fit within the card content width"
        );
        assert!(item.absolute_position().y >= 0.0 && item.absolute_position().y < height as f32);
        assert_eq!(
            (image.width(), image.height()),
            (
                (width as f32 * scale) as u32,
                (height as f32 * scale) as u32
            )
        );
        save_snapshot(&image, scale, "ready");

        if width == 900 || width == 1280 {
            let auto_height = negative_row.size().height;
            assert_eq!(ui.get_density_preference(), 0);
            ui.set_density_preference(2);
            let compact_image = window.take_snapshot().unwrap();
            let compact_row =
                ElementHandle::find_by_accessible_label(ui, &negative.accessible_detail)
                    .next()
                    .unwrap();
            assert!(compact_row.size().height <= auto_height - 8.0);
            for (id, description) in [
                (
                    "RivenStatRow::direction-label",
                    "compact negative direction",
                ),
                ("RivenStatRow::stat-label", "compact signed value"),
                ("RivenStatRow::grade-label", "compact grade"),
                ("RivenStatRow::quality-label", "compact quality scale"),
            ] {
                let labels = compact_row.query_descendants().match_id(id).find_all();
                snapshot::assert_text_ink(&compact_image, &labels[0], 0, scale, description, false);
            }
            let tracks = compact_row
                .query_descendants()
                .match_id("RivenStatRow::track")
                .find_all();
            assert_eq!(tracks[0].size().height, 10.0);
            let row_end = compact_row.absolute_position().y + compact_row.size().height;
            assert!(tracks[0].absolute_position().y + tracks[0].size().height <= row_end);
            save_snapshot(&compact_image, scale, "compact");
            ui.set_density_preference(0);
            window.take_snapshot().unwrap();
        }

        let original_rows = ui.get_riven_rows();
        let mut long_card = braton.clone();
        let mut long_stats: Vec<_> = long_card.stats.iter().collect();
        long_stats[0].text = "estimated +10000.0% Additional Combo Count Chance against enemies with exceptionally long descriptive names and repeated explanatory qualifying phrases that must remain completely visible while describing conditional heavy attack effects and companion weapon interactions with additional precise status duration information".into();
        long_stats[0].quality = 0.0;
        long_stats[0].accessible_detail =
            "Long positive stat, grade F, roll quality 0 percent".into();
        long_card.stats = ModelRc::new(VecModel::from(long_stats));
        ui.set_riven_rows(ModelRc::new(VecModel::from(vec![long_card])));
        let long_image = window.take_snapshot().unwrap();
        let long_row = ElementHandle::find_by_accessible_label(
            ui,
            "Long positive stat, grade F, roll quality 0 percent",
        )
        .next()
        .unwrap();
        let labels = long_row
            .query_descendants()
            .match_id("RivenStatRow::stat-label")
            .find_all();
        let label = labels.first().expect("long stat label");
        snapshot::assert_text_ink(&long_image, label, 0, scale, "long stat", true);
        let text = label.query_descendants().match_id("Label::t").find_all();
        let text = text.first().expect("long stat text");
        assert!(
            text.size().height > 20.0,
            "long text wraps at {width} scale {scale}"
        );
        assert!(
            long_row.size().height >= text.size().height + 10.0,
            "wrapped text fits its row"
        );
        if width == 900 {
            assert!(
                long_row.size().height > 46.0,
                "long text expands its row at minimum width"
            );
        }
        save_snapshot(&long_image, scale, "long");
        let track = long_row
            .query_descendants()
            .match_id("RivenStatRow::track")
            .find_all();
        let marker = long_row
            .query_descendants()
            .match_id("RivenStatRow::marker")
            .find_all();
        assert!(
            (marker[0].absolute_position().x - track[0].absolute_position().x - 2.0).abs()
                < 1.0 / scale
        );
        ui.set_riven_rows(original_rows);
        window.take_snapshot().unwrap();
    }
    ui.window()
        .dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(900.0, 560.0),
    });
    ui.window().take_snapshot().unwrap();
    for label in [
        "Search Riven weapon",
        "Minimum Riven grade",
        "Scan Screen",
        "REFRESH PUBLIC DATA",
        "Show sources",
        "REFRESH INVENTORY",
    ] {
        let control = ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap();
        let position = control.absolute_position();
        let size = control.size();
        assert!(
            size.width > 0.0
                && size.height > 0.0
                && position.x + size.width <= 900.0
                && position.y + size.height <= 560.0,
            "{label}"
        );
    }
    let search = ElementHandle::find_by_accessible_label(ui, "Search Riven weapon")
        .next()
        .unwrap();
    let pos = search.absolute_position();
    let size = search.size();
    let position = LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::KeyPressed {
        text: "Braton".into(),
    });
    ui.window().dispatch_event(WindowEvent::KeyReleased {
        text: "Braton".into(),
    });
    until(&shell, || shell.slices().rivens.query.weapon == "Braton");
    for key in [Key::Tab, Key::Return, Key::DownArrow, Key::Return] {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    }
    until(&shell, || shell.slices().rivens.query.min_grade.is_some());
    ui.invoke_riven_grade(0);
    ui.invoke_riven_search("".into());
    until(&shell, || {
        shell.slices().rivens.query.min_grade.is_none()
            && shell.slices().rivens.query.weapon.is_empty()
    });

    let control = ElementHandle::find_by_accessible_label(ui, "REFRESH PUBLIC DATA")
        .next()
        .unwrap();
    let pos = control.absolute_position();
    let size = control.size();
    let position = LogicalPosition::new(pos.x + size.width / 2.0, pos.y + size.height / 2.0);
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    let hits = std::rc::Rc::new(std::cell::Cell::new(0));
    let observed = hits.clone();
    ui.on_riven_refresh_inventory(move || observed.set(observed.get() + 1));
    for key in [Key::Tab, Key::Return, Key::Tab, Key::Return] {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    }
    assert_eq!(hits.get(), 1);
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Hide sources")
            .next()
            .is_some()
    );
    for label in ["Show sources", "Hide sources"] {
        ui.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::Return.into(),
        });
        ui.window().dispatch_event(WindowEvent::KeyReleased {
            text: Key::Return.into(),
        });
        assert!(
            ElementHandle::find_by_accessible_label(ui, label)
                .next()
                .is_some()
        );
    }
    let list = ElementHandle::find_by_accessible_label(
        ui,
        "Owned Rivens. Use arrow keys, Page Up, Page Down, Home and End to scroll",
    )
    .next()
    .unwrap();
    assert_eq!(
        list.accessible_role(),
        Some(i_slint_backend_testing::AccessibleRole::List)
    );
    let first = ui.get_riven_rows().row_data(0).unwrap();
    let label = format!(
        "{} {}; {}; {} · Polarity: {}; {}",
        first.weapon,
        first.title_affix,
        first.grade_summary,
        first.summary,
        first.polarity_mark,
        first.details
    );
    let item = ElementHandle::find_by_accessible_label(ui, &label)
        .next()
        .unwrap();
    let top = item.absolute_position().y;
    for key in [Key::Tab, Key::Tab, Key::Tab, Key::End, Key::Home] {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        ui.window().take_snapshot().unwrap();
        if key == Key::End {
            assert!(item.absolute_position().y < top, "End scrolls Rivens");
        }
        if key == Key::Home {
            assert!(
                (item.absolute_position().y - top).abs() < 1.0,
                "Home restores Rivens"
            );
        }
    }
    for key in [
        Key::Backtab,
        Key::Backtab,
        Key::Backtab,
        Key::Backtab,
        Key::Return,
    ] {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    }
    assert_eq!(hits.get(), 2, "Shift+Tab returns to Refresh Inventory");

    // Pagination keeps the responsive layout and replaces the card model on each page.
    let mut many_read = original_read.clone();
    many_read.rivens = Some(RivenHoldings::with_coverage(
        (0..21)
            .map(|_| {
                row(
                    "/Lotus/Weapons/Tenno/Rifle/Rifle",
                    [0.99, 0.97],
                    "AP_ATTACK",
                )
            })
            .collect(),
        BTreeMap::new(),
        true,
    ));
    fake.set_game_read(many_read);
    runtime.dispatch(CollectionIntent::RefreshInventory);
    until(&shell, || {
        ui.get_riven_rows().row_count() == 20 && ui.get_riven_can_next()
    });
    ui.invoke_density_selected(2);
    ui.window().set_size(PhysicalSize::new(1600, 900));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: slint::LogicalSize::new(1600.0, 900.0),
    });
    ui.window().take_snapshot().unwrap();
    assert_eq!(ui.get_riven_page_label(), "1–20 of 21 · Page 1 of 2");
    ui.invoke_riven_next();
    assert_eq!(ui.get_riven_page_label(), "21–21 of 21 · Page 2 of 2");
    assert_eq!(ui.get_riven_rows().row_count(), 1);
    ui.window().take_snapshot().unwrap();
    ui.invoke_riven_previous();
    assert_eq!(ui.get_riven_page_label(), "1–20 of 21 · Page 1 of 2");
    assert_eq!(ui.get_riven_rows().row_count(), 20);
    assert_eq!(ui.get_density_preference(), 2);
    fake.set_game_read(original_read);
    runtime.dispatch(CollectionIntent::RefreshInventory);
    until(&shell, || {
        ui.get_riven_rows().row_count() == 3 && !ui.get_riven_can_next()
    });

    fake.fail_inventory(Some(
        AcquisitionFailure::for_test(AcquisitionError::GameNotRunning).into(),
    ));
    runtime.dispatch(CollectionIntent::RefreshInventory);
    until(&shell, || {
        ui.get_riven_status()
            .contains("retained results may be stale")
    });
    assert_eq!(ui.get_riven_rows().row_count(), 3);

    ui.set_page(Page::Timers.index() as i32);
    ui.invoke_page_changed(Page::Timers.index() as i32);
    runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
    until(&shell, || {
        shell.slices().setup.mode == AccessMode::Companion && !shell.slices().rivens.inventory
    });
    assert!(ui.get_riven_public());
    assert!(!ui.get_overlay_can_scan());
    assert!(
        ui.get_overlay_scan_status()
            .contains("Overlay or Full access")
    );
    assert!(
        ui.get_riven_rows()
            .iter()
            .all(|row| row.summary == "Primary")
    );
    assert!(ui.get_riven_status().contains("Inventory unavailable"));
    let public_card = ui.get_riven_rows().row_data(0).unwrap();
    assert!(public_card.title_affix.is_empty());
    assert!(public_card.polarity_mark.is_empty());
    assert_eq!(public_card.weapon, "Braton");
    assert!(public_card.details.contains("Critical Damage or Multishot"));
    assert!(
        public_card
            .details
            .contains("Corrosive or Viral or Weak Point Damage")
    );
    assert!(
        public_card
            .details
            .contains("Harmless curses: Zoom, Weapon Recoil, Puncture")
    );

    let public_label = format!(
        "{}; {}; {}",
        public_card.weapon, public_card.summary, public_card.details
    );

    assert!(ui.get_riven_pending().is_empty());
    assert_eq!(ui.get_riven_page_label(), "3 builds");
    assert!(
        ui.get_riven_rows().row_count() > 0,
        "cached community rows remain available"
    );
    ui.set_page(Page::Rivens.index() as i32);
    ui.invoke_page_changed(Page::Rivens.index() as i32);
    ui.window().take_snapshot().unwrap();
    assert!(
        ElementHandle::find_by_accessible_label(ui, &public_label)
            .next()
            .is_some()
    );
    for (width, height, scale) in [(1280.0, 800.0, 1.0), (900.0, 560.0, 1.6)] {
        ui.window().dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        ui.window().set_size(PhysicalSize::new(
            (width * scale) as u32,
            (height * scale) as u32,
        ));
        ui.window().dispatch_event(WindowEvent::Resized {
            size: LogicalSize::new(width, height),
        });
        let image = ui.window().take_snapshot().unwrap();
        save_snapshot(&image, scale, "community");
        let card = ElementHandle::find_by_accessible_label(ui, &public_label)
            .next()
            .unwrap();
        let content = card.query_descendants().match_id("Label::t").find_all();
        assert_eq!(content.len(), 3);
        let details = &content[2];
        assert!(
            details.absolute_position().y + details.size().height
                <= card.absolute_position().y + card.size().height + 1.0,
            "expanded community labels stay inside the card at {scale}×"
        );
    }

    ui.invoke_riven_search("braton".into());
    until(&shell, || shell.slices().rivens.query.weapon == "braton");
    assert!(
        ui.get_riven_rows()
            .iter()
            .all(|row| row.weapon.to_lowercase().contains("braton"))
    );
    assert!(ui.get_riven_rows().row_count() > 0);
    ui.invoke_riven_open_settings();
    assert_eq!(ui.get_page(), Page::Setup.index() as i32);
    ui.hide().unwrap();
    drop(shell);
    runtime.shutdown();
}
