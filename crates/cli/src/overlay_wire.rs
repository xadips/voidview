//! Runtime reward and kiosk views hosted by the platform overlay surface.

use platform::paths::Paths;
use std::path::PathBuf;

#[cfg(feature = "live-checks")]
pub fn help() -> &'static str {
    "voidview-cli overlay\nvoidview-cli check overlay-wire [--result PATH]\n\nUse native Wayland on Hyprland, a local X11 desktop, or Borderless Fullscreen on Windows.
For an Xwayland game, launch this check with VOIDVIEW_BACKEND=x11. On X11 and
Xwayland, switch focus away and back with the kiosk open, then move or resize
the game window. Check that the chips hide on blur and realign after the change. Set
`voidview-cli mode overlay`, run\n`voidview-cli refresh item-data` to prepare the catalogue and price cache, then run\n`voidview-cli check overlay-wire`. Set Warframe Options > Interface\nto Full for this check. Finish a relic mission with a squad, then open the Ducat\nKiosk, scroll, and close it. Custom reward layouts and Legacy/Custom kiosk layouts\nare suppressed because their placement is not supported. Reward cards and priced kiosk chips\nshould align with the game; kiosk chips should clear promptly when the kiosk closes. Note one recognized Prime reward and its displayed Ducat amount. Compare it\nwith its `ducats` value (or component value) in the WFCD catalogue at\nhttps://api.warframestat.us/items. Answer the questions after both events; if you could\nnot compare a suitable reward, mark that comparison unverified. The result path is printed.\nFrom the repository root, the default is target/live-checks/overlay-wire-<unix>.json. Elsewhere\nit is in the Voidview state directory's live-checks/. Ctrl-C stops the ordinary overlay.\n"
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn run(_: &Paths, _: Option<PathBuf>, _: bool) -> Result<(), String> {
    Err("overlay requires Linux or Windows".into())
}

#[cfg(any(target_os = "linux", windows))]
pub fn run(paths: &Paths, result: Option<PathBuf>, check: bool) -> Result<(), String> {
    #[cfg(feature = "live-checks")]
    {
        host::run(
            paths,
            result,
            if check {
                host::Mode::Wire
            } else {
                host::Mode::Overlay
            },
        )
    }
    #[cfg(not(feature = "live-checks"))]
    {
        let _ = result;
        if check {
            return Err("live checks are disabled in this build".into());
        }
        host::run(paths, host::Mode::Overlay)
    }
}

#[cfg(all(feature = "live-checks", not(target_os = "linux")))]
pub fn run_latency(_: &Paths, _: Option<PathBuf>) -> Result<(), String> {
    Err("reward overlay latency needs Linux and Hyprland".into())
}
#[cfg(all(feature = "live-checks", target_os = "linux"))]
pub fn run_latency(paths: &Paths, result: Option<PathBuf>) -> Result<(), String> {
    host::run(paths, result, host::Mode::Latency)
}

#[cfg(any(target_os = "linux", windows))]
mod host {
    #[cfg(all(feature = "live-checks", target_os = "linux"))]
    use crate::reward_overlay_latency;
    use crate::session::{Session, ignore};
    #[cfg(feature = "live-checks")]
    use crate::{
        check::{default_result_path, write_report},
        prompt,
    };
    use backends::{
        Monitor, Options,
        overlay_host::{HostExit, Observer, OverlayHost},
    };
    use platform::paths::Paths;
    use runtime::kiosk_poller::KioskSlice;
    #[cfg(feature = "live-checks")]
    use runtime::kiosk_poller::KioskState;
    #[cfg(feature = "live-checks")]
    use runtime::reward_session::RewardPhase;
    use runtime::reward_session::RewardSlice;
    use runtime::{Capability, Outcome, OverlayIntent};
    #[cfg(feature = "live-checks")]
    use serde::Serialize;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    #[cfg(feature = "live-checks")]
    const CHECK_TIMEOUT: Duration = Duration::from_secs(900);

    #[cfg(feature = "live-checks")]
    #[derive(Serialize)]
    struct Report {
        schema: u32,
        check: &'static str,
        unix_time: u64,
        #[serde(flatten)]
        progress: CheckProgress,
        reward_shown: bool,
        kiosk_shown: bool,
        kiosk_dismissal_confirmed: bool,
        reward_ducats_match: Option<bool>,
        completion_reason: &'static str,
        outcome: &'static str,
    }

