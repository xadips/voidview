//! Live verification of relic selection recommendations. Reports contain no inventory data.

use platform::paths::Paths;
use std::path::PathBuf;

pub const HELP: &str = "In Voidview, select Full, enable Relic Overlays, and refresh item data and inventory. Close other Voidview instances. Open fissure relic pickers for the eras you can test, including Requiem and Omnia. Compare the eligible owned relics with the one-player Platinum values in Relics Planner, and verify that the overlay disappears when the picker closes. If possible, repeat during an endless fissure. Press Enter in the terminal when finished. The result contains only fixed era names, counts, and answers.";

#[cfg(not(any(target_os = "linux", windows)))]
pub fn run(_: &Paths, _: Option<PathBuf>) -> Result<(), String> {
    Err("overlay requires Linux or Windows".into())
}

#[cfg(any(target_os = "linux", windows))]
pub fn run(paths: &Paths, result: Option<PathBuf>) -> Result<(), String> {
    host::run(paths, result)
}

#[cfg(any(target_os = "linux", windows))]
mod host {
    use super::*;
    use crate::{
        check::write_result,
        prompt,
        session::{Session, ignore},
    };
    use backends::{
        Monitor, Options,
        overlay_host::{HostExit, Observer, OverlayHost},
    };
    use runtime::{LogSource, Outcome, OverlayIntent};
    use serde::Serialize;
    use std::{
        collections::BTreeSet,
        sync::{Arc, Mutex, mpsc},
        time::Duration,
    };

    #[derive(Clone, Default)]
    struct Progress {
        eras: BTreeSet<&'static str>,
        visible: bool,
        visits: u32,
        ee_log_opens: u32,
        proton_log_opens: u32,
        dbwin_opens: u32,
        withdrawn: bool,
        stopped: Option<HostExit>,
    }

    #[derive(Default)]
    struct Diagnostics(Mutex<Progress>);
    impl Observer for Diagnostics {
        fn relic_picker_opened(&self, source: LogSource) {
            let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let count = match source {
                LogSource::EeLog => &mut state.ee_log_opens,
                LogSource::ProtonDebugStr => &mut state.proton_log_opens,
                LogSource::Dbwin => &mut state.dbwin_opens,
            };
            *count = count.saturating_add(1);
        }
        fn relic_picker_presented(&self, era: Option<&'static str>) {
            let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(era) = era {
                // Limit the report to known, non-personal vocabulary.
                if let Some(era) = ["Lith", "Meso", "Neo", "Axi", "Requiem", "Omnia", "Vanguard"]
                    .into_iter()
                    .find(|known| known.eq_ignore_ascii_case(era))
                {
                    state.eras.insert(era);
                }
                if !state.visible {
                    state.visits = state.visits.saturating_add(1);
                }
                state.visible = true;
            } else {
                state.withdrawn |= state.visible;
                state.visible = false;
            }
        }
        fn stopped(&self, exit: HostExit) {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).stopped = Some(exit);
        }
    }

    #[derive(Serialize)]
    struct Report {
        schema: u32,
        check: &'static str,
        unix_time: u64,
        eras_observed: BTreeSet<&'static str>,
        visits: u32,
        ee_log_opens: u32,
        proton_log_opens: u32,
        dbwin_opens: u32,
        withdrawal_observed: bool,
        recommendations_match: Option<bool>,
        dismissal_confirmed: Option<bool>,
        endless_repick_confirmed: Option<bool>,
        completion_reason: &'static str,
        outcome: &'static str,
    }

    pub fn run(paths: &Paths, result: Option<PathBuf>) -> Result<(), String> {
        let options = Options::from_env(Monitor::Log, true).with_desktop_capture();
        let backends = backends::build(paths, &options).map_err(|e| e.to_string())?;
        let diagnostic = Arc::new(Diagnostics::default());
        let host = OverlayHost::new(Some(diagnostic.clone())).with_relic_picker(paths, &options);
        let mut session = Session::start_with_overlay(backends, Some(Arc::new(host)))?;
        let setup = session.slices().setup;
        if !setup.mode.policy().acquire_inventory || !setup.preferences.relic_overlay {
            session.shutdown();
            return Err("select Full and enable Relic Overlays in Voidview first".into());
        }
        if !matches!(
            session.run(OverlayIntent::Start, Duration::from_secs(5), &mut ignore),
            Some(Outcome::Done)
        ) {
            session.shutdown();
            return Err("overlay failed to start".into());
        }
        println!("{HELP}\nPress Enter after testing.");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            let _ = tx.send(());
        });
        let reason = loop {
            session.pump(Duration::from_millis(50), &mut ignore);
            if rx.try_recv().is_ok() {
                break "finished";
            }
            let setup = session.slices().setup;
            if !setup.mode.policy().acquire_inventory || !setup.preferences.relic_overlay {
                break "access_changed";
            }
            if diagnostic
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .stopped
                .is_some()
            {
                break "host_stopped";
            }
        };
        let progress = diagnostic
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        session.shutdown();
        let match_confirmed = if reason == "finished" && progress.visits > 0 {
            Some(prompt::confirm(
                "Did recommendations match owned, eligible relics and the planner ranking?",
            ))
        } else {
            None
        };
        let dismissed = if reason == "finished" && progress.withdrawn {
            Some(prompt::confirm(
                "Did the overlay disappear when the picker closed?",
            ))
        } else {
            None
        };
        let endless = if reason == "finished"
            && prompt::confirm("Did you test an endless fissure re-pick?")
        {
            Some(prompt::confirm(
                "Did the recommendations appear and match on the re-pick?",
            ))
        } else {
            None
        };
        let outcome = if match_confirmed == Some(true)
            && dismissed == Some(true)
            && endless != Some(false)
            && reason == "finished"
        {
            "ok"
        } else {
            "inconclusive"
        };
        let unix = platform::unix_now().unwrap_or(0);
        let report = Report {
            schema: 1,
            check: "relic-picker",
            unix_time: unix,
            eras_observed: progress.eras,
            visits: progress.visits,
            ee_log_opens: progress.ee_log_opens,
            proton_log_opens: progress.proton_log_opens,
            dbwin_opens: progress.dbwin_opens,
            withdrawal_observed: progress.withdrawn,
            recommendations_match: match_confirmed,
            dismissal_confirmed: dismissed,
            endless_repick_confirmed: endless,
            completion_reason: reason,
            outcome,
        };
        let path = write_result(paths, result, "relic-picker", unix, &report)?;
        println!("relic-picker: {outcome}; wrote {}", path.display());
        Ok(())
    }
}
