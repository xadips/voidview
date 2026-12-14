use super::*;
use slint::Model;
use std::sync::Arc;

fn rows(section: &SectionData) -> Vec<(String, String)> {
    section
        .rows
        .iter()
        .map(|row| (row.label.to_string(), row.value.to_string()))
        .collect()
}

fn find(data: &PageData, title: &str, label: &str) -> Option<String> {
    data.sections
        .iter()
        .filter(|section| section.title == title)
        .flat_map(|section| rows(&section))
        .find(|(candidate, _)| candidate == label)
        .map(|(_, value)| value)
}

fn figure(data: &PageData, label: &str) -> Option<String> {
    data.figures
        .iter()
        .find(|figure| figure.label == label)
        .map(|figure| figure.value.to_string())
}

#[test]
fn setup_page_shows_the_mode_and_offers_the_recheck() {
    let slices = Slices {
        setup: std::sync::Arc::new(SetupSlice {
            configured: true,
            mode: AccessMode::Full,
            ..SetupSlice::default()
        }),
        ..Slices::default()
    };
    let data = page(Page::Setup, &slices, &ViewContext::default());
    assert_eq!(figure(&data, "ACCESS MODE").as_deref(), Some("FULL"));
    assert_eq!(figure(&data, "CONFIGURED").as_deref(), Some("YES"));
    assert_eq!(
        find(&data, "ACCESS", "READ PROCESS MEMORY").as_deref(),
        Some("yes")
    );
    assert!(
        find(&data, "PROTON LOG", "STEAM LAUNCH OPTIONS")
            .unwrap()
            .contains("PROTON_LOG=1 %command%")
    );
    let companion = page(Page::Setup, &Slices::default(), &ViewContext::default());
    assert_eq!(
        find(&companion, "ACCESS", "READ PROCESS MEMORY").as_deref(),
        Some("no")
    );
}

#[test]
fn diagnostics_renders_every_health_field() {
    let mut slices = Slices::default();
    Arc::make_mut(&mut slices.setup).mode = AccessMode::Overlay;
    let health = Arc::make_mut(&mut slices.health);
    health.runtime = BackendHealth::new(HealthState::Ready, "runtime marker");
    health.game_reader = BackendHealth::new(HealthState::Ready, "game marker");
    health.log_monitor = BackendHealth::new(HealthState::Ready, "log marker");
    health.capture = BackendHealth::new(HealthState::Ready, "capture marker");
    health.rewards = BackendHealth::new(HealthState::Ready, "rewards marker");
    health.kiosk = BackendHealth::new(HealthState::Ready, "kiosk marker");
    health.catalog = BackendHealth::new(HealthState::Ready, "catalog marker");
    health.prices = BackendHealth::new(HealthState::Ready, "prices marker");
    health.database = BackendHealth::new(HealthState::Ready, "database marker");
    health.market = BackendHealth::new(HealthState::Ready, "market marker");
    health.memory_access = BackendHealth::new(HealthState::Ready, "memory marker");
    health.riven_export = BackendHealth::new(HealthState::Ready, "export marker");
    health.riven_sheet = BackendHealth::new(HealthState::Ready, "sheet marker");

    let page = page(Page::Diagnostics, &slices, &ViewContext::default());
    for (_, label, message) in [
        ("runtime", "RUNTIME", "runtime marker"),
        ("game_reader", "GAME READER", "game marker"),
        ("log_monitor", "LOG MONITOR", "log marker"),
        ("capture", "CAPTURE", "capture marker"),
        ("rewards", "REWARDS", "rewards marker"),
        ("kiosk", "KIOSK", "kiosk marker"),
        ("catalog", "CATALOGUE", "catalog marker"),
        ("prices", "PRICES", "prices marker"),
        ("database", "DATABASE", "database marker"),
        ("market", "MARKET", "market marker"),
        ("memory_access", "MEMORY ACCESS", "memory marker"),
        ("riven_export", "RIVEN EXPORT", "export marker"),
        ("riven_sheet", "RIVEN SHEET", "sheet marker"),
    ] {
        assert_eq!(
            find(&page, "BACKENDS", label).as_deref(),
            Some(format!("READY: {message}").as_str()),
            "{label}"
        );
    }
}

#[test]
fn health_rows_carry_state_message_and_age() {
    let row = BackendHealth::new(HealthState::Degraded, "Using cached WFCD catalog")
        .with_last_success(Some(1000));
    assert_eq!(
        health_value(&row, 1000 + 3 * 3_600 + 120),
        "DEGRADED: Using cached WFCD catalog (last success 3h 02m ago)"
    );
    assert_eq!(health_value(&BackendHealth::default(), 5), "IDLE");
}