    #[cfg(feature = "live-checks")]
    #[derive(Clone, Default, Serialize)]
    struct CheckProgress {
        reward_screen_observed: bool,
        // Latest resolved layout; None means no resolution was observed.
        reward_resolved_layout: Option<&'static str>,
        reward_frame_submitted: bool,
        kiosk_frame_submitted: bool,
        #[serde(skip)]
        ended_kiosk: bool,
    }

    #[cfg(feature = "live-checks")]
    impl CheckProgress {
        fn observe_reward(&mut self, slice: &RewardSlice) {
            self.reward_screen_observed |= matches!(
                slice.phase,
                RewardPhase::Reading | RewardPhase::Unread | RewardPhase::Resolved
            );
            if slice.phase == RewardPhase::Resolved {
                self.reward_resolved_layout = Some(match slice.interface.as_deref() {
                    Some("full") => "full",
                    Some("legacy") => "legacy",
                    Some(_) => "unsupported",
                    None => "unknown",
                });
            }
        }

        fn completion_reason(
            &self,
            reward_visible: bool,
            elapsed: Duration,
        ) -> Option<&'static str> {
            if self.reward_frame_submitted
                && self.kiosk_frame_submitted
                && self.ended_kiosk
                && !reward_visible
            {
                Some("completed")
            } else if elapsed >= CHECK_TIMEOUT {
                Some("timeout")
            } else {
                None
            }
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Mode {
        Overlay,
        #[cfg(feature = "live-checks")]
        Wire,
        #[cfg(all(feature = "live-checks", target_os = "linux"))]
        Latency,
    }

    struct Diagnostics {
        state: Mutex<DiagnosticState>,
    }
    struct DiagnosticState {
        stopped: Option<HostExit>,
        #[cfg(feature = "live-checks")]
        progress: CheckProgress,
        #[cfg(all(feature = "live-checks", target_os = "linux"))]
        latency: reward_overlay_latency::Progress,
        #[cfg(feature = "live-checks")]
        last_kiosk: KioskState,
        #[cfg(feature = "live-checks")]
        reward_visible: bool,
        #[cfg(all(feature = "live-checks", target_os = "linux"))]
        mode: Mode,
    }
    impl Diagnostics {
        fn new(mode: Mode, start: Instant) -> Self {
            #[cfg(not(all(feature = "live-checks", target_os = "linux")))]
            let _ = (mode, start);
            Self {
                state: Mutex::new(DiagnosticState {
                    stopped: None,
                    #[cfg(feature = "live-checks")]
                    progress: CheckProgress::default(),
                    #[cfg(all(feature = "live-checks", target_os = "linux"))]
                    latency: reward_overlay_latency::Progress::new(start),
                    #[cfg(feature = "live-checks")]
                    last_kiosk: KioskState::Closed,
                    #[cfg(feature = "live-checks")]
                    reward_visible: false,
                    #[cfg(all(feature = "live-checks", target_os = "linux"))]
                    mode,
                }),
            }
        }
    }
    impl Observer for Diagnostics {
        fn slices(&self, reward: &RewardSlice, kiosk: &KioskSlice, now: Instant) {
            #[cfg(not(feature = "live-checks"))]
            let _ = (reward, kiosk, now);
            #[cfg(feature = "live-checks")]
            {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                state.progress.observe_reward(reward);
                #[cfg(target_os = "linux")]
                state.latency.observe(reward, now);
                #[cfg(windows)]
                let _ = now;
                if kiosk.state == KioskState::Closed && state.last_kiosk != KioskState::Closed {
                    state.progress.ended_kiosk = true;
                }
                state.last_kiosk = kiosk.state;
            }
        }
        fn presented(&self, reward: bool, kiosk: bool, session: Option<u64>, now: Instant) -> bool {
            #[cfg(not(feature = "live-checks"))]
            {
                let _ = (reward, kiosk, session, now);
                false
            }
            #[cfg(feature = "live-checks")]
            {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                state.progress.reward_frame_submitted |= reward;
                state.progress.kiosk_frame_submitted |= kiosk;
                #[cfg(target_os = "linux")]
                if state.mode == Mode::Latency
                    && reward
                    && state.latency.accepts(session)
                    && !state.latency.submitted_frame()
                {
                    state.latency.submitted(now);
                    return true;
                }
                #[cfg(windows)]
                let _ = (session, now);
                false
            }
        }
        #[cfg(target_os = "linux")]
        fn frame_callback(&self, at: Instant) {
            #[cfg(not(feature = "live-checks"))]
            let _ = at;
            #[cfg(feature = "live-checks")]
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .latency
                .callback(at);
        }
        fn visibility(&self, reward: bool, kiosk: bool, mapped: bool) {
            #[cfg(not(feature = "live-checks"))]
            let _ = (reward, kiosk, mapped);
            #[cfg(feature = "live-checks")]
            {
                let _ = kiosk;
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                state.reward_visible = reward;
                #[cfg(target_os = "linux")]
                if !mapped {
                    state.latency.unmapped();
                }
                #[cfg(windows)]
                let _ = mapped;
            }
        }
        fn stopped(&self, exit: HostExit) {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).stopped = Some(exit);
        }
    }

