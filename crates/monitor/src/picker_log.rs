use std::collections::VecDeque;

use crate::picker_spend::{SpendLog, SpendMarker};

use runtime_api::{FissureEra, LogSource, LogStamp, Observation, RelicPickerEvent};

const EE_ECHO_WINDOW_MS: u64 = 30_000;
const ROUND_PICKER_WINDOW_MS: u64 = 30_000;
const MAX_STALE_MS: u64 = 10_000;

#[derive(Clone, Debug, Eq, PartialEq)]
enum Marker {
    Open,
    Close,
    Map,
    Mission(Option<FissureEra>),
    RewardClosed,
    RewardInit,
    Spend(SpendMarker),
}

#[derive(Default)]
pub(crate) struct PickerLog {
    echoes: VecDeque<(u64, Marker, Option<u64>)>,
    latest_proton_uptime: Option<u64>,
    opened_at: Option<u64>,
    mission: Option<FissureEra>,
    reward_closed_at: Option<u64>,
    spend: SpendLog,
}

pub(crate) struct PickerMarker {
    event: Marker,
    uptime_ms: Option<u64>,
}

impl PickerMarker {
    pub(crate) fn parse(line: &str) -> Option<Self> {
        let line_lower = line.to_ascii_lowercase();
        let event = if let Some((_, mission)) =
            line_lower.split_once("script [info]: procedurallevel.lua: got mission: ")
        {
            let era = mission
                .strip_suffix(|c: char| c == '\r' || c == '\n')
                .unwrap_or(mission);
            let era = era
                .split_once(" fissure difficulty: ")
                .and_then(|(era, difficulty)| {
                    if difficulty.is_empty()
                        || difficulty.len() > 10
                        || !difficulty.bytes().all(|c| c.is_ascii_digit())
                    {
                        return None;
                    }
                    match era {
                        "lith" => Some(FissureEra::Lith),
                        "meso" => Some(FissureEra::Meso),
                        "neo" => Some(FissureEra::Neo),
                        "axi" => Some(FissureEra::Axi),
                        "requiem" => Some(FissureEra::Requiem),
                        "omnia" => Some(FissureEra::Omnia),
                        "vanguard" => Some(FissureEra::Vanguard),
                        _ => None,
                    }
                });
            Marker::Mission(era)
        } else if line_lower.contains("themedprojectionmanager.lua: populateinventorygrid") {
            Marker::Open
        } else if line_lower.contains("subscribing for /lotus/interface/mapredux.swf")
            && line_lower.contains("mapreduxinputfilter")
        {
            Marker::Map
        } else if line_lower.contains("projectionrewardchoice.lua: relic rewards initialized") {
            Marker::RewardInit
        } else if line_lower
            .contains("themedprojectionmanager.lua: we got all the votes so we can close now!")
        {
            Marker::Close
        } else if line_lower.contains("projectionrewardchoice.lua: relic reward screen shut down") {
            Marker::RewardClosed
        } else {
            Marker::Spend(SpendMarker::parse(line)?)
        };
        Some(Self {
            event,
            uptime_ms: crate::lines::leading_uptime_ms(line.as_bytes()),
        })
    }
}

impl PickerLog {
    pub(crate) fn clear_spend_history(&mut self) {
        self.spend.reset();
    }

    pub(crate) fn reset(&mut self, at: LogStamp, out: &mut Vec<Observation>) {
        if self.opened_at.take().is_some() {
            out.push(Observation::RelicPicker {
                event: RelicPickerEvent::Closed,
                at,
            });
        }
        self.proton_replaced();
    }