#[test]
fn overall_state_is_the_worst_backend_row() {
    let mut setup = SetupSlice::default();
    let mut health = HealthSlice::default();
    let idle = overall(&setup, &health);
    assert_eq!((idle.tone, idle.name), (Tone::Dim, "IDLE"));
    assert_eq!(idle.detail, "COMPANION ACCESS · GAME UNKNOWN");

    health.database = BackendHealth::new(HealthState::Ready, "Local store available");
    assert_eq!(overall(&setup, &health).name, "READY");

    health.catalog = BackendHealth::new(HealthState::Degraded, "Using cached WFCD catalog");
    let degraded = overall(&setup, &health);
    assert_eq!((degraded.tone, degraded.name), (Tone::Gold, "DEGRADED"));
    assert!(
        degraded
            .detail
            .ends_with("CATALOGUE: Using cached WFCD catalog")
    );

    assert!(degraded.issue.is_none());
    health.prices = BackendHealth::new(HealthState::Failed, "prices unavailable");
    health.riven_export = BackendHealth::new(HealthState::Failed, "export unavailable");
    health.riven_sheet = BackendHealth::new(HealthState::Degraded, "sheet unavailable");
    let datasets = overall(&setup, &health);
    assert_eq!(datasets.name, "FAILED");
    assert!(datasets.detail.contains("PRICES: prices unavailable"));
    assert!(datasets.issue.is_none());
    health.memory_access = BackendHealth::new(HealthState::Degraded, "permission needed");
    assert_eq!(
        overall(&setup, &health).issue.as_deref(),
        Some("MEMORY ACCESS: permission needed")
    );
    health.market = BackendHealth::new(HealthState::Failed, "unreachable");
    health.game_running = true;
    health.game_presence_observed = true;
    assert!(overall(&setup, &health).detail.contains("GAME UNKNOWN"));
    setup.mode = runtime::access::AccessMode::Overlay;
    let failed = overall(&setup, &health);
    assert_eq!((failed.tone, failed.name), (Tone::Oxblood, "FAILED"));
    assert_eq!(failed.issue.as_deref(), Some("MARKET: unreachable"));
    assert_eq!(
        failed.detail,
        "OVERLAY ACCESS · GAME RUNNING · PRICES: prices unavailable"
    );

    // Off rows (prohibited by the mode) and Idle rows are not problems.
    let off = HealthSlice {
        capture: BackendHealth::new(HealthState::Off, "prohibited"),
        ..HealthSlice::default()
    };
    assert_eq!(overall(&setup, &off).name, "IDLE");
    let riven_failure = HealthSlice {
        riven_export: BackendHealth::new(HealthState::Failed, "unavailable"),
        ..HealthSlice::default()
    };
    assert_eq!(overall(&setup, &riven_failure).name, "FAILED");
    assert!(overall(&setup, &riven_failure).issue.is_none());
}

#[test]
fn runtime_failure_is_visible_in_overall_and_diagnostics_without_other_slices() {
    let mut slices = Slices::default();
    std::sync::Arc::make_mut(&mut slices.health).runtime =
        BackendHealth::new(HealthState::Failed, "The runtime failed unexpectedly");

    let overall = overall(&slices.setup, &slices.health);
    assert_eq!((overall.tone, overall.name), (Tone::Oxblood, "FAILED"));
    assert!(
        overall
            .detail
            .ends_with("RUNTIME: The runtime failed unexpectedly")
    );
    let diagnostics = page(Page::Diagnostics, &slices, &ViewContext::default());
    assert_eq!(
        find(&diagnostics, "BACKENDS", "RUNTIME").as_deref(),
        Some("FAILED: The runtime failed unexpectedly")
    );
}

#[test]
fn diagnostics_show_artwork_cache_progress_only_when_downloads_are_enabled() {
    let slices = Slices::default();
    let off = page(Page::Diagnostics, &slices, &ViewContext::default());
    assert_eq!(find(&off, "ARTWORK", "ARTWORK CACHE"), None);
    let context = ViewContext {
        artwork_cache: Some("3,412 / 5,020, paused (rate limited)".into()),
        ..ViewContext::default()
    };
    let on = page(Page::Diagnostics, &slices, &context);
    assert_eq!(
        find(&on, "ARTWORK", "ARTWORK CACHE").as_deref(),
        Some("3,412 / 5,020, paused (rate limited)")
    );
}

#[test]
fn diagnostics_distinguish_disabled_unconfirmed_failed_ready_and_model_errors() {
    use std::sync::Arc;
    let mut slices = Slices::default();
    let mut context = ViewContext {
        models: ModelCheck::Unavailable("model missing: cargo xtask fetch-models".into()),
        ..ViewContext::default()
    };
    let page_data = |s: &Slices, c: &ViewContext| page(Page::Diagnostics, s, c);
    let disabled = page_data(&slices, &context);
    assert!(
        find(&disabled, "BACKENDS", "CAPTURE")
            .unwrap()
            .contains("OFF")
    );
    assert!(
        find(&disabled, "BACKENDS", "OCR MODELS")
            .unwrap()
            .contains("fetch-models")
    );
    slices.setup = Arc::new(SetupSlice {
        mode: AccessMode::Overlay,
        ..SetupSlice::default()
    });
    assert!(
        find(&page_data(&slices, &context), "BACKENDS", "CAPTURE")
            .unwrap()
            .contains("not been verified")
    );
    let mut health = HealthSlice {
        capture: BackendHealth::new(
            HealthState::Failed,
            "capture unavailable on this compositor",
        ),
        ..HealthSlice::default()
    };
    slices.health = Arc::new(health.clone());
    assert!(
        find(&page_data(&slices, &context), "BACKENDS", "CAPTURE")
            .unwrap()
            .contains("unavailable on this compositor")
    );
    health.capture = BackendHealth::new(HealthState::Ready, "capture succeeded");
    slices.health = Arc::new(health);
    context.models = ModelCheck::Ready;
    let ready = page_data(&slices, &context);
    assert!(
        find(&ready, "BACKENDS", "CAPTURE")
            .unwrap()
            .starts_with("READY")
    );
    assert_eq!(
        find(&ready, "BACKENDS", "OCR MODELS").as_deref(),
        Some("ready")
    );
}
