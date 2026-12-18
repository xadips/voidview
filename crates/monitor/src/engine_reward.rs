use super::*;

pub(super) fn canonical(line: &str) -> &str {
    let line = line.trim();
    if leading_uptime_ms(line.as_bytes()).is_some() {
        line.split_once(char::is_whitespace)
            .map_or(line, |(_, rest)| rest.trim())
    } else {
        line
    }
}

pub(crate) fn relevant_reward(content: &str) -> bool {
    [
        "/Lotus/Types/Game/Projections/",
        "OpenVoidProjectionRewardScreen",
        "got reward info from ",
        "Still waiting on response from ",
        "has reward info for all players now",
        "ProjectionRewardChoice.lua:",
        "ProjectionsCountdown.lua: Initialize timer",
        " gets reward ",
    ]
    .iter()
    .any(|marker| content.contains(marker))
}

// Keep only fixed-size hashes of relevant lines, pairing one occurrence with one echo. A same
// source repeat is always delivered, including the identical rendered-card markers.
pub(super) fn observe_reward(
    session: &mut Session,
    line: &str,
    source: LogSource,
    stale_ms: u64,
    pre_restart: bool,
    now: Time,
    out: &mut Vec<Observation>,
) {
    let content = canonical(line);
    if !relevant_reward(content) {
        return;
    }
    let uptime = leading_uptime_ms(line.as_bytes());
    if source == LogSource::Dbwin
        && (line.len() > 4096
            || uptime.is_some_and(|at| {
                at > now
                    .unix_secs
                    .saturating_sub(session.process.started)
                    .saturating_add(30)
                    .saturating_mul(1000)
            }))
    {
        return;
    }
    let mut recovered_untimed = false;
    if session.dbwin_pairing {
        // Old EE.log screen events must not mutate the parser or claim an echo. The
        // live DBWIN copy can arrive immediately after the delayed file batch.
        let preload = content.contains("/Lotus/Types/Game/Projections/");
        let close = content.contains("ProjectionRewardChoice.lua: Relic reward screen shut down");
        if source == LogSource::EeLog
            && (pre_restart || (stale_ms > REWARD_STALE_LIMIT_MS && !preload && !close))
        {
            return;
        }
        if uptime
            .zip(session.reward_open_uptime)
            .is_some_and(|(at, opened)| at < opened)
            && !content.contains("/Lotus/Types/Game/Projections/")
        {
            return;
        }
        recovered_untimed = recover_untimed(session, source, uptime, content, stale_ms, now, out);
        if content.contains("OpenVoidProjectionRewardScreen")
            && let Some(at) = uptime
        {
            // The game can omit a close marker. Fifteen seconds approximates the vote
            // window, so treat a much later open as a new visit even without that close.
            let open = session.reward.reward_window_open();
            let later_visit = open
                && session
                    .reward_open_uptime
                    .is_some_and(|prior| at.saturating_sub(prior) >= 15_000);
            if later_visit {
                session.reward = RewardLogMachine::default();
                out.push(Observation::RewardScreen {
                    event: RewardEvent::Closed,
                    at: session.stamp(0),
                });
            }
            if !open || later_visit {
                session.reward_open_uptime = Some(at);
            }
        }
    }
    if source == LogSource::ProtonDebugStr && !session.proton_observed {
        session.proton_observed = true;
        tracing::info!("Proton reward debug strings observed this session");
    }
    session
        .echoes
        .retain(|(time, _, _, _)| now.mono_ms.saturating_sub(*time) <= 30_000);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    content.hash(&mut hasher);
    let hash = hasher.finish();
    if recovered_untimed {
        session.echoes.retain(|(_, _, key, _)| *key != hash);
    }
    if let Some(index) = session.echoes.iter().position(|(_, other, key, prior)| {
        *other != source
            && *key == hash
            && (!session.dbwin_pairing
                || source == LogSource::ProtonDebugStr
                || *other == LogSource::ProtonDebugStr
                || uptime.zip(*prior).is_none_or(|(a, b)| a == b))
    }) {
        session.echoes.remove(index);
        remember_paired_open(session, source, uptime, content);
        return;
    }
    // Card/roster lines have no effect until the parser has an open screen. Do not
    // claim their later EE counterparts: those may follow an EE-only opener.
    if !session.reward.reward_window_open()
        && !content.contains("OpenVoidProjectionRewardScreen")
        && !content.contains("/Lotus/Types/Game/Projections/")
    {
        return;
    }
    // Completion and timer lines may need to be folded again after EE supplies roster or
    // card evidence that was absent from the realtime stream.
    let repeatable = content.contains("has reward info for all players now")
        || content.contains("ProjectionRewardChoice.lua: Got rewards")
        || content.contains("ProjectionsCountdown.lua: Initialize timer");
    if !repeatable {
        if session.echoes.len() >= 2048 {
            session.echoes.pop_front();
        }
        session
            .echoes
            .push_back((now.mono_ms, source, hash, uptime));
    }
    let mut at = session.stamp(stale_ms);
    at.source = source;
    if source != LogSource::EeLog {
        at.uptime_ms = leading_uptime_ms(line.as_bytes());
    }
    for event in session.reward.observe_line(line) {
        match &event {
            RewardEvent::Opened => {
                session.dbwin_reward_open = source == LogSource::Dbwin;
                session.reward_open_mono = Some(now.mono_ms);
                if session.dbwin_pairing {
                    session.reward_open_uptime = uptime;
                }
            }
            RewardEvent::Closed => {
                session.dbwin_reward_open = false;
                session.reward_open_mono = None;
            }
            _ => {}
        }
        if let Some(event) = reward_event(event, stale_ms, pre_restart) {
            out.push(Observation::RewardScreen { event, at });
        }
    }
}

