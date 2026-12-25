//! Bounded reconstruction of an explicitly completed EE.log trade.
use runtime_api::{CompletedTrade, Observation};

const START: &str = "Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to accept this trade? You are offering:";
const END: &str = ", leftItem=/Menu/Confirm_Item_Ok, rightItem=/Menu/Confirm_Item_Cancel)";
const END_TITLED: &str =
    ", title= leftItem=/Menu/Confirm_Item_Ok, rightItem=/Menu/Confirm_Item_Cancel)";
const SUCCESS: &str = "Script [Info]: Dialog.lua: Dialog::CreateOk(description=The trade was successful!, leftItem=/Menu/Confirm_Item_Ok)";
const SUCCESS_TITLED: &str = "Script [Info]: Dialog.lua: Dialog::CreateOk(description=The trade was successful!, title= leftItem=/Menu/Confirm_Item_Ok)";
const MAX_BYTES: usize = 8192;
const MAX_AGE_MS: u64 = 120_000;

pub(super) fn filter_history(
    events: &mut Vec<Observation>,
    session_start: Option<u64>,
    history_since: Option<u64>,
    now: u64,
) {
    events.retain_mut(|event| validate_history_event(event, session_start, history_since, now));
}

/// Re-anchor relic history to the validated game clock, never a receipt-time estimate.
fn validate_history_event(
    event: &mut Observation,
    session_start: Option<u64>,
    history_since: Option<u64>,
    now: u64,
) -> bool {
    let Observation::RelicOpened { at, uptime_ms } = event else {
        return true;
    };
    let Some((start, since)) = session_start.zip(history_since) else {
        return false;
    };
    let anchored = start.saturating_add(*uptime_ms / 1000);
    if anchored < since || anchored.abs_diff(now) > 120 {
        return false;
    }
    *at = anchored;
    true
}

#[derive(Default)]
pub(super) struct TradeLog {
    pending: Option<Pending>,
}
type TradeItems = Vec<(String, u32)>;

struct Offer {
    partner: String,
    offered: TradeItems,
    received: TradeItems,
}

struct Pending {
    uptime: u64,
    text: String,
    parsed: Option<Offer>,
    selected: bool,
}
impl TradeLog {
    pub(super) fn observe(
        &mut self,
        line: &str,
        uptime: Option<u64>,
        stale_ms: u64,
        unix: u64,
    ) -> Option<CompletedTrade> {
        // A delayed network message and its continuation do not change a parsed offer.
        if let Some(pending) = &self.pending
            && pending.parsed.is_some()
            && ((uptime.is_none() && !line.contains("Dialog.lua:"))
                || (uptime.is_some_and(|at| at < pending.uptime)
                    && line
                        .split_once(char::is_whitespace)
                        .is_some_and(|(_, rest)| rest.trim_start().starts_with("Net ["))))
        {
            return None;
        }
        let timed = uptime.and_then(|_| {
            line.split_once(char::is_whitespace)
                .map(|(_, rest)| rest.trim_start())
        });
        if timed.is_some_and(|line| line.starts_with(START)) {
            self.pending = uptime.map(|uptime| Pending {
                uptime,
                text: String::new(),
                parsed: None,
                selected: false,
            });
            let rest = timed?.strip_prefix(START)?;
            self.append(rest);
            return None;
        }
        let pending = self.pending.as_ref()?;
        if uptime.is_some_and(|at| at < pending.uptime || at - pending.uptime > MAX_AGE_MS) {
            self.pending = None;
            return None;
        }
        if timed.is_some_and(|line| line == SUCCESS || line == SUCCESS_TITLED) {
            let at_uptime = uptime?;
            let pending = self.pending.take()?;
            let Offer {
                partner,
                offered,
                received,
            } = pending.parsed?;
            return Some(CompletedTrade {
                at: unix.saturating_sub(stale_ms / 1000),
                uptime_ms: at_uptime,
                partner,
                offered,
                received,
            });
        }
        if pending.parsed.is_some()
            && timed
                .is_some_and(|line| line == "Script [Info]: Dialog.lua: SendResult_MENU_SELECT()")
        {
            self.pending.as_mut()?.selected = true;
            return None;
        }
        if pending.parsed.is_some()
            && pending.selected
            && timed.is_some_and(|line| line == "Script [Info]: Dialog.lua: Dialog::SendResult(4)")
        {
            self.pending.as_mut()?.selected = false;
            return None;
        }
        if line.contains("Dialog.lua:")
            || (uptime.is_some() && self.pending.as_ref()?.parsed.is_none())
        {
            self.pending = None;
            return None;
        }
        if self.pending.as_ref()?.parsed.is_none() {
            self.append(line);
        }
        None
    }
    fn append(&mut self, line: &str) {
        let Some(p) = self.pending.as_mut() else {
            return;
        };
        if p.text.len() + line.len() + 1 > MAX_BYTES {
            self.pending = None;
            return;
        }
        p.text.push_str(line);
        p.text.push('\n');
        if let Some((body, _)) = p
            .text
            .split_once(END)
            .or_else(|| p.text.split_once(END_TITLED))
        {
            p.parsed = parse_offer(body);
            p.text.clear();
            if p.parsed.is_none() {
                self.pending = None;
            }
        }
    }
}
fn parse_offer(body: &str) -> Option<Offer> {
    let (offered, rest) = body.split_once("and will receive from ")?;
    let (partner, received) = rest.split_once(" the following:")?;
    let partner = partner.trim();
    if partner.is_empty() || partner.len() > 128 || partner.contains('\n') {
        return None;
    }
    Some(Offer {
        partner: partner.to_owned(),
        offered: items(offered)?,
        received: items(received)?,
    })
}
fn items(text: &str) -> Option<TradeItems> {
    let mut result = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if result.len() >= 16 || line.len() > 256 {
            return None;
        }
        let (name, quantity) = match line.rsplit_once(" x ") {
            Some((name, quantity)) => (name.trim(), quantity.trim().parse::<u32>().ok()?),
            None => (line, 1),
        };
        if name.is_empty() || quantity == 0 {
            return None;
        }
        result.push((name.to_owned(), quantity));
    }
    (!result.is_empty()).then_some(result)
}

