//! Synthetic dialog records exercise both log routes without retaining record text.
mod common;
use common::World;
use runtime_api::{LogSource, Observation};

fn cues(events: &[Observation]) -> Vec<(bool, LogSource)> {
    events
        .iter()
        .filter_map(|event| match event {
            Observation::RivenChatPreview { open, at } => Some((*open, at.source)),
            _ => None,
        })
        .collect()
}

#[test]
fn realtime_open_delayed_echo_nesting_and_close() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\\n10.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\\n\"\n");
    let open = world.after(1);
    assert_eq!(cues(&open), [(true, LogSource::ProtonDebugStr)]);
    assert!(!format!("{open:?}").contains("Synthetic"));
    world.append(&ee, b"10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\n10.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\n");
    assert!(cues(&world.after(15)).is_empty());
    world.append(&ee, b"11.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 2\n12.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\n13.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 0\n");
    assert_eq!(cues(&world.after(1)), [(false, LogSource::EeLog)]);
}

#[test]
fn mixed_timestamp_realtime_records_open_and_delayed_file_echo_does_not_reopen() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\\n10.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\\n\"\n");
    assert_eq!(cues(&world.after(1)), [(true, LogSource::ProtonDebugStr)]);
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 0\\n\"\n");
    assert_eq!(cues(&world.after(1)), [(false, LogSource::ProtonDebugStr)]);
    world.append(&ee, b"10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\n10.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\n");
    assert!(cues(&world.after(1)).is_empty());
}

#[test]
fn untimed_file_echo_after_cache_expiry_never_reopens() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\\n10.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\\n11.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 0\\n\"\n");
    assert_eq!(
        cues(&world.after(1)),
        [
            (true, LogSource::ProtonDebugStr),
            (false, LogSource::ProtonDebugStr)
        ]
    );
    world.advance(31);
    world.append(&ee, b"Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\nScript [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\n");
    assert!(cues(&world.tick()).is_empty());
}

#[test]
fn older_and_equal_timestamped_file_replays_cannot_reopen() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\\n10.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\\n11.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 0\\n\"\n");
    assert_eq!(
        cues(&world.after(1)),
        [
            (true, LogSource::ProtonDebugStr),
            (false, LogSource::ProtonDebugStr)
        ]
    );
    world.advance(31);
    world.append(&ee, b"10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\n10.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\n11.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 0\n");
    assert!(cues(&world.tick()).is_empty());
    world.append(&ee, b"12.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\n12.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\n");
    assert_eq!(cues(&world.after(1)), [(true, LogSource::EeLog)]);
}

#[test]
fn untimed_proton_makes_realtime_authoritative_until_epoch_change() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\\nScript [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\\nScript [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 0\\n\"\n");
    assert_eq!(
        cues(&world.after(1)),
        [
            (true, LogSource::ProtonDebugStr),
            (false, LogSource::ProtonDebugStr)
        ]
    );
    world.advance(31);
    world.append(&ee, b"50.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\n50.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\n");
    assert!(cues(&world.tick()).is_empty());
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\\nScript [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\\n\"\n");
    assert_eq!(cues(&world.after(1)), [(true, LogSource::ProtonDebugStr)]);
}

#[test]
fn old_file_records_after_uptime_rollback_do_not_reset_chat_watermark() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"100.000 Sys [Info]: fresh\n");
    world.after(1);
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"110.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\\n110.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\\n111.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 0\\n\"\n");
    assert_eq!(
        cues(&world.after(1)),
        [
            (true, LogSource::ProtonDebugStr),
            (false, LogSource::ProtonDebugStr)
        ]
    );
    world.advance(31);
    world.append(&ee, b"10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\n10.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\n");
    assert!(cues(&world.tick()).is_empty());
}

#[test]
fn ee_replacement_ignores_old_chat_but_accepts_newer_timed_file_cues() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\\n10.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\\n11.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 0\\n\"\n");
    assert_eq!(
        cues(&world.after(1)),
        [
            (true, LogSource::ProtonDebugStr),
            (false, LogSource::ProtonDebugStr)
        ]
    );
    let replacement = ee.with_extension("replacement");
    world.write(&replacement, b"10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\n10.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\n");
    std::fs::rename(replacement, &ee).unwrap();
    assert!(cues(&world.after(1)).is_empty());
    world.append(&ee, b"12.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\n12.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\n");
    assert_eq!(cues(&world.after(1)), [(true, LogSource::EeLog)]);
}

#[test]
fn duplicate_markers_at_same_uptime_cannot_reopen_after_close() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\\n10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\\n10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 0\\n\"\n");
    assert_eq!(
        cues(&world.after(1)),
        [
            (true, LogSource::ProtonDebugStr),
            (false, LogSource::ProtonDebugStr)
        ]
    );
    world.advance(31);
    world.append(&ee, b"10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\n10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\n");
    assert!(cues(&world.tick()).is_empty());
}

#[test]
fn proton_file_replacement_does_not_replay_old_ee_echoes() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\\nScript [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\\nScript [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 0\\n\"\n");
    assert_eq!(
        cues(&world.after(1)),
        [
            (true, LogSource::ProtonDebugStr),
            (false, LogSource::ProtonDebugStr)
        ]
    );
    world.advance(31);
    let replacement = proton.with_extension("replacement");
    world.write(&replacement, b"");
    std::fs::rename(replacement, &proton).unwrap();
    world.tick();
    world.append(&ee, b"10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\n10.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\n");
    assert!(cues(&world.after(1)).is_empty());
}

#[test]
fn ee_rollback_does_not_discard_simultaneous_fresh_proton_chat() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"100.000 Sys [Info]: current\n");
    world.after(1);
    world.append(&ee, b"10.000 Sys [Info]: delayed\n");
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"110.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\\n110.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\\n\"\n");
    assert_eq!(cues(&world.after(1)), [(true, LogSource::ProtonDebugStr)]);
}

#[test]
fn ee_replacement_preserves_untimed_proton_authority() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\\nScript [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\\nScript [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 0\\n\"\n");
    assert_eq!(
        cues(&world.after(1)),
        [
            (true, LogSource::ProtonDebugStr),
            (false, LogSource::ProtonDebugStr)
        ]
    );
    let replacement = ee.with_extension("replacement");
    world.write(&replacement, b"10.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\n10.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\n");
    std::fs::rename(replacement, &ee).unwrap();
    assert!(cues(&world.after(1)).is_empty());
}

#[test]
fn new_game_process_resets_untimed_proton_authority() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"0.001 Sys [Info]: boot\n");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0638:0648:warn:debugstr:OutputDebugStringA \"Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\\nScript [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\\nScript [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 0\\n\"\n");
    assert_eq!(
        cues(&world.after(1)),
        [
            (true, LogSource::ProtonDebugStr),
            (false, LogSource::ProtonDebugStr)
        ]
    );
    world.stop_process(7);
    world.after(1);
    world.start_game(8, 200);
    world.after(1);
    world.append(&ee, b"20.000 Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 1\n20.100 Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic\n");
    assert_eq!(cues(&world.after(1)), [(true, LogSource::EeLog)]);
}
