//! Deterministic diagnostic source states and responsive rendering.
use crate::harness;
use i_slint_backend_testing::ElementHandle;
use runtime::{BackendHealth, HealthState, Slices};
use slint::platform::{Clipboard, WindowEvent};
use slint::{ComponentHandle, LogicalSize, Model, ModelRc, PhysicalSize, VecModel};
use std::sync::Arc;
use ui::view::{Page, ViewContext, pages};

#[test]
fn diagnostic_paths_copy_to_clipboard() {
    harness::set_headless_platform(false);
    let context = ViewContext {
        about: ui::view::About {
            logs_dir: "/fixture with spaces/logs".into(),
            data_dir: "/fixture with spaces/data".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let ui = ui::MainWindow::new().unwrap();
    let mut page_data = pages(&Slices::default(), &context);
    let diagnostics = &mut page_data[Page::Diagnostics.index()];
    let application = diagnostics
        .sections
        .iter()
        .find(|section| section.title == "APPLICATION")
        .unwrap();
    diagnostics.sections = ModelRc::new(VecModel::from(vec![application]));
    ui.set_pages(ModelRc::new(VecModel::from(page_data)));
    ui.set_page(Page::Diagnostics.index() as i32);
    let weak = ui.as_weak();
    ui.on_dashboard_more(move |section| weak.unwrap().set_dashboard_all(1 << section));
    ui.show().unwrap();
    ui.window().set_size(PhysicalSize::new(900, 560));
    ui.window().dispatch_event(WindowEvent::Resized {
        size: LogicalSize::new(900.0, 560.0),
    });
    ui.window().take_snapshot().unwrap();
    harness::click(&ui, "Show all APPLICATION");

    let slint_context = slint::private_unstable_api::ensure_context().unwrap();
    for (label, expected) in [
        ("Copy LOGS path", "/fixture with spaces/logs"),
        ("Copy DATA path", "/fixture with spaces/data"),
    ] {
        harness::click(&ui, label);
        assert_eq!(
            slint_context
                .platform()
                .clipboard_text(Clipboard::DefaultClipboard)
                .as_deref(),
            Some(expected)
        );
    }
}

fn fixture() -> Slices {
    let mut slices = Slices::default();
    let health = Arc::make_mut(&mut slices.health);
    health.market = BackendHealth::new(HealthState::Failed, "Connection refused");
    health.database = BackendHealth::new(HealthState::Degraded, "Read-only fallback");
    health.runtime = BackendHealth::new(HealthState::Ready, "Runtime running");
    let collection = Arc::make_mut(&mut slices.collection);
    collection.catalog_freshness.failed = true;
    collection.catalog_freshness.attempt_unix = Some(1_700_000_000);
    collection.prices_freshness.available = true;
    collection.prices_freshness.failed = true;
    collection.prices_freshness.attempt_unix = Some(1_700_000_000);
    collection.prices_freshness.success_unix = Some(1_699_990_000);
    collection.prices_freshness.coverage = Some("2023-11-13".into());
    slices
}

fn snapshot(ui: &ui::MainWindow, name: &str) {
    let image = ui.window().take_snapshot().unwrap();
    if let Ok(dir) = std::env::var("VOIDVIEW_DIAGNOSTICS_SCREENSHOTS") {
        harness::write_png(&image, &std::path::Path::new(&dir).join(name));
    }
}

#[test]
fn diagnostics_fixture_at_both_sizes() {
    harness::set_headless_platform(false);
    let ui = ui::MainWindow::new().unwrap();
    ui.set_pages(ModelRc::new(VecModel::from(pages(
        &fixture(),
        &ViewContext {
            now: 1_700_000_010,
            ..Default::default()
        },
    ))));
    ui.set_page(Page::Diagnostics.index() as i32);
    let rechecks = std::rc::Rc::new(std::cell::Cell::new(0));
    let recheck_calls = rechecks.clone();
    ui.on_page_secondary_action(move |page| {
        assert_eq!(page, Page::Diagnostics.index() as i32);
        recheck_calls.set(recheck_calls.get() + 1);
    });
    ui.show().unwrap();
    for (width, height, scale, name) in [
        (1280, 800, 1.0, "desktop.png"),
        (900, 560, 1.6, "compact.png"),
    ] {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
        ui.window().set_size(PhysicalSize::new(
            (width as f32 * scale) as u32,
            (height as f32 * scale) as u32,
        ));
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::Resized {
                size: LogicalSize::new(width as f32, height as f32),
            });
        snapshot(&ui, name);
        let report = ElementHandle::find_by_accessible_label(&ui, "COLLECT REPORT")
            .next()
            .unwrap();
        println!(
            "{name} report={:?} size={:?}",
            report.absolute_position(),
            report.size()
        );
        let projected = ui.get_pages().row_data(Page::Diagnostics.index()).unwrap();
        let datasets = projected
            .sections
            .iter()
            .find(|section| section.title == "DATASETS")
            .unwrap();
        let cards: Vec<_> = datasets
            .rows
            .iter()
            .take(2)
            .map(|row| {
                let label = format!("{}: {}", row.label, row.value);
                ElementHandle::find_by_accessible_label(&ui, &label)
                    .next()
                    .unwrap()
            })
            .collect();
        let left = cards[0].size().width;
        let right = cards[1].size().width;
        println!("{name} dataset widths={left:.2}, {right:.2}");
        assert!(
            (left - right).abs() < 1.5,
            "dataset columns should have equal width"
        );
        for label in [
            "ITEM CATALOGUE: Refresh failed · unavailable",
            "BULK PLATINUM: Refresh failed · using retained data",
            "MARKET: FAILED: Connection refused",
            "DATABASE: DEGRADED: Read-only fallback",
        ] {
            let element = ElementHandle::find_by_accessible_label(&ui, label)
                .next()
                .unwrap_or_else(|| panic!("missing {label}"));
            let pos = element.absolute_position();
            let size = element.size();
            println!("{name} {label}: position={pos:?} size={size:?}");
            assert!(
                pos.y >= 40.0 && pos.y + size.height <= height as f32,
                "{label} is visible: {pos:?} {size:?}"
            );
        }
    }
    let recheck = ElementHandle::find_by_accessible_label(&ui, "RECHECK MODELS")
        .next()
        .unwrap();
    let p = recheck.absolute_position();
    let size = recheck.size();
    let point = slint::LogicalPosition::new(p.x + size.width / 2.0, p.y + size.height / 2.0);
    for event in [
        slint::platform::WindowEvent::PointerPressed {
            position: point,
            button: slint::platform::PointerEventButton::Left,
        },
        slint::platform::WindowEvent::PointerReleased {
            position: point,
            button: slint::platform::PointerEventButton::Left,
        },
        slint::platform::WindowEvent::KeyPressed {
            text: slint::platform::Key::Return.into(),
        },
        slint::platform::WindowEvent::KeyReleased {
            text: slint::platform::Key::Return.into(),
        },
    ] {
        ui.window().dispatch_event(event);
    }
    assert_eq!(rechecks.get(), 2, "recheck works by pointer and keyboard");
    println!("recheck actions: pointer=1, Return=1");
    let issue = ElementHandle::find_by_accessible_label(&ui, "MARKET: FAILED: Connection refused")
        .next()
        .unwrap();
    let top = issue.absolute_position().y;
    let key = |key: slint::platform::Key| {
        for event in [
            slint::platform::WindowEvent::KeyPressed { text: key.into() },
            slint::platform::WindowEvent::KeyReleased { text: key.into() },
        ] {
            ui.window().dispatch_event(event);
        }
        ui.window().take_snapshot().unwrap();
    };
    let mut tabs = 0;
    for _ in 0..48 {
        key(slint::platform::Key::Tab);
        tabs += 1;
        key(slint::platform::Key::PageDown);
        if issue.absolute_position().y < top - 20.0 {
            break;
        }
    }
    let down = issue.absolute_position().y;
    assert!(down < top - 20.0, "keyboard scroll: {top} -> {down}");
    snapshot(&ui, "compact-datasets.png");
    key(slint::platform::Key::Home);
    assert!((issue.absolute_position().y - top).abs() < 1.0);
    println!(
        "keyboard tabs={tabs}, PageDown=1, Home=1; issue y={top} -> {down} -> {}",
        issue.absolute_position().y
    );
    snapshot(&ui, "compact-home.png");

    let mut long = fixture();
    let reason = "The connection was refused while contacting the source; the previous validated response remains available for this deliberately long diagnostic message.";
    Arc::make_mut(&mut long.health).market = BackendHealth::new(HealthState::Failed, reason);
    ui.set_pages(ModelRc::new(VecModel::from(pages(
        &long,
        &ViewContext {
            now: 1_700_000_010,
            ..Default::default()
        },
    ))));
    snapshot(&ui, "compact-wrapped.png");
    let label = format!("MARKET: FAILED: {reason}");
    let row = ElementHandle::find_by_accessible_label(&ui, &label)
        .next()
        .unwrap();
    let row_bottom = row.absolute_position().y + row.size().height;
    assert!(row.size().height > 35.0, "long failure reason wraps");
    for glyph in row.query_descendants().match_id("Label::t").find_all() {
        assert!(
            glyph.absolute_position().y + glyph.size().height <= row_bottom + 1.0,
            "wrapped text stays inside issue row"
        );
    }

    let mut healthy = fixture();
    Arc::make_mut(&mut healthy.health).market = BackendHealth::new(HealthState::Ready, "Connected");
    Arc::make_mut(&mut healthy.health).database =
        BackendHealth::new(HealthState::Ready, "Available");
    let collection = Arc::make_mut(&mut healthy.collection);
    collection.catalog_freshness.failed = false;
    collection.prices_freshness.failed = false;
    collection.prices_freshness.coverage = Some("2023-11-14".into());
    let page = ui::view::page(
        Page::Diagnostics,
        &healthy,
        &ViewContext {
            now: 1_700_000_010,
            ..Default::default()
        },
    );
    let backends = page
        .sections
        .iter()
        .find(|section| section.title == "BACKENDS")
        .unwrap();
    assert!(
        backends
            .rows
            .iter()
            .any(|row| row.label == "MARKET" && row.value.starts_with("READY"))
    );
    assert!(
        backends
            .rows
            .iter()
            .any(|row| row.label == "GAME READER" && row.value.starts_with("IDLE"))
    );
    ui.set_pages(ModelRc::new(VecModel::from(pages(
        &healthy,
        &ViewContext {
            now: 1_700_000_010,
            models: ui::view::ModelCheck::Unavailable("model missing".into()),
            ..Default::default()
        },
    ))));
    snapshot(&ui, "compact-missing-model.png");
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "OCR MODELS: unavailable: model missing")
            .next()
            .is_some()
    );
    ui.set_pages(ModelRc::new(VecModel::from(pages(
        &healthy,
        &ViewContext {
            now: 1_700_000_010,
            models: ui::view::ModelCheck::Ready,
            ..Default::default()
        },
    ))));
    snapshot(&ui, "compact-recovered.png");
    assert!(
        ElementHandle::find_by_accessible_label(&ui, "MARKET: FAILED: Connection refused")
            .next()
            .is_none()
    );
    ui.hide().unwrap();
}

