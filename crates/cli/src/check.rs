//! The live checks: commands the user runs on their own machine, whose result files hold no
//! personal data (no item names or ids, order ids, account data, tokens or home paths).

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use platform::paths::Paths;
use runtime::access::AccessIntent;
use runtime::collection::CollectionIntent;
use runtime::market::{LinkState, MarketIntent, OrderSide};
use runtime::{AccessMode, HealthState, IntentError, Outcome};
use serde::Serialize;

use crate::commands::{collect_rows, failure_kind, run_intent, start_session, with_session};
use crate::prompt;
use crate::render;
use crate::rivens;
use crate::session::{Session, ignore};
use backends::{Monitor, Options};

pub const SCHEMA: u32 = 1;
const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(10);
const INVENTORY_TIMEOUT: Duration = Duration::from_secs(180);
pub(crate) const MARKET_TIMEOUT: Duration = Duration::from_secs(60);

/// What the test order is listed at: a price nobody pays, on an order nobody can see.
pub const CREATE_PRICE: u32 = 99_999;
/// What it is edited to.
pub const EDIT_PRICE: u32 = 99_998;

/// Result path resolved from the current working directory or platform state.
pub fn default_result_path(paths: &Paths, check: &str, unix: u64) -> PathBuf {
    paths.live_checks_dir().join(format!("{check}-{unix}.json"))
}

/// Writes `report` next to `path` and renames it into place.
pub fn write_report(path: &Path, report: &impl Serialize) -> io::Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    let mut text = serde_json::to_string_pretty(report).map_err(io::Error::other)?;
    text.push('\n');
    temporary.write_all(text.as_bytes())?;
    temporary
        .persist(path)
        .map(|_| ())
        .map_err(|error| error.error)
}

/// Writes a live-check report with its path in any error.
pub fn write_check_report(path: &Path, report: &impl Serialize) -> Result<(), String> {
    write_report(path, report).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Writes `report` to `result`, or to the default path for `check`; returns the path written.
pub fn write_result(
    paths: &Paths,
    result: Option<PathBuf>,
    check: &str,
    unix: u64,
    report: &impl Serialize,
) -> Result<PathBuf, String> {
    let path = result.unwrap_or_else(|| default_result_path(paths, check, unix));
    write_check_report(&path, report)?;
    Ok(path)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Ok,
    Failed,
    /// The user declined a step.
    Aborted,
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

pub(crate) fn short_intent_failure(outcome: Option<Outcome>) -> Option<&'static str> {
    match outcome {
        Some(Outcome::Done) => None,
        Some(Outcome::Failed(error)) => Some(failure_kind(&error)),
        Some(Outcome::Accepted) => Some("other"),
        None => Some("timeout"),
    }
}

// ---------------------------------------------------------------------------------------------
// inventory-sync

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct StageReport {
    pub stage: &'static str,
    pub state: &'static str,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct Durations {
    pub preflight_ms: u64,
    pub read_ms: u64,
    pub total_ms: u64,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct InventoryReport {
    pub check: &'static str,
    pub schema: u32,
    pub unix: u64,
    pub os: &'static str,
    pub outcome: Verdict,
    /// A fixed word naming why it failed; the stages carry the detail.
    pub reason: Option<&'static str>,
    pub ptrace_scope: Option<u8>,
    pub memory_access: &'static str,
    pub acquisition_stages: Vec<StageReport>,
    pub rows: usize,
    pub catalog_source: &'static str,
    pub durations: Durations,
}

/// The source of the held catalogue in live-check report vocabulary.
pub fn catalog_source(
    source: Option<runtime::collection::Via>,
    stamp: Option<u64>,
    now: u64,
) -> &'static str {
    match source {
        Some(runtime::collection::Via::Network) => "network",
        Some(runtime::collection::Via::Fallback) => "stale-cache",
        Some(runtime::collection::Via::Cache)
            if !runtime::collection::catalog_is_stale(stamp, now) =>
        {
            "cache"
        }
        Some(runtime::collection::Via::Cache) => "stale-cache",
        None => "unknown",
    }
}

/// `kernel.yama.ptrace_scope`, where the system has it under `proc_root`.
pub fn ptrace_scope(proc_root: &Path) -> Option<u8> {
    fs::read_to_string(proc_root.join("sys/kernel/yama/ptrace_scope"))
        .ok()
        .and_then(|text| warframe_acquisition::parse_ptrace_scope(&text))
}

pub struct InventoryFacts<'a> {
    pub unix: u64,
    pub failure: Option<&'static str>,
    pub scope: Option<u8>,
    pub memory_state: HealthState,
    pub stages: &'a [runtime::AcquisitionStageHealth],
    pub rows: usize,
    pub catalog_source: Option<runtime::collection::Via>,
    pub catalog_fetched: Option<u64>,
    pub preflight: Duration,
    pub read: Duration,
    pub total: Duration,
}

