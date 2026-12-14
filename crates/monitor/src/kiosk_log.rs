//! Detect Ducat Kiosk visits from EE.log markers.
//!
//! Open and grid rebuild markers differ, but teardown and sale popup rebuilds can share close
//! markers. Callers treat closure as provisional until the grace window ends.
//! A kiosk's own input subscription is not a close; a foreign subscription or HUD exit is.
//! Readability remains separate from visit presence.

use runtime_api::KioskEvent;

const MODE_MARKER: &str = "InventoryTest - CurrMode: Selling Prime Parts";
const SWF_MARKER: &str = "/Lotus/Interface/InventoryTest.swf";
const POPULATE_MARKER: &str = "PopulateGrid()";
/// The kiosk's teardown line, written as the screen goes away, including mid-visit rebuilds
/// like the sale-confirm popup, so this is a close *report*, never a verdict on the visit.
const CLOSE_MARKER: &str = "InventoryTest.lua: DBG: HudVis 0";
/// Input subscriptions name the screen that owns the keyboard. One for a screen that is not
/// the kiosk means the kiosk lost input: either an exit or a mid-visit rebuild, which carry
/// identical markers and are told apart by what follows, not by this line.
const SUBSCRIBE_MARKER: &str = "Subscribing for /Lotus/Interface/";

#[derive(Default)]
pub struct KioskLogMachine {
    open: bool,
}

impl KioskLogMachine {
    /// Whether a visit is in progress as far as the log has said.
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// Fold complete lines from an attach tail, ignoring its incomplete final line.
    pub fn state_after(bytes: &[u8]) -> bool {
        let mut machine = Self::default();
        let complete = bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |i| i + 1);
        for line in String::from_utf8_lossy(&bytes[..complete]).lines() {
            machine.observe_line(line);
        }
        machine.open
    }

    /// Adopt a session discovered some other way than its own open marker, so the exit line
    /// that ends it is recognised when it arrives.
    pub fn adopt_open(&mut self) {
        self.open = true;
    }

    pub fn observe_line(&mut self, line: &str) -> Option<KioskEvent> {
        if self.open {
            // Close before anything else: the exit line and the open lines both name the
            // screen, and a session that is ending has nothing else worth reporting.
            if line.contains(CLOSE_MARKER) || input_left_the_kiosk(line) {
                self.open = false;
                return Some(KioskEvent::Closed);
            }
            if line.contains(POPULATE_MARKER) {
                return Some(KioskEvent::GridPopulated);
            }
            return None;
        }
        if line.contains(MODE_MARKER) || line.contains(SWF_MARKER) {
            self.open = true;
            return Some(KioskEvent::Opened);
        }
        None
    }
}

/// Whether a line is one the machine can act on, for sources that pre-filter their stream.
pub fn is_kiosk_line(line: &str) -> bool {
    [
        MODE_MARKER,
        SWF_MARKER,
        POPULATE_MARKER,
        CLOSE_MARKER,
        SUBSCRIBE_MARKER,
    ]
    .iter()
    .any(|marker| line.contains(marker))
}