#[test]
fn diagnostic_projection_preserves_retry_and_coverage_states() {
    let mut slices = fixture();
    let collection = Arc::make_mut(&mut slices.collection);
    collection.catalog_freshness.refreshing = true;
    collection.prices_freshness.refreshing = true;
    let rivens = Arc::make_mut(&mut slices.rivens);
    rivens.export.fetched_unix = Some(1);
    rivens.sheet.error = Some("Sheet connection timed out".into());
    let projected = ui::view::page(
        Page::Diagnostics,
        &slices,
        &ViewContext {
            now: 1_700_000_010,
            ..Default::default()
        },
    );
    let issues = projected
        .sections
        .iter()
        .find(|section| section.title == "ISSUES")
        .unwrap();
    let find = |label: &str| {
        issues
            .rows
            .iter()
            .find(|row| row.label == label)
            .unwrap()
            .value
            .to_string()
    };
    assert_eq!(
        find("ITEM CATALOGUE"),
        "Refreshing · previous failure · unavailable"
    );
    assert_eq!(
        find("BULK PLATINUM"),
        "Refreshing · previous failure · using retained data"
    );
    assert_eq!(find("RIVEN EXPORT"), "Stale data · using retained data");
    assert_eq!(
        find("RIVEN SHEET"),
        "Refresh failed · unavailable: Sheet connection timed out"
    );
    let rows: Vec<_> = issues.rows.iter().collect();
    assert!(
        rows.iter().position(|row| row.label == "MARKET").unwrap()
            < rows.iter().position(|row| row.label == "DATABASE").unwrap()
    );
    assert!(
        !rows.iter().any(|row| row.label == "RELICS"),
        "unknown is not a failure"
    );
    let datasets = projected
        .sections
        .iter()
        .find(|section| section.title == "DATASETS")
        .unwrap();
    let catalogue = datasets
        .rows
        .iter()
        .find(|row| row.label == "ITEM CATALOGUE")
        .unwrap();
    let metadata = datasets.datasets.row_data(0).unwrap();
    assert_eq!(metadata.status.as_str(), "Refreshing");
    assert!(metadata.checked.contains("attempt 2023-11-14"));
    assert!(catalogue.value.contains("last success unknown"));
}