pub fn inventory_report(facts: &InventoryFacts<'_>) -> InventoryReport {
    InventoryReport {
        check: "inventory-sync",
        schema: SCHEMA,
        unix: facts.unix,
        os: std::env::consts::OS,
        outcome: if facts.failure.is_none() {
            Verdict::Ok
        } else {
            Verdict::Failed
        },
        reason: facts.failure,
        ptrace_scope: facts.scope,
        memory_access: render::state_name(facts.memory_state),
        acquisition_stages: facts
            .stages
            .iter()
            .map(|stage| StageReport {
                stage: stage.stage,
                state: render::state_name(stage.state),
            })
            .collect(),
        rows: facts.rows,
        catalog_source: catalog_source(facts.catalog_source, facts.catalog_fetched, facts.unix),
        durations: Durations {
            preflight_ms: millis(facts.preflight),
            read_ms: millis(facts.read),
            total_ms: millis(facts.total),
        },
    }
}

pub fn inventory_sync(
    paths: &Paths,
    offline: bool,
    result: Option<PathBuf>,
    timeout: Option<Duration>,
) -> Result<(), String> {
    let options = Options::from_env(Monitor::Idle, offline);
    let proc_root = options.proc_root.clone();
    start_session(paths, &options, |session| {
        let started = Instant::now();
        if session.slices().setup.mode != AccessMode::Full {
            return Err(
                "check inventory-sync needs Full access mode; set it with: voidview-cli mode full"
                    .to_owned(),
            );
        }
        println!("step 1/2: memory-access status");
        let preflight_started = Instant::now();
        run_intent(
            session,
            AccessIntent::RecheckMemoryAccess,
            PREFLIGHT_TIMEOUT,
        )?;
        let preflight = preflight_started.elapsed();
        let health = session.slices().health;
        println!(
            "  memory_access: {} - {}",
            render::state_name(health.memory_access.state),
            health.memory_access.message
        );
        if let Some(fix) = &health.memory_fix {
            for line in render::memory_fix_lines(fix) {
                println!("  {line}");
            }
        }

        println!("step 2/2: inventory read");
        let read_started = Instant::now();
        let outcome = session.run(
            CollectionIntent::RefreshInventory,
            timeout.unwrap_or(INVENTORY_TIMEOUT),
            &mut ignore,
        );
        let read = read_started.elapsed();
        let slices = session.slices();
        let failure = short_intent_failure(outcome);
        for stage in &slices.health.acquisition_stages {
            println!(
                "  {}: {} - {}",
                stage.stage,
                render::state_name(stage.state),
                stage.message
            );
        }
        if failure.is_some()
            && slices
                .health
                .acquisition_stages
                .first()
                .is_some_and(|stage| stage.stage == "game_discovery")
        {
            println!(
                "  Warframe was not found. Start the game, wait until you are in the Orbiter, and run this again."
            );
        }

        let unix = ::platform::unix_now().unwrap_or(0);
        let report = inventory_report(&InventoryFacts {
            unix,
            failure,
            scope: if cfg!(target_os = "linux") {
                ptrace_scope(&proc_root)
            } else {
                None
            },
            memory_state: slices.health.memory_access.state,
            stages: &slices.health.acquisition_stages,
            rows: slices.collection.total_entries,
            catalog_source: slices.collection.item_catalog_source,
            catalog_fetched: slices.collection.item_catalog_fetched_unix,
            preflight,
            read,
            total: started.elapsed(),
        });
        let path = write_result(paths, result, "inventory-sync", unix, &report)?;
        println!("result written to {}", path.display());
        match failure {
            None => {
                println!(
                    "ok: {} entries read and saved in {} ms",
                    report.rows, report.durations.read_ms
                );
                Ok(())
            }
            Some(kind) => Err(format!(
                "inventory sync failed ({kind}); see the result file"
            )),
        }
    })
}

// ---------------------------------------------------------------------------------------------
// market-orders

/// One held, listable row the check may list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Candidate {
    pub row_id: String,
    pub name: String,
    pub platinum: Option<u32>,
    pub existing_sells: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Failure {
    pub kind: &'static str,
    /// For the terminal only.
    pub message: String,
}