/// Only the game's early, timed clock diagnostic can anchor private history.
pub(super) fn session_header(bytes: &[u8]) -> Option<u64> {
    crate::lines::complete_lines(bytes)
        .into_iter()
        .find_map(|line| {
            let uptime = crate::lines::leading_uptime_ms(line)?;
            if uptime > 10_000 {
                return None;
            }
            let line = std::str::from_utf8(line).ok()?;
            let (_, message) = line.split_once(char::is_whitespace)?;
            let message = message.trim();
            if !message.starts_with("Sys [Diag]: Current time: ") || !message.ends_with(']') {
                return None;
            }
            crate::lines::session_start_utc(message.as_bytes())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn trade(offered: &str, received: &str) -> CompletedTrade {
        let mut log = TradeLog::default();
        log.observe(&format!("1.000 {START}"), Some(1000), 0, 100);
        for line in [
            offered,
            "and will receive from Example the following:",
            received,
            END,
        ] {
            log.observe(line, None, 0, 100);
        }
        log.observe(&format!("2.000 {SUCCESS}"), Some(2000), 0, 101)
            .unwrap()
    }
    #[test]
    fn completed_offer_still_rejects_cancel_and_expired_success() {
        for expired in [false, true] {
            let mut log = TradeLog::default();
            log.observe(&format!("1.000 {START}"), Some(1000), 0, 100);
            for line in [
                "PLATINUM x 1",
                "and will receive from Example the following:",
                "Part",
                END,
            ] {
                log.observe(line, None, 0, 100);
            }
            if !expired {
                log.observe(
                    "2.000 Script [Info]: Dialog.lua: cancelled",
                    Some(2000),
                    0,
                    100,
                );
            }
            let at = if expired { 121_001 } else { 3000 };
            assert!(
                log.observe(&format!("2.000 {SUCCESS}"), Some(at), 0, 100)
                    .is_none()
            );
        }
    }
    #[test]
    fn parses_buy_sale_and_exchange() {
        for (a, b) in [
            ("PLATINUM x 100", "Invented Part"),
            ("Invented Part", "PLATINUM x 100"),
            ("Invented A", "Invented B"),
        ] {
            let result = trade(a, b);
            assert_eq!(result.partner, "Example");
            assert_eq!(result.offered.len(), 1);
            assert_eq!(result.received.len(), 1);
        }
    }
    #[test]
    fn requires_valid_recent_offer_and_explicit_success() {
        let mut log = TradeLog::default();
        log.observe(&format!("1.000 {START}"), Some(1000), 0, 100);
        log.observe("Part", None, 0, 100);
        assert!(
            log.observe(&format!("2.000 {SUCCESS}"), Some(2000), 0, 101)
                .is_none()
        );
        log.observe(&format!("1.000 {START}"), Some(3000), 0, 100);
        log.observe(
            "Dialog.lua: The trade was cancelled by Example",
            Some(4000),
            0,
            100,
        );
        assert!(
            log.observe(&format!("2.000 {SUCCESS}"), Some(5000), 0, 100)
                .is_none()
        );
        log.observe(&format!("1.000 {START}"), Some(6000), 0, 100);
        assert!(
            log.observe(&format!("2.000 {SUCCESS}"), Some(127_000), 0, 100)
                .is_none()
        );
        assert!(
            log.observe(&format!("2.000 {SUCCESS}"), Some(128_000), 20_000, 100)
                .is_none()
        );
    }
    #[test]
    fn a_late_flushed_trade_still_records_with_its_game_timestamp() {
        // Windows can buffer EE.log for minutes during quiet stretches; flush lag must not
        // discard a completed trade, and the recorded timestamp stays on game time.
        let mut log = TradeLog::default();
        log.observe(&format!("1.000 {START}"), Some(1000), 205_000, 305);
        for line in [
            "Invented Part",
            "and will receive from Example the following:",
            "Platinum x 20",
            END,
        ] {
            log.observe(line, None, 205_000, 305);
        }
        let done = log
            .observe(&format!("6.000 {SUCCESS}"), Some(6000), 200_000, 306)
            .unwrap();
        assert_eq!(done.at, 106);
        assert_eq!(done.offered, [("Invented Part".into(), 1)]);
        assert_eq!(done.received, [("Platinum".into(), 20)]);
    }
    #[test]
    fn rejects_chat_or_untimed_dialog_lookalikes() {
        let mut log = TradeLog::default();
        let fake = format!("1.000 Net [Info]: chat {START}");
        log.observe(&fake, Some(1000), 0, 100);
        log.observe(
            "A\nand will receive from Example the following:\nB",
            None,
            0,
            100,
        );
        log.observe(END, None, 0, 100);
        assert!(
            log.observe(&format!("2.000 {SUCCESS}"), Some(2000), 0, 101)
                .is_none()
        );
    }
    #[test]
    fn preserves_repeated_items_and_rejects_bad_quantities() {
        let offer = parse_offer("A\nA\nand will receive from Example the following:\nB").unwrap();
        assert_eq!(offer.offered.len(), 2);
        assert!(parse_offer("A x 0\nand will receive from Example the following:\nB").is_none());
    }
}