    pub fn run(
        paths: &Paths,
        #[cfg(feature = "live-checks")] result: Option<std::path::PathBuf>,
        mode: Mode,
    ) -> Result<(), String> {
        #[cfg(not(feature = "live-checks"))]
        let _ = mode;
        #[cfg(all(feature = "live-checks", target_os = "linux"))]
        if mode == Mode::Latency {
            backends::check_reward_models(paths)
                .map_err(|reason| format!("Reward recognition is unavailable: {reason}"))?;
        }
        let start = Instant::now();
        let diagnostic = Arc::new(Diagnostics::new(mode, start));
        let backends = backends::build(paths, &Options::from_env(Monitor::Log, true))
            .map_err(|e| e.to_string())?;
        let mut session = start_cli_overlay(backends, Arc::clone(&diagnostic), mode)?;
        println!("Waiting for reward and kiosk screens. Ctrl-C stops.");
        #[cfg(feature = "live-checks")]
        let mut completion_reason = "access_changed";
        loop {
            session.pump(Duration::from_millis(50), &mut ignore);
            if !session
                .slices()
                .setup
                .mode
                .policy()
                .allows(Capability::Overlay)
            {
                break;
            }
            let state = diagnostic.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.stopped.is_some() {
                break;
            }
            #[cfg(feature = "live-checks")]
            {
                let reason = match mode {
                    Mode::Wire => state
                        .progress
                        .completion_reason(state.reward_visible, start.elapsed()),
                    #[cfg(target_os = "linux")]
                    Mode::Latency => state.latency.completion(Instant::now(), start.elapsed()),
                    Mode::Overlay => None,
                };
                if let Some(reason) = reason {
                    completion_reason = reason;
                    break;
                }
            }
        }
        session.shutdown();
        check_terminal(
            diagnostic
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .stopped,
        )?;
        #[cfg(all(feature = "live-checks", target_os = "linux"))]
        if mode == Mode::Latency {
            write_latency_report(paths, result.clone(), &diagnostic, completion_reason)?;
        }
        #[cfg(feature = "live-checks")]
        if mode == Mode::Wire {
            write_wire_report(paths, result, &diagnostic, completion_reason)?;
        }
        Ok(())
    }

    #[cfg(all(feature = "live-checks", target_os = "linux"))]
    fn write_latency_report(
        paths: &Paths,
        result: Option<std::path::PathBuf>,
        diagnostic: &Diagnostics,
        completion_reason: &'static str,
    ) -> Result<(), String> {
        let submitted = diagnostic
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .latency
            .submitted_frame();
        let aligned = submitted.then(|| prompt::confirm("Did reward cards align over the game?"));
        let observed_countdown = submitted
            .then(reward_overlay_latency::ask_countdown)
            .flatten();
        let report = diagnostic
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .latency
            .report(completion_reason, aligned, observed_countdown);
        let path = result.clone().unwrap_or_else(|| {
            default_result_path(
                paths,
                "reward-overlay-latency",
                ::platform::unix_now().unwrap_or(0),
            )
        });
        write_report(&path, &report).map_err(|e| format!("cannot write result: {e}"))?;
        println!(
            "reward-overlay-latency: {completion_reason}; wrote {}",
            path.display()
        );
        Ok(())
    }

