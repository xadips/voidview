mod common;

use common::World;
use monitor::proton::decode;
use runtime_api::{LogSource, Observation, RewardEvent};

fn reward_events(observations: &[Observation]) -> Vec<(RewardEvent, LogSource)> {
    observations
        .iter()
        .filter_map(|observation| match observation {
            Observation::RewardScreen { event, at } => Some((event.clone(), at.source)),
            _ => None,
        })
        .collect()
}

#[test]
fn decodes_wine_ansi_and_wide_records_and_rejects_invalid_envelopes() {
    assert_eq!(
        decode(r#"1.0:0048:004c:warn:seh:OutputDebugStringA "caf\xc3\xa9 \"hi\"\\\n""#).as_deref(),
        Some("café \"hi\"\\\n")
    );
    assert_eq!(
        decode(r#"0048:004c:trace:debugstr:OutputDebugStringW L"music \266a \d83d\de80""#)
            .as_deref(),
        Some("music ♪ 🚀")
    );
    for invalid in [
        r#"0048:004c:warn:seh:OutputDebugStringA "cut"..."#,
        r#"0048:004c:warn:seh:OutputDebugStringA "bad\xq0""#,
        r#"0048:004c:warn:seh:OutputDebugStringW L"bad\d800""#,
        r#"0048:004c:warn:seh:Other "hello""#,
        r#"0048:004c:fixme:seh:OutputDebugStringA "hello""#,
        r#"0048:004c:warn:seh:OutputDebugStringA "unterminated"#,
    ] {
        assert_eq!(decode(invalid), None);
    }
}

#[test]
fn proton_arrives_first_and_delayed_ee_echoes_pair_once_per_card() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    let lines = [
        "Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI",
        "Script [Info]: ProjectionRewardChoice.lua: Got rewards",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionsCountdown.lua: Initialize timer nil 15",
    ];
    for line in lines {
        world.append(
            &proton,
            format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\\n\"\n").as_bytes(),
        );
    }
    let events = reward_events(&world.after(1));
    assert!(events.contains(&(RewardEvent::Opened, LogSource::ProtonDebugStr)));
    assert!(events.contains(&(
        RewardEvent::Choices {
            expected_choices: 3,
            local_reward_path: None
        },
        LogSource::ProtonDebugStr
    )));
    for line in lines {
        world.append(&ee, format!("10.000 {line}\n").as_bytes());
    }
    world.mono_ms += 7_500;
    assert!(reward_events(&world.tick()).is_empty());
    world.append(
        &ee,
        b"11.000 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down\n",
    );
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Closed, LogSource::EeLog)]
    );
}

#[test]
fn missing_proton_never_blocks_ee_and_existing_proton_is_not_replayed() {
    let mut world = World::new();
    let ee = world.steam_log();
    world.write(&ee, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(
        &ee,
        b"10.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n",
    );
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Opened, LogSource::EeLog)]
    );
}

#[test]
fn same_tick_prefers_proton_and_new_process_discards_echoes() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    let line = "Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI";
    world.append(
        &proton,
        format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\"\n").as_bytes(),
    );
    world.append(&ee, format!("10.000 {line}\n").as_bytes());
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Opened, LogSource::ProtonDebugStr)]
    );
    world.stop_process(7);
    world.start_game(9, 200);
    world.after(1);
    world.append(&ee, format!("11.000 {line}\n").as_bytes());
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Opened, LogSource::EeLog)]
    );
}

#[test]
fn same_tick_ee_only_precursor_still_arms_proton_cards() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(
        &ee,
        b"10.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n",
    );
    for line in [
        "Script [Info]: ProjectionRewardChoice.lua: Got rewards",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionsCountdown.lua: Initialize timer nil 15",
    ] {
        world.append(
            &proton,
            format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\"\n").as_bytes(),
        );
    }
    let events = reward_events(&world.after(1));
    assert!(events.contains(&(RewardEvent::Opened, LogSource::EeLog)));
    assert!(events.contains(&(
        RewardEvent::Choices {
            expected_choices: 2,
            local_reward_path: None
        },
        LogSource::ProtonDebugStr
    )));
}