#[test]
fn matching_source_errors_are_grouped_but_unrelated_backend_errors_remain() {
    let mut slices = Slices::default();
    let collection = Arc::make_mut(&mut slices.collection);
    collection.catalog_freshness.available = true;
    collection.catalog_freshness.failed = true;
    collection.catalog_freshness.failure_reason = Some("catalogue denied".into());
    collection.prices_freshness.available = true;
    collection.prices_freshness.failed = true;
    collection.prices_freshness.failure_reason = Some("dump timed out".into());
    collection.relic_freshness.failed = true;
    collection.relic_freshness.failure_reason = Some("relic invalid".into());
    let rivens = Arc::make_mut(&mut slices.rivens);
    rivens.export.fetched_unix = Some(100);
    rivens.export.error = Some("export timed out".into());
    rivens.sheet.fetched_unix = Some(100);
    rivens.sheet.error = Some("sheet timed out".into());
    let health = Arc::make_mut(&mut slices.health);
    health.catalog = BackendHealth::new(HealthState::Degraded, "catalogue denied");
    health.prices = BackendHealth::new(HealthState::Degraded, "dump timed out");
    health.riven_export = BackendHealth::new(
        HealthState::Degraded,
        "Using cached riven base values: export timed out",
    );
    health.riven_sheet = BackendHealth::new(
        HealthState::Degraded,
        "Using cached good-roll sheet: sheet timed out",
    );
    let context = ViewContext {
        now: 101,
        ..Default::default()
    };
    let project = |s: &Slices| ui::view::page(Page::Diagnostics, s, &context);
    let page = project(&slices);
    let issues = page
        .sections
        .iter()
        .find(|section| section.title == "ISSUES")
        .unwrap();
    let rows: Vec<_> = issues.rows.iter().collect();
    for (label, error) in [
        ("ITEM CATALOGUE", "catalogue denied"),
        ("BULK PLATINUM", "dump timed out"),
        ("RELICS", "relic invalid"),
        ("RIVEN EXPORT", "export timed out"),
        ("RIVEN SHEET", "sheet timed out"),
    ] {
        let matching: Vec<_> = rows.iter().filter(|row| row.label == label).collect();
        assert_eq!(matching.len(), 1, "{label}");
        assert!(matching[0].value.contains(error));
    }
    assert!(
        !rows
            .iter()
            .any(|row| row.label == "CATALOGUE" || row.label == "PRICES")
    );
    let raw = page
        .sections
        .iter()
        .find(|section| section.title == "BACKENDS")
        .unwrap();
    assert!(
        raw.rows
            .iter()
            .any(|row| row.label == "RIVEN EXPORT" && row.value.contains("export timed out"))
    );

    // Retrying a failed Riven source still reports its previous failure only once.
    Arc::make_mut(&mut slices.rivens).export.refreshing = true;
    let retry = project(&slices);
    let issues = retry
        .sections
        .iter()
        .find(|section| section.title == "ISSUES")
        .unwrap();
    let export: Vec<_> = issues
        .rows
        .iter()
        .filter(|row| row.label == "RIVEN EXPORT")
        .collect();
    assert_eq!(export.len(), 1);
    assert!(export[0].value.contains("Refreshing · previous failure"));
    assert!(export[0].value.contains("export timed out"));

    // A price pass failure and a relic failure are distinct from a failed item/dump refresh.
    let health = Arc::make_mut(&mut slices.health);
    health.catalog = BackendHealth::new(
        HealthState::Degraded,
        "WFCD catalog loaded from cache; relic catalogue unavailable: relic invalid",
    );
    health.prices = BackendHealth::new(HealthState::Degraded, "price pass could not be saved");
    health.riven_sheet = BackendHealth::new(HealthState::Failed, "independent sheet backend error");
    let page = project(&slices);
    let issues = page
        .sections
        .iter()
        .find(|section| section.title == "ISSUES")
        .unwrap();
    let rows: Vec<_> = issues.rows.iter().collect();
    assert!(!rows.iter().any(|row| row.label == "CATALOGUE"));
    assert!(rows.iter().any(|row| row.label == "PRICES" && row.value.contains("price pass could not be saved")));
    assert_eq!(
        rows.iter().filter(|row| row.label == "RIVEN SHEET").count(),
        2
    );

    // A persisted flag has no reason, so it cannot identify a backend error.
    Arc::make_mut(&mut slices.collection)
        .catalog_freshness
        .failure_reason = None;
    Arc::make_mut(&mut slices.health).catalog =
        BackendHealth::new(HealthState::Failed, "independent catalogue backend error");
    let page = project(&slices);
    let issues = page
        .sections
        .iter()
        .find(|section| section.title == "ISSUES")
        .unwrap();
    assert!(
        issues
            .rows
            .iter()
            .any(|row| row.label == "ITEM CATALOGUE" && row.value.contains("Refresh failed"))
    );
    assert!(
        issues.rows.iter().any(|row| row.label == "CATALOGUE"
            && row.value.contains("independent catalogue backend error"))
    );
}

