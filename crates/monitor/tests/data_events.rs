//! Synthetic log events: no live desktop or game is used.
mod common;
use common::World;
use runtime_api::Observation;

const OFFER: &str = "100.000 Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to accept this trade? You are offering:\nInvented Part\nand will receive from Example the following:\nPLATINUM x 50\n, leftItem=/Menu/Confirm_Item_Ok, rightItem=/Menu/Confirm_Item_Cancel)\n";
const SUCCESS: &str = "101.000 Script [Info]: Dialog.lua: Dialog::CreateOk(description=The trade was successful!, leftItem=/Menu/Confirm_Item_Ok)\n";
const TITLED_OFFER: &str = "100.000 Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to accept this trade? You are offering:\n\nPLATINUM x 100\n\n\n\nand will receive from Example the following:\n\nInvented Mod (Max Rank 10), title= leftItem=/Menu/Confirm_Item_Ok, rightItem=/Menu/Confirm_Item_Cancel)\n";
const SELECT: &str = "100.500 Script [Info]: Dialog.lua: SendResult_MENU_SELECT()\n";
const RESULT: &str = "100.600 Script [Info]: Dialog.lua: Dialog::SendResult(4)\n";
const TITLED_SUCCESS: &str = "101.000 Script [Info]: Dialog.lua: Dialog::CreateOk(description=The trade was successful!, title= leftItem=/Menu/Confirm_Item_Ok)\n";

fn setup(full: bool) -> (World, std::path::PathBuf) {
    let mut world = World::new();
    world.engine.set_private_history(full);
    let path = world.steam_log();
    world.write(
        &path,
        format!(
            "0.001 Sys [Diag]: Current time: x {}\n0.002 Sys [Info]: boot\n",
            common::NOW_HEADER
        )
        .as_bytes(),
    );
    world.start_game(7, 100);
    world.tick();
    (world, path)
}
#[test]
fn split_offer_requires_full_and_real_success() {
    for enabled in [false, true] {
        let (mut world, path) = setup(enabled);
        let split = OFFER.len() / 2;
        world.append(&path, &OFFER.as_bytes()[..split]);
        assert!(
            !world
                .after(1)
                .iter()
                .any(|e| matches!(e, Observation::TradeCompleted(_)))
        );
        world.append(&path, &OFFER.as_bytes()[split..]);
        world.after(1);
        world.append(&path, SUCCESS.as_bytes());
        let events = world.after(1);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Observation::TradeCompleted(_)))
                .count(),
            usize::from(enabled)
        );
    }
}

#[test]
fn titled_dialog_records_selected_trade_and_preserves_items() {
    let (mut world, path) = setup(true);
    for line in [TITLED_OFFER, SELECT, RESULT, TITLED_SUCCESS] {
        world.append(&path, line.as_bytes());
        let events = world.after(1);
        if line == TITLED_SUCCESS {
            let trade = events
                .iter()
                .find_map(|e| match e {
                    Observation::TradeCompleted(t) => Some(t),
                    _ => None,
                })
                .unwrap();
            assert_eq!(trade.at, common::NOW + 101);
            assert_eq!(trade.offered, [("PLATINUM".into(), 100)]);
            assert_eq!(trade.received, [("Invented Mod (Max Rank 10)".into(), 1)]);
        } else {
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, Observation::TradeCompleted(_)))
            );
        }
    }
}

#[test]
fn a_trade_flushed_late_is_recorded_at_its_game_time() {
    // The offer is at uptime 100 s; the game only flushes it 16 s or 300 s later.
    for read_at in [116, 400] {
        let (mut world, path) = setup(true);
        for line in [TITLED_OFFER, SELECT, RESULT, TITLED_SUCCESS] {
            world.append(&path, line.as_bytes());
        }
        let events = world.after(read_at);
        let trades: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Observation::TradeCompleted(t) => Some(t.at),
                _ => None,
            })
            .collect();
        assert_eq!(trades, [common::NOW + 101], "read at {read_at} s");
    }
}