#[test]
fn partial_proton_without_opener_does_not_hide_delayed_ee_batch() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    let lines = [
        "Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI",
        "Script [Info]: ProjectionRewardChoice.lua: Got rewards",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionsCountdown.lua: Initialize timer nil 15",
    ];
    for line in &lines[1..] {
        world.append(
            &proton,
            format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\"\n").as_bytes(),
        );
    }
    assert!(reward_events(&world.after(1)).is_empty());
    for line in lines {
        world.append(&ee, format!("10.000 {line}\n").as_bytes());
    }
    world.mono_ms += 7_500;
    let events = reward_events(&world.tick());
    assert!(events.contains(&(RewardEvent::Opened, LogSource::EeLog)));
    assert!(events.contains(&(
        RewardEvent::Choices {
            expected_choices: 3,
            local_reward_path: None
        },
        LogSource::EeLog
    )));
}

#[test]
fn delayed_ee_adds_roster_and_card_evidence_missing_from_proton() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    let open = "Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI";
    let got = "Script [Info]: ProjectionRewardChoice.lua: Got rewards";
    let card = "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!";
    let timer = "Script [Info]: ProjectionsCountdown.lua: Initialize timer nil 15";
    for line in [open, got, card, card, timer] {
        world.append(
            &proton,
            format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\"\n").as_bytes(),
        );
    }
    assert!(reward_events(&world.after(1)).contains(&(
        RewardEvent::Choices {
            expected_choices: 2,
            local_reward_path: None
        },
        LogSource::ProtonDebugStr
    )));
    for line in [
        open,
        "Sys [Info]: VoidProjections: Client got reward info from de1e7ed00000000000000005",
        got,
        card,
        card,
        card,
        timer,
    ] {
        world.append(&ee, format!("10.000 {line}\n").as_bytes());
    }
    world.mono_ms += 7_500;
    let events = reward_events(&world.tick());
    assert!(events.iter().any(|(event, source)| matches!(event, RewardEvent::ResponsesComplete { responders, .. } if responders.len() == 1) && *source == LogSource::EeLog));
    assert!(events.contains(&(
        RewardEvent::Choices {
            expected_choices: 3,
            local_reward_path: None
        },
        LogSource::EeLog
    )));
}

#[test]
fn existing_proton_file_is_not_replayed_and_new_file_is_followed() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    let record = b"0048:004c:warn:seh:OutputDebugStringA \"Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\"\n";
    world.write(&ee, b"");
    world.write(&proton, record);
    world.start_game(7, 100);
    assert!(reward_events(&world.tick()).is_empty());
    world.append(&proton, record);
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Opened, LogSource::ProtonDebugStr)]
    );
}

#[test]
fn configured_proton_directory_is_used() {
    let mut world = World::with(|config| {
        let path = config.home.join("proton-logs");
        config.env = config
            .env
            .clone()
            .with("PROTON_LOG_DIR", path.to_str().unwrap());
    });
    let ee = world.steam_log();
    let proton = world.home.join("proton-logs/steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\"\n");
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Opened, LogSource::ProtonDebugStr)]
    );
}

#[test]
fn uptime_restart_on_first_line_discards_old_reward_and_echo_state() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    let open = "Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI";
    world.append(&ee, format!("500.000 {open}\n").as_bytes());
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Opened, LogSource::EeLog)]
    );
    world.append(&ee, format!("1.000 {open}\n").as_bytes());
    assert_eq!(
        reward_events(&world.after(1)),
        [
            (RewardEvent::Closed, LogSource::EeLog),
            (RewardEvent::Opened, LogSource::EeLog)
        ]
    );
}

#[test]
fn same_tick_restart_uses_ee_for_unchanged_proton_file() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"500.000 Sys [Info]: heartbeat\n");
    world.after(1);
    let lines = [
        "Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI",
        "Script [Info]: ProjectionRewardChoice.lua: Got rewards",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionsCountdown.lua: Initialize timer nil 15",
    ];
    for line in lines {
        world.append(
            &proton,
            format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\"\n").as_bytes(),
        );
        world.append(&ee, format!("1.000 {line}\n").as_bytes());
    }
    let events = reward_events(&world.after(1));
    assert!(events.contains(&(RewardEvent::Opened, LogSource::EeLog)));
    assert!(events.contains(&(
        RewardEvent::Choices {
            expected_choices: 2,
            local_reward_path: None
        },
        LogSource::EeLog
    )));
}

#[test]
fn truncating_an_old_proton_inode_reads_fresh_records() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, &vec![b'x'; 2048]);
    // File creation predates the synthetic session floor, as with an overwritten old inode.
    world.unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    world.start_game(7, 100);
    world.tick();
    world.write(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\"\n");
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Opened, LogSource::ProtonDebugStr)]
    );
}