/// What the market check needs from the runtime, so the flow's confirmations and cleanup are
/// tested without one.
pub trait OrderPort {
    /// Reads the orders and returns the held rows that can be listed.
    fn load(&mut self) -> Result<Vec<Candidate>, Failure>;
    /// The ids of the orders held now.
    fn known_orders(&self) -> HashSet<String>;
    /// Creates one hidden sell order for one copy.
    fn create(&mut self, row_id: &str, platinum: u32) -> Result<(), Failure>;
    /// The order created for `row_id` since `before`.
    fn find_created(&self, row_id: &str, before: &HashSet<String>) -> Option<String>;
    fn update(&mut self, order_id: &str, platinum: u32) -> Result<(), Failure>;
    fn remove(&mut self, order_id: &str) -> Result<(), Failure>;
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct StepReport {
    pub name: &'static str,
    pub ok: bool,
    pub ms: u64,
    pub reason: Option<&'static str>,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct MarketReport {
    pub check: &'static str,
    pub schema: u32,
    pub unix: u64,
    pub os: &'static str,
    pub outcome: Verdict,
    pub reason: Option<&'static str>,
    /// Whether a test order may still be on the account: the one fact the user must act on.
    pub left_behind: bool,
    pub steps: Vec<StepReport>,
}

/// The state the flow ends in.
#[derive(Debug)]
pub struct Flow {
    pub steps: Vec<StepReport>,
    pub outcome: Verdict,
    pub reason: Option<&'static str>,
    pub left_behind: bool,
}

impl Flow {
    pub(crate) fn step(
        &mut self,
        name: &'static str,
        started: Instant,
        result: Result<(), &'static str>,
    ) {
        self.steps.push(StepReport {
            name,
            ok: result.is_ok(),
            ms: millis(started.elapsed()),
            reason: result.err(),
        });
    }

    pub(crate) fn end(mut self, outcome: Verdict, reason: Option<&'static str>) -> Self {
        self.outcome = outcome;
        self.reason = reason;
        self
    }
}

/// The row to list: the one named (case-insensitive, trimmed), else the cheapest priced, else the
/// first.
pub fn select<'a>(candidates: &'a [Candidate], item: Option<&str>) -> Option<&'a Candidate> {
    match item {
        Some(name) => {
            let wanted = name.trim().to_lowercase();
            candidates
                .iter()
                .find(|candidate| candidate.name.to_lowercase() == wanted)
        }
        None => candidates
            .iter()
            .filter_map(|candidate| Some((candidate.platinum?, candidate)))
            .min_by_key(|(platinum, _)| *platinum)
            .map(|(_, candidate)| candidate)
            .or_else(|| candidates.first()),
    }
}

/// Create, edit and remove one hidden test order, asking before each write. After a create the
/// order is always offered for removal, whether or not the edit worked.
pub fn run_market_flow(
    port: &mut dyn OrderPort,
    item: Option<&str>,
    confirm: &mut dyn FnMut(&str) -> bool,
    say: &mut dyn FnMut(&str),
) -> Flow {
    let mut flow = Flow {
        steps: Vec::new(),
        outcome: Verdict::Ok,
        reason: None,
        left_behind: false,
    };

    let started = Instant::now();
    let candidates = match port.load() {
        Ok(candidates) => {
            flow.step("load_orders", started, Ok(()));
            candidates
        }
        Err(failure) => {
            say(&format!("cannot read the orders: {}", failure.message));
            flow.step("load_orders", started, Err(failure.kind));
            return flow.end(Verdict::Failed, Some(failure.kind));
        }
    };

    let started = Instant::now();
    let Some(chosen) = select(&candidates, item) else {
        say(&match item {
            Some(name) => format!(
                "no held item named {name:?} can be listed (it must be in the collection, held, and listable)"
            ),
            None => "no held item can be listed from the current inventory".to_owned(),
        });
        flow.step("select_item", started, Err("no_such_item"));
        return flow.end(Verdict::Failed, Some("no_such_item"));
    };
    flow.step("select_item", started, Ok(()));
    say(&format!(
        "test item: {} ({} candidates, {} existing sell orders for this variant)",
        chosen.name,
        candidates.len(),
        chosen.existing_sells
    ));

    // Create.
    let started = Instant::now();
    if !confirm(&format!(
        "Create ONE hidden sell order for 1 x {} at {CREATE_PRICE} platinum on your warframe.market account?",
        chosen.name
    )) {
        flow.step("create", started, Err("declined"));
        return flow.end(Verdict::Aborted, Some("declined"));
    }
    let before = port.known_orders();
    if let Err(failure) = port.create(&chosen.row_id, CREATE_PRICE) {
        say(&format!("create failed: {}", failure.message));
        flow.step("create", started, Err(failure.kind));
        return flow.end(Verdict::Failed, Some(failure.kind));
    }
    flow.step("create", started, Ok(()));
    flow.left_behind = true;
    let Some(order) = port.find_created(&chosen.row_id, &before) else {
        say(
            "the order was created but could not be identified: look for a hidden sell order for the test item on warframe.market and remove it",
        );
        return flow.end(Verdict::Failed, Some("created_order_not_found"));
    };

    // Edit.
    let mut failure: Option<&'static str> = None;
    let mut declined = false;
    let started = Instant::now();
    if confirm(&format!(
        "Change that order's price to {EDIT_PRICE} platinum?"
    )) {
        match port.update(&order, EDIT_PRICE) {
            Ok(()) => flow.step("edit", started, Ok(())),
            Err(error) => {
                say(&format!("edit failed: {}", error.message));
                flow.step("edit", started, Err(error.kind));
                failure = Some(error.kind);
            }
        }
    } else {
        flow.step("edit", started, Err("declined"));
        declined = true;
    }

    // Remove: offered again after a failure, and whatever happened to the edit.
    for attempt in 0..2 {
        let started = Instant::now();
        let question = if attempt == 0 {
            "Remove the test order now?"
        } else {
            "The removal failed. Try removing the test order again?"
        };
        if !confirm(question) {
            flow.step("remove", started, Err("declined"));
            declined = true;
            break;
        }
        match port.remove(&order) {
            Ok(()) => {
                flow.step("remove", started, Ok(()));
                flow.left_behind = false;
                break;
            }
            Err(error) => {
                say(&format!("remove failed: {}", error.message));
                flow.step("remove", started, Err(error.kind));
                failure.get_or_insert(error.kind);
            }
        }
    }
    if flow.left_behind {
        say(
            "WARNING: a hidden test order for the test item may still be on your warframe.market account at 99998/99999 platinum. Remove it there.",
        );
    }
    match (failure, declined) {
        (Some(kind), _) => flow.end(Verdict::Failed, Some(kind)),
        (None, true) => flow.end(Verdict::Aborted, Some("declined")),
        (None, false) => flow,
    }
}

