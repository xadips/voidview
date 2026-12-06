//! A user-run account check. The report holds fixed stage names and failure categories only.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use backends::Monitor;
use platform::paths::Paths;
use runtime::market::{LinkState, MarketIntent};
use runtime::{Outcome, Secret};
use serde::Serialize;
use zeroize::Zeroizing;

use crate::check::{
    SCHEMA, StepReport, Verdict, default_result_path, short_intent_failure, write_check_report,
};
use crate::commands::with_session;
use crate::prompt;
use crate::session::{Session, ignore};

const TIMEOUT: Duration = Duration::from_secs(60);

type Credentials = (Zeroizing<String>, Zeroizing<String>);

/// Kept behind a port so the full flow can be tested without a keyring or authenticated network.
trait SigninPort {
    fn startup(&mut self) -> Option<Outcome>;
    fn linked(&self) -> bool;
    fn confirm(&mut self) -> bool;
    fn credentials(&mut self) -> Result<Credentials, &'static str>;
    fn sign_in(&mut self, email: &str, password: &str) -> Option<Outcome>;
    fn list(&mut self) -> Option<Outcome>;
    fn sign_out(&mut self) -> Option<Outcome>;
}

struct RuntimePort<'a> {
    session: &'a mut Session,
    timeout: Duration,
}

impl SigninPort for RuntimePort<'_> {
    fn startup(&mut self) -> Option<Outcome> {
        self.session.wait_startup(self.timeout)
    }

    fn linked(&self) -> bool {
        self.session.slices().market.link == LinkState::Linked
    }

    fn confirm(&mut self) -> bool {
        prompt::confirm(
            "This check may replace a linked account and removes its saved token on sign-out. Continue?",
        )
    }

    fn credentials(&mut self) -> Result<Credentials, &'static str> {
        let email = prompt::read_password("Email (hidden): ").map_err(|_| "input")?;
        let password = prompt::read_password("Password: ").map_err(|_| "input")?;
        if email.trim().is_empty() || password.is_empty() {
            return Err("input");
        }
        Ok((email, password))
    }

    fn sign_in(&mut self, email: &str, password: &str) -> Option<Outcome> {
        self.session.run(
            MarketIntent::SignIn {
                email: Secret::new(email),
                password: Secret::new(password),
            },
            self.timeout,
            &mut ignore,
        )
    }

    fn list(&mut self) -> Option<Outcome> {
        self.session
            .run(MarketIntent::RefreshOrders, self.timeout, &mut ignore)
    }

    fn sign_out(&mut self) -> Option<Outcome> {
        self.session
            .run(MarketIntent::SignOut, self.timeout, &mut ignore)
    }
}

#[derive(Debug)]
struct Flow {
    outcome: Verdict,
    reason: Option<&'static str>,
    steps: Vec<StepReport>,
}

impl Flow {
    fn new() -> Self {
        Self {
            outcome: Verdict::Ok,
            reason: None,
            steps: Vec::new(),
        }
    }

    fn step(&mut self, name: &'static str, start: Instant, failure: Option<&'static str>) {
        self.steps.push(StepReport {
            name,
            ok: failure.is_none(),
            ms: u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
            reason: failure,
        });
        if let Some(reason) = failure {
            self.outcome = Verdict::Failed;
            self.reason.get_or_insert(reason);
        }
    }
}