/// Did a screen that is not the kiosk just take the keyboard? The kiosk's own subscription line
/// carries the same prefix, so the SWF name is what separates "the kiosk is up" from "something
/// else is".
fn input_left_the_kiosk(line: &str) -> bool {
    line.contains(SUBSCRIBE_MARKER) && !line.contains(SWF_MARKER)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODE_LINE: &str =
        "2026/08/23_12.00 InventoryTest.lua: InventoryTest - CurrMode: Selling Prime Parts";
    const SWF_LINE: &str = "Created /Lotus/Interface/InventoryTest.swf";
    const POPULATE_LINE: &str = "InventoryTest.lua: PopulateGrid()";
    const HUD_VIS_ZERO_LINE: &str = "75584.766 Script [Info]: InventoryTest.lua: DBG: HudVis 0";
    const SUBSCRIBE_LINE: &str = "75583.344 Input [Info]: Subscribing for /Lotus/Interface/InventoryTest.swf with input filter /EE/Types/Input/MenuInputFilter";

    #[test]
    fn opening_emits_opened_then_populated() {
        let mut m = KioskLogMachine::default();
        assert_eq!(m.observe_line(MODE_LINE), Some(KioskEvent::Opened));
        assert_eq!(
            m.observe_line(POPULATE_LINE),
            Some(KioskEvent::GridPopulated)
        );
    }

    #[test]
    fn swf_marker_also_opens() {
        let mut m = KioskLogMachine::default();
        assert_eq!(m.observe_line(SWF_LINE), Some(KioskEvent::Opened));
    }

    #[test]
    fn populate_before_open_is_ignored() {
        let mut m = KioskLogMachine::default();
        assert!(m.observe_line(POPULATE_LINE).is_none());
    }

    #[test]
    fn repeated_open_markers_do_not_reopen() {
        let mut m = KioskLogMachine::default();
        let _ = m.observe_line(MODE_LINE);
        assert!(m.observe_line(MODE_LINE).is_none());
    }

    #[test]
    fn the_hud_vis_zero_line_closes_the_session() {
        let mut m = KioskLogMachine::default();
        let _ = m.observe_line(MODE_LINE);
        assert_eq!(m.observe_line(HUD_VIS_ZERO_LINE), Some(KioskEvent::Closed));
    }

    #[test]
    fn input_moving_to_another_screen_closes_the_session() {
        for taker in [
            "75584.812 Input [Info]: Subscribing for /Lotus/Interface/ThemedButtonBar.swf with input filter /EE/Types/Input/MenuInputFilter",
            "43625.777 Input [Info]: Subscribing for /Lotus/Interface/ItemInfoPopup.swf with input filter /Lotus/Types/Input/ItemInfoPopupInputFilter",
        ] {
            let mut m = KioskLogMachine::default();
            let _ = m.observe_line(MODE_LINE);
            assert_eq!(m.observe_line(taker), Some(KioskEvent::Closed), "{taker}");
        }
    }

    #[test]
    fn the_kiosks_own_subscription_does_not_close_it() {
        let mut m = KioskLogMachine::default();
        let _ = m.observe_line(MODE_LINE);
        assert!(m.observe_line(SUBSCRIBE_LINE).is_none());
        assert_eq!(
            m.observe_line(POPULATE_LINE),
            Some(KioskEvent::GridPopulated),
            "the session is still open and still re-anchoring"
        );
    }

    #[test]
    fn the_screen_reopens_after_a_close() {
        let mut m = KioskLogMachine::default();
        let _ = m.observe_line(MODE_LINE);
        assert_eq!(m.observe_line(HUD_VIS_ZERO_LINE), Some(KioskEvent::Closed));
        assert_eq!(
            m.observe_line(SWF_LINE),
            Some(KioskEvent::Opened),
            "the popup's return builds the screen again"
        );
        assert_eq!(
            m.observe_line(POPULATE_LINE),
            Some(KioskEvent::GridPopulated)
        );
    }

    #[test]
    fn close_markers_before_any_open_are_ignored() {
        let mut m = KioskLogMachine::default();
        assert!(m.observe_line(HUD_VIS_ZERO_LINE).is_none());
        assert!(
            m.observe_line(
                "75585.0 Input [Info]: Subscribing for /Lotus/Interface/TopMenu.swf with input filter x"
            )
            .is_none()
        );
    }

    #[test]
    fn a_real_session_transcript_opens_populates_and_closes() {
        let mut m = KioskLogMachine::default();
        let transcript = [
            "75583.320 Script [Info]: InventoryTest.lua: USE SLOW UPDATE TOUCH BUTTONS\tfalse",
            "75583.320 Script [Info]: InventoryTest.lua: InventoryTest - CurrMode: Selling Prime Parts",
            "75583.320 Script [Info]: InventoryTest.lua: DBG: HudVis 1",
            "75583.320 Sys [Info]: Created /Lotus/Interface/Notifications.swf",
            "75583.328 Sys [Info]: Created /Lotus/Interface/InventoryTest.swf",
            "75583.344 Input [Info]: Subscribing for /Lotus/Interface/InventoryTest.swf with input filter /EE/Types/Input/MenuInputFilter",
            "75583.344 Script [Info]: InventoryTest.lua: PopulateGrid()",
            "75583.570 Script [Info]: InventoryTest.lua: PopulateGrid complete",
            "75584.766 Game [Info]: Saving profile took 2.86ms",
            "75584.766 Script [Info]: InventoryTest.lua: DBG: HudVis 0",
            "75584.812 Input [Info]: Subscribing for /Lotus/Interface/ThemedButtonBar.swf with input filter /EE/Types/Input/MenuInputFilter",
        ];
        let events: Vec<KioskEvent> = transcript
            .iter()
            .filter_map(|line| m.observe_line(line))
            .collect();
        assert_eq!(
            events,
            vec![
                KioskEvent::Opened,
                KioskEvent::GridPopulated,
                KioskEvent::Closed,
            ],
            "one open, one populate, one close -- the shape of every session in the census"
        );
    }

    #[test]
    fn attach_ignores_incomplete_final_line() {
        assert!(!KioskLogMachine::state_after(MODE_LINE.as_bytes()));
        assert!(KioskLogMachine::state_after(
            format!("{MODE_LINE}\n{HUD_VIS_ZERO_LINE}").as_bytes()
        ));
    }

    #[test]
    fn unrelated_lines_produce_nothing() {
        let mut m = KioskLogMachine::default();
        assert!(m.observe_line("Hello squad sync stuff").is_none());
    }
}