#[test]
fn wide_ansi_fallback_pairs_do_not_double_count_cards() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    let lines = [
        "Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI",
        "Script [Info]: ProjectionRewardChoice.lua: Got rewards",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionsCountdown.lua: Initialize timer nil 15",
    ];
    for line in lines {
        world.append(&proton, format!("0048:004c:warn:seh:OutputDebugStringW L\"{line}\"\n0048:004c:warn:seh:OutputDebugStringA \"{line}\"\n").as_bytes());
    }
    let events = reward_events(&world.after(1));
    assert!(events.contains(&(
        RewardEvent::Choices {
            expected_choices: 2,
            local_reward_path: None
        },
        LogSource::ProtonDebugStr
    )));
}

#[test]
fn uptime_restart_closes_old_screen_before_later_new_opener() {
    let mut world = World::new();
    let ee = world.steam_log();
    world.write(&ee, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(
        &ee,
        b"500.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n",
    );
    world.after(1);
    world.append(&ee, b"1.000 Sys [Info]: new session heartbeat\n");
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Closed, LogSource::EeLog)]
    );
    world.append(
        &ee,
        b"2.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n",
    );
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Opened, LogSource::EeLog)]
    );
}

#[test]
fn wine_fallback_coalescing_requires_same_thread() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    for line in [
        "Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI",
        "Script [Info]: ProjectionRewardChoice.lua: Got rewards",
    ] {
        world.append(
            &proton,
            format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\"\n").as_bytes(),
        );
    }
    let card = "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!";
    world.append(&proton, format!("0048:004c:warn:seh:OutputDebugStringW L\"{card}\"\n0048:0050:warn:seh:OutputDebugStringA \"{card}\"\n").as_bytes());
    world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Script [Info]: ProjectionsCountdown.lua: Initialize timer nil 15\"\n");
    assert!(reward_events(&world.after(1)).contains(&(
        RewardEvent::Choices {
            expected_choices: 2,
            local_reward_path: None
        },
        LogSource::ProtonDebugStr
    )));
}

#[test]
fn restart_heartbeat_discards_ambiguous_proton_sequence_until_ee_fallback() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"500.000 Sys [Info]: heartbeat\n");
    world.after(1);
    world.append(&ee, b"1.000 Sys [Info]: new heartbeat\n");
    for line in [
        "Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI",
        "Script [Info]: ProjectionRewardChoice.lua: Got rewards",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionsCountdown.lua: Initialize timer nil 15",
    ] {
        world.append(
            &proton,
            format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\"\n").as_bytes(),
        );
    }
    assert!(reward_events(&world.after(1)).is_empty());
    world.append(
        &ee,
        b"2.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n",
    );
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Opened, LogSource::EeLog)]
    );
}

#[test]
fn wide_fallback_survives_intervening_seh_traces() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    for line in [
        "Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI",
        "Script [Info]: ProjectionRewardChoice.lua: Got rewards",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionsCountdown.lua: Initialize timer nil 15",
    ] {
        world.append(&proton, format!("0048:004c:warn:seh:OutputDebugStringW L\"{line}\"\n0048:004c:trace:seh:dispatch_exception unrelated\n0048:004c:warn:seh:OutputDebugStringA \"{line}\"\n").as_bytes());
    }
    let events = reward_events(&world.after(1));
    assert!(events.contains(&(
        RewardEvent::Choices {
            expected_choices: 2,
            local_reward_path: None
        },
        LogSource::ProtonDebugStr
    )));
}

#[test]
fn distinct_debug_string_on_thread_clears_wide_fallback_candidate() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    for line in [
        "Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI",
        "Script [Info]: ProjectionRewardChoice.lua: Got rewards",
    ] {
        world.append(
            &proton,
            format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\"\n").as_bytes(),
        );
    }
    let card = "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!";
    world.append(&proton, format!("0048:004c:warn:seh:OutputDebugStringW L\"{card}\"\n0048:004c:warn:seh:OutputDebugStringA \"other\"\n0048:004c:warn:seh:OutputDebugStringA \"{card}\"\n").as_bytes());
    world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Script [Info]: ProjectionsCountdown.lua: Initialize timer nil 15\"\n");
    assert!(reward_events(&world.after(1)).contains(&(
        RewardEvent::Choices {
            expected_choices: 2,
            local_reward_path: None
        },
        LogSource::ProtonDebugStr
    )));
}

#[test]
fn restart_retains_proton_records_from_new_file_identity() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"old");
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"500.000 Sys [Info]: heartbeat\n");
    world.after(1);
    world.append(&ee, b"1.000 Sys [Info]: new heartbeat\n");
    std::fs::rename(&proton, proton.with_extension("old")).unwrap();
    world.write(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\"\n");
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Opened, LogSource::ProtonDebugStr)]
    );
}