fn run_flow(port: &mut dyn SigninPort) -> Flow {
    let mut flow = Flow::new();
    let start = Instant::now();
    let failure = short_intent_failure(port.startup());
    flow.step("startup", start, failure);
    if failure.is_some() {
        return flow;
    }

    // Ask even when the keyring looks empty: an unavailable keyring may still contain an older
    // credential, and sign-out can retry clearing it after the keyring becomes available.
    let start = Instant::now();
    if !port.confirm() {
        flow.step("consent", start, Some("declined"));
        flow.outcome = Verdict::Aborted;
        return flow;
    }
    flow.step("consent", start, None);

    let start = Instant::now();
    let (email, password) = match port.credentials() {
        Ok(credentials) => {
            flow.step("input", start, None);
            credentials
        }
        Err(reason) => {
            flow.step("input", start, Some(reason));
            return flow;
        }
    };

    let start = Instant::now();
    let signin_failure = short_intent_failure(port.sign_in(&email, &password));
    flow.step("sign-in", start, signin_failure);
    drop(email);
    drop(password);
    if signin_failure.is_none() {
        let start = Instant::now();
        let list_failure =
            short_intent_failure(port.list()).or_else(|| (!port.linked()).then_some("not_linked"));
        flow.step("list", start, list_failure);
    }

    // Even a failed or timed-out sign-in may have stored a token. SignOut fences in-flight work.
    let start = Instant::now();
    let cleanup_failure = short_intent_failure(port.sign_out());
    flow.step("sign-out", start, cleanup_failure);
    flow
}

#[derive(Serialize)]
struct Report {
    check: &'static str,
    schema: u32,
    unix: u64,
    os: &'static str,
    outcome: Verdict,
    reason: Option<&'static str>,
    steps: Vec<StepReport>,
}

fn report(unix: u64, flow: Flow) -> Report {
    Report {
        check: "market-signin",
        schema: SCHEMA,
        unix,
        os: std::env::consts::OS,
        outcome: flow.outcome,
        reason: flow.reason,
        steps: flow.steps,
    }
}