    #[cfg(feature = "live-checks")]
    fn write_wire_report(
        paths: &Paths,
        result: Option<std::path::PathBuf>,
        diagnostic: &Diagnostics,
        completion_reason: &'static str,
    ) -> Result<(), String> {
        let progress = diagnostic
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .progress
            .clone();
        let reward_confirmed = progress.reward_frame_submitted
            && prompt::confirm("Did reward cards align over the game?");
        let kiosk_confirmed = progress.kiosk_frame_submitted
            && prompt::confirm("Did kiosk chips align over the game?");
        let kiosk_dismissed = progress.ended_kiosk
            && prompt::confirm("Did kiosk chips disappear promptly after closing the kiosk?");
        let reward_ducats_match = if progress.reward_frame_submitted
            && prompt::confirm(
                "Could you compare a recognized Prime reward's displayed Ducats with the WFCD catalogue?",
            ) {
            Some(prompt::confirm(
                "Did the displayed Ducat amount match the catalogue?",
            ))
        } else {
            None
        };
        let unix = ::platform::unix_now().unwrap_or(0);
        let outcome = check_outcome(
            reward_confirmed,
            kiosk_confirmed,
            kiosk_dismissed,
            reward_ducats_match,
        );
        let report = Report {
            schema: 3,
            check: "overlay-wire",
            unix_time: unix,
            progress,
            reward_shown: reward_confirmed,
            kiosk_shown: kiosk_confirmed,
            kiosk_dismissal_confirmed: kiosk_dismissed,
            reward_ducats_match,
            completion_reason,
            outcome,
        };
        let path = result.unwrap_or_else(|| default_result_path(paths, "overlay-wire", unix));
        write_report(&path, &report).map_err(|e| format!("cannot write result: {e}"))?;
        println!("overlay-wire: {outcome}; wrote {}", path.display());
        Ok(())
    }

    fn check_terminal(exit: Option<HostExit>) -> Result<(), String> {
        if exit == Some(HostExit::Failed) {
            Err("overlay stopped after an error".into())
        } else {
            Ok(())
        }
    }

    fn start_cli_overlay(
        backends: runtime::Backends,
        diagnostic: Arc<Diagnostics>,
        mode: Mode,
    ) -> Result<Session, String> {
        #[cfg(not(all(feature = "live-checks", target_os = "linux")))]
        let _ = mode;
        let host = OverlayHost::new(Some(diagnostic));
        #[cfg(all(feature = "live-checks", target_os = "linux"))]
        let host = if mode == Mode::Latency {
            host.reward_only()
        } else {
            host
        };
        let mut session = Session::start_with_overlay(backends, Some(Arc::new(host)))?;
        if !session
            .slices()
            .setup
            .mode
            .policy()
            .allows(Capability::Overlay)
        {
            session.shutdown();
            return Err("overlay access is off; run `voidview-cli mode overlay` first".into());
        }
        if let Err(error) = start_host(&mut session) {
            session.shutdown();
            return Err(error);
        }
        Ok(session)
    }

    fn start_host(session: &mut Session) -> Result<(), String> {
        match session.run(OverlayIntent::Start, Duration::from_secs(5), &mut ignore) {
            Some(Outcome::Done) => Ok(()),
            Some(Outcome::Failed(error)) => Err(error.to_string()),
            _ => Err("overlay startup timed out".into()),
        }
    }