#[test]
fn old_proton_sequence_with_identical_new_ee_opener_is_not_replayed() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"500.000 Sys [Info]: heartbeat\n");
    world.after(1);
    world.append(
        &ee,
        b"1.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n",
    );
    for line in [
        "Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI",
        "Script [Info]: ProjectionRewardChoice.lua: Got rewards",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionRewardChoice.lua: Missing icon data!",
        "Script [Info]: ProjectionsCountdown.lua: Initialize timer nil 15",
    ] {
        world.append(
            &proton,
            format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\"\n").as_bytes(),
        );
    }
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Opened, LogSource::EeLog)]
    );
}

#[test]
fn ambiguous_restart_discards_proton_backlog_beyond_read_limit() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"500.000 Sys [Info]: heartbeat\n");
    world.after(1);
    let junk = b"unrelated trace\n".repeat(monitor::tail::MAX_READ as usize / 16 + 100);
    world.append(&proton, &junk);
    let open = b"0048:004c:warn:seh:OutputDebugStringA \"Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\"\n";
    world.append(&proton, open);
    world.append(&ee, b"1.000 Sys [Info]: new heartbeat\n");
    assert!(reward_events(&world.after(1)).is_empty());
    assert!(reward_events(&world.after(1)).is_empty());
    world.append(&proton, open);
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Opened, LogSource::ProtonDebugStr)]
    );
}

#[test]
fn restart_discards_old_unterminated_record_suffix() {
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"500.000 Sys [Info]: heartbeat\n");
    world.after(1);
    world.append(&proton, b"stale partial");
    world.append(&ee, b"1.000 Sys [Info]: new heartbeat\n");
    world.after(1);
    world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\"\n");
    assert!(reward_events(&world.after(1)).is_empty());
    world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\"\n");
    assert_eq!(
        reward_events(&world.after(1)),
        [(RewardEvent::Opened, LogSource::ProtonDebugStr)]
    );
}

#[test]
fn status_reports_observed_proton_reward_lines_only_once_per_session() {
    use common::health;
    use runtime_api::HealthState;

    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    assert_eq!(health(&world.tick()).unwrap().message, "Reading EE.log");
    world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"unrelated\"\n0048:004c:warn:seh:OutputDebugStringA \"cut\"...\n");
    assert!(health(&world.after(1)).is_none());
    world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\"\n");
    let observed = health(&world.after(1)).unwrap();
    assert_eq!(observed.state, HealthState::Ready);
    assert_eq!(
        observed.message,
        "Reading EE.log; Proton reward debug strings observed this session"
    );
    world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Script [Info]: ProjectionRewardChoice.lua: Missing icon data!\"\n");
    assert!(
        health(&world.after(1)).is_none(),
        "further lines do not repeat status"
    );
    world.stop_process(7);
    world.start_game(9, 200);
    let restarted = health(&world.after(1)).unwrap();
    assert_eq!(restarted.message, "Reading EE.log");
}

#[test]
fn proton_status_does_not_hide_ee_failure_or_missing_ee() {
    use common::health;
    use runtime_api::HealthState;
    let mut world = World::new();
    let proton = world.home.join("steam-230410.log");
    world.write(&proton, b"");
    world.start_game(7, 100);
    assert_eq!(health(&world.tick()).unwrap().state, HealthState::Idle);
    world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\"\n");
    let observed = health(&world.after(1)).unwrap();
    assert_eq!(observed.state, HealthState::Idle);
    assert!(observed.message.contains("Waiting for EE.log"));
    assert!(
        observed
            .message
            .contains("Proton reward debug strings observed")
    );
    let degraded = health(&world.after(35)).unwrap();
    assert_eq!(degraded.state, HealthState::Degraded);
    assert!(
        degraded
            .message
            .contains("Proton reward debug strings observed")
    );
    let ee = world.steam_log();
    world.write(&ee, b"");
    assert_eq!(health(&world.after(5)).unwrap().state, HealthState::Ready);
    std::fs::remove_file(&ee).unwrap();
    std::fs::create_dir_all(&ee).unwrap();
    let failed = health(&world.after(1)).unwrap();
    assert_eq!(failed.state, HealthState::Failed);
    assert!(failed.message.contains("EE.log could not be read"));
    assert!(
        failed
            .message
            .contains("Proton reward debug strings observed")
    );
}