pub fn run(
    paths: &Paths,
    offline: bool,
    result: Option<PathBuf>,
    timeout: Option<Duration>,
) -> Result<(), String> {
    if offline {
        return Err("check market-signin needs the network; run it without --offline".to_owned());
    }
    println!("check market-signin: sign in, read orders, then sign out; no orders are changed");
    eprintln!(
        "If the check is interrupted or sign-out is not confirmed, replace check market-signin and its options with market sign-out in the same command, then check the result."
    );
    let flow = with_session(paths, false, Monitor::Idle, |session| {
        Ok(run_flow(&mut RuntimePort {
            session,
            timeout: timeout.unwrap_or(TIMEOUT),
        }))
    })
    .unwrap_or_else(|_| {
        let mut flow = Flow::new();
        flow.step("startup", Instant::now(), Some("unavailable"));
        flow
    });
    for step in &flow.steps {
        println!(
            "  {}: {}",
            step.name,
            if step.ok { "ok" } else { "not done" }
        );
    }
    if flow
        .steps
        .iter()
        .any(|step| step.name == "sign-out" && !step.ok)
    {
        eprintln!(
            "Sign-out was not confirmed; replace check market-signin and its options with market sign-out in the same command, then check the result."
        );
    }
    let unix = ::platform::unix_now().unwrap_or(0);
    let report = report(unix, flow);
    let path = result.unwrap_or_else(|| default_result_path(paths, "market-signin", unix));
    write_check_report(&path, &report)?;
    println!("result written to {}", path.display());
    match report.outcome {
        Verdict::Ok => Ok(()),
        Verdict::Aborted => Err("check market-signin was not completed (declined)".to_owned()),
        Verdict::Failed => Err("check market-signin failed; see the result file".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::{BackendError, IntentError};

    struct FakePort {
        calls: Vec<&'static str>,
        consent: bool,
        input: bool,
        startup: Option<Outcome>,
        signin: Option<Outcome>,
        list: Option<Outcome>,
        cleanup: Option<Outcome>,
        linked: bool,
    }

    impl Default for FakePort {
        fn default() -> Self {
            Self {
                calls: Vec::new(),
                consent: true,
                input: true,
                startup: Some(Outcome::Done),
                signin: Some(Outcome::Done),
                list: Some(Outcome::Done),
                cleanup: Some(Outcome::Done),
                linked: true,
            }
        }
    }

    impl SigninPort for FakePort {
        fn startup(&mut self) -> Option<Outcome> {
            self.calls.push("startup");
            self.startup.clone()
        }
        fn linked(&self) -> bool {
            self.linked
        }
        fn confirm(&mut self) -> bool {
            self.calls.push("consent");
            self.consent
        }
        fn credentials(&mut self) -> Result<Credentials, &'static str> {
            self.calls.push("input");
            if self.input {
                Ok((
                    Zeroizing::new("fake-email".into()),
                    Zeroizing::new("fake-password".into()),
                ))
            } else {
                Err("input")
            }
        }
        fn sign_in(&mut self, _email: &str, _password: &str) -> Option<Outcome> {
            self.calls.push("sign-in");
            self.signin.clone()
        }
        fn list(&mut self) -> Option<Outcome> {
            self.calls.push("list");
            self.list.clone()
        }
        fn sign_out(&mut self) -> Option<Outcome> {
            self.calls.push("sign-out");
            self.cleanup.clone()
        }
    }

    #[test]
    fn successful_empty_list_is_allowed_and_signed_out() {
        let mut port = FakePort::default();
        let flow = run_flow(&mut port);
        assert_eq!(flow.outcome, Verdict::Ok);
        assert_eq!(
            port.calls,
            ["startup", "consent", "input", "sign-in", "list", "sign-out"]
        );
    }

    #[test]
    fn decline_or_input_failure_never_changes_the_existing_link() {
        let mut declined = FakePort {
            consent: false,
            ..FakePort::default()
        };
        assert_eq!(run_flow(&mut declined).outcome, Verdict::Aborted);
        assert_eq!(declined.calls, ["startup", "consent"]);
        let mut cancelled = FakePort {
            input: false,
            ..FakePort::default()
        };
        assert_eq!(run_flow(&mut cancelled).outcome, Verdict::Failed);
        assert_eq!(cancelled.calls, ["startup", "consent", "input"]);
    }

    #[test]
    fn failed_or_timed_out_signin_and_list_always_attempt_cleanup() {
        for (signin, list) in [
            (None, Some(Outcome::Done)),
            (
                Some(Outcome::Failed(IntentError::Cancelled)),
                Some(Outcome::Done),
            ),
            (Some(Outcome::Done), None),
            (
                Some(Outcome::Done),
                Some(Outcome::Failed(IntentError::Cancelled)),
            ),
        ] {
            let mut port = FakePort {
                signin,
                list,
                ..FakePort::default()
            };
            let flow = run_flow(&mut port);
            assert_eq!(flow.outcome, Verdict::Failed);
            assert_eq!(port.calls.last(), Some(&"sign-out"));
            assert_eq!(
                port.calls.contains(&"list"),
                matches!(port.signin, Some(Outcome::Done))
            );
        }
    }

    #[test]
    fn cleanup_timeout_fails_after_an_otherwise_successful_check() {
        let mut port = FakePort {
            cleanup: None,
            ..FakePort::default()
        };
        let flow = run_flow(&mut port);
        assert_eq!(flow.outcome, Verdict::Failed);
        assert_eq!(flow.steps.last().unwrap().reason, Some("timeout"));
    }

    #[test]
    fn startup_failure_does_not_prompt_or_touch_the_account() {
        let mut port = FakePort {
            startup: None,
            ..FakePort::default()
        };
        assert_eq!(run_flow(&mut port).outcome, Verdict::Failed);
        assert_eq!(port.calls, ["startup"]);
    }

    #[test]
    fn done_without_a_link_cannot_pass_and_cleanup_failure_is_distinct() {
        let mut port = FakePort {
            linked: false,
            cleanup: Some(Outcome::Failed(IntentError::Backend(BackendError::Store(
                "private-account".into(),
            )))),
            ..FakePort::default()
        };
        let flow = run_flow(&mut port);
        assert_eq!(flow.outcome, Verdict::Failed);
        assert_eq!(
            flow.steps
                .iter()
                .find(|step| step.name == "list")
                .unwrap()
                .reason,
            Some("not_linked")
        );
        assert_eq!(flow.steps.last().unwrap().reason, Some("store"));
        let json = serde_json::to_string(&report(0, flow)).unwrap();
        assert!(!json.contains("private-account"));
        assert!(!json.contains("fake-email"));
        assert!(!json.contains("fake-password"));
    }
}
