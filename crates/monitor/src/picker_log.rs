use std::collections::VecDeque;

use runtime_api::{FissureEra, LogSource, LogStamp, Observation, RelicPickerEvent};

const EE_ECHO_WINDOW_MS: u64 = 30_000;
const ROUND_PICKER_WINDOW_MS: u64 = 30_000;
const MAX_STALE_MS: u64 = 10_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Marker {
    Open,
    Close,
    Map,
    Mission(Option<FissureEra>),
    RewardClosed,
}

#[derive(Default)]
pub(crate) struct PickerLog {
    echoes: VecDeque<(u64, Marker, Option<u64>)>,
    latest_proton_uptime: Option<u64>,
    opened_at: Option<u64>,
    mission: Option<FissureEra>,
    reward_closed_at: Option<u64>,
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
        } else if line_lower.contains("projectionrewardchoice.lua: relic rewards initialized")
            || line_lower
                .contains("themedprojectionmanager.lua: we got all the votes so we can close now!")
        {
            Marker::Close
        } else if line_lower.contains("projectionrewardchoice.lua: relic reward screen shut down") {
            Marker::RewardClosed
        } else {
            return None;
        };
        Some(Self {
            event,
            uptime_ms: crate::lines::leading_uptime_ms(line.as_bytes()),
        })
    }
}

impl PickerLog {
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
    pub(crate) fn adopt_mission(&mut self, tail: &[u8]) {
        let mut last_uptime = None;
        self.mission = None;
        self.reward_closed_at = None;
        for line in crate::lines::complete_lines(tail) {
            let uptime = crate::lines::leading_uptime_ms(line);
            if uptime
                .zip(last_uptime)
                .is_some_and(|(now, previous)| now < previous)
            {
                self.mission = None;
            }
            last_uptime = uptime.or(last_uptime);
            let Ok(line) = std::str::from_utf8(line) else {
                continue;
            };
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
    }

    pub(crate) fn ee(&mut self, line: &str, at: LogStamp, now_ms: u64, out: &mut Vec<Observation>) {
        let Some(marker) = PickerMarker::parse(line) else {
            return;
        };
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
        out: &mut Vec<Observation>,
    ) {
        for marker in std::mem::take(pending) {
            if marker.event == Marker::Close && self.opened_at.is_none() {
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
                .push_back((now_ms, marker.event, marker.uptime_ms));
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
        let event = match marker {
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
            Marker::Close => RelicPickerEvent::Closed,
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
                    (Some(era), true) => RelicPickerEvent::RoundOpened(era),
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
    fn adoption_folds_mission_map_and_uptime_restart_without_opening_picker() {
        let mut picker = PickerLog::default();
        picker.adopt_mission(b"10.000 Script [Info]: ProceduralLevel.lua: Got Mission: Axi Fissure difficulty: 2\n12.000 Script [Info]: ThemedProjectionManager.lua: PopulateInventoryGrid\n");
        assert_eq!(picker.mission, Some(FissureEra::Axi));
        assert!(picker.opened_at.is_none());
        picker.adopt_mission(b"10.000 Script [Info]: ProceduralLevel.lua: Got Mission: Axi Fissure difficulty: 2\n11.000 Sys [Info]: Subscribing for /Lotus/Interface/MapRedux.swf MapReduxInputFilter\n");
        assert_eq!(picker.mission, None);
        picker.adopt_mission(b"10.000 Script [Info]: ProceduralLevel.lua: Got Mission: Axi Fissure difficulty: 2\n1.000 Sys [Info]: restart\n");
        assert_eq!(picker.mission, None);
    }
}