    // An unverified Ducat comparison keeps the original alignment and dismissal outcome;
    // an explicit mismatch makes the combined check inconclusive.
    #[cfg(feature = "live-checks")]
    fn check_outcome(
        reward_confirmed: bool,
        kiosk_confirmed: bool,
        kiosk_dismissed: bool,
        reward_ducats_match: Option<bool>,
    ) -> &'static str {
        if reward_confirmed
            && kiosk_confirmed
            && kiosk_dismissed
            && reward_ducats_match != Some(false)
        {
            "ok"
        } else {
            "inconclusive"
        }
    }

    #[cfg(all(test, feature = "live-checks"))]
    mod tests {
        use super::*;
        #[test]
        fn terminal_failure_is_an_error_and_normal_stop_is_success() {
            assert_eq!(check_terminal(Some(HostExit::Completed)), Ok(()));
            assert_eq!(check_terminal(None), Ok(()));
            assert_eq!(
                check_terminal(Some(HostExit::Failed)),
                Err("overlay stopped after an error".into())
            );
        }

        #[test]
        fn cli_entry_rejects_companion_mode_before_host_startup() {
            use runtime::fake::FakeBackend;
            let fake = Arc::new(FakeBackend::new());
            let diagnostic = Arc::new(Diagnostics::new(Mode::Overlay, Instant::now()));
            let result = start_cli_overlay(fake.backends(), diagnostic, Mode::Overlay);
            assert!(matches!(result, Err(error) if error.contains("access is off")));
        }

        #[cfg(target_os = "linux")]
        #[test]
        #[ignore = "starts private headless sway; run with VOIDVIEW_SWAY_SMOKE=1"]
        fn cli_entry_starts_real_host_on_private_sway() {
            use runtime::access::{AccessMode, PersistedSetup, Preferences};
            use runtime::fake::FakeBackend;
            use wayland_test_support::{
                ipc::FakeHyprland,
                sway::{self, Sway},
            };
            if std::env::var(sway::ENTRY_CHILD).as_deref() == Ok("r4-overlay-host") {
                let hypr =
                    FakeHyprland::start([("j/clients", "[]".into()), ("j/monitors", "[]".into())]);
                sway::link_fake_hyprland(&hypr);
                let fake = Arc::new(FakeBackend::new().with_setup(PersistedSetup {
                    mode: AccessMode::Overlay,
                    preferences: Preferences::default(),
                }));
                let diagnostic = Arc::new(Diagnostics::new(Mode::Overlay, Instant::now()));
                let session =
                    start_cli_overlay(fake.backends(), diagnostic, Mode::Overlay).unwrap();
                sway::wait_for_hyprland(&hypr);
                session.shutdown();
                sway::finish_entry_child();
            } else if std::env::var("VOIDVIEW_SWAY_SMOKE").as_deref() == Ok("1") {
                Sway::start().run_entry_child(
                    "overlay_wire::host::tests::cli_entry_starts_real_host_on_private_sway",
                );
            }
        }

        #[test]
        fn kiosk_first_waits_for_reward_to_fade_or_timeout() {
            let progress = CheckProgress {
                reward_frame_submitted: true,
                kiosk_frame_submitted: true,
                ended_kiosk: true,
                ..Default::default()
            };
            assert_eq!(progress.completion_reason(true, Duration::ZERO), None);
            assert_eq!(
                progress.completion_reason(false, Duration::from_secs(46)),
                Some("completed")
            );
            assert_eq!(
                progress.completion_reason(true, CHECK_TIMEOUT),
                Some("timeout")
            );
        }
        #[cfg(feature = "live-checks")]
        #[test]
        fn check_outcome_records_a_mismatch_without_changing_unverified_checks() {
            assert_eq!(check_outcome(true, true, true, Some(true)), "ok");
            assert_eq!(check_outcome(true, true, true, Some(false)), "inconclusive");
            assert_eq!(check_outcome(true, true, true, None), "ok");
            assert_eq!(check_outcome(false, true, true, Some(true)), "inconclusive");
        }

        #[cfg(feature = "live-checks")]
        #[test]
        fn reward_progress_distinguishes_screen_and_resolved_layouts() {
            let mut progress = CheckProgress::default();
            let mut slice = RewardSlice {
                phase: RewardPhase::Armed,
                ..Default::default()
            };
            progress.observe_reward(&slice);
            assert!(!progress.reward_screen_observed);
            slice.phase = RewardPhase::Unread;
            progress.observe_reward(&slice);
            assert!(progress.reward_screen_observed);
            assert_eq!(progress.reward_resolved_layout, None);
            slice.phase = RewardPhase::Resolved;
            slice.interface = Some("custom".into());
            progress.observe_reward(&slice);
            assert_eq!(progress.reward_resolved_layout, Some("unsupported"));
            slice.interface = None;
            progress.observe_reward(&slice);
            assert_eq!(progress.reward_resolved_layout, Some("unknown"));
            slice.interface = Some("full".into());
            progress.observe_reward(&slice);
            assert_eq!(progress.reward_resolved_layout, Some("full"));
            slice.interface = Some("legacy".into());
            progress.observe_reward(&slice);
            slice.phase = RewardPhase::Idle;
            progress.observe_reward(&slice);
            assert_eq!(progress.reward_resolved_layout, Some("legacy"));
            assert!(progress.reward_screen_observed);
            let mut progress = CheckProgress::default();
            slice.phase = RewardPhase::Resolved;
            progress.observe_reward(&slice);
            assert!(progress.reward_screen_observed);
            assert_eq!(progress.reward_resolved_layout, Some("legacy"));
        }
    }
}
