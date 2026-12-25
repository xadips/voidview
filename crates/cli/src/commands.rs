//! The everyday commands: status, watch, mode, refresh, fake and the market read commands.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use backends::{Monitor, Options};
use platform::paths::Paths;
#[cfg(feature = "live-checks")]
use runtime::IntentError;
use runtime::access::AccessIntent;
use runtime::collection::{CollectionIntent, CollectionQuery, CollectionRow};
use runtime::market::{LinkState, MarketIntent};
use runtime::{AccessMode, HealthState, Outcome, Secret, Slices};

use crate::args::{MarketCommand, RefreshTarget};
use crate::prompt;
use crate::render;
use crate::session::{Session, ignore};

pub const VERSION: &str = build_info::BUILD_ID;

/// How long nothing may change before the startup work counts as settled.
const QUIET: Duration = Duration::from_millis(400);
const MODE_TIMEOUT: Duration = Duration::from_secs(30);
const INVENTORY_TIMEOUT: Duration = Duration::from_secs(180);
const ITEM_DATA_TIMEOUT: Duration = Duration::from_secs(240);
const PRICES_TIMEOUT: Duration = Duration::from_secs(120);
const MARKET_TIMEOUT: Duration = Duration::from_secs(60);
const FAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// The `voidview` app binary installed beside the CLI.
pub fn sibling_app(cli: &Path) -> PathBuf {
    cli.with_file_name(if cfg!(windows) {
        "voidview.exe"
    } else {
        "voidview"
    })
}

/// Starts the runtime with the live backends, runs `f`, and always stops the runtime again.
pub fn with_session<T>(
    paths: &Paths,
    offline: bool,
    monitor: Monitor,
    f: impl FnOnce(&mut Session) -> Result<T, String>,
) -> Result<T, String> {
    start_session(paths, &Options::from_env(monitor, offline), f)
}

/// Like [`with_session`], with the backends built as `options` say (an already-resolved
/// `proc_root`, for instance).
pub fn start_session<T>(
    paths: &Paths,
    options: &Options,
    f: impl FnOnce(&mut Session) -> Result<T, String>,
) -> Result<T, String> {
    let mut session =
        Session::start(backends::build(paths, options).map_err(|error| error.to_string())?)?;
    let result = f(&mut session);
    session.shutdown();
    result
}

/// The final outcome of `intent`, as `Ok` or the text of why not.
pub fn run_intent(
    session: &mut Session,
    intent: impl Into<runtime::Intent>,
    timeout: Duration,
) -> Result<(), String> {
    match session.run(intent, timeout, &mut ignore) {
        Some(Outcome::Done) => Ok(()),
        Some(Outcome::Failed(error)) => Err(render::failure_text(&error)),
        Some(Outcome::Accepted) => Err("the request was only accepted".to_owned()),
        None => Err(format!(
            "no answer within {} seconds (--timeout SECS waits longer)",
            timeout.as_secs()
        )),
    }
}

pub fn status(paths: &Paths, offline: bool, wait: Duration) -> Result<(), String> {
    with_session(paths, offline, Monitor::Log, |session| {
        let settled = session.settle(wait, QUIET, &mut ignore);
        let slices = session.slices();
        print!(
            "{}",
            render::status_report(VERSION, &slices, ::platform::unix_now().unwrap_or(0))
        );
        if slices.health.runtime.state == HealthState::Failed {
            return Err(render::failure_text(&runtime::IntentError::CorePanicked));
        }
        if !settled {
            eprintln!(
                "voidview-cli: the startup work had not settled after {} s; this is what was ready",
                wait.as_secs()
            );
        }
        Ok(())
    })
}