fn remember_paired_open(
    session: &mut Session,
    source: LogSource,
    uptime: Option<u64>,
    content: &str,
) {
    if session.dbwin_pairing
        && source == LogSource::EeLog
        && session.dbwin_reward_open
        && session.reward_open_uptime.is_none()
        && content.contains("OpenVoidProjectionRewardScreen")
    {
        session.reward_open_uptime = uptime;
    }
}

// Use elapsed time when one of the openers has no timestamp. A file opener is
// eligible only after disconnection, accounting for its estimated staleness.
fn recover_untimed(
    session: &mut Session,
    source: LogSource,
    uptime: Option<u64>,
    content: &str,
    stale_ms: u64,
    now: Time,
    out: &mut Vec<Observation>,
) -> bool {
    let live_untimed = source == LogSource::Dbwin && uptime.is_none();
    let file_fallback = source == LogSource::EeLog
        && uptime.is_some()
        && !session.dbwin_active
        && session.reward_open_uptime.is_none();
    if !(live_untimed || file_fallback)
        || !content.contains("OpenVoidProjectionRewardScreen")
        || !session.reward.reward_window_open()
        || !session
            .reward_open_mono
            .is_some_and(|at| now.mono_ms.saturating_sub(stale_ms).saturating_sub(at) > 30_000)
    {
        return false;
    }
    session.reward = RewardLogMachine::default();
    out.push(Observation::RewardScreen {
        event: RewardEvent::Closed,
        at: session.stamp(0),
    });
    true
}

/// The reward events that mean "the screen is up right now" are dropped when the line is too old
/// for that to be true: the flush lag put it past the vote window. Relic loads arm minutes ahead
/// and a close is a close whenever it arrives, except a relic load from before an in-batch
/// restart cannot arm a poller for the new process.
fn reward_event(event: RewardLogEvent, stale_ms: u64, pre_restart: bool) -> Option<RewardEvent> {
    match event {
        RewardEvent::RelicsLoaded { .. } if pre_restart => None,
        RewardEvent::RelicsLoaded { .. } | RewardEvent::Closed => Some(event),
        _ if stale_ms > REWARD_STALE_LIMIT_MS => {
            tracing::debug!(stale_ms, "reward trigger dropped: its screen is gone");
            None
        }
        _ => Some(event),
    }
}