#[test]
fn inventory_read_failures_remain_historical_after_access_downgrade() {
    use runtime::{AcquisitionStageHealth, access::AccessMode};
    let mut slices = Slices::default();
    Arc::make_mut(&mut slices.health)
        .acquisition_stages
        .push(AcquisitionStageHealth {
            stage: "memory_permission",
            state: HealthState::Failed,
            message: "memory refused".into(),
        });
    for mode in [AccessMode::Full, AccessMode::Overlay, AccessMode::Companion] {
        Arc::make_mut(&mut slices.setup).mode = mode;
        let page = ui::view::page(Page::Diagnostics, &slices, &ViewContext::default());
        assert!(
            !page
                .sections
                .iter()
                .filter(|section| section.title == "ISSUES")
                .any(|section| section
                    .rows
                    .iter()
                    .any(|row| row.value.contains("memory refused")))
        );
        let history = page
            .sections
            .iter()
            .find(|section| section.title == "LAST INVENTORY READ")
            .unwrap();
        let scope = history
            .rows
            .iter()
            .find(|row| row.label == "SCOPE")
            .unwrap();
        assert!(scope.value.contains("Historical result"));
        assert_eq!(
            scope
                .value
                .contains("current access mode does not allow inventory reads"),
            mode != AccessMode::Full
        );
        assert!(history.rows.iter().any(|row| row.label == "MEMORY PERMISSION" && row.value.contains("memory refused")));
    }
}