    /// Recover only mission context from a validated current-session tail.
    pub(crate) fn adopt_mission(&mut self, tail: &[u8], started: u64) {
        self.spend.reset();
        self.spend.set_session_start(started);
        self.mission = None;
        self.reward_closed_at = None;
        // The caller has selected and validated the latest session. EE.log can interleave
        // delayed network records with older uptimes, so their order is not a restart signal.
        for line in crate::lines::complete_lines(tail) {
            let Ok(line) = std::str::from_utf8(line) else {
                continue;
            };
            if let Some(spend) = SpendMarker::parse(line) {
                self.spend
                    .observe(spend, crate::lines::leading_uptime_ms(line.as_bytes()));
            }
            match PickerMarker::parse(line).map(|marker| marker.event) {
                Some(Marker::Mission(era)) => self.mission = era,
                Some(Marker::Map) => self.mission = None,
                _ => {}
            }
        }
    }

    pub(crate) fn proton_replaced(&mut self) {
        self.echoes.clear();
        self.latest_proton_uptime = None;
        self.mission = None;
        self.reward_closed_at = None;
        self.spend.reset();
    }

    pub(crate) fn ee(
        &mut self,
        line: &str,
        at: LogStamp,
        now_ms: u64,
        unix: u64,
        out: &mut Vec<Observation>,
    ) {
        let Some(marker) = PickerMarker::parse(line) else {
            return;
        };
        self.spend.anchor_live(marker.uptime_ms, unix, at.stale_ms);
        if let Marker::Spend(spend) = marker.event {
            if let Some((at_unix, uptime_ms)) = self.spend.observe(spend, marker.uptime_ms)
                && at.stale_ms <= 10_000
            {
                out.push(Observation::RelicOpened {
                    at: at_unix,
                    uptime_ms,
                });
            }
            return;
        }
        if marker.event == Marker::RewardInit {
            self.spend
                .observe(SpendMarker::RewardInit, marker.uptime_ms);
        }
        self.echoes
            .retain(|(at, _, _)| now_ms.saturating_sub(*at) <= EE_ECHO_WINDOW_MS);
        if let (Some(ee), Some(proton)) = (marker.uptime_ms, self.latest_proton_uptime)
            && ee <= proton
        {
            return;
        }
        if let Some(index) = self.echoes.iter().position(|(_, event, uptime)| {
            *event == marker.event && (uptime.is_none() || marker.uptime_ms.is_none())
        }) {
            self.echoes.remove(index);
            return;
        }
        self.observe(marker.event, at, now_ms, out);
    }

    pub(crate) fn proton(
        &mut self,
        pending: &mut Vec<PickerMarker>,
        now_ms: u64,
        unix: u64,
        out: &mut Vec<Observation>,
    ) {
        for marker in std::mem::take(pending) {
            self.spend.anchor_live(marker.uptime_ms, unix, 0);
            if let Marker::Spend(spend) = marker.event {
                if let Some((at, uptime_ms)) = self.spend.observe(spend, marker.uptime_ms) {
                    out.push(Observation::RelicOpened { at, uptime_ms });
                }
                continue;
            }
            if marker.event == Marker::RewardInit {
                self.spend
                    .observe(SpendMarker::RewardInit, marker.uptime_ms);
            }
            if matches!(marker.event, Marker::Close | Marker::RewardInit)
                && self.opened_at.is_none()
            {
                continue;
            }
            // An unrelated map visit must not hide a later EE-only picker cue.
            if marker.event == Marker::Map && self.opened_at.is_none() && self.mission.is_none() {
                continue;
            }
            if let Some(uptime) = marker.uptime_ms {
                self.latest_proton_uptime = Some(
                    self.latest_proton_uptime
                        .map_or(uptime, |last| last.max(uptime)),
                );
            }
            self.echoes
                .retain(|(at, _, _)| now_ms.saturating_sub(*at) <= EE_ECHO_WINDOW_MS);
            if self.echoes.len() == 64 {
                self.echoes.pop_front();
            }
            self.echoes
                .push_back((now_ms, marker.event.clone(), marker.uptime_ms));
            self.observe(
                marker.event,
                LogStamp {
                    source: LogSource::ProtonDebugStr,
                    uptime_ms: marker.uptime_ms,
                    ..LogStamp::default()
                },
                now_ms,
                out,
            );
        }
    }

