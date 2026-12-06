//! Kiosk events from the realtime Proton debug stream, which beats EE.log's lazy flush.

mod common;

use common::{World, set_mtime};
use runtime_api::{KioskEvent, LogSource, Observation};

const MODE: &str =
    "Script [Info]: InventoryTest.lua: InventoryTest - CurrMode: Selling Prime Parts";
const SWF: &str = "Sys [Info]: Created /Lotus/Interface/InventoryTest.swf";
const POPULATE: &str = "Script [Info]: InventoryTest.lua: PopulateGrid()";
const CLOSE: &str = "Script [Info]: InventoryTest.lua: DBG: HudVis 0";
const BAR: &str = "Input [Info]: Subscribing for /Lotus/Interface/ThemedButtonBar.swf with input filter /EE/Types/Input/MenuInputFilter";

/// One game line the way Wine writes it: the debugstr record, then the seh copy of it.
fn proton(text: &str) -> Vec<u8> {
    format!(
        "0638:0648:warn:debugstr:OutputDebugStringA \"1790.317 {text}\\n\"\n\
         0638:0648:warn:seh:dispatch_exception \"1790.317 {text}\\n\"\n"
    )
    .into_bytes()
}

fn kiosk(observations: &[Observation]) -> Vec<(KioskEvent, LogSource)> {
    observations
        .iter()
        .filter_map(|observation| match observation {
            Observation::Kiosk { event, at } => Some((*event, at.source)),
            _ => None,
        })
        .collect()
}

fn setup() -> (World, std::path::PathBuf, std::path::PathBuf) {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    (world, ee, proton)
}

#[test]
fn proton_opens_and_closes_first_and_late_ee_copies_are_ignored() {
    let (mut world, ee, proton_log) = setup();
    for text in [MODE, SWF, POPULATE] {
        world.append(&proton_log, &proton(text));
    }
    assert_eq!(
        kiosk(&world.after(1)),
        [
            (KioskEvent::Opened, LogSource::ProtonDebugStr),
            (KioskEvent::GridPopulated, LogSource::ProtonDebugStr)
        ]
    );
    world.append(&proton_log, &proton(CLOSE));
    world.append(&proton_log, &proton(BAR));
    assert_eq!(
        kiosk(&world.after(1)),
        [(KioskEvent::Closed, LogSource::ProtonDebugStr)]
    );
    for text in [MODE, SWF, POPULATE, CLOSE, BAR] {
        world.append(&ee, format!("10.000 {text}\n").as_bytes());
    }
    assert!(kiosk(&world.after(15)).is_empty(), "no ghost visit");
}

#[test]
fn a_quick_reopen_yields_closed_then_opened_once_each() {
    let (mut world, _, proton_log) = setup();
    world.append(&proton_log, &proton(MODE));
    world.after(1);
    for text in [CLOSE, BAR, MODE, SWF, POPULATE] {
        world.append(&proton_log, &proton(text));
    }
    assert_eq!(
        kiosk(&world.after(1)),
        [
            (KioskEvent::Closed, LogSource::ProtonDebugStr),
            (KioskEvent::Opened, LogSource::ProtonDebugStr),
            (KioskEvent::GridPopulated, LogSource::ProtonDebugStr)
        ]
    );
}

#[test]
fn without_proton_kiosk_lines_ee_log_still_drives_the_kiosk() {
    let (mut world, ee, proton_log) = setup();
    world.append(&proton_log, &proton("Script [Info]: unrelated"));
    world.append(&ee, format!("10.000 {MODE}\n").as_bytes());
    assert_eq!(
        kiosk(&world.after(1)),
        [(KioskEvent::Opened, LogSource::EeLog)]
    );
    world.append(&ee, format!("12.000 {CLOSE}\n").as_bytes());
    assert_eq!(
        kiosk(&world.after(1)),
        [(KioskEvent::Closed, LogSource::EeLog)]
    );
}

fn attach_with_adopted_visit() -> (World, std::path::PathBuf) {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton_log = world.home.join("steam-230410.log");
    world.write(&ee, format!("10.000 {MODE}\n").as_bytes());
    set_mtime(&ee, -5);
    world.write(&proton_log, b"");
    world.start_game(7, 100);
    assert_eq!(
        kiosk(&world.tick()),
        [(KioskEvent::Opened, LogSource::EeLog)]
    );
    (world, proton_log)
}

#[test]
fn a_stale_adopted_open_is_closed_by_the_next_proton_open() {
    let (mut world, proton_log) = attach_with_adopted_visit();
    world.append(&proton_log, &proton(MODE));
    assert_eq!(
        kiosk(&world.after(1)),
        [
            (KioskEvent::Closed, LogSource::ProtonDebugStr),
            (KioskEvent::Opened, LogSource::ProtonDebugStr)
        ]
    );
}

#[test]
fn a_stale_adopted_open_is_settled_by_a_proton_close_and_a_live_one_survives_populate() {
    let (mut world, proton_log) = attach_with_adopted_visit();
    world.append(&proton_log, &proton(POPULATE));
    assert_eq!(
        kiosk(&world.after(1)),
        [(KioskEvent::GridPopulated, LogSource::ProtonDebugStr)]
    );
    world.append(&proton_log, &proton(CLOSE));
    assert_eq!(
        kiosk(&world.after(1)),
        [(KioskEvent::Closed, LogSource::ProtonDebugStr)]
    );
}
