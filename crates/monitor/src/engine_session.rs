//! Withdraw partially reconstructed private observations at account boundaries.
use super::{Observation, PendingProton, Session, Time};

pub(super) fn account_boundary(
    session: &mut Session,
    pending: &mut PendingProton,
    line: &[u8],
    uptime: Option<u64>,
    now: Time,
    out: &mut Vec<Observation>,
) {
    if crate::lines::session_boundary(line).is_none() {
        return;
    }
    session.trade = crate::engine_trade::TradeLog::default();
    pending.picker.clear();
    let at = session.stamp(0);
    session.picker.reset(at, out);
    if let Some(since) = session.history_since {
        let boundary = session
            .trade_session_start
            .zip(uptime)
            .map_or(now.unix_secs, |(start, up)| start.saturating_add(up / 1000));
        session.history_since = Some(since.max(boundary.saturating_add(1)));
    }
    // Proton can be consumed before EE in the same batch, without cross-source ordering.
    out.retain(|event| !matches!(event, Observation::RelicOpened { .. }));
}