pub fn market_report(unix: u64, flow: &Flow) -> MarketReport {
    MarketReport {
        check: "market-orders",
        schema: SCHEMA,
        unix,
        os: std::env::consts::OS,
        outcome: flow.outcome,
        reason: flow.reason,
        left_behind: flow.left_behind,
        steps: flow
            .steps
            .iter()
            .map(|step| StepReport {
                name: step.name,
                ok: step.ok,
                ms: step.ms,
                reason: step.reason,
            })
            .collect(),
    }
}

/// The real thing: orders through the runtime.
pub(crate) struct RuntimePort<'a> {
    pub(crate) session: &'a mut Session,
    pub(crate) timeout: Duration,
}

impl RuntimePort<'_> {
    pub(crate) fn intent(&mut self, intent: impl Into<runtime::Intent>) -> Result<(), Failure> {
        self.intent_with_timeout(intent, self.timeout)
    }

    fn intent_with_timeout(
        &mut self,
        intent: impl Into<runtime::Intent>,
        timeout: Duration,
    ) -> Result<(), Failure> {
        match self.session.run(intent, timeout, &mut ignore) {
            Some(Outcome::Done) => Ok(()),
            Some(Outcome::Failed(error)) => Err(Failure {
                kind: failure_kind(&error),
                message: failure_text(&error),
            }),
            Some(Outcome::Accepted) => Err(Failure {
                kind: "other",
                message: "the request was only accepted".into(),
            }),
            None => Err(Failure {
                kind: "timeout",
                message: format!("no answer within {} seconds", timeout.as_secs()),
            }),
        }
    }
}

fn failure_text(error: &IntentError) -> String {
    render::failure_text(error)
}

impl OrderPort for RuntimePort<'_> {
    fn load(&mut self) -> Result<Vec<Candidate>, Failure> {
        link_failure(self.session.slices().market.link)?;
        println!("Refreshing inventory for verified sell stock...");
        self.intent_with_timeout(CollectionIntent::RefreshInventory, INVENTORY_TIMEOUT)?;
        self.intent(MarketIntent::RefreshOrders)?;
        let listable: HashSet<String> = self
            .session
            .slices()
            .market
            .listable
            .iter()
            .cloned()
            .collect();
        let rows = collect_rows(self.session, usize::MAX).map_err(|message| Failure {
            kind: "collection",
            message,
        })?;
        let market = self.session.slices().market;
        Ok(rows
            .into_iter()
            .filter(|row| row.quantity > 0 && listable.contains(&row.id))
            .map(|row| Candidate {
                existing_sells: market
                    .orders
                    .iter()
                    .filter(|order| {
                        order.side == OrderSide::Sell
                            && order.row_id.as_deref() == Some(row.id.as_str())
                    })
                    .count(),
                row_id: row.id,
                name: row.name,
                platinum: row.platinum,
            })
            .collect())
    }

    fn known_orders(&self) -> HashSet<String> {
        self.session
            .slices()
            .market
            .orders
            .iter()
            .map(|order| order.order_id.clone())
            .collect()
    }

    fn create(&mut self, row_id: &str, platinum: u32) -> Result<(), Failure> {
        self.intent(MarketIntent::CreateOrder {
            row_id: row_id.to_owned(),
            platinum,
            quantity: 1,
            visible: false,
        })
    }

    fn find_created(&self, row_id: &str, before: &HashSet<String>) -> Option<String> {
        self.session
            .slices()
            .market
            .orders
            .iter()
            .find(|order| {
                order.side == OrderSide::Sell
                    && order.row_id.as_deref() == Some(row_id)
                    && !before.contains(&order.order_id)
            })
            .map(|order| order.order_id.clone())
    }

    fn update(&mut self, order_id: &str, platinum: u32) -> Result<(), Failure> {
        self.intent(MarketIntent::UpdateOrder {
            order_id: order_id.to_owned(),
            platinum,
            quantity: 1,
        })
    }

    fn remove(&mut self, order_id: &str) -> Result<(), Failure> {
        self.intent(MarketIntent::RemoveOrder {
            order_id: order_id.to_owned(),
        })
    }
}