#[test]
fn delayed_merged_network_message_does_not_drop_trade() {
    let (mut world, path) = setup(true);
    let offer = concat!(
        "100.000 Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=",
        "Are you sure you want to accept this trade? You are offering:\n",
        "PLATINUM x 30\nand will receive from Example the following:\n",
        "Invented Arcane \u{e0aa}\u{e0aa}\u{e0aa}\u{e0a8}\u{e0a8}\n",
        "Invented Arcane \u{e0a8}\u{e0a8}\u{e0a8}\u{e0a8}\u{e0a8}\n",
        "Invented Arcane \u{e0a8}\u{e0a8}\u{e0a8}\u{e0a8}\u{e0a8}\n",
        ", leftItem=/Menu/Confirm_Item_Ok, rightItem=/Menu/Confirm_Item_Cancel)\n",
    );
    for line in [
        offer,
        "88.000 Net [Info]: 100.500 Net [Info]: delayed\nunrelated continuation\n",
        SELECT,
        RESULT,
        TITLED_SUCCESS,
    ] {
        world.append(&path, line.as_bytes());
    }
    let events = world.after(1);
    let trade = events
        .iter()
        .find_map(|e| match e {
            Observation::TradeCompleted(t) => Some(t),
            _ => None,
        })
        .unwrap();
    assert_eq!(trade.received.len(), 3);
    assert!(
        trade.received[0]
            .0
            .ends_with("\u{e0aa}\u{e0aa}\u{e0aa}\u{e0a8}\u{e0a8}")
    );
    assert!(
        trade.received[1]
            .0
            .ends_with("\u{e0a8}\u{e0a8}\u{e0a8}\u{e0a8}\u{e0a8}")
    );
}

#[test]
fn titled_dialog_rejects_cancel_and_unselected_result() {
    for intermediate in [
        "100.500 Script [Info]: Dialog.lua: SendResult_MENU_CANCEL()\n",
        RESULT,
        "100.500 Script [Info]: Dialog.lua: SendResult_MENU_SELECT()\n100.600 Script [Info]: Dialog.lua: Dialog::SendResult(5)\n",
    ] {
        let (mut world, path) = setup(true);
        for line in [TITLED_OFFER, intermediate, TITLED_SUCCESS] {
            world.append(&path, line.as_bytes());
        }
        assert!(
            !world
                .after(1)
                .iter()
                .any(|e| matches!(e, Observation::TradeCompleted(_)))
        );
    }
}
#[test]
fn local_reward_counts_once_and_excludes_squad() {
    let (mut world, path) = setup(true);
    world.append(&path, b"99.000 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized\n100.000 Sys [Info]: VoidProjections: another player gets reward /Lotus/Invented\n101.000 Sys [Info]: VoidProjections: local player gets reward /Lotus/Invented\n101.000 Sys [Info]: VoidProjections: local player gets reward /Lotus/Invented\n");
    let events = world.after(1);
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, Observation::RelicOpened { .. }))
            .count(),
        1
    );
}

#[test]
fn an_offer_seen_before_promotion_cannot_be_recorded() {
    let (mut world, path) = setup(false);
    world.append(&path, OFFER.as_bytes());
    world.after(1);
    world.engine.set_private_history(true);
    world.append(&path, SUCCESS.as_bytes());
    assert!(
        !world
            .after(1)
            .iter()
            .any(|e| matches!(e, Observation::TradeCompleted(_)))
    );
}