/// Merge trade, relic and balance history from another PC's database into this profile.
///
/// The merge never touches the target's inventory snapshot; events deduplicate by stable
/// key and balance samples by timestamp (the target wins ties). A real merge holds the
/// profile lease while it runs and writes a timestamped backup of the target database
/// beside it first.
pub fn merge_history(
    paths: &Paths,
    source: &Path,
    database: Option<&Path>,
    dry_run: bool,
) -> Result<(), String> {
    let target = database.map_or_else(|| paths.database(), Path::to_path_buf);
    if !source.is_file() {
        return Err(format!("source database not found: {}", source.display()));
    }
    if !target.is_file() {
        return Err(format!(
            "target database not found: {} (run Voidview once so it creates the profile database)",
            target.display()
        ));
    }
    let source_path = fs::canonicalize(source)
        .map_err(|error| format!("cannot resolve {}: {error}", source.display()))?;
    let target_path = fs::canonicalize(&target)
        .map_err(|error| format!("cannot resolve {}: {error}", target.display()))?;
    if source_path == target_path {
        return Err("source and target are the same database; nothing to merge".to_owned());
    }
    let default_database = fs::canonicalize(paths.database()).unwrap_or_default();
    let _lease = if target_path == default_database {
        Some(backends::exclusive_storage_lease(&paths.data).map_err(|error| format!("{error}"))?)
    } else {
        None
    };
    let backup = if dry_run {
        None
    } else {
        Some(backup_database(&target)?)
    };
    let report = local_store::merge_history(&target, source, dry_run)
        .map_err(|error| format!("history merge failed: {error}"))?;
    println!(
        "merged history from {} into {}",
        source.display(),
        target.display()
    );
    println!("trades added: {}", report.trades_added);
    println!("relics added: {}", report.relics_added);
    println!("balance samples added: {}", report.balances_added);
    println!(
        "duplicates skipped: {} events, {} balance samples",
        report.events_skipped_duplicates, report.balances_skipped_duplicates
    );
    if dry_run {
        println!("dry run: no changes were written");
    } else if let Some(backup) = backup {
        println!("backup of the target database: {}", backup.display());
    }
    Ok(())
}

fn backup_database(target: &Path) -> Result<PathBuf, String> {
    let stamp = ::platform::unix_now().unwrap_or(0);
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("voidview.sqlite3");
    let backup = target.with_file_name(format!("{file_name}.bak-{stamp}-{}", std::process::id()));
    fs::copy(target, &backup)
        .map_err(|error| format!("could not back up {}: {error}", target.display()))?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar_name = target.as_os_str().to_owned();
        sidecar_name.push(suffix);
        let sidecar = PathBuf::from(sidecar_name);
        if sidecar.is_file() {
            let mut backup_name = backup.as_os_str().to_owned();
            backup_name.push(suffix);
            fs::copy(&sidecar, PathBuf::from(backup_name))
                .map_err(|error| format!("could not back up {}: {error}", sidecar.display()))?;
        }
    }
    Ok(backup)
}

fn stamp(started: Instant) -> String {
    format!("[+{:>7.3}s]", started.elapsed().as_secs_f64())
}

pub fn watch(paths: &Paths, offline: bool, seconds: u64) -> Result<(), String> {
    with_session(paths, offline, Monitor::Log, |session| {
        let started = Instant::now();
        let mut shown = Slices::default();
        let initial = session.slices();
        if initial.health.runtime.state == HealthState::Failed {
            return Err(render::failure_text(&runtime::IntentError::CorePanicked));
        }
        // The starting state in full, even where it equals the defaults the diff starts from.
        println!("{} {}", stamp(started), render::setup_line(&initial.setup));
        for line in render::slice_changes(&shown, &initial, ::platform::unix_now().unwrap_or(0)) {
            println!("{} {line}", stamp(started));
        }
        shown = initial;
        let _ = io::stdout().flush();
        let deadline = started + Duration::from_secs(seconds);
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            session.pump(remaining.min(Duration::from_millis(250)), &mut |changes| {
                let mut next = shown.clone();
                next.apply(changes);
                for line in
                    render::slice_changes(&shown, &next, ::platform::unix_now().unwrap_or(0))
                {
                    println!("{} {line}", stamp(started));
                }
                for (id, outcome) in &changes.outcomes {
                    println!(
                        "{} intent #{}: {}",
                        stamp(started),
                        id.get(),
                        render::outcome_text(outcome)
                    );
                }
                shown = next;
                let _ = io::stdout().flush();
            });
            if shown.health.runtime.state == HealthState::Failed {
                return Err(render::failure_text(&runtime::IntentError::CorePanicked));
            }
        }
        Ok(())
    })
}

pub fn mode(paths: &Paths, offline: bool, mode: AccessMode) -> Result<(), String> {
    with_session(paths, offline, Monitor::Log, |session| {
        run_intent(session, AccessIntent::SetAccessMode(mode), MODE_TIMEOUT)?;
        let slices = session.slices();
        println!("{}", render::setup_line(&slices.setup));
        if mode == AccessMode::Full {
            let health = &slices.health;
            println!(
                "memory_access: {} - {}",
                render::state_name(health.memory_access.state),
                health.memory_access.message
            );
            if let Some(fix) = &health.memory_fix {
                for line in render::memory_fix_lines(fix) {
                    println!("{line}");
                }
            }
        }
        Ok(())
    })
}

