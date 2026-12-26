mod arbitrations;
mod artwork_wake;
mod cli;
mod collection;
mod collection_art_transition;
mod collection_progress;
mod desktop_polish;
mod diagnostics_layout;
mod epochs;
mod foundry;
mod freshness_popover;
#[path = "support/harness.rs"]
mod harness;
mod history_transfer;
mod item_complete;
mod livecheck;
mod market;
mod market_composer;
mod market_estimates;
mod market_inventory;
mod market_listings;
mod market_sell_limit;
mod mastery_helper;
mod mastery_prices;
mod overlay_scan;
mod paging;
mod pointer_focus;
mod rail;
mod relic_browser;
mod relic_browser_art;
mod relics;
mod rewards;
mod riven_columns;
mod rivens;
mod saved_account;
mod saved_holdings;
mod selling;
mod shell;
#[path = "support/snapshot.rs"]
mod snapshot;
mod storage_controls;
mod timer_activities;
mod timers;

/// Runs a test in its own process for Slint's process-wide event-loop proxy.
fn in_subprocess(test: &str) -> bool {
    const CHILD: &str = "VOIDVIEW_ISOLATED_UI_TEST";
    if std::env::var(CHILD).as_deref() == Ok(test) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, test)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed;"),
        "child failed to run {test}: {stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}