#[cfg(test)]
mod dbwin_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn dbwin_delayed_ee_close_cannot_close_a_newer_screen() {
        let config = Config::new("/nonexistent", crate::discovery::Env::new());
        let process = GameProcess { pid: 7, started: 1 };
        let now = Time {
            mono_ms: 10_000,
            unix_secs: 1_000,
        };
        let mut session = Session::new(process, now, &config);
        let mut out = Vec::new();
        session.dbwin_pairing = true;
        observe_reward(
            &mut session,
            "100.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
            LogSource::Dbwin,
            0,
            false,
            now,
            &mut out,
        );
        observe_reward(
            &mut session,
            "101.000 ProjectionRewardChoice.lua: Relic reward screen shut down",
            LogSource::Dbwin,
            0,
            false,
            now,
            &mut out,
        );
        observe_reward(
            &mut session,
            "102.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
            LogSource::Dbwin,
            0,
            false,
            now,
            &mut out,
        );
        let count = out.len();
        observe_reward(
            &mut session,
            "101.000 ProjectionRewardChoice.lua: Relic reward screen shut down",
            LogSource::EeLog,
            1_000,
            false,
            now,
            &mut out,
        );
        assert_eq!(out.len(), count);
        assert!(session.reward.reward_window_open());
        observe_reward(
            &mut session,
            "103.000 ProjectionRewardChoice.lua: Relic reward screen shut down",
            LogSource::EeLog,
            0,
            false,
            now,
            &mut out,
        );
        assert!(!session.reward.reward_window_open());
    }

    #[test]
    fn dbwin_duplicate_records_pair_in_both_orders_and_recover_missing_markers() {
        for (ee_first, untimed) in [(false, false), (true, false), (false, true), (true, true)] {
            let config = Config::new("/nonexistent", crate::discovery::Env::new());
            let now = Time {
                mono_ms: 10_000,
                unix_secs: 1_000,
            };
            let mut session = Session::new(GameProcess { pid: 7, started: 1 }, now, &config);
            session.dbwin_pairing = true;
            let mut out = Vec::new();
            let first = if ee_first {
                LogSource::EeLog
            } else {
                LogSource::Dbwin
            };
            let second = if ee_first {
                LogSource::Dbwin
            } else {
                LogSource::EeLog
            };
            for source in [first, second] {
                for line in [
                    "100.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
                    "100.100 ProjectionRewardChoice.lua: Missing icon data!",
                    "100.100 ProjectionRewardChoice.lua: Missing icon data!",
                    "100.100 ProjectionRewardChoice.lua: Missing icon data!",
                ] {
                    let record = if untimed && source == LogSource::Dbwin {
                        line.split_once(' ').unwrap().1
                    } else {
                        line
                    };
                    observe_reward(&mut session, record, source, 0, false, now, &mut out);
                }
            }
            observe_reward(
                &mut session,
                "100.200 ProjectionRewardChoice.lua: Got rewards",
                LogSource::EeLog,
                0,
                false,
                now,
                &mut out,
            );
            observe_reward(
                &mut session,
                "100.300 ProjectionsCountdown.lua: Initialize timer",
                LogSource::EeLog,
                0,
                false,
                now,
                &mut out,
            );
            assert_eq!(
                out.iter()
                    .filter(|o| matches!(
                        o,
                        Observation::RewardScreen {
                            event: RewardEvent::Opened,
                            ..
                        }
                    ))
                    .count(),
                1
            );
            assert!(out.iter().any(|o| matches!(
                o,
                Observation::RewardScreen {
                    event: RewardEvent::Choices {
                        expected_choices: 3,
                        ..
                    },
                    ..
                }
            )));
        }
    }

    #[test]
    fn dbwin_untimed_visit_recovers_without_reopening_a_delayed_file_echo() {
        let config = Config::new("/nonexistent", crate::discovery::Env::new());
        let now = Time {
            mono_ms: 10_000,
            unix_secs: 1_000,
        };
        let mut session = Session::new(GameProcess { pid: 7, started: 1 }, now, &config);
        session.dbwin_pairing = true;
        let mut out = Vec::new();
        let live = "VoidProjections: OpenVoidProjectionRewardScreenRMI";
        let file = "100.000 VoidProjections: OpenVoidProjectionRewardScreenRMI";
        observe_reward(
            &mut session,
            live,
            LogSource::Dbwin,
            0,
            false,
            now,
            &mut out,
        );
        observe_reward(
            &mut session,
            file,
            LogSource::EeLog,
            0,
            false,
            now,
            &mut out,
        );
        assert_eq!(session.reward_open_uptime, Some(100_000));
        let later = Time {
            mono_ms: 41_001,
            unix_secs: 1_031,
        };
        observe_reward(
            &mut session,
            live,
            LogSource::Dbwin,
            0,
            false,
            later,
            &mut out,
        );
        let count = out.len();
        observe_reward(
            &mut session,
            file,
            LogSource::EeLog,
            31_001,
            false,
            later,
            &mut out,
        );
        assert_eq!(out.len(), count);
        assert_eq!(
            out.iter()
                .filter(|o| matches!(
                    o,
                    Observation::RewardScreen {
                        event: RewardEvent::Opened,
                        ..
                    }
                ))
                .count(),
            2
        );
        assert_eq!(
            out.iter()
                .filter(|o| matches!(
                    o,
                    Observation::RewardScreen {
                        event: RewardEvent::Closed,
                        ..
                    }
                ))
                .count(),
            1
        );
        assert!(session.reward.reward_window_open());
        assert!(session.dbwin_reward_open);
    }

    #[test]
    fn dbwin_disconnected_untimed_visit_recovers_on_fresh_file_opener() {
        let config = Config::new("/nonexistent", crate::discovery::Env::new());
        let now = Time {
            mono_ms: 10_000,
            unix_secs: 1_000,
        };
        let mut session = Session::new(GameProcess { pid: 7, started: 1 }, now, &config);
        session.dbwin_pairing = true;
        session.dbwin_active = true;
        let mut out = Vec::new();
        observe_reward(
            &mut session,
            "VoidProjections: OpenVoidProjectionRewardScreenRMI",
            LogSource::Dbwin,
            0,
            false,
            now,
            &mut out,
        );
        let later = Time {
            mono_ms: 45_000,
            unix_secs: 1_035,
        };
        let old = "100.000 VoidProjections: OpenVoidProjectionRewardScreenRMI";
        observe_reward(
            &mut session,
            old,
            LogSource::EeLog,
            35_000,
            false,
            later,
            &mut out,
        );
        assert_eq!(out.len(), 1);
        session.dbwin_active = false;
        observe_reward(
            &mut session,
            old,
            LogSource::EeLog,
            35_000,
            false,
            later,
            &mut out,
        );
        assert_eq!(out.len(), 1);
        observe_reward(
            &mut session,
            "135.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
            LogSource::EeLog,
            0,
            false,
            later,
            &mut out,
        );
        assert_eq!(out.len(), 3);
        assert!(session.reward.reward_window_open());
        assert!(!session.dbwin_reward_open);
        assert_eq!(session.reward_open_uptime, Some(135_000));
    }

    #[test]
    fn dbwin_untimed_opener_recovers_after_timed_visit() {
        let config = Config::new("/nonexistent", crate::discovery::Env::new());
        let now = Time {
            mono_ms: 10_000,
            unix_secs: 1_000,
        };
        let mut session = Session::new(GameProcess { pid: 7, started: 1 }, now, &config);
        session.dbwin_pairing = true;
        let mut out = Vec::new();
        observe_reward(
            &mut session,
            "100.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
            LogSource::Dbwin,
            0,
            false,
            now,
            &mut out,
        );
        let later = Time {
            mono_ms: 41_001,
            unix_secs: 1_031,
        };
        observe_reward(
            &mut session,
            "VoidProjections: OpenVoidProjectionRewardScreenRMI",
            LogSource::Dbwin,
            0,
            false,
            later,
            &mut out,
        );
        assert_eq!(out.len(), 3);
        assert_eq!(session.reward_open_uptime, None);
        assert!(session.dbwin_reward_open);
    }

    #[test]
    fn dbwin_file_recovery_resets_live_open_marker() {
        let config = Config::new("/nonexistent", crate::discovery::Env::new());
        let now = Time {
            mono_ms: 10_000,
            unix_secs: 1_000,
        };
        let mut session = Session::new(GameProcess { pid: 7, started: 1 }, now, &config);
        session.dbwin_pairing = true;
        let mut out = Vec::new();
        observe_reward(
            &mut session,
            "100.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
            LogSource::Dbwin,
            0,
            false,
            now,
            &mut out,
        );
        assert!(session.dbwin_reward_open);
        observe_reward(
            &mut session,
            "120.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
            LogSource::EeLog,
            0,
            false,
            now,
            &mut out,
        );
        assert!(session.reward.reward_window_open());
        assert!(!session.dbwin_reward_open);
        assert_eq!(session.reward_open_uptime, Some(120_000));
    }

    #[test]
    fn dbwin_new_visit_recovers_when_close_was_missed() {
        let config = Config::new("/nonexistent", crate::discovery::Env::new());
        let now = Time {
            mono_ms: 10_000,
            unix_secs: 1_000,
        };
        let mut session = Session::new(GameProcess { pid: 7, started: 1 }, now, &config);
        session.dbwin_pairing = true;
        let mut out = Vec::new();
        for line in [
            "100.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
            "101.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
            "120.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
        ] {
            observe_reward(
                &mut session,
                line,
                LogSource::Dbwin,
                0,
                false,
                now,
                &mut out,
            );
        }
        assert_eq!(
            out.iter()
                .filter(|o| matches!(
                    o,
                    Observation::RewardScreen {
                        event: RewardEvent::Opened,
                        ..
                    }
                ))
                .count(),
            2
        );
        assert_eq!(
            out.iter()
                .filter(|o| matches!(
                    o,
                    Observation::RewardScreen {
                        event: RewardEvent::Closed,
                        ..
                    }
                ))
                .count(),
            1
        );
    }

    #[test]
    fn dbwin_stale_file_opener_does_not_claim_live_untimed_event() {
        let config = Config::new("/nonexistent", crate::discovery::Env::new());
        let now = Time {
            mono_ms: 10_000,
            unix_secs: 1_000,
        };
        for (stale_ms, pre_restart) in [(21_000, false), (0, true)] {
            let mut session = Session::new(GameProcess { pid: 7, started: 1 }, now, &config);
            session.dbwin_pairing = true;
            let mut out = Vec::new();
            observe_reward(
                &mut session,
                "100.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
                LogSource::EeLog,
                stale_ms,
                pre_restart,
                now,
                &mut out,
            );
            assert!(out.is_empty());
            assert!(!session.reward.reward_window_open());
            observe_reward(
                &mut session,
                "VoidProjections: OpenVoidProjectionRewardScreenRMI",
                LogSource::Dbwin,
                0,
                false,
                now,
                &mut out,
            );
            assert!(out.iter().any(|o| matches!(o, Observation::RewardScreen { event: RewardEvent::Opened, at } if at.source == LogSource::Dbwin)));
        }
    }

    #[test]
    fn dbwin_repeated_opener_does_not_move_current_visit_boundary() {
        let config = Config::new("/nonexistent", crate::discovery::Env::new());
        let now = Time {
            mono_ms: 10_000,
            unix_secs: 1_000,
        };
        let mut session = Session::new(GameProcess { pid: 7, started: 1 }, now, &config);
        session.dbwin_pairing = true;
        let mut out = Vec::new();
        observe_reward(
            &mut session,
            "100.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
            LogSource::Dbwin,
            0,
            false,
            now,
            &mut out,
        );
        observe_reward(
            &mut session,
            "102.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
            LogSource::Dbwin,
            0,
            false,
            now,
            &mut out,
        );
        observe_reward(
            &mut session,
            "101.000 ProjectionRewardChoice.lua: Missing icon data!",
            LogSource::EeLog,
            0,
            false,
            now,
            &mut out,
        );
        observe_reward(
            &mut session,
            "101.100 ProjectionRewardChoice.lua: Missing icon data!",
            LogSource::EeLog,
            0,
            false,
            now,
            &mut out,
        );
        observe_reward(
            &mut session,
            "103.000 ProjectionRewardChoice.lua: Got rewards",
            LogSource::Dbwin,
            0,
            false,
            now,
            &mut out,
        );
        observe_reward(
            &mut session,
            "103.100 ProjectionsCountdown.lua: Initialize timer",
            LogSource::Dbwin,
            0,
            false,
            now,
            &mut out,
        );
        assert!(out.iter().any(|o| matches!(
            o,
            Observation::RewardScreen {
                event: RewardEvent::Choices {
                    expected_choices: 2,
                    ..
                },
                ..
            }
        )));
    }

    #[test]
    fn dbwin_rejects_future_uptime_without_poisoning_ee_recovery() {
        let config = Config::new("/nonexistent", crate::discovery::Env::new());
        let now = Time {
            mono_ms: 10_000,
            unix_secs: 1_000,
        };
        let mut session = Session::new(
            GameProcess {
                pid: 7,
                started: 900,
            },
            now,
            &config,
        );
        session.dbwin_pairing = true;
        let mut out = Vec::new();
        observe_reward(
            &mut session,
            "999999.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
            LogSource::Dbwin,
            0,
            false,
            now,
            &mut out,
        );
        assert!(out.is_empty());
        assert_eq!(session.reward_open_uptime, None);
        observe_reward(
            &mut session,
            "100.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
            LogSource::EeLog,
            0,
            false,
            now,
            &mut out,
        );
        assert!(out.iter().any(|o| matches!(o, Observation::RewardScreen { event: RewardEvent::Opened, at } if at.source == LogSource::EeLog)));
    }

    #[test]
    fn dbwin_file_rotation_preserves_live_visit_and_close_resets_boundary() {
        let config = Config::new("/nonexistent", crate::discovery::Env::new());
        let now = Time {
            mono_ms: 10_000,
            unix_secs: 1_000,
        };
        let mut session = Session::new(GameProcess { pid: 7, started: 1 }, now, &config);
        session.dbwin_pairing = true;
        let mut out = Vec::new();
        observe_reward(
            &mut session,
            "100.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
            LogSource::Dbwin,
            0,
            false,
            now,
            &mut out,
        );
        assert!(session.dbwin_reward_open);
        let before = out.len();
        session.close_screens(&mut out, session.dbwin_reward_open);
        assert_eq!(out.len(), before);
        assert!(session.reward.reward_window_open());
        assert_eq!(session.reward_open_uptime, Some(100_000));
        session.close_screens(&mut out, false);
        assert!(!session.reward.reward_window_open());
        assert_eq!(session.reward_open_uptime, None);
        assert!(!session.dbwin_reward_open);
    }

    #[test]
    fn dbwin_missing_open_is_recovered_by_ee_log() {
        let config = Config::new("/nonexistent", crate::discovery::Env::new());
        let now = Time {
            mono_ms: 10_000,
            unix_secs: 1_000,
        };
        let mut session = Session::new(GameProcess { pid: 7, started: 1 }, now, &config);
        session.dbwin_pairing = true;
        let mut out = Vec::new();
        observe_reward(
            &mut session,
            "100.200 ProjectionRewardChoice.lua: Got rewards",
            LogSource::Dbwin,
            0,
            false,
            now,
            &mut out,
        );
        observe_reward(
            &mut session,
            "100.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
            LogSource::EeLog,
            0,
            false,
            now,
            &mut out,
        );
        observe_reward(
            &mut session,
            "100.200 ProjectionRewardChoice.lua: Got rewards",
            LogSource::EeLog,
            0,
            false,
            now,
            &mut out,
        );
        assert!(out.iter().any(|o| matches!(
            o,
            Observation::RewardScreen {
                event: RewardEvent::ResponsesComplete { .. },
                ..
            }
        )));
    }

    #[test]
    fn dbwin_ignores_input_without_a_game_session() {
        let config = Config::new("/nonexistent", crate::discovery::Env::new());
        let mut engine = Engine::new(
            config,
            Arc::new(crate::process::Procfs::new("/nonexistent")),
        );
        assert!(
            engine
                .reward_debug_line(
                    "1.000 VoidProjections: OpenVoidProjectionRewardScreenRMI",
                    Time {
                        mono_ms: 1,
                        unix_secs: 1
                    }
                )
                .is_empty()
        );
    }
}