#[test]
fn ambiguous_restart_does_not_advertise_discarded_proton_records() {
    use common::health;
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"500.000 Sys [Info]: heartbeat\n");
    world.after(1);
    world.append(&ee, b"1.000 Sys [Info]: new heartbeat\n");
    world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\"\n");
    assert!(health(&world.after(1)).is_none());
}

#[test]
fn unreadable_proton_leaves_ee_status_and_reward_events_unchanged() {
    use common::health;
    use runtime_api::HealthState;
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    std::fs::create_dir_all(&proton).unwrap();
    world.start_game(7, 100);
    let startup = health(&world.tick()).unwrap();
    assert_eq!(startup.state, HealthState::Ready);
    assert_eq!(startup.message, "Reading EE.log");
    world.append(
        &ee,
        b"1.000 Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\n",
    );
    let next = world.after(1);
    assert!(health(&next).is_none());
    assert_eq!(
        reward_events(&next),
        [(RewardEvent::Opened, LogSource::EeLog)]
    );
}

#[test]
fn ee_uptime_restart_forgets_prior_proton_observation() {
    use common::health;
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"500.000 Sys [Info]: heartbeat\n");
    world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Sys [Info]: VoidProjections: OpenVoidProjectionRewardScreenRMI\"\n");
    assert!(
        health(&world.after(1))
            .unwrap()
            .message
            .contains("Proton reward debug strings observed")
    );
    world.append(&ee, b"1.000 Sys [Info]: new heartbeat\n");
    assert_eq!(health(&world.after(1)).unwrap().message, "Reading EE.log");
}

#[test]
fn picker_proton_close_blocks_late_ee_open() {
    use runtime_api::RelicPickerEvent;
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    let open = "Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid";
    let close = "Sys [Info]: Subscribing for /Lotus/Interface/MapRedux.swf MapReduxInputFilter";
    for line in [open, close] {
        world.append(
            &proton,
            format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\\n\"\n").as_bytes(),
        );
    }
    let events: Vec<_> = world
        .after(1)
        .into_iter()
        .filter_map(|v| match v {
            Observation::RelicPicker { event, .. } => Some(event),
            _ => None,
        })
        .collect();
    assert_eq!(events, [RelicPickerEvent::Opened, RelicPickerEvent::Closed]);
    world.append(&ee, format!("10.000 {open}\n").as_bytes());
    assert!(
        !world
            .after(1)
            .iter()
            .any(|v| matches!(v, Observation::RelicPicker { .. }))
    );
}

#[test]
fn picker_falls_back_to_ee_and_closes_on_map() {
    use runtime_api::RelicPickerEvent;
    let mut world = World::new();
    let ee = world.steam_log();
    world.write(&ee, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"10.000 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid\n11.000 Sys [Info]: Subscribing for /Lotus/Interface/MapRedux.swf MapReduxInputFilter\n");
    let events: Vec<_> = world
        .after(1)
        .into_iter()
        .filter_map(|v| match v {
            Observation::RelicPicker { event, at } => Some((event, at.source)),
            _ => None,
        })
        .collect();
    assert_eq!(
        events,
        [
            (RelicPickerEvent::Opened, LogSource::EeLog),
            (RelicPickerEvent::Closed, LogSource::EeLog)
        ]
    );
}

#[test]
fn picker_restart_keeps_fresh_proton_and_ignores_ee_echo() {
    use runtime_api::RelicPickerEvent;
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"old");
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"500.000 Sys [Info]: heartbeat\n");
    world.after(1);
    world.append(
        &ee,
        b"1.000 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid\n",
    );
    std::fs::rename(&proton, proton.with_extension("old")).unwrap();
    world.write(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid\"\n");
    let events: Vec<_> = world
        .after(1)
        .into_iter()
        .filter_map(|v| match v {
            Observation::RelicPicker { event, at } => Some((event, at.source)),
            _ => None,
        })
        .collect();
    assert_eq!(
        events,
        [(RelicPickerEvent::Opened, LogSource::ProtonDebugStr)]
    );
}

#[test]
fn unrelated_proton_map_close_does_not_disable_ee_picker() {
    use runtime_api::RelicPickerEvent;
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Sys [Info]: Subscribing for /Lotus/Interface/MapRedux.swf MapReduxInputFilter\"\n");
    world.after(1);
    world.append(
        &ee,
        b"10.000 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid\n",
    );
    let events: Vec<_> = world
        .after(1)
        .into_iter()
        .filter_map(|v| match v {
            Observation::RelicPicker { event, at } => Some((event, at.source)),
            _ => None,
        })
        .collect();
    assert_eq!(events, [(RelicPickerEvent::Opened, LogSource::EeLog)]);
}

