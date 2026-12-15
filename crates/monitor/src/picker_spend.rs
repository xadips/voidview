//! Bounded reconstruction of locally confirmed relic use.
use runtime_api::RelicPickerSpend;
use std::collections::VecDeque;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum SpendMarker {
    Equip(String, &'static str),
    OtherDialog,
    Select,
    Cancel,
    RewardInit,
    LocalReward,
    Reset,
}

fn channel(line: &str) -> &str {
    if crate::lines::leading_uptime_ms(line.as_bytes()).is_some() {
        line.split_once(char::is_whitespace)
            .map_or(line, |(_, rest)| rest.trim_start())
    } else {
        line
    }
}

pub(crate) fn is_reward_init(line: &str) -> bool {
    channel(line)
        .starts_with("Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized")
}

impl SpendMarker {
    pub(crate) fn parse(line: &str) -> Option<Self> {
        if line.contains("ProceduralLevel.lua: Got Mission:")
            || (line.contains("/Lotus/Interface/MapRedux.swf")
                && line.contains("MapReduxInputFilter"))
        {
            return Some(Self::Reset);
        }
        if is_reward_init(line) {
            return Some(Self::RewardInit);
        }
        if let Some(path) =
            channel(line).strip_prefix("Sys [Info]: VoidProjections: local player gets reward ")
            && path.starts_with("/Lotus/")
        {
            return Some(Self::LocalReward);
        }
        if line.contains("Dialog.lua: SendResult_MENU_SELECT") {
            return Some(Self::Select);
        }
        if line.contains("Dialog.lua: SendResult_MENU_CANCEL") {
            return Some(Self::Cancel);
        }
        if line.contains("Dialog.lua: Dialog::Create") {
            let Some((_, rest)) = line.split_once(
                "Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to equip ",
            ) else {
                return Some(Self::OtherDialog);
            };
            let Some((name, rest)) = rest.split_once(" Relic [") else {
                return Some(Self::OtherDialog);
            };
            let Some((refinement, _)) = rest.split_once("] for this mission?") else {
                return Some(Self::OtherDialog);
            };
            let mut words = name.split(' ');
            let era = words.next();
            let valid_era = matches!(
                era,
                Some("Lith" | "Meso" | "Neo" | "Axi" | "Requiem" | "Vanguard")
            );
            let valid_code = words.next().is_some_and(|code| {
                let b = code.as_bytes();
                ((2..=4).contains(&b.len())
                    && b[0].is_ascii_uppercase()
                    && b[1..].iter().all(u8::is_ascii_digit))
                    || (era == Some("Requiem")
                        && matches!(code, "I" | "II" | "III" | "IV" | "Eterna"))
            });
            let refinement = match refinement {
                "INTACT" => "Intact",
                "EXCEPTIONAL" => "Exceptional",
                "FLAWLESS" => "Flawless",
                "RADIANT" => "Radiant",
                _ => return Some(Self::OtherDialog),
            };
            if valid_era && valid_code && words.next().is_none() {
                return Some(Self::Equip(name.to_owned(), refinement));
            }
            return Some(Self::OtherDialog);
        }
        None
    }
}

#[derive(Default)]
pub(crate) struct SpendLog {
    dialog: Option<(String, &'static str)>,
    selected: Option<(String, &'static str)>,
    reward_init: Option<u64>,
    spends: VecDeque<RelicPickerSpend>,
    last_uptime: Option<u64>,
    session_start: Option<u64>,
    seen: VecDeque<(u64, SpendMarker)>,
}
impl SpendLog {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
    pub(crate) fn set_session_start(&mut self, start: u64) {
        self.session_start = Some(start);
    }
    pub(crate) fn anchor_live(&mut self, uptime: Option<u64>, unix: u64, stale_ms: u64) {
        if self.session_start.is_none()
            && stale_ms <= 10_000
            && let Some(uptime) = uptime
        {
            self.session_start = Some(
                unix.saturating_sub(stale_ms.div_ceil(1000))
                    .saturating_sub(uptime.div_ceil(1000)),
            );
        }
    }
    pub(crate) fn observe(
        &mut self,
        marker: SpendMarker,
        uptime: Option<u64>,
    ) -> Option<(u64, u64)> {
        let uptime = uptime?;
        if self
            .seen
            .iter()
            .any(|entry| entry == &(uptime, marker.clone()))
        {
            return None;
        }
        if !matches!(marker, SpendMarker::Reset)
            && self.last_uptime.is_some_and(|last| uptime < last)
        {
            return None;
        }
        self.last_uptime = Some(uptime);
        if self.seen.len() == 128 {
            self.seen.pop_front();
        }
        self.seen.push_back((uptime, marker.clone()));
        match marker {
            SpendMarker::Reset => {
                self.dialog = None;
                self.selected = None;
                self.reward_init = None;
                self.spends.clear();
            }
            SpendMarker::Equip(name, refinement) => self.dialog = Some((name, refinement)),
            SpendMarker::OtherDialog | SpendMarker::Cancel => self.dialog = None,
            SpendMarker::Select => {
                if let Some(selection) = self.dialog.take() {
                    self.selected = Some(selection);
                }
            }
            SpendMarker::RewardInit => self.reward_init = Some(uptime),
            SpendMarker::LocalReward => {
                let valid = self
                    .reward_init
                    .take()
                    .is_some_and(|start| uptime >= start && uptime - start <= 5_000);
                let opened = valid
                    .then(|| {
                        self.session_start
                            .map(|start| (start.saturating_add(uptime / 1000), uptime))
                    })
                    .flatten();
                if valid
                    && let Some((name, refinement)) = self.selected.take()
                    && let Some(start) = self.session_start
                {
                    if self.spends.len() == 128 {
                        self.spends.pop_front();
                    }
                    self.spends.push_back(RelicPickerSpend {
                        name,
                        refinement,
                        consumed_unix: start.saturating_add(uptime / 1000),
                    });
                }
                return opened;
            }
        }
        None
    }
    pub(crate) fn spends(&self) -> std::sync::Arc<[RelicPickerSpend]> {
        self.spends.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmed_selection_survives_snapshot_and_spends_once_on_local_reward() {
        let mut log = SpendLog::default();
        log.set_session_start(1_000_000);
        let lines = [
            (
                19_110_010,
                "Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=refine and equip)",
            ),
            (
                19_110_514,
                "Script [Info]: Dialog.lua: SendResult_MENU_SELECT",
            ),
            (
                19_112_572,
                "Script [Info]: Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to equip Lith R2 Relic [RADIANT] for this mission? further text)",
            ),
            (
                19_113_689,
                "Script [Info]: Dialog.lua: SendResult_MENU_SELECT",
            ),
            (
                19_119_240,
                "Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized",
            ),
            (
                19_336_047,
                "Script [Info]: ProjectionRewardChoice.lua: Relic rewards initialized",
            ),
            (
                19_336_203,
                "Sys [Info]: VoidProjections: local player gets reward /Lotus/Types/SomeReward",
            ),
        ];
        for (uptime, line) in lines {
            if let Some(marker) = SpendMarker::parse(line) {
                log.observe(marker, Some(uptime));
            }
        }
        // The local reward follows the genuine initialization by 156 ms.
        assert_eq!(
            log.spends().as_ref(),
            &[RelicPickerSpend {
                name: "Lith R2".into(),
                refinement: "Radiant",
                consumed_unix: 1_019_336
            }]
        );
        log.observe(SpendMarker::LocalReward, Some(19_336_203));
        assert_eq!(log.spends().len(), 1);
    }

    #[test]
    fn cancelled_and_unrelated_dialogs_do_not_spend() {
        let mut log = SpendLog::default();
        log.set_session_start(100);
        for (uptime, marker) in [
            (1, SpendMarker::Equip("Lith R2".into(), "Radiant")),
            (2, SpendMarker::Cancel),
            (3, SpendMarker::Select),
            (4, SpendMarker::RewardInit),
            (5, SpendMarker::LocalReward),
            (6, SpendMarker::Equip("Lith R2".into(), "Radiant")),
            (7, SpendMarker::OtherDialog),
            (8, SpendMarker::Select),
            (9, SpendMarker::RewardInit),
            (10, SpendMarker::LocalReward),
        ] {
            log.observe(marker, Some(uptime));
        }
        assert!(log.spends().is_empty());
        assert!(
            SpendMarker::parse("Sys [Info]: VoidProjections: another player gets reward /Lotus/A")
                .is_none()
        );
    }
    #[test]
    fn requiem_codes_are_parsed_only_for_requiem() {
        for code in ["I", "II", "III", "IV", "Eterna"] {
            let line = format!(
                "Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to equip Requiem {code} Relic [RADIANT] for this mission?)"
            );
            assert_eq!(
                SpendMarker::parse(&line),
                Some(SpendMarker::Equip(format!("Requiem {code}"), "Radiant"))
            );
            let other = line.replace("Requiem", "Lith");
            assert_eq!(SpendMarker::parse(&other), Some(SpendMarker::OtherDialog));
        }
        let invalid = "Dialog.lua: Dialog::CreateOkCancel(description=Are you sure you want to equip Requiem V Relic [RADIANT] for this mission?)";
        assert_eq!(SpendMarker::parse(invalid), Some(SpendMarker::OtherDialog));
    }
}
