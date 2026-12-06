use super::*;

/// Closed, scrubbed evidence recorded by the app's actual overlay host.
#[cfg(feature = "live-checks")]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    Observed,
    #[default]
    Unverified,
}

/// Closed host state for the app's private check handoff.
#[cfg(feature = "live-checks")]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppHostStatus {
    #[default]
    NotStarted,
    Started,
    Failed,
}

/// Values exchanged with the CLI; never includes game data or paths.
#[cfg(feature = "live-checks")]
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppEvidence {
    pub host: AppHostStatus,
    pub reward_presented: Evidence,
    pub reward_dismissed: Evidence,
    pub kiosk_presented: Evidence,
    pub kiosk_dismissed: Evidence,
}

/// Observes commits and natural withdrawal in the ordinary app host.
#[cfg(feature = "live-checks")]
#[derive(Default)]
pub struct AppObserver(pub(super) std::sync::Mutex<AppObservation>, AtomicBool);

#[cfg(feature = "live-checks")]
#[derive(Default)]
pub(super) struct AppObservation {
    evidence: AppEvidence,
    reward_visible: bool,
    kiosk_visible: bool,
    kiosk_closed: bool,
}

#[cfg(feature = "live-checks")]
impl AppObserver {
    pub fn evidence(&self) -> AppEvidence {
        let mut evidence = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .evidence
            .clone();
        if self.1.load(Ordering::Acquire) {
            evidence.host = AppHostStatus::Failed;
        }
        evidence
    }
}

#[cfg(feature = "live-checks")]
impl Observer for AppObserver {
    fn startup_failed(&self) {
        self.1.store(true, Ordering::Release);
    }
    fn started(&self) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if state.evidence.host != AppHostStatus::Failed {
            state.evidence.host = AppHostStatus::Started;
        }
    }
    fn stopped(&self, exit: HostExit) {
        if exit == HostExit::Failed {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .evidence
                .host = AppHostStatus::Failed;
        }
    }
    fn slices(&self, _: &RewardSlice, kiosk: &KioskSlice, _: Instant) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .kiosk_closed = matches!(kiosk.state, KioskState::Closing | KioskState::Closed);
    }
    fn presented(&self, reward: bool, kiosk: bool, _: Option<u64>, _: Instant) -> bool {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if reward {
            state.evidence.reward_presented = Evidence::Observed;
        } else if !state.reward_visible && state.evidence.reward_presented == Evidence::Observed {
            state.evidence.reward_dismissed = Evidence::Observed;
        }
        if kiosk {
            state.evidence.kiosk_presented = Evidence::Observed;
        } else if !state.kiosk_visible
            && state.kiosk_closed
            && state.evidence.kiosk_presented == Evidence::Observed
        {
            state.evidence.kiosk_dismissed = Evidence::Observed;
        }
        false
    }
    fn visibility(&self, reward: bool, kiosk: bool, mapped: bool) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.reward_visible = reward;
        state.kiosk_visible = kiosk;
        if !mapped {
            if !reward && state.evidence.reward_presented == Evidence::Observed {
                state.evidence.reward_dismissed = Evidence::Observed;
            }
            if !kiosk && state.kiosk_closed && state.evidence.kiosk_presented == Evidence::Observed
            {
                state.evidence.kiosk_dismissed = Evidence::Observed;
            }
        }
    }
}