#[test]
fn picker_returns_to_ee_when_no_recent_proton_picker_cue_arrives() {
    use runtime_api::RelicPickerEvent;
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    let open = "Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid";
    world.append(
        &proton,
        format!("0048:004c:warn:seh:OutputDebugStringA \"{open}\\n\"\n").as_bytes(),
    );
    let first = world.after(1);
    assert!(first.iter().any(|entry| matches!(entry,
        Observation::RelicPicker { event: RelicPickerEvent::Opened, at }
        if at.source == LogSource::ProtonDebugStr)));
    world.append(&ee, format!("40.000 {open}\n").as_bytes());
    let later = world.after(31);
    assert!(later.iter().any(|entry| matches!(entry,
        Observation::RelicPicker { event: RelicPickerEvent::Opened, at }
        if at.source == LogSource::EeLog)));
}

#[test]
fn picker_ee_close_and_revisit_follow_partial_proton_open() {
    use runtime_api::RelicPickerEvent;
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid\"\n");
    world.after(1);
    world.append(&ee, b"10.000 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid\n11.000 Sys [Info]: Subscribing for /Lotus/Interface/MapRedux.swf MapReduxInputFilter\n12.000 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid\n");
    let events: Vec<_> = world
        .after(1)
        .into_iter()
        .filter_map(|v| match v {
            Observation::RelicPicker { event, .. } => Some(event),
            _ => None,
        })
        .collect();
    assert_eq!(events, [RelicPickerEvent::Closed, RelicPickerEvent::Opened]);
}

#[test]
fn picker_timed_proton_rejects_old_ee_and_accepts_newer_visit() {
    use runtime_api::RelicPickerEvent;
    let mut world = World::new();
    let ee = world.steam_log();
    let proton = world.home.join("steam-230410.log");
    world.write(&ee, b"");
    world.write(&proton, b"");
    world.start_game(7, 100);
    world.tick();
    world.append(&proton, b"0048:004c:warn:seh:OutputDebugStringA \"10.000 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid\"\n0048:004c:warn:seh:OutputDebugStringA \"11.000 Sys [Info]: Subscribing for /Lotus/Interface/MapRedux.swf MapReduxInputFilter\"\n");
    world.after(1);
    world.append(&ee, b"10.000 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid\n11.000 Sys [Info]: Subscribing for /Lotus/Interface/MapRedux.swf MapReduxInputFilter\n12.000 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid\n");
    let events: Vec<_> = world
        .after(1)
        .into_iter()
        .filter_map(|v| match v {
            Observation::RelicPicker { event, at } => Some((event, at.source)),
            _ => None,
        })
        .collect();
    assert_eq!(events, [(RelicPickerEvent::Opened, LogSource::EeLog)]);
}

#[test]
fn picker_reopens_after_each_endless_reward_with_or_without_proton() {
    use runtime_api::RelicPickerEvent::{Closed, Opened};

    for proton_enabled in [false, true] {
        let mut world = World::new();
        let ee = world.steam_log();
        let proton = world.home.join("steam-230410.log");
        world.write(&ee, b"");
        if proton_enabled {
            world.write(&proton, b"");
        }
        world.start_game(7, 100);
        world.tick();
        let source = if proton_enabled {
            LogSource::ProtonDebugStr
        } else {
            LogSource::EeLog
        };
        let mut actual = Vec::new();
        let batches: &[(&[&str], &[_])] = &[
            (
                &[
                    "10.000 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid",
                    "10.001 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGridEnd",
                    "10.050 Script [Info]: ThemedProjectionManager.lua: LoadingComplete",
                ],
                &[(Opened, source)],
            ),
            (
                &[
                    "25.000 Sys [Info]: Subscribing for /Lotus/Interface/MapRedux.swf MapReduxInputFilter",
                ],
                &[(Closed, source)],
            ),
            (
                &[
                    "300.000 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized",
                    "315.000 Script [Info]: ProjectionRewardChoice.lua: Selection countdown done",
                    "315.000 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down",
                    "315.025 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid",
                    "315.026 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGridEnd",
                    "315.026 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid",
                    "315.027 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGridEnd",
                    "315.050 Script [Info]: ThemedProjectionManager.lua: LoadingComplete",
                ],
                &[(Opened, source)],
            ),
            (
                &["330.000 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized"],
                &[(Closed, source)],
            ),
            (
                &[
                    "600.000 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized",
                    "615.000 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down",
                    "615.025 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid",
                    "615.026 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGridEnd",
                    "615.026 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid",
                    "615.027 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGridEnd",
                    "615.050 Script [Info]: ThemedProjectionManager.lua: LoadingComplete",
                ],
                &[(Opened, source)],
            ),
            (
                &["630.000 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized"],
                &[(Closed, source)],
            ),
        ];
        for (lines, expected) in batches {
            if proton_enabled {
                for line in *lines {
                    world.append(
                        &proton,
                        format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\\n\"\n").as_bytes(),
                    );
                }
            } else {
                for line in *lines {
                    world.append(&ee, format!("{line}\n").as_bytes());
                }
            }
            let events: Vec<_> = world
                .after(1)
                .into_iter()
                .filter_map(|observation| match observation {
                    Observation::RelicPicker { event, at } => Some((event, at.source)),
                    _ => None,
                })
                .collect();
            assert_eq!(events, *expected, "proton_enabled={proton_enabled}");
            actual.extend(events);
            if proton_enabled {
                for line in *lines {
                    world.append(&ee, format!("{line}\n").as_bytes());
                }
                assert!(
                    world.after(2).into_iter().all(|observation| {
                        !matches!(observation, Observation::RelicPicker { .. })
                    }),
                    "delayed EE echo replayed a picker event"
                );
            }
        }
        assert_eq!(actual.len(), 6);
    }
}