/// Every collection row, page by page, in the collection's display order.
pub fn collect_rows(session: &mut Session, limit: usize) -> Result<Vec<CollectionRow>, String> {
    let mut rows = Vec::new();
    let mut page = 1;
    loop {
        let query = CollectionQuery {
            page,
            ..CollectionQuery::default()
        };
        run_intent(session, CollectionIntent::SetQuery(query), FAKE_TIMEOUT)?;
        let collection = session.slices().collection;
        rows.extend(collection.rows.iter().cloned());
        if rows.len() >= limit || collection.query.page >= collection.page_count {
            return Ok(rows);
        }
        page = collection.query.page + 1;
    }
}

fn print_stages(slices: &Slices) {
    for stage in &slices.health.acquisition_stages {
        println!(
            "  {}: {} - {}",
            stage.stage,
            render::state_name(stage.state),
            stage.message
        );
    }
}

pub fn refresh(
    paths: &Paths,
    offline: bool,
    target: &RefreshTarget,
    timeout: Option<Duration>,
) -> Result<(), String> {
    with_session(paths, offline, Monitor::Idle, |session| match target {
        RefreshTarget::Inventory => {
            let result = run_intent(
                session,
                CollectionIntent::RefreshInventory,
                timeout.unwrap_or(INVENTORY_TIMEOUT),
            );
            let slices = session.slices();
            print_stages(&slices);
            if let Err(error) = &result {
                if slices.setup.mode != AccessMode::Full {
                    return Err(format!("{error} (set it with: voidview-cli mode full)"));
                }
                return result;
            }
            for line in
                render::collection_lines(&slices.collection, ::platform::unix_now().unwrap_or(0))
            {
                println!("{line}");
            }
            Ok(())
        }
        RefreshTarget::ItemData => {
            let result = run_intent(
                session,
                CollectionIntent::RefreshItemData,
                timeout.unwrap_or(ITEM_DATA_TIMEOUT),
            );
            let health = session.slices().health;
            for (name, row) in render::health_rows(&health) {
                if matches!(name, "catalog" | "prices") {
                    println!(
                        "{name}: {} - {}",
                        render::state_name(row.state),
                        row.message
                    );
                }
            }
            result
        }
        RefreshTarget::Prices { max } => {
            let rows = collect_rows(session, usize::MAX)?;
            let ids: Vec<String> = rows
                .iter()
                .filter(|row| row.quantity > 0 && row.rank.is_none())
                .take(*max)
                .map(|row| row.id.clone())
                .collect();
            if ids.is_empty() {
                return Err(
                    "no owned, unranked rows to price (run refresh inventory in Full mode first)"
                        .to_owned(),
                );
            }
            println!("checking prices for up to {} rows", ids.len());
            let result = run_intent(
                session,
                CollectionIntent::RefreshPrices { row_ids: ids },
                timeout.unwrap_or(PRICES_TIMEOUT),
            );
            let slices = session.slices();
            for line in
                render::collection_lines(&slices.collection, ::platform::unix_now().unwrap_or(0))
            {
                println!("{line}");
            }
            println!(
                "prices: {} - {}",
                render::state_name(slices.health.prices.state),
                slices.health.prices.message
            );
            result
        }
    })
}

/// The fake session never touches the network or the keyring, so it always runs offline.
pub fn fake(paths: &Paths) -> Result<(), String> {
    with_session(paths, true, Monitor::Idle, |session| {
        // A cached catalogue landing after the load would overwrite the fake session's rows.
        session.settle(FAKE_TIMEOUT, QUIET, &mut ignore);
        run_intent(session, CollectionIntent::LoadFakeSession, FAKE_TIMEOUT)?;
        let slices = session.slices();
        println!("fake session loaded");
        for line in
            render::collection_lines(&slices.collection, ::platform::unix_now().unwrap_or(0))
        {
            println!("{line}");
        }
        for row in slices.collection.rows.iter() {
            println!(
                "  {}x {}{}",
                row.quantity,
                row.name,
                if row.mastered { " (mastered)" } else { "" }
            );
        }
        for (name, row) in render::health_rows(&slices.health) {
            if matches!(name, "game_reader" | "capture" | "catalog") {
                println!(
                    "{name}: {} - {}",
                    render::state_name(row.state),
                    row.message
                );
            }
        }
        println!("market: {}", render::state_name(slices.health.market.state));
        Ok(())
    })
}

/// Why the market link cannot be used, as a fixed failure kind and the text for the terminal.
pub fn link_problem(link: LinkState) -> Option<(&'static str, &'static str)> {
    match link {
        LinkState::Linked => None,
        LinkState::Unlinked => Some((
            "not_linked",
            "no warframe.market account is linked (voidview-cli market sign-in <email>)",
        )),
        LinkState::NeedsRelink => Some((
            "needs_relink",
            "the stored warframe.market token was refused; sign in again",
        )),
    }
}

