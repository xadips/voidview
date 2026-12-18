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
    if session.dbwin_pairing {
        if uptime
            .zip(session.reward_open_uptime)
            .is_some_and(|(at, opened)| at < opened)
            && !content.contains("/Lotus/Types/Game/Projections/")
        {
            return;
        }
        if content.contains("OpenVoidProjectionRewardScreen")
            && let Some(at) = uptime
        {
            // The game can omit a close marker. Fifteen seconds approximates the vote
            // window, so treat a much later open as a new visit even without that close.
            if session.reward.reward_window_open()
                && session
                    .reward_open_uptime
                    .is_some_and(|prior| at.saturating_sub(prior) >= 15_000)
            {
                session.reward = RewardLogMachine::default();
                out.push(Observation::RewardScreen {
                    event: RewardEvent::Closed,
                    at: session.stamp(0),
                });
            }
            session.reward_open_uptime =
                Some(session.reward_open_uptime.map_or(at, |last| last.max(at)));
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
    if let Some(index) = session.echoes.iter().position(|(_, other, key, prior)| {
        *other != source
            && *key == hash
            && (!session.dbwin_pairing
                || source == LogSource::ProtonDebugStr
                || *other == LogSource::ProtonDebugStr
                || uptime.zip(*prior).is_none_or(|(a, b)| a == b))
    }) {
        session.echoes.remove(index);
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
        if let Some(event) = reward_event(event, stale_ms, pre_restart) {
            out.push(Observation::RewardScreen { event, at });
        }
    }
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
