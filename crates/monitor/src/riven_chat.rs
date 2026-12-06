//! Minimal state for the detailed purchase dialog; no log content is retained.

const HUD: &str = "ThemedDetailedPurchaseDialog.lua: DBG: HudVis ";
const ASSET: &str =
    "ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Marker {
    Asset,
    Hud(usize),
}

pub(crate) fn marker(line: &str) -> Option<Marker> {
    let body = line.trim().split_once("Script [Info]: ")?;
    if !body.0.trim().is_empty() && body.0.trim().parse::<f64>().is_err() {
        return None;
    }
    let line = body.1;
    if let Some(rest) = line.strip_prefix(HUD) {
        let level = rest.split_whitespace().next()?.parse::<usize>().ok()?;
        return (level < 100).then_some(Marker::Hud(level));
    }
    line.strip_prefix(ASSET)
        .filter(|suffix| !suffix.is_empty() && !suffix.starts_with(char::is_whitespace))
        .map(|_| Marker::Asset)
}

#[derive(Clone, Copy)]
pub(crate) struct Time {
    pub uptime: Option<u64>,
    pub observed: u64,
}

impl Time {
    fn within(self, earlier: Self) -> bool {
        let (now, before) = match (self.uptime, earlier.uptime) {
            (Some(now), Some(before)) => (now, before),
            _ => (self.observed, earlier.observed),
        };
        now.checked_sub(before).is_some_and(|delta| delta <= 2_000)
    }
}

#[derive(Default)]
pub(crate) struct Machine {
    pending: Option<(usize, Time)>,
    open: Option<usize>,
    level: usize,
    latest_uptime: Option<u64>,
    markers_at_uptime: u128,
}

impl Machine {
    pub(crate) fn observe(&mut self, marker: Marker, time_ms: Time) -> Option<bool> {
        if let Some(uptime) = time_ms.uptime {
            if self.latest_uptime.is_some_and(|latest| uptime < latest) {
                return None;
            }
            if self.latest_uptime != Some(uptime) {
                self.latest_uptime = Some(uptime);
                self.markers_at_uptime = 0;
            }
            let bit = match marker {
                Marker::Hud(level) => level,
                Marker::Asset => 100,
            };
            let mask = 1_u128 << bit;
            if self.markers_at_uptime & mask != 0 {
                return None;
            }
            self.markers_at_uptime |= mask;
        }
        if marker == Marker::Asset {
            let (level, at) = self.pending.take()?;
            if !time_ms.within(at) {
                return None;
            }
            self.open = Some(level);
            return Some(true);
        }
        let Marker::Hud(level) = marker else {
            return None;
        };
        let rising = level > self.level;
        let falling = level < self.level;
        self.level = level;
        if self.open.is_some_and(|opening| level < opening) {
            self.open = None;
            self.pending = None;
            return Some(false);
        }
        if rising {
            self.pending = Some((level, time_ms));
        } else if falling {
            self.pending = None;
        }
        None
    }
    /// An apparent same-file uptime rollback closes the visit but is not proof of a new epoch.
    pub(crate) fn clear_visit(&mut self) {
        self.pending = None;
        self.open = None;
        self.level = 0;
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hud(n: usize) -> Marker {
        Marker::Hud(n)
    }
    #[test]
    fn correlation_nesting_and_replacement() {
        let mut m = Machine::default();
        assert_eq!(
            m.observe(
                Marker::Asset,
                Time {
                    uptime: Some(0),
                    observed: 0
                }
            ),
            None
        );
        assert_eq!(
            m.observe(
                hud(1),
                Time {
                    uptime: Some(100),
                    observed: 100
                }
            ),
            None
        );
        assert_eq!(
            m.observe(
                Marker::Asset,
                Time {
                    uptime: Some(2_101),
                    observed: 2_101
                }
            ),
            None
        );
        assert_eq!(
            m.observe(
                hud(0),
                Time {
                    uptime: Some(2_500),
                    observed: 2_500
                }
            ),
            None
        );
        assert_eq!(
            m.observe(
                hud(1),
                Time {
                    uptime: Some(3_000),
                    observed: 3_000
                }
            ),
            None
        );
        assert_eq!(
            m.observe(
                Marker::Asset,
                Time {
                    uptime: Some(3_100),
                    observed: 3_100
                }
            ),
            Some(true)
        );
        assert_eq!(
            m.observe(
                hud(2),
                Time {
                    uptime: Some(3_200),
                    observed: 3_200
                }
            ),
            None
        );
        assert_eq!(
            m.observe(
                hud(1),
                Time {
                    uptime: Some(3_300),
                    observed: 3_300
                }
            ),
            None
        );
        assert_eq!(
            m.observe(
                Marker::Asset,
                Time {
                    uptime: Some(3_400),
                    observed: 3_400
                }
            ),
            None
        );
        assert_eq!(
            m.observe(
                hud(2),
                Time {
                    uptime: Some(3_410),
                    observed: 3_410
                }
            ),
            None
        );
        assert_eq!(
            m.observe(
                Marker::Asset,
                Time {
                    uptime: Some(3_420),
                    observed: 3_420
                }
            ),
            Some(true)
        );
        assert_eq!(
            m.observe(
                hud(0),
                Time {
                    uptime: Some(3_500),
                    observed: 3_500
                }
            ),
            Some(false)
        );
    }
    #[test]
    fn markers_require_the_specific_dialog_and_asset_path() {
        assert_eq!(
            marker("Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 2"),
            Some(hud(2))
        );
        assert_eq!(
            marker(
                "Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Upgrades/Mods/Randomized/Synthetic"
            ),
            Some(Marker::Asset)
        );
        assert_eq!(
            marker(
                "10.000 Chat [Info]: Script [Info]: ThemedDetailedPurchaseDialog.lua: DBG: HudVis 2"
            ),
            None
        );
        assert_eq!(
            marker("Script [Info]: InventoryTest.lua: DBG: HudVis 2"),
            None
        );
        assert_eq!(
            marker(
                "Script [Info]: ThemedDetailedPurchaseDialog.lua: PopulateInfo->/Lotus/StoreItems/Other/Synthetic"
            ),
            None
        );
    }
}
