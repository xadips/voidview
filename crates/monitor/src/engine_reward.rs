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

pub(super) fn relevant_reward(content: &str) -> bool {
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
    if source == LogSource::ProtonDebugStr && !session.proton_observed {
        session.proton_observed = true;
        tracing::info!("Proton reward debug strings observed this session");
    }
    session
        .echoes
        .retain(|(time, _, _)| now.mono_ms.saturating_sub(*time) <= 30_000);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    content.hash(&mut hasher);
    let hash = hasher.finish();
    if let Some(index) = session
        .echoes
        .iter()
        .position(|(_, other, key)| *other != source && *key == hash)
    {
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
        session.echoes.push_back((now.mono_ms, source, hash));
    }
    let mut at = session.stamp(stale_ms);
    at.source = source;
    if source == LogSource::ProtonDebugStr {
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