#[test]
fn buffered_trades_before_activation_are_rejected() {
    let (mut world, path) = setup(false);
    world.after(105);
    world.engine.set_private_history(true);
    world.tick();

    // Both lines arrived after activation, but their log timestamps precede it.
    world.append(&path, OFFER.as_bytes());
    world.append(&path, SUCCESS.as_bytes());
    assert!(
        !world
            .tick()
            .iter()
            .any(|e| matches!(e, Observation::TradeCompleted(_)))
    );

    // A later confirmation cannot complete an offer from before activation either.
    world.append(&path, OFFER.replace("100.000", "102.000").as_bytes());
    world.append(&path, SUCCESS.replace("101.000", "106.000").as_bytes());
    assert!(
        !world
            .after(1)
            .iter()
            .any(|e| matches!(e, Observation::TradeCompleted(_)))
    );

    // The activation second is ambiguous at log timestamp precision.
    world.append(&path, OFFER.replace("100.000", "105.000").as_bytes());
    world.append(&path, SUCCESS.replace("101.000", "106.000").as_bytes());
    assert!(
        !world
            .tick()
            .iter()
            .any(|e| matches!(e, Observation::TradeCompleted(_)))
    );

    world.append(&path, OFFER.replace("100.000", "107.000").as_bytes());
    world.append(&path, SUCCESS.replace("101.000", "108.000").as_bytes());
    assert!(
        world
            .after(2)
            .iter()
            .any(|e| matches!(e, Observation::TradeCompleted(_)))
    );
}

#[test]
fn buffered_relic_reward_before_activation_is_not_counted() {
    let (mut world, path) = setup(false);
    world.after(105);
    world.engine.set_private_history(true);
    world.tick();
    world.after(1);
    world.append(&path, b"104.000 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized\n105.000 Sys [Info]: VoidProjections: local player gets reward /Lotus/Invented\n");
    assert!(
        !world
            .tick()
            .iter()
            .any(|e| matches!(e, Observation::RelicOpened { .. }))
    );
    world.append(&path, b"106.000 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized\n107.000 Sys [Info]: VoidProjections: local player gets reward /Lotus/Invented\n");
    let events = world.after(1);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Observation::RelicOpened { at, .. } if *at == common::NOW + 107))
    );
}

#[test]
fn relic_history_requires_a_validated_utc_anchor() {
    let mut world = World::new();
    world.engine.set_private_history(true);
    let path = world.steam_log();
    world.write(&path, b"0.001 Sys [Info]: boot\n");
    world.start_game(7, 100);
    world.tick();
    world.after(100);
    world.append(&path, b"100.000 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized\n101.000 Sys [Info]: VoidProjections: local player gets reward /Lotus/Invented\n");
    assert!(
        !world
            .after(1)
            .iter()
            .any(|e| matches!(e, Observation::RelicOpened { .. }))
    );
}

#[test]
fn uninitialized_rewards_do_not_count() {
    let (mut world, path) = setup(true);
    world.append(
        &path,
        b"100.000 Sys [Info]: VoidProjections: local player gets reward /Lotus/Invented\n",
    );
    assert!(
        !world
            .after(1)
            .iter()
            .any(|e| matches!(e, Observation::RelicOpened { .. }))
    );
}

#[test]
fn injected_dates_cannot_change_trade_clock_and_select_keeps_offer() {
    let (mut world, path) = setup(true);
    world.append(
        &path,
        format!("99.000 Net [Info]: diagnostic {}\n", common::STALE_HEADER).as_bytes(),
    );
    world.append(&path, OFFER.as_bytes());
    world.after(1);
    world.append(
        &path,
        b"100.500 Script [Info]: Dialog.lua: SendResult_MENU_SELECT()\n",
    );
    world.append(&path, SUCCESS.as_bytes());
    let events = world.after(1);
    let trade = events
        .iter()
        .find_map(|e| match e {
            Observation::TradeCompleted(t) => Some(t),
            _ => None,
        })
        .unwrap();
    assert_eq!(trade.at, common::NOW + 101);
}

#[test]
fn unrelated_channels_cannot_forge_relic_events() {
    let (mut world, path) = setup(true);
    world.append(&path, b"99.000 Net [Info]: Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized\n100.000 Net [Info]: Sys [Info]: VoidProjections: local player gets reward /Lotus/Invented\n");
    assert!(
        !world
            .after(1)
            .iter()
            .any(|e| matches!(e, Observation::RelicOpened { .. }))
    );
    world.append(&path, b"101.000 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized\n102.000 Net [Info]: Sys [Info]: VoidProjections: local player gets reward /Lotus/Invented\n");
    assert!(
        !world
            .after(1)
            .iter()
            .any(|e| matches!(e, Observation::RelicOpened { .. }))
    );
}

