use super::*;

impl Engine {
    #[cfg(windows)]
    pub(crate) fn set_dbwin_status(&mut self, active: bool, confirmed: bool) {
        self.dbwin_active = active;
        self.dbwin_confirmed = confirmed;
        if let Some(session) = &mut self.session {
            session.dbwin_active = active;
        }
    }

    #[cfg(windows)]
    pub(crate) fn game_process(&self) -> Option<GameProcess> {
        self.session.as_ref().map(|session| session.process)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn reward_debug_line(&mut self, line: &str, now: Time) -> Vec<Observation> {
        let mut out = Vec::new();
        if let Some(session) = &mut self.session {
            observe_reward(session, line, LogSource::Dbwin, 0, false, now, &mut out);
        }
        out
    }

    pub(super) fn health(&self, now: Time) -> BackendHealth {
        let Some(session) = &self.session else {
            return BackendHealth::new(
                HealthState::Idle,
                if self.launcher {
                    "Waiting for Warframe (the launcher is open)"
                } else {
                    "Waiting for Warframe"
                },
            );
        };
        let mut health = if session.read_failed {
            BackendHealth::new(HealthState::Failed, "EE.log could not be read")
        } else if session.tailer.is_some() {
            BackendHealth::new(HealthState::Ready, "Reading EE.log")
                .with_last_success(Some(now.unix_secs))
        } else if now.mono_ms.saturating_sub(session.attached_mono)
            < duration_ms(self.config.log_grace)
        {
            BackendHealth::new(HealthState::Idle, "Waiting for EE.log")
        } else {
            BackendHealth::new(
                HealthState::Degraded,
                "EE.log was not found for the running game",
            )
        };
        #[cfg(windows)]
        if self.dbwin_confirmed {
            health.message.push_str("; DBWIN reward events confirmed");
        } else if self.dbwin_active {
            health
                .message
                .push_str("; DBWIN listening for reward events");
        } else {
            health.message.push_str("; DBWIN unavailable, using EE.log");
        }
        if session.proton_observed {
            health
                .message
                .push_str("; Proton reward debug strings observed this session");
        }
        health
    }
}