    fn observe(&mut self, marker: Marker, at: LogStamp, now_ms: u64, out: &mut Vec<Observation>) {
        if let Marker::Spend(spend) = marker {
            self.spend.observe(spend, at.uptime_ms);
            return;
        }
        if matches!(marker, Marker::Mission(_) | Marker::Map) {
            self.spend.observe(SpendMarker::Reset, at.uptime_ms);
        }
        let event = match marker {
            Marker::Spend(_) => unreachable!(),
            Marker::Mission(era) => {
                self.mission = if at.stale_ms <= MAX_STALE_MS {
                    era
                } else {
                    None
                };
                self.reward_closed_at = None;
                return;
            }
            Marker::RewardClosed => {
                self.reward_closed_at = (at.stale_ms <= MAX_STALE_MS).then_some(now_ms);
                return;
            }
            Marker::Map => {
                self.mission = None;
                self.reward_closed_at = None;
                RelicPickerEvent::Closed
            }
            Marker::Close | Marker::RewardInit => RelicPickerEvent::Closed,
            Marker::Open => {
                if self
                    .opened_at
                    .is_some_and(|at| now_ms.saturating_sub(at) < 30_000)
                {
                    return;
                }
                self.opened_at = Some(now_ms);
                let recent_reward = self
                    .reward_closed_at
                    .take()
                    .is_some_and(|closed| now_ms.saturating_sub(closed) <= ROUND_PICKER_WINDOW_MS);
                match (self.mission, recent_reward) {
                    (Some(era), true) => {
                        let spends = self.spend.spends();
                        if spends.is_empty() {
                            RelicPickerEvent::RoundOpened(era)
                        } else {
                            RelicPickerEvent::RoundOpenedWithSpends { era, spends }
                        }
                    }
                    _ => RelicPickerEvent::Opened,
                }
            }
        };
        if event == RelicPickerEvent::Closed && self.opened_at.take().is_none() {
            return;
        }
        out.push(Observation::RelicPicker { event, at });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mission_parser_accepts_only_complete_known_fissure_lines() {
        for (name, era) in [
            ("Lith", FissureEra::Lith),
            ("Meso", FissureEra::Meso),
            ("Neo", FissureEra::Neo),
            ("Axi", FissureEra::Axi),
            ("Requiem", FissureEra::Requiem),
            ("Omnia", FissureEra::Omnia),
            ("Vanguard", FissureEra::Vanguard),
        ] {
            let line = format!(
                "10.000 Script [Info]: ProceduralLevel.lua: Got Mission: {name} Fissure difficulty: 1"
            );
            assert_eq!(
                PickerMarker::parse(&line).unwrap().event,
                Marker::Mission(Some(era))
            );
        }
        for message in [
            "Lith Fissure difficulty: 1 extra",
            "Lith Fissure difficulty: -1",
            "Lith Fissure difficulty: ",
            "Omnia Fissure difficulty: 1.0",
            "Survival difficulty: 1",
        ] {
            let line = format!("10.000 Script [Info]: ProceduralLevel.lua: Got Mission: {message}");
            assert_eq!(
                PickerMarker::parse(&line).unwrap().event,
                Marker::Mission(None)
            );
        }
    }

    #[test]
    fn old_or_replaced_missions_never_qualify_a_round() {
        let mut picker = PickerLog::default();
        let mut out = Vec::new();
        let stamp = LogStamp::default();
        picker.observe(Marker::Mission(Some(FissureEra::Lith)), stamp, 0, &mut out);
        picker.observe(Marker::Mission(None), stamp, 1, &mut out);
        picker.observe(Marker::RewardClosed, stamp, 2, &mut out);
        picker.observe(Marker::Open, stamp, 3, &mut out);
        assert!(matches!(
            out.last(),
            Some(Observation::RelicPicker {
                event: RelicPickerEvent::Opened,
                ..
            })
        ));
        picker.reset(stamp, &mut out);
        picker.observe(
            Marker::Mission(Some(FissureEra::Lith)),
            LogStamp {
                stale_ms: MAX_STALE_MS + 1,
                ..stamp
            },
            4,
            &mut out,
        );
        picker.observe(Marker::RewardClosed, stamp, 5, &mut out);
        picker.observe(Marker::Open, stamp, 6, &mut out);
        assert!(matches!(
            out.last(),
            Some(Observation::RelicPicker {
                event: RelicPickerEvent::Opened,
                ..
            })
        ));
        picker.reset(stamp, &mut out);
        picker.observe(Marker::Mission(Some(FissureEra::Axi)), stamp, 7, &mut out);
        picker.observe(Marker::RewardClosed, stamp, 8, &mut out);
        picker.observe(
            Marker::Open,
            stamp,
            8 + ROUND_PICKER_WINDOW_MS + 1,
            &mut out,
        );
        assert!(matches!(
            out.last(),
            Some(Observation::RelicPicker {
                event: RelicPickerEvent::Opened,
                ..
            })
        ));
    }

    #[test]
    fn adoption_folds_mission_and_map_without_opening_picker() {
        let mut picker = PickerLog::default();
        picker.adopt_mission(b"10.000 Script [Info]: ProceduralLevel.lua: Got Mission: Axi Fissure difficulty: 2\n12.000 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid\n", 0);
        assert_eq!(picker.mission, Some(FissureEra::Axi));
        assert!(picker.opened_at.is_none());
        picker.adopt_mission(b"10.000 Script [Info]: ProceduralLevel.lua: Got Mission: Axi Fissure difficulty: 2\n11.000 Sys [Info]: Subscribing for /Lotus/Interface/MapRedux.swf MapReduxInputFilter\n", 0);
        assert_eq!(picker.mission, None);
    }
    #[test]
    fn adoption_replays_confirmed_spend_without_replaying_picker() {
        let mut picker = PickerLog::default();
        let tail = b"15853.172 Script [Info]: ProceduralLevel.lua: Got Mission: Lith Fissure difficulty: 1\n19112.572 Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to equip Lith R2 Relic [RADIANT] for this mission? further text)\n19113.689 Script [Info]: Dialog.lua: SendResult_MENU_SELECT\n19119.240 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized\n19336.047 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized\n19336.203 Sys [Info]: VoidProjections: local player gets reward /Lotus/Types/SomeReward\n";
        picker.adopt_mission(tail, 1_000_000);
        assert!(picker.opened_at.is_none());
        let mut out = Vec::new();
        let close = PickerMarker::parse(
            "19351.237 Script [Info]: ProjectionRewardChoice.lua: Relic reward screen shut down",
        )
        .unwrap();
        let open = PickerMarker::parse(
            "19351.262 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid",
        )
        .unwrap();
        picker.proton(&mut vec![close, open], 100, 1_019_351, &mut out);
        assert!(
            matches!(out.last(), Some(Observation::RelicPicker { event: RelicPickerEvent::RoundOpenedWithSpends { era: FissureEra::Lith, spends }, .. }) if spends.len() == 1 && spends[0].name == "Lith R2" && spends[0].consumed_unix == 1_019_336)
        );
    }
    #[test]
    fn spend_and_unmatched_reward_init_do_not_hide_ee_picker() {
        let mut picker = PickerLog::default();
        let mut out = Vec::new();
        let mut proton = vec![
            PickerMarker::parse("101.000 Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to equip Lith R2 Relic [RADIANT] for this mission? further text)").unwrap(),
            PickerMarker::parse("102.000 Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized").unwrap(),
        ];
        picker.proton(&mut proton, 1, 1000, &mut out);
        picker.ee(
            "100.000 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid",
            LogStamp {
                uptime_ms: Some(100_000),
                ..LogStamp::default()
            },
            2,
            1000,
            &mut out,
        );
        assert!(matches!(
            out.last(),
            Some(Observation::RelicPicker {
                event: RelicPickerEvent::Opened,
                ..
            })
        ));
    }
}