#[test]
fn endless_round_uses_current_mission_era_and_clears_on_map() {
    use runtime_api::{FissureEra, RelicPickerEvent};
    for with_proton in [false, true] {
        let mut world = World::new();
        let ee = world.steam_log();
        let proton = world.home.join("steam-230410.log");
        world.write(&ee, b"");
        if with_proton {
            world.write(&proton, b"");
        }
        world.start_game(7, 100);
        world.tick();
        let batches: &[(&str, Option<RelicPickerEvent>)] = &[
            (
                "100.000 Script [Info]: ProceduralLevel.lua: Got Mission: Lith Fissure difficulty: 1",
                None,
            ),
            (
                "300.000 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down",
                None,
            ),
            (
                "300.025 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid",
                Some(RelicPickerEvent::RoundOpened(FissureEra::Lith)),
            ),
            (
                "315.000 Script [Info]: ThemedProjectionManager.lua: We got all the votes so we can close now!",
                Some(RelicPickerEvent::Closed),
            ),
            (
                "400.000 Sys [Info]: Subscribing for /Lotus/Interface/MapRedux.swf MapReduxInputFilter",
                None,
            ),
            (
                "500.000 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down",
                None,
            ),
            (
                "500.025 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid",
                Some(RelicPickerEvent::Opened),
            ),
        ];
        for (line, expected) in batches {
            let target = if with_proton { &proton } else { &ee };
            let text = if with_proton {
                format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\\n\"\n")
            } else {
                format!("{line}\n")
            };
            world.append(target, text.as_bytes());
            let got: Vec<_> = world
                .after(1)
                .into_iter()
                .filter_map(|o| match o {
                    Observation::RelicPicker { event, .. } => Some(event),
                    _ => None,
                })
                .collect();
            assert_eq!(got, expected.iter().copied().collect::<Vec<_>>(), "{line}");
            if with_proton {
                world.append(&ee, format!("{line}\n").as_bytes());
                assert!(
                    !world
                        .after(1)
                        .iter()
                        .any(|o| matches!(o, Observation::RelicPicker { .. }))
                );
            }
        }
    }
}

#[test]
fn attaching_during_mission_recovers_only_current_session_context() {
    use common::NOW_HEADER;
    use runtime_api::{FissureEra, RelicPickerEvent};

    for current in [true, false] {
        let mut world = World::new();
        let ee = world.steam_log();
        let header = if current {
            NOW_HEADER
        } else {
            common::STALE_HEADER
        };
        let prior = format!(
            "{header}\n1.000 Script [Info]: ProceduralLevel.lua: Got Mission: Omnia Fissure difficulty: 1\n2.000 Sys [Info]: heartbeat\n"
        );
        world.write(&ee, prior.as_bytes());
        world.start_game(7, 100);
        assert!(
            !world
                .tick()
                .iter()
                .any(|o| matches!(o, Observation::RelicPicker { .. }))
        );
        world.append(&ee, b"3.000 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down\n3.025 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid\n");
        let got: Vec<_> = world
            .after(1)
            .into_iter()
            .filter_map(|o| match o {
                Observation::RelicPicker { event, .. } => Some(event),
                _ => None,
            })
            .collect();
        assert_eq!(
            got,
            [if current {
                RelicPickerEvent::RoundOpened(FissureEra::Omnia)
            } else {
                RelicPickerEvent::Opened
            }]
        );
    }
}

