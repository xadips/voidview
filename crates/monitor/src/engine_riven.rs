//! Typed, content-free Riven cue filtering and cross-source echo suppression.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RivenKind {
    Cycle(usize),
    Chat(crate::riven_chat::Marker),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RivenMarker {
    pub(super) kind: RivenKind,
    pub(super) uptime_ms: Option<u64>,
}

impl RivenMarker {
    pub(super) fn parse(line: &str) -> Option<Self> {
        Some(Self {
            kind: riven_kind(line)?,
            uptime_ms: leading_uptime_ms(line.as_bytes()),
        })
    }
}

/// A same-process log reset cannot establish that the game changed epochs.
pub(super) fn withdraw_chat(session: &mut Session, out: &mut Vec<Observation>) {
    if session.riven_chat.is_open() {
        out.push(Observation::RivenChatPreview {
            open: false,
            at: session.stamp(0),
        });
    }
    session.riven_chat.clear_visit();
}

/// Untimed realtime records cannot be paired safely with later file records.
pub(super) fn select_realtime_authority(session: &mut Session, pending: &[RivenMarker]) {
    if pending
        .iter()
        .any(|marker| matches!(marker.kind, RivenKind::Chat(_)) && marker.uptime_ms.is_none())
    {
        session.riven_chat_proton_untimed = true;
    }
}

/// Align EE candidates with realtime records without retaining their text.
pub(super) fn observe_ee_riven(
    session: &mut Session,
    text: &str,
    at: LogStamp,
    now: Time,
    pending: &mut Vec<RivenMarker>,
    alignments: &mut usize,
    out: &mut Vec<Observation>,
) {
    let uptime = at.uptime_ms;
    let Some(marker) = riven_kind(text) else {
        return;
    };
    if matches!(marker, RivenKind::Chat(_))
        && (uptime.is_none() || session.riven_chat_proton_untimed)
    {
        return;
    }
    if *alignments < 512
        && let Some(uptime) = uptime
    {
        *alignments += 1;
        if let Some(index) = pending
            .iter()
            .position(|candidate| candidate.kind == marker && candidate.uptime_ms == Some(uptime))
        {
            let preceding = pending.drain(..=index).collect();
            observe_proton_riven(session, preceding, now, out);
        }
    }
    if !riven_echo(session, LogSource::EeLog, marker, uptime, at.stale_ms, now) {
        observe_riven_marker(session, marker, at, now, out);
    }
}

pub(super) fn observe_proton_riven(
    session: &mut Session,
    lines: Vec<RivenMarker>,
    now: Time,
    out: &mut Vec<Observation>,
) {
    for RivenMarker {
        kind: marker,
        uptime_ms: uptime,
    } in lines
    {
        if matches!(marker, RivenKind::Chat(_)) && uptime.is_none() {
            session.riven_chat_proton_untimed = true;
        }
        if riven_echo(session, LogSource::ProtonDebugStr, marker, uptime, 0, now) {
            continue;
        }
        let mut at = session.stamp(0);
        at.source = LogSource::ProtonDebugStr;
        at.uptime_ms = uptime;
        observe_riven_marker(session, marker, at, now, out);
    }
}

pub(super) fn observe_riven_marker(
    session: &mut Session,
    marker: RivenKind,
    at: LogStamp,
    now: Time,
    out: &mut Vec<Observation>,
) {
    if let RivenKind::Cycle(_) = marker {
        out.push(Observation::RivenCycle { at });
    } else if let RivenKind::Chat(marker) = marker
        && at.stale_ms <= 2_000
    {
        let time = crate::riven_chat::Time {
            uptime: at.uptime_ms,
            observed: now.mono_ms.saturating_sub(at.stale_ms),
        };
        if let Some(open) = session.riven_chat.observe(marker, time) {
            out.push(Observation::RivenChatPreview { open, at });
        }
    }
}

// Pair only exact game uptimes across sources; no log text is retained. Untimed chat
// records select realtime authority instead of guessing that a future file record is an echo.
// A stale EE line cannot suppress a later realtime observation.
pub(super) fn riven_echo(
    session: &mut Session,
    source: LogSource,
    marker: RivenKind,
    uptime: Option<u64>,
    stale_ms: u64,
    now: Time,
) -> bool {
    if uptime.is_none() {
        return false;
    }
    session
        .riven_echoes
        .retain(|(seen, _, _, _)| now.mono_ms.saturating_sub(*seen) <= 30_000);
    if let Some(index) = session
        .riven_echoes
        .iter()
        .position(|(_, other, kind, at)| *other != source && *kind == marker && *at == uptime)
    {
        session.riven_echoes.remove(index);
        return true;
    }
    let freshness = match marker {
        RivenKind::Chat(_) => 2_000,
        RivenKind::Cycle(_) => 5_000,
    };
    if source != LogSource::EeLog || stale_ms <= freshness {
        if session.riven_echoes.len() >= 128 {
            session.riven_echoes.pop_front();
        }
        session
            .riven_echoes
            .push_back((now.mono_ms, source, marker, uptime));
    }
    false
}

pub(super) fn riven_kind(line: &str) -> Option<RivenKind> {
    riven_marker(line)
        .map(RivenKind::Cycle)
        .or_else(|| crate::riven_chat::marker(line).map(RivenKind::Chat))
}

// Candidate cycle markers from Ordis; timing under Proton needs a native check. Never publish
// the line itself: it can contain game and account data.
fn riven_marker(content: &str) -> Option<usize> {
    [
        "Are you sure you want to cycle",
        "Created /Lotus/Interface/OmegaRerollSelection.swf",
        "Cycle Riven into current selection?",
    ]
    .iter()
    .position(|marker| content.contains(marker))
}