fn require_linked(session: &Session) -> Result<(), String> {
    match link_problem(session.slices().market.link) {
        None => Ok(()),
        Some((_, message)) => Err(message.to_owned()),
    }
}

pub fn market(
    paths: &Paths,
    offline: bool,
    command: &MarketCommand,
    timeout: Option<Duration>,
) -> Result<(), String> {
    if offline && matches!(command, MarketCommand::SignOut) {
        return Err("sign-out needs the system keyring; retry without --offline".to_owned());
    }
    let timeout = timeout.unwrap_or(MARKET_TIMEOUT);
    // The password is read before the runtime starts, so a cancelled prompt starts nothing.
    let password = match command {
        MarketCommand::SignIn { .. } => {
            let password = prompt::read_password("Password: ")?;
            if password.is_empty() {
                return Err("the password is empty".to_owned());
            }
            Some(password)
        }
        _ => None,
    };
    with_session(paths, offline, Monitor::Idle, |session| {
        // The startup status read has to be final before anything else is judged.
        session.wait_startup(timeout);
        match command {
            MarketCommand::Status => {}
            MarketCommand::Orders => {
                require_linked(session)?;
                run_intent(session, MarketIntent::RefreshOrders, timeout)?;
                for line in render::orders_lines(&session.slices().market) {
                    println!("{line}");
                }
            }
            MarketCommand::SignIn { email } => {
                let password = password.expect("read above for sign-in");
                run_intent(
                    session,
                    MarketIntent::SignIn {
                        email: Secret::new(email.as_str()),
                        password: Secret::new(password.as_str()),
                    },
                    timeout,
                )?;
                println!("signed in");
            }
            MarketCommand::SignOut => {
                run_intent(session, MarketIntent::SignOut, timeout)?;
                println!("signed out");
            }
        }
        for line in render::market_lines(&session.slices().market) {
            println!("{line}");
        }
        let health = session.slices().health;
        if health.market.state != HealthState::Idle {
            println!(
                "market health: {} - {}",
                render::state_name(health.market.state),
                health.market.message
            );
        }
        Ok(())
    })
}

/// Why an intent failed, as a short fixed word for the result files: no free text, so nothing
/// personal can ride along.
#[cfg(feature = "live-checks")]
pub fn failure_kind(error: &IntentError) -> &'static str {
    use runtime::BackendError;
    match error {
        IntentError::NotImplemented { .. } => "not_implemented",
        IntentError::Denied(_) => "denied",
        IntentError::Cancelled => "cancelled",
        IntentError::WorkerPanicked => "worker_panicked",
        IntentError::CorePanicked => "core_panicked",
        IntentError::Spawn => "spawn",
        IntentError::Shutdown => "shutdown",
        IntentError::Backend(error) => match error {
            BackendError::Unavailable(_) => "unavailable",
            BackendError::Store(_) => "store",
            BackendError::Market(_) => "market",
            BackendError::Acquisition(_) => "acquisition",
            BackendError::Catalog(_) => "catalog",
            BackendError::Cancelled => "cancelled",
            BackendError::Refused(_) => "refused",
        },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    #[cfg(feature = "live-checks")]
    use runtime::BackendError;
    use runtime::{Changes, HealthSlice};

    use super::*;

    #[test]
    fn apply_replaces_only_the_slices_that_changed() {
        let mut slices = Slices::default();
        let before = slices.clone();
        let mut changes = Changes::default();
        changes.health = Some(Arc::new(HealthSlice {
            game_running: true,
            ..HealthSlice::default()
        }));

        changes.selling = Some(Arc::new(runtime::selling::SellingSlice {
            inventory_verified: true,
            ..runtime::selling::SellingSlice::default()
        }));
        slices.apply(&changes);

        assert!(slices.health.game_running);
        assert!(slices.selling.inventory_verified);
        assert!(Arc::ptr_eq(
            &slices.selling,
            changes.selling.as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(&slices.setup, &before.setup));
        assert!(Arc::ptr_eq(&slices.collection, &before.collection));
    }

    #[test]
    #[cfg(feature = "live-checks")]
    fn failure_kinds_are_fixed_words() {
        assert_eq!(failure_kind(&IntentError::CorePanicked), "core_panicked");
        assert_eq!(failure_kind(&IntentError::Cancelled), "cancelled");
        assert_eq!(
            failure_kind(&IntentError::Backend(BackendError::Refused("x"))),
            "refused"
        );
        assert_eq!(
            failure_kind(&IntentError::Backend(BackendError::Store("a path".into()))),
            "store"
        );
        assert_eq!(failure_kind(&IntentError::Denied("needs Full")), "denied");
    }
}