#[test]
fn attachment_recovers_mission_after_delayed_network_lines() {
    use common::NOW_HEADER;
    use runtime_api::{FissureEra, RelicPickerEvent};

    for with_proton in [false, true] {
        let mut world = World::new();
        let ee = world.steam_log();
        let proton = world.home.join("steam-230410.log");
        let prior = format!(
            "{NOW_HEADER}\n15853.172 Script [Info]: ProceduralLevel.lua: Got Mission: Lith Fissure difficulty: 1\n16152.189 Script [Info]: heartbeat\n16121.499 Net [Info]: delayed packet\n16152.311 Net [Info]: heartbeat\n16512.418 Script [Info]: heartbeat\n16495.697 Net [Info]: delayed packet\n16512.500 Net [Info]: heartbeat\n19179.000 Sys [Info]: heartbeat\n"
        );
        world.write(&ee, prior.as_bytes());
        if with_proton {
            world.write(&proton, b"");
        }
        world.advance(19179);
        world.start_game(7, 100);
        assert!(
            !world
                .tick()
                .iter()
                .any(|o| matches!(o, Observation::RelicPicker { .. }))
        );
        let lines = [
            "19180.000 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down",
            "19180.025 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid",
        ];
        let target = if with_proton { &proton } else { &ee };
        for line in lines {
            let formatted = if with_proton {
                format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\\n\"\n")
            } else {
                format!("{line}\n")
            };
            world.append(target, formatted.as_bytes());
        }
        let got: Vec<_> = world
            .after(1)
            .into_iter()
            .filter_map(|o| match o {
                Observation::RelicPicker { event, .. } => Some(event),
                _ => None,
            })
            .collect();
        assert_eq!(
            got,
            [RelicPickerEvent::RoundOpened(FissureEra::Lith)],
            "with_proton={with_proton}"
        );
    }
}

#[test]
fn attachment_ignores_mission_before_latest_session_header() {
    use common::{NOW_HEADER, STALE_HEADER};
    use runtime_api::RelicPickerEvent;

    let mut world = World::new();
    let ee = world.steam_log();
    let prior = format!(
        "{STALE_HEADER}\n10.000 Script [Info]: ProceduralLevel.lua: Got Mission: Lith Fissure difficulty: 1\n{NOW_HEADER}\n2.000 Sys [Info]: heartbeat\n"
    );
    world.write(&ee, prior.as_bytes());
    world.start_game(7, 100);
    world.tick();
    world.append(&ee, b"3.000 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down\n3.025 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid\n");
    let got: Vec<_> = world
        .after(1)
        .into_iter()
        .filter_map(|o| match o {
            Observation::RelicPicker { event, .. } => Some(event),
            _ => None,
        })
        .collect();
    assert_eq!(got, [RelicPickerEvent::Opened]);
}

#[test]
fn live_delayed_network_line_preserves_mission_for_next_picker() {
    use runtime_api::{FissureEra, RelicPickerEvent};

    for with_proton in [false, true] {
        let mut world = World::new();
        let ee = world.steam_log();
        let proton = world.home.join("steam-230410.log");
        world.write(&ee, b"");
        if with_proton {
            world.write(&proton, b"");
        }
        world.start_game(7, 100);
        world.tick();
        world.append(&ee, b"100.000 Script [Info]: ProceduralLevel.lua: Got Mission: Lith Fissure difficulty: 1\n");
        world.after(1);
        world.append(&ee, b"70.000 Net [Info]: delayed packet\n");
        world.after(1);
        let lines = [
            "102.000 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down",
            "102.025 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid",
        ];
        let target = if with_proton { &proton } else { &ee };
        for line in lines {
            let formatted = if with_proton {
                format!("0048:004c:warn:seh:OutputDebugStringA \"{line}\\n\"\n")
            } else {
                format!("{line}\n")
            };
            world.append(target, formatted.as_bytes());
        }
        let got: Vec<_> = world
            .after(1)
            .into_iter()
            .filter_map(|o| match o {
                Observation::RelicPicker { event, .. } => Some(event),
                _ => None,
            })
            .collect();
        assert_eq!(
            got,
            [RelicPickerEvent::RoundOpened(FissureEra::Lith)],
            "with_proton={with_proton}"
        );
    }
}