#[test]
fn persisted_failed_attempts_do_not_duplicate_backend_markers() {
    use runtime::collection::PERSISTED_FAILURE;
    let mut slices = Slices::default();
    let collection = Arc::make_mut(&mut slices.collection);
    collection.catalog_freshness.failed = true;
    collection.prices_freshness.failed = true;
    collection.prices_freshness.available = true;
    collection.relic_freshness.failed = true;
    let health = Arc::make_mut(&mut slices.health);
    health.catalog = BackendHealth::new(HealthState::Failed, PERSISTED_FAILURE);
    health.prices = BackendHealth::new(HealthState::Degraded, PERSISTED_FAILURE);
    let project = |s: &Slices| ui::view::page(Page::Diagnostics, s, &ViewContext::default());
    let page = project(&slices);
    let issues = page
        .sections
        .iter()
        .find(|section| section.title == "ISSUES")
        .unwrap();
    let rows: Vec<_> = issues.rows.iter().collect();
    for label in ["ITEM CATALOGUE", "BULK PLATINUM", "RELICS"] {
        let item = rows.iter().find(|row| row.label == label).unwrap();
        assert!(item.value.contains("Refresh failed"));
        assert!(
            !item.value.contains(PERSISTED_FAILURE),
            "no original reason is known"
        );
    }
    assert!(
        !rows
            .iter()
            .any(|row| row.label == "CATALOGUE" || row.label == "PRICES")
    );
    let backends = page
        .sections
        .iter()
        .find(|section| section.title == "BACKENDS")
        .unwrap();
    assert!(
        backends
            .rows
            .iter()
            .any(|row| row.label == "CATALOGUE" && row.value.contains(PERSISTED_FAILURE))
    );

    // The same marker can originate from relics in the aggregated catalogue health row.
    for message in [
        format!("Relic catalogue unavailable: {PERSISTED_FAILURE}"),
        format!("Current WFCD catalog loaded; relic catalogue unavailable: {PERSISTED_FAILURE}"),
    ] {
        Arc::make_mut(&mut slices.health).catalog =
            BackendHealth::new(HealthState::Degraded, message);
        let page = project(&slices);
        let issues = page
            .sections
            .iter()
            .find(|section| section.title == "ISSUES")
            .unwrap();
        assert!(!issues.rows.iter().any(|row| row.label == "CATALOGUE"));
    }
    // A different backend error remains separately visible even alongside a persisted failure.
    Arc::make_mut(&mut slices.health).prices =
        BackendHealth::new(HealthState::Failed, "independent price failure");
    let page = project(&slices);
    let issues = page
        .sections
        .iter()
        .find(|section| section.title == "ISSUES")
        .unwrap();
    assert!(
        issues
            .rows
            .iter()
            .any(|row| row.label == "PRICES" && row.value.contains("independent price failure"))
    );
}
