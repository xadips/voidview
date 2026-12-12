use std::collections::VecDeque;

use runtime_api::{LogSource, LogStamp, Observation, RelicPickerEvent};

const EE_ECHO_WINDOW_MS: u64 = 30_000;

#[derive(Default)]
pub(crate) struct PickerLog {
    echoes: VecDeque<(u64, RelicPickerEvent, Option<u64>)>,
    latest_proton_uptime: Option<u64>,
    opened_at: Option<u64>,
}

pub(crate) struct PickerMarker {
    event: RelicPickerEvent,
    uptime_ms: Option<u64>,
}

impl PickerMarker {
    pub(crate) fn parse(line: &str) -> Option<Self> {
        let line_lower = line.to_ascii_lowercase();
        let event = if line_lower.contains("themedprojectionmanager.lua: populateinventorygrid") {
            RelicPickerEvent::Opened
        } else if (line_lower.contains("subscribing for /lotus/interface/mapredux.swf")
            && line_lower.contains("mapreduxinputfilter"))
            || line_lower.contains("projectionrewardchoice.lua: relic rewards initialized")
        {
            RelicPickerEvent::Closed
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

    pub(crate) fn proton_replaced(&mut self) {
        self.echoes.clear();
        self.latest_proton_uptime = None;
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
            if marker.event == RelicPickerEvent::Closed && self.opened_at.is_none() {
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

    fn observe(
        &mut self,
        event: RelicPickerEvent,
        at: LogStamp,
        now_ms: u64,
        out: &mut Vec<Observation>,
    ) {
        match event {
            RelicPickerEvent::Opened => {
                // A missing close must not trap later visits. A burst of grid rebuilds is one cue.
                if self
                    .opened_at
                    .is_some_and(|at| now_ms.saturating_sub(at) < 30_000)
                {
                    return;
                }
                self.opened_at = Some(now_ms);
            }
            RelicPickerEvent::Closed if self.opened_at.take().is_none() => return,
            RelicPickerEvent::Closed => {}
        }
        out.push(Observation::RelicPicker { event, at });
    }
}