pub fn market_orders(
    paths: &Paths,
    offline: bool,
    item: Option<&str>,
    result: Option<PathBuf>,
    timeout: Option<Duration>,
) -> Result<(), String> {
    if offline {
        return Err("check market-orders needs the network; run it without --offline".to_owned());
    }
    with_session(paths, offline, Monitor::Idle, |session| {
        let timeout = timeout.unwrap_or(MARKET_TIMEOUT);
        if session.slices().setup.mode != AccessMode::Full {
            return Err(
                "check market-orders needs Full access mode (listings are checked against what you hold); set it with: voidview-cli mode full"
                    .to_owned(),
            );
        }
        session.wait_startup(timeout);
        println!(
            "check market-orders: one hidden test order, created, edited and removed, each after your yes"
        );
        let flow = {
            let mut port = RuntimePort { session, timeout };
            run_market_flow(
                &mut port,
                item,
                &mut |question| prompt::confirm(question),
                &mut |line| println!("{line}"),
            )
        };
        let unix = ::platform::unix_now().unwrap_or(0);
        finish_market_check(
            paths,
            result,
            &flow,
            market_report(unix, &flow),
            "check market-orders",
        )
    })
}

/// Prints the flow's steps, writes `report` and maps the verdict to the check's result. `label` is
/// the command as the user typed it, for the failure messages.
pub(crate) fn finish_market_check(
    paths: &Paths,
    result: Option<PathBuf>,
    flow: &Flow,
    report: MarketReport,
    label: &str,
) -> Result<(), String> {
    for step in &flow.steps {
        println!(
            "  {}: {}{}",
            step.name,
            if step.ok { "ok" } else { "not done" },
            step.reason
                .map_or_else(String::new, |reason| format!(" ({reason})"))
        );
    }
    let path = write_result(paths, result, report.check, report.unix, &report)?;
    println!("result written to {}", path.display());
    match flow.outcome {
        Verdict::Ok => Ok(()),
        Verdict::Aborted => Err(format!("{label} was not completed (declined)")),
        Verdict::Failed => Err(format!(
            "{label} failed ({}); see the result file",
            flow.reason.unwrap_or("other")
        )),
    }
}

/// Why a check cannot use the market link, or `Ok` when an account is linked.
pub(crate) fn link_failure(link: LinkState) -> Result<(), Failure> {
    match crate::commands::link_problem(link) {
        None => Ok(()),
        Some((kind, message)) => Err(Failure {
            kind,
            message: message.into(),
        }),
    }
}

// ---------------------------------------------------------------------------------------------
// riven-compat

/// Reads the inventory in Full mode and records whether every owned kitgun and zaw riven resolves
/// to a weapon in DE's export. The result file holds counts only.
pub fn riven_compat(
    paths: &Paths,
    offline: bool,
    result: Option<PathBuf>,
    timeout: Option<Duration>,
) -> Result<(), String> {
    with_session(paths, offline, Monitor::Idle, |session| {
        let (slice, settled) = rivens::read(session, "check riven-compat", timeout)?;
        if !settled {
            eprintln!(
                "voidview-cli: the riven data had not finished loading; judging what was ready"
            );
        }
        let unix = ::platform::unix_now().unwrap_or(0);
        let report = rivens::compat_report(&slice, unix);
        for line in rivens::compat_lines(&report, slice.revealed.len()) {
            println!("{line}");
        }
        let path = write_result(paths, result, "riven-compat", unix, &report)?;
        println!("result written to {}", path.display());
        match report.outcome {
            rivens::Compat::Failed => Err(format!(
                "riven-compat failed ({}); see the result file",
                report.reason.unwrap_or("unknown")
            )),
            rivens::Compat::Ok | rivens::Compat::Inconclusive => Ok(()),
        }
    })
}

#[cfg(test)]
mod tests {
    use runtime::AcquisitionStageHealth;

    use super::*;