#[test]
fn old_valid_clock_cannot_record_a_trade() {
    let mut world = World::new();
    world.engine.set_private_history(true);
    let path = world.steam_log();
    world.write(
        &path,
        format!(
            "0.001 Sys [Diag]: Current time: x {}\n",
            common::STALE_HEADER
        )
        .as_bytes(),
    );
    world.start_game(7, 100);
    world.tick();
    world.append(&path, OFFER.as_bytes());
    world.append(&path, SUCCESS.as_bytes());
    assert!(
        !world
            .after(1)
            .iter()
            .any(|e| matches!(e, Observation::TradeCompleted(_)))
    );
}

#[test]
fn uptime_restart_accepts_only_the_new_session_header() {
    let (mut world, path) = setup(true);
    world.append(&path, b"500.000 Sys [Info]: previous session\n");
    world.after(1);
    world.append(
        &path,
        format!("0.001 Sys [Diag]: Current time: x {}\n", common::NOW_HEADER).as_bytes(),
    );
    world.append(&path, OFFER.as_bytes());
    world.append(&path, SUCCESS.as_bytes());
    let events = world.after(1);
    let trade = events
        .iter()
        .find_map(|e| match e {
            Observation::TradeCompleted(t) => Some(t),
            _ => None,
        })
        .unwrap();
    assert_eq!(trade.at, common::NOW + 101);
}

#[test]
fn header_arriving_just_after_attach_anchors_trade() {
    let mut world = World::new();
    world.engine.set_private_history(true);
    let path = world.steam_log();
    world.write(&path, b"0.001 Sys [Info]: boot\n");
    world.start_game(7, 100);
    world.tick();
    world.append(
        &path,
        format!("0.002 Sys [Diag]: Current time: x {}\n", common::NOW_HEADER).as_bytes(),
    );
    world.append(&path, OFFER.as_bytes());
    world.append(&path, SUCCESS.as_bytes());
    assert!(
        world
            .after(1)
            .iter()
            .any(|e| matches!(e, Observation::TradeCompleted(_)))
    );
}

#[test]
fn header_arriving_after_early_uptime_is_ignored() {
    let mut world = World::new();
    world.engine.set_private_history(true);
    let path = world.steam_log();
    world.write(&path, b"0.001 Sys [Info]: boot\n");
    world.start_game(7, 100);
    world.tick();
    world.append(&path, b"20.000 Sys [Info]: boot completed\n");
    world.after(1);
    world.append(
        &path,
        format!(
            "20.001 Sys [Diag]: Current time: x {}\n",
            common::NOW_HEADER
        )
        .as_bytes(),
    );
    world.append(&path, OFFER.as_bytes());
    world.append(&path, SUCCESS.as_bytes());
    assert!(
        !world
            .after(1)
            .iter()
            .any(|e| matches!(e, Observation::TradeCompleted(_)))
    );
}

#[test]
fn account_change_discards_partial_trade_before_delayed_success() {
    let (mut world, path) = setup(true);
    world.append(&path, OFFER.as_bytes());
    world.after(1);
    world.append(
        &path,
        b"100.500 Sys [Info]: Logged out\n100.600 Sys [Info]: Logged in synthetic\n",
    );
    world.append(&path, SUCCESS.as_bytes());
    let events = world.after(1);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Observation::TradeCompleted(_)))
    );
}

#[test]
fn completed_trade_before_logout_in_one_batch_is_preserved_in_order() {
    let (mut world, path) = setup(true);
    world.append(&path, OFFER.as_bytes());
    world.append(&path, SUCCESS.as_bytes());
    world.append(&path, b"102.000 Sys [Info]: Logged out\n");
    let events = world.after(1);
    let relevant: Vec<_> = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                Observation::TradeCompleted(_) | Observation::AccountLogout
            )
        })
        .collect();
    assert!(matches!(
        relevant.as_slice(),
        [Observation::TradeCompleted(_), Observation::AccountLogout]
    ));
}