    #[test]
    fn report_replaces_output_without_touching_predictable_temporary_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/result.json");
        write_report(&path, &"first").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "\"first\"\n");
        let predictable = path.with_extension("json.tmp");
        fs::write(&predictable, "untouched").unwrap();
        write_report(&path, &"second").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "\"second\"\n");
        assert_eq!(fs::read_to_string(predictable).unwrap(), "untouched");
        assert!(write_report(dir.path(), &"invalid").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn report_replacement_never_follows_an_existing_symlink() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let path = dir.path().join("result.json");
        fs::write(&target, "untouched").unwrap();
        symlink(&target, &path).unwrap();
        symlink(&target, dir.path().join("result.json.tmp")).unwrap();
        write_report(&path, &"safe").unwrap();
        assert_eq!(fs::read_to_string(target).unwrap(), "untouched");
        assert_eq!(fs::read_to_string(path).unwrap(), "\"safe\"\n");
    }

    fn candidate(name: &str, platinum: Option<u32>) -> Candidate {
        Candidate {
            row_id: format!("row-{name}"),
            name: name.to_owned(),
            platinum,
            existing_sells: 0,
        }
    }

    #[test]
    fn the_result_path_uses_the_resolved_runtime_directory() {
        let paths = Paths::under("/runtime-home");
        let path = default_result_path(&paths, "inventory-sync", 1_785_000_000);
        assert_eq!(
            path,
            paths
                .live_checks_dir()
                .join("inventory-sync-1785000000.json")
        );
    }

    #[test]
    fn reports_are_written_atomically_and_create_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/live-checks/x.json");
        let report = market_report(
            5,
            &Flow {
                steps: Vec::new(),
                outcome: Verdict::Ok,
                reason: None,
                left_behind: false,
            },
        );

        write_report(&path, &report).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        assert!(text.ends_with("}\n"), "{text}");
        assert!(!dir.path().join("nested/live-checks/x.json.tmp").exists());
    }

    #[test]
    fn ptrace_scope_reads_from_the_given_proc_root() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(ptrace_scope(root.path()), None);
        let yama = root.path().join("sys/kernel/yama");
        fs::create_dir_all(&yama).unwrap();
        fs::write(yama.join("ptrace_scope"), "2\n").unwrap();
        assert_eq!(ptrace_scope(root.path()), Some(2));
    }

    #[test]
    fn the_catalogue_source_uses_typed_origin_and_freshness() {
        assert_eq!(
            catalog_source(Some(runtime::collection::Via::Network), None, 100),
            "network"
        );
        assert_eq!(
            catalog_source(Some(runtime::collection::Via::Fallback), None, 100),
            "stale-cache"
        );
        assert_eq!(
            catalog_source(Some(runtime::collection::Via::Cache), Some(50), 100),
            "cache"
        );
        assert_eq!(catalog_source(None, None, 100), "unknown");
        assert_eq!(
            catalog_source(Some(runtime::collection::Via::Cache), None, 100),
            "stale-cache"
        );
        assert_eq!(
            catalog_source(
                Some(runtime::collection::Via::Cache),
                Some(0),
                runtime::collection::CATALOG_MAX_AGE
            ),
            "stale-cache"
        );
    }

    fn facts<'a>(
        stages: &'a [AcquisitionStageHealth],
        failure: Option<&'static str>,
    ) -> InventoryFacts<'a> {
        InventoryFacts {
            unix: 1_785_000_000,
            failure,
            scope: Some(1),
            memory_state: HealthState::Ready,
            stages,
            rows: 412,
            catalog_source: Some(runtime::collection::Via::Network),
            catalog_fetched: None,
            preflight: Duration::from_millis(2),
            read: Duration::from_millis(3_100),
            total: Duration::from_millis(3_300),
        }
    }

    #[test]
    fn an_inventory_report_holds_states_counts_and_timings_only() {
        let stages = [AcquisitionStageHealth {
            stage: "game_discovery",
            state: HealthState::Ready,
            message: "free text that must not be copied: /home/someone/.steam".into(),
        }];

        let report = inventory_report(&facts(&stages, None));

        let json = serde_json::to_string_pretty(&report).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["check"], "inventory-sync");
        assert_eq!(value["outcome"], "ok");
        assert_eq!(value["reason"], serde_json::Value::Null);
        assert_eq!(value["ptrace_scope"], 1);
        assert_eq!(value["memory_access"], "ready");
        assert_eq!(value["rows"], 412);
        assert_eq!(value["catalog_source"], "network");
        assert_eq!(value["acquisition_stages"][0]["stage"], "game_discovery");
        assert_eq!(value["acquisition_stages"][0]["state"], "ready");
        assert_eq!(value["durations"]["read_ms"], 3_100);
        for forbidden in ["/home", "someone", "free text"] {
            assert!(!json.contains(forbidden), "{forbidden} in {json}");
        }
    }

    #[test]
    fn a_failed_read_says_failed_with_a_fixed_reason() {
        let report = inventory_report(&facts(&[], Some("acquisition")));
        assert_eq!(report.outcome, Verdict::Failed);
        assert_eq!(report.reason, Some("acquisition"));
        assert!(report.acquisition_stages.is_empty());
    }

    // ---- the market flow ----

    #[derive(Default)]
    struct Scripted {
        candidates: Vec<Candidate>,
        load_error: Option<Failure>,
        create_error: Option<Failure>,
        update_error: Option<Failure>,
        /// How many removes fail before one works.
        remove_failures: usize,
        hide_created: bool,
        orders: Vec<String>,
        calls: Vec<String>,
    }

    fn boom(kind: &'static str) -> Failure {
        Failure {
            kind,
            message: "scripted".into(),
        }
    }

    impl OrderPort for Scripted {
        fn load(&mut self) -> Result<Vec<Candidate>, Failure> {
            self.calls.push("load".into());
            match self.load_error.clone() {
                Some(failure) => Err(failure),
                None => Ok(self.candidates.clone()),
            }
        }

        fn known_orders(&self) -> HashSet<String> {
            self.orders.iter().cloned().collect()
        }

        fn create(&mut self, row_id: &str, platinum: u32) -> Result<(), Failure> {
            self.calls.push(format!("create {row_id} {platinum}"));
            if let Some(failure) = self.create_error.clone() {
                return Err(failure);
            }
            self.orders.push("new-order".into());
            Ok(())
        }

        fn find_created(&self, _: &str, before: &HashSet<String>) -> Option<String> {
            if self.hide_created {
                return None;
            }
            self.orders.iter().find(|id| !before.contains(*id)).cloned()
        }

        fn update(&mut self, order_id: &str, platinum: u32) -> Result<(), Failure> {
            self.calls.push(format!("update {order_id} {platinum}"));
            self.update_error.clone().map_or(Ok(()), Err)
        }

        fn remove(&mut self, order_id: &str) -> Result<(), Failure> {
            self.calls.push(format!("remove {order_id}"));
            if self.remove_failures > 0 {
                self.remove_failures -= 1;
                return Err(boom("market"));
            }
            self.orders.retain(|id| id != order_id);
            Ok(())
        }
    }

    fn port() -> Scripted {
        Scripted {
            candidates: vec![
                candidate("Pricey", Some(40)),
                candidate("Cheap", Some(3)),
                candidate("Unpriced", None),
            ],
            ..Scripted::default()
        }
    }

    /// Answers each question from `answers`, in order, and remembers the questions.
    fn run(port: &mut Scripted, item: Option<&str>, answers: &[bool]) -> (Flow, Vec<String>) {
        let mut answers = answers.iter().copied();
        let mut asked = Vec::new();
        let flow = run_market_flow(
            port,
            item,
            &mut |question| {
                asked.push(question.to_owned());
                answers.next().unwrap_or(false)
            },
            &mut |_| {},
        );
        (flow, asked)
    }

    #[test]
    fn the_default_item_is_the_cheapest_priced_and_the_named_one_wins() {
        let candidates = port().candidates;
        assert_eq!(select(&candidates, None).unwrap().name, "Cheap");
        assert_eq!(
            select(&candidates, Some("  pRiCey ")).unwrap().name,
            "Pricey"
        );
        assert!(select(&candidates, Some("Nothing")).is_none());
        let unpriced = [candidate("A", None), candidate("B", None)];
        assert_eq!(select(&unpriced, None).unwrap().name, "A");
        assert!(select(&[], None).is_none());
    }

    #[test]
    fn selection_reports_existing_sell_orders_before_confirmation() {
        let mut port = port();
        port.candidates[1].existing_sells = 1;
        let mut lines = Vec::new();
        let flow = run_market_flow(&mut port, Some("Cheap"), &mut |_| false, &mut |line| {
            lines.push(line.to_owned())
        });

        assert_eq!(flow.outcome, Verdict::Aborted);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("1 existing sell orders"))
        );
        assert_eq!(port.calls, ["load"]);
    }

    #[test]
    fn a_full_run_creates_hidden_edits_and_removes_after_three_yeses() {
        let mut port = port();

        let (flow, asked) = run(&mut port, None, &[true, true, true]);

        assert_eq!(flow.outcome, Verdict::Ok);
        assert!(!flow.left_behind);
        assert_eq!(asked.len(), 3);
        assert!(
            asked[0].contains("hidden") && asked[0].contains("Cheap"),
            "{asked:?}"
        );
        assert_eq!(
            port.calls,
            [
                "load".to_owned(),
                format!("create row-Cheap {CREATE_PRICE}"),
                format!("update new-order {EDIT_PRICE}"),
                "remove new-order".to_owned(),
            ]
        );
        assert!(port.orders.is_empty());
        let names: Vec<_> = flow.steps.iter().map(|step| (step.name, step.ok)).collect();
        assert_eq!(
            names,
            [
                ("load_orders", true),
                ("select_item", true),
                ("create", true),
                ("edit", true),
                ("remove", true)
            ]
        );
    }

    #[test]
    fn nothing_is_written_without_a_yes() {
        let mut port = port();

        let (flow, asked) = run(&mut port, None, &[false]);

        assert_eq!(flow.outcome, Verdict::Aborted);
        assert_eq!(asked.len(), 1);
        assert_eq!(port.calls, ["load"]);
        assert!(!flow.left_behind);
    }

    #[test]
    fn declining_the_edit_still_offers_the_removal() {
        let mut port = port();

        let (flow, asked) = run(&mut port, None, &[true, false, true]);

        assert_eq!(flow.outcome, Verdict::Aborted);
        assert!(!flow.left_behind, "the removal ran");
        assert_eq!(asked.len(), 3);
        assert!(port.calls.iter().all(|call| !call.starts_with("update")));
        assert!(port.calls.contains(&"remove new-order".to_owned()));
    }

    #[test]
    fn a_failed_edit_is_followed_by_the_removal() {
        let mut port = Scripted {
            update_error: Some(boom("market")),
            ..port()
        };

        let (flow, _) = run(&mut port, None, &[true, true, true]);

        assert_eq!(flow.outcome, Verdict::Failed);
        assert_eq!(flow.reason, Some("market"));
        assert!(!flow.left_behind);
        assert!(port.orders.is_empty());
    }

    #[test]
    fn a_failed_removal_is_retried_once_and_a_second_failure_says_it_was_left() {
        let mut port = Scripted {
            remove_failures: 2,
            ..port()
        };
        let mut said = Vec::new();
        let mut answers = [true, true, true, true].into_iter();

        let flow = run_market_flow(
            &mut port,
            None,
            &mut |_| answers.next().unwrap_or(false),
            &mut |line| said.push(line.to_owned()),
        );

        assert_eq!(flow.outcome, Verdict::Failed);
        assert!(flow.left_behind);
        assert_eq!(
            port.calls
                .iter()
                .filter(|call| call.starts_with("remove"))
                .count(),
            2
        );
        assert!(said.iter().any(|line| line.contains("WARNING")), "{said:?}");
    }

    #[test]
    fn a_removal_that_works_on_the_second_try_leaves_nothing() {
        let mut port = Scripted {
            remove_failures: 1,
            ..port()
        };

        let (flow, _) = run(&mut port, None, &[true, true, true, true]);

        assert!(!flow.left_behind);
        assert!(port.orders.is_empty());
        assert_eq!(
            flow.outcome,
            Verdict::Failed,
            "the first failure is still reported"
        );
    }

    #[test]
    fn declining_the_removal_leaves_the_order_and_says_so() {
        let mut port = port();

        let (flow, _) = run(&mut port, None, &[true, true, false]);

        assert!(flow.left_behind);
        assert_eq!(flow.outcome, Verdict::Aborted);
    }

    #[test]
    fn a_create_that_fails_leaves_nothing_behind() {
        let mut port = Scripted {
            create_error: Some(boom("refused")),
            ..port()
        };

        let (flow, asked) = run(&mut port, None, &[true]);

        assert_eq!(flow.outcome, Verdict::Failed);
        assert_eq!(flow.reason, Some("refused"));
        assert!(!flow.left_behind);
        assert_eq!(asked.len(), 1);
    }

    #[test]
    fn a_created_order_that_cannot_be_found_is_reported_as_possibly_left() {
        let mut port = Scripted {
            hide_created: true,
            ..port()
        };

        let (flow, _) = run(&mut port, None, &[true, true, true]);

        assert_eq!(flow.outcome, Verdict::Failed);
        assert_eq!(flow.reason, Some("created_order_not_found"));
        assert!(flow.left_behind);
        assert!(port.calls.iter().all(|call| !call.starts_with("update")));
    }

    #[test]
    fn load_and_selection_failures_ask_nothing() {
        let mut port = Scripted {
            load_error: Some(boom("not_linked")),
            ..port()
        };
        let (flow, asked) = run(&mut port, None, &[true]);
        assert_eq!(flow.reason, Some("not_linked"));
        assert!(asked.is_empty());

        let mut port = self::port();
        let (flow, asked) = run(&mut port, Some("Missing Thing"), &[true]);
        assert_eq!(flow.reason, Some("no_such_item"));
        assert!(asked.is_empty());
        assert_eq!(port.calls, ["load"]);
    }

    #[test]
    fn a_market_report_has_no_names_ids_or_prices_of_the_user() {
        let mut port = port();
        let (flow, _) = run(&mut port, Some("Pricey"), &[true, true, true]);

        let report = market_report(1_785_000_000, &flow);
        let json = serde_json::to_string_pretty(&report).unwrap();

        assert!(json.contains("\"check\": \"market-orders\""));
        assert!(json.contains("\"left_behind\": false"));
        for forbidden in ["Pricey", "Cheap", "row-", "new-order", "99999", "99998"] {
            assert!(!json.contains(forbidden), "{forbidden} in {json}");
        }
    }
}
