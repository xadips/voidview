use crate::harness;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use i_slint_backend_testing::ElementHandle;
use runtime::Runtime;
use runtime::arbitrations::{
    ArbitrationBackend, ArbitrationSlice, HOUR, Rotation, Schedule, Tiers,
};
use runtime::fake::FakeBackend;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use ui::shell::{Shell, ShellOptions};
use ui::view::Page;

struct Fixture {
    initial: Schedule,
    next: Schedule,
    release: Mutex<mpsc::Receiver<()>>,
}

impl ArbitrationBackend for Fixture {
    fn available(&self) -> bool {
        true
    }
    fn cached(&self) -> ArbitrationSlice {
        ArbitrationSlice {
            schedule: Some(Arc::new(self.initial.clone())),
            tiers: Some(Arc::new(Tiers::default())),
            cached: true,
            ..ArbitrationSlice::default()
        }
    }
    fn fetch_schedule(&self) -> Result<(Vec<u8>, String), String> {
        self.release.lock().unwrap().recv().map_err(|_| "closed")?;
        Ok((Vec::new(), "fixture".into()))
    }
    fn fetch_tiers(&self) -> Result<Vec<u8>, String> {
        Err("unavailable".into())
    }
    fn commit_schedule(&self, _: Vec<u8>, _: String, _: u64) -> Result<Schedule, String> {
        Ok(self.next.clone())
    }
    fn commit_tiers(&self, _: Vec<u8>, _: u64) -> Result<Tiers, String> {
        unreachable!()
    }
}

fn schedule(node: &str, now: i64) -> Schedule {
    let hour = now.div_euclid(HOUR) * HOUR;
    Schedule {
        rotations: (-20..40)
            .map(|n| Rotation {
                start: hour + n * HOUR,
                node: node.into(),
            })
            .collect(),
        source: "https://raw.githubusercontent.com/calamity-inc/browse.wf/senpai/arbys.txt".into(),
    }
}

fn search_schedule(now: i64) -> Schedule {
    let hour = now.div_euclid(HOUR) * HOUR;
    Schedule {
        rotations: (-20..40)
            .map(|n| Rotation {
                start: hour + n * HOUR,
                node: if n == 0 {
                    "UnknownB"
                } else if n.rem_euclid(2) == 0 {
                    "SolNode2"
                } else {
                    "SolNode1"
                }
                .into(),
            })
            .collect(),
        source: "https://fixture.invalid/arbitrations".into(),
    }
}

fn save(ui: &ui::MainWindow, name: &str) {
    if !harness::screenshots_enabled() {
        return;
    }
    let image = ui.window().take_snapshot().unwrap();
    let directory = std::env::var_os("VOIDVIEW_AGENT_LOG_DIR").map_or_else(
        || {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target/test-output/arbitrations")
        },
        std::path::PathBuf::from,
    );
    harness::write_png(&image, &directory.join(format!("{name}.png")));
}

fn click(ui: &ui::MainWindow, label: &str) {
    harness::click_at(ui, harness::center(&harness::element(ui, label)), true);
}

#[test]
fn navigation_reloads_changed_data_and_filters_keep_current_visible() {
    harness::set_headless_platform(false);
    let now = platform::unix_now().unwrap() as i64;
    let (release, receiver) = mpsc::channel();
    let fixture = Arc::new(Fixture {
        initial: schedule("UnknownA", now),
        next: search_schedule(now),
        release: Mutex::new(receiver),
    });
    let mut backends = Arc::new(FakeBackend::new()).backends();
    backends.arbitrations = fixture;
    let runtime = Runtime::start(backends).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while runtime.snapshot().slices.arbitrations.schedule.is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            page: Page::Timers,
            ..ShellOptions::default()
        },
    )
    .unwrap();
    let ui = shell.window();
    ui.show().unwrap();
    ui.invoke_page_action(Page::Timers.index() as i32);
    assert!(ui.get_arbitrations_current().contains("UnknownA"));
    assert_eq!(ui.get_arbitrations_current_tier(), "Unrated");
    assert!(ui.get_arbitrations_next().contains("UnknownA"));
    assert_eq!(ui.get_arbitrations_next_tier(), "Unrated");
    let displayed_next = ui.get_arbitrations_next_identity();
    let rows = ui.get_arbitrations_upcoming();
    let later = rows.row_data(1).unwrap().identity;
    assert_eq!(rows.row_data(0).unwrap().identity, displayed_next);
    let stale = format!("{}|UnknownA", now.div_euclid(HOUR) * HOUR);
    ui.invoke_toggle_arbitration_reminder(stale.into());
    assert_eq!(ui.get_arbitration_reminders().row_count(), 0);
    assert!(ui.get_reminder_message().contains("Arbitration changed"));
    ui.invoke_toggle_arbitration_reminder(displayed_next.clone());
    ui.invoke_toggle_arbitration_reminder(later.clone());
    assert_eq!(ui.get_arbitration_reminders().row_count(), 2);
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Cancel next Arbitration reminder")
            .next()
            .is_some()
    );
    let later_label = format!(
        "Cancel Arbitration at {}, {} reminder",
        rows.row_data(1).unwrap().node,
        rows.row_data(1).unwrap().time
    );
    assert!(
        ElementHandle::find_by_accessible_label(ui, &later_label)
            .next()
            .is_some()
    );
    ui.invoke_toggle_arbitration_reminder(displayed_next);
    assert_eq!(ui.get_arbitration_reminders().row_count(), 1);
    assert_eq!(ui.get_arbitration_reminders().row_data(0).unwrap(), later);
    ui.invoke_toggle_arbitration_reminder(later);
    assert_eq!(ui.get_arbitration_reminders().row_count(), 0);
    assert!(!ui.get_arbitrations_current().contains("Unrated"));
    assert_eq!(
        ui.get_arbitrations_upcoming().row_data(0).unwrap().tier,
        "Unrated"
    );
    assert_eq!(
        ui.get_arbitrations_past().row_data(0).unwrap().tier,
        "Unrated"
    );
    assert_eq!(ui.get_arbitrations_upcoming().row_count(), 8);
    assert_eq!(ui.get_arbitrations_past().row_count(), 8);
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Past scheduled rotations")
            .next()
            .is_none()
    );
    click(ui, "Show recent Arbitration history");
    for (label, enabled) in [
        ("Previous past scheduled rotations", false),
        ("Next past scheduled rotations", true),
    ] {
        let action = ElementHandle::find_by_accessible_label(ui, label)
            .next()
            .unwrap();
        assert_eq!(action.accessible_enabled(), Some(enabled));
    }
    click(ui, "Hide recent Arbitration history");

    click(ui, "FILTERS ▼");
    let s = ElementHandle::find_by_accessible_label(ui, "S")
        .next()
        .unwrap();
    let a = ElementHandle::find_by_accessible_label(ui, "A")
        .next()
        .unwrap();
    s.invoke_accessible_default_action();
    a.invoke_accessible_default_action();
    assert_eq!(s.accessible_checked(), Some(true));
    assert_eq!(a.accessible_checked(), Some(true));
    click(ui, "Apply Arbitration tier filters");
    let chip = ElementHandle::find_by_accessible_label(ui, "Remove Arbitration tier S")
        .next()
        .unwrap();
    chip.invoke_accessible_default_action();
    assert_eq!(ui.get_arbitrations_tier(), 2);
    ui.invoke_arbitrations_set_tier(1);
    ui.invoke_arbitrations_set_tier(0);
    ui.invoke_arbitrations_set_tier(1);
    assert!(ui.get_arbitrations_current().contains("UnknownA"));
    assert_eq!(ui.get_arbitrations_upcoming().row_count(), 0);
    ui.invoke_arbitrations_set_tier(1);
    ui.invoke_arbitrations_set_tier(6);
    assert_eq!(ui.get_arbitrations_upcoming().row_count(), 8);
    let next_page = ElementHandle::find_by_accessible_label(ui, "Next upcoming rotations")
        .next()
        .expect("named upcoming next-page action");
    assert_eq!(next_page.accessible_enabled(), Some(true));
    ui.invoke_arbitrations_change_upcoming(1);
    assert!(ui.get_arbitrations_upcoming_page().contains("page 2 of"));
    ui.set_page(Page::Rewards.index() as i32);
    ui.invoke_page_changed(Page::Rewards.index() as i32);
    assert!(!ui.get_arbitrations_open());
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while runtime
        .snapshot()
        .slices
        .arbitrations
        .schedule
        .as_ref()
        .is_none_or(|s| {
            s.current(now)
                .is_none_or(|index| s.rotations[index].node != "UnknownB")
        })
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    shell.pump();
    ui.set_page(Page::Timers.index() as i32);
    ui.invoke_page_changed(Page::Timers.index() as i32);
    ui.invoke_page_action(Page::Timers.index() as i32);
    assert!(ui.get_arbitrations_current().contains("UnknownB"));
    assert_eq!(ui.get_arbitrations_upcoming().row_count(), 8);
    let next_page = ElementHandle::find_by_accessible_label(ui, "Next upcoming rotations")
        .next()
        .expect("upcoming next-page action");
    let previous_page = ElementHandle::find_by_accessible_label(ui, "Previous upcoming rotations")
        .next()
        .expect("upcoming previous-page action");
    assert_eq!(next_page.accessible_enabled(), Some(true));

    ui.invoke_arbitrations_search("SolNode".into());
    assert_eq!(ui.get_arbitrations_upcoming().row_count(), 8);
    assert!(ui.get_arbitrations_upcoming_page().contains("1–8 of 39"));
    assert_eq!(previous_page.accessible_enabled(), Some(false));
    click(ui, "Next upcoming rotations");
    assert!(ui.get_arbitrations_upcoming_page().contains("page 2 of 5"));
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressed { text: " ".into() });
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::KeyPressRepeated { text: " ".into() });
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::KeyReleased { text: " ".into() });
    assert!(ui.get_arbitrations_upcoming_page().contains("page 3 of 5"));

    let next_rotation = ui.get_arbitrations_next();
    ui.invoke_arbitrations_search("mobile defense".into());
    assert_eq!(ui.get_arbitrations_next(), next_rotation);
    let mission = ui.get_arbitrations_upcoming().row_data(0).unwrap();
    assert!(mission.node.contains("Aphrodite (Venus)"));
    assert!(mission.node.contains("Mobile Defense"));
    let target = ui.get_arbitrations_upcoming().row_data(7).unwrap();
    let utc_target = target.time.split(" · ").next().unwrap();
    assert_eq!(ui.invoke_arbitrations_jump(utc_target.into()), 1);
    assert_eq!(
        ui.get_arbitrations_upcoming().row_data(0).unwrap().identity,
        target.identity
    );
    assert_eq!(ui.get_arbitrations_search_text(), "mobile defense");
    assert!(ui.get_arbitrations_jump_hint().contains("upcoming"));
    ui.invoke_arbitrations_change_upcoming(-1);
    assert!(ui.get_arbitrations_jump_hint().is_empty());
    let exact_time = mission.time.to_string();
    ui.invoke_arbitrations_search(exact_time.as_str().into());
    assert_eq!(ui.get_arbitrations_upcoming().row_count(), 1);
    assert_eq!(
        ui.get_arbitrations_upcoming().row_data(0).unwrap().time,
        exact_time
    );
    assert_eq!(ui.get_arbitrations_past().row_count(), 0);

    let minute_query = exact_time.replace(":00 UTC", ":30 UTC");
    ui.invoke_arbitrations_search(minute_query.into());
    assert_eq!(ui.get_arbitrations_upcoming().row_count(), 0);
    assert!(
        ui.get_arbitrations_search_hint()
            .contains("whole UTC hours")
    );

    ui.invoke_arbitrations_search("not a mission".into());
    assert_eq!(ui.get_arbitrations_upcoming().row_count(), 0);
    assert_eq!(
        ui.get_arbitrations_upcoming_page(),
        "0 rotations · page 1 of 1"
    );
    click(ui, "Clear Arbitration search");
    assert_eq!(ui.get_arbitrations_upcoming().row_count(), 8);

    let past_time = ui.get_arbitrations_past().row_data(0).unwrap().time;
    let past_utc = past_time.split(" · ").next().unwrap();
    click(ui, "Arbitration date to jump to (UTC)");
    for character in past_utc.chars() {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed {
                text: character.to_string().into(),
            });
    }
    click(ui, "Jump to Arbitration date");
    assert!(ui.get_arbitrations_jump_hint().contains("past"));
    assert!(
        ElementHandle::find_by_accessible_label(ui, "Hide recent Arbitration history")
            .next()
            .is_some()
    );
    click(ui, "Hide recent Arbitration history");
    click(ui, "Find Arbitration by node, mission or UTC date/time");
    for character in past_time.chars() {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed {
                text: character.to_string().into(),
            });
    }
    assert_eq!(ui.get_arbitrations_past().row_count(), 1);
    assert_eq!(
        ui.get_arbitrations_past().row_data(0).unwrap().time,
        past_time
    );
    let history = ElementHandle::find_by_accessible_label(ui, "Hide recent Arbitration history")
        .next()
        .unwrap();
    assert_eq!(history.accessible_expanded(), Some(true));
    history.invoke_accessible_default_action();
    click(ui, "Clear Arbitration search");

    for (width, height, scale) in [(1280.0, 800.0, 1.0), (900.0, 560.0, 1.6)] {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
        ui.window().set_size(slint::PhysicalSize::new(
            (width * scale) as u32,
            (height * scale) as u32,
        ));
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::Resized {
                size: slint::LogicalSize::new(width, height),
            });
        let history =
            ElementHandle::find_by_accessible_label(ui, "Show recent Arbitration history")
                .next()
                .unwrap();
        assert_eq!(history.accessible_expanded(), Some(false));
        save(
            ui,
            if scale == 1.0 {
                "arbitrations-desktop"
            } else {
                "arbitrations"
            },
        );
        click(ui, "Show recent Arbitration history");
        assert_eq!(history.accessible_expanded(), Some(true));
        save(ui, &format!("arbitrations-history-{scale:.1}"));
        click(ui, "Hide recent Arbitration history");
    }

    ui.window()
        .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
    ui.window().set_size(slint::PhysicalSize::new(900, 560));
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::Resized {
            size: slint::LogicalSize::new(900.0, 560.0),
        });
    ui.invoke_arbitrations_set_tier(0);
    for tier in 1..=6 {
        ui.invoke_arbitrations_set_tier(tier);
    }
    for tier in ["S", "A", "B", "C", "D", "Unrated"] {
        let chip =
            ElementHandle::find_by_accessible_label(ui, &format!("Remove Arbitration tier {tier}"))
                .next()
                .unwrap();
        assert!(chip.absolute_position().x + chip.size().width <= 900.0);
    }
    save(ui, "arbitrations-all-tier-filters");
    ui.invoke_arbitrations_set_tier(0);
    // Synthetic current and scheduled rows exercise the rendered badge and accessibility.
    click(ui, "Show recent Arbitration history");
    ui.set_arbitrations_upcoming(ModelRc::new(VecModel::from(vec![
        ui::ArbitrationRow {
            time: "Tomorrow".into(),
            node: "Upcoming fixture".into(),
            tier: "A".into(),
            ..Default::default()
        },
        ui::ArbitrationRow {
            time: "Later".into(),
            node: "Unrated fixture".into(),
            tier: "Unrated".into(),
            ..Default::default()
        },
    ])));
    ui.set_arbitrations_past(ModelRc::new(VecModel::from(vec![
        ui::ArbitrationRow {
            time: "Yesterday".into(),
            node: "Past fixture".into(),
            tier: "D".into(),
            ..Default::default()
        },
        ui::ArbitrationRow {
            time: "Earlier".into(),
            node: "Unknown fixture".into(),
            tier: "Tier unknown".into(),
            ..Default::default()
        },
    ])));
    ui.set_arbitrations_next_tier("".into());
    let mut colors = Vec::new();
    for tier in ["S", "A", "B", "C", "D", "Unrated", "Tier unknown"] {
        ui.set_arbitrations_current_tier(tier.into());
        let image = ui.window().take_snapshot().unwrap();
        let explanation = match tier {
            "Tier unknown" => "Tier data unavailable".to_owned(),
            "Unrated" => "Unrated".to_owned(),
            _ => format!("Tier {tier}"),
        };
        assert!(
            ElementHandle::find_by_accessible_label(ui, &explanation)
                .next()
                .is_some()
        );
        assert!(
            ElementHandle::find_by_accessible_label(
                ui,
                "S–D: community tiers · × Unrated · ? Tier data unavailable"
            )
            .next()
            .is_some()
        );
        let label = if tier == "Tier unknown" {
            "Arbitration tier unknown".to_owned()
        } else {
            format!("Arbitration tier {tier}")
        };
        let badge = ElementHandle::find_by_accessible_label(ui, &label)
            .next()
            .unwrap_or_else(|| panic!("missing current badge {label}"));
        let position = badge.absolute_position();
        let size = badge.size();
        assert!(
            size.width >= 20.0 && size.height >= 20.0,
            "badge is clipped: {size:?}"
        );
        let x = (position.x + 3.0) as usize;
        let y = (position.y + 3.0) as usize;
        let pixel = image.as_slice()[y * image.width() as usize + x];
        colors.push((pixel.r, pixel.g, pixel.b));
    }
    colors.sort_unstable();
    colors.dedup();
    assert_eq!(colors.len(), 7, "tier colors must be distinct");
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 1.6 });
    ui.window().set_size(slint::PhysicalSize::new(1440, 896));
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::Resized {
            size: slint::LogicalSize::new(900.0, 560.0),
        });
    ui.set_arbitrations_current_tier("D".into());
    ui.window().take_snapshot().unwrap();
    let badge = ElementHandle::find_by_accessible_label(ui, "Arbitration tier D")
        .next()
        .unwrap();
    let text = badge.query_descendants().match_id("Label::t").find_all();
    let text = text.first().expect("badge glyph exists");
    let (p, size) = (badge.absolute_position(), badge.size());
    let (tp, ts) = (text.absolute_position(), text.size());
    assert!(
        tp.x >= p.x
            && tp.y >= p.y
            && tp.x + ts.width <= p.x + size.width
            && tp.y + ts.height <= p.y + size.height,
        "glyph clipped at 1.6 scale"
    );
    for label in [
        "Tomorrow, Upcoming fixture, A",
        "Yesterday, Past fixture, D",
        "Later, Unrated fixture, Unrated",
        "Earlier, Unknown fixture, Tier unknown",
    ] {
        assert!(
            ElementHandle::find_by_accessible_label(ui, label)
                .next()
                .is_some(),
            "missing accessible row {label}"
        );
    }

    let long_mission =
        "Mobile Defense at an exceptionally long Arbitration location name on a distant planet";
    let wide_rows: Vec<_> = (0..8)
        .map(|hour| ui::ArbitrationRow {
            time: format!("2026-11-29 {:02}:00 UTC", hour + 8).into(),
            node: long_mission.into(),
            tier: "Unrated".into(),
            ..Default::default()
        })
        .collect();
    ui.set_arbitrations_upcoming(ModelRc::new(VecModel::from(wide_rows.clone())));
    ui.set_arbitrations_past(ModelRc::new(VecModel::from(wide_rows)));
    let large_page = "1–8 of 44,000 · page 1 of 5,500";
    ui.set_arbitrations_upcoming_page(large_page.into());
    ui.set_arbitrations_past_page(large_page.into());
    ui.set_arbitrations_upcoming_next(true);
    ui.set_arbitrations_past_next(true);
    for scale in [1.0, 1.6] {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
        ui.window().set_size(slint::PhysicalSize::new(
            (900.0 * scale) as u32,
            (560.0 * scale) as u32,
        ));
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::Resized {
                size: slint::LogicalSize::new(900.0, 560.0),
            });
        let image = ui.window().take_snapshot().unwrap();
        let bounds = |label: &str| {
            let handle = ElementHandle::find_by_accessible_label(ui, label)
                .next()
                .unwrap_or_else(|| panic!("missing geometry control {label}"));
            let position = handle.absolute_position();
            let size = handle.size();
            assert!(
                position.x >= 0.0
                    && position.y >= 0.0
                    && position.x + size.width <= image.width() as f32
                    && position.y + size.height <= image.height() as f32,
                "{label} is outside the {scale}x viewport: {position:?} {size:?} in {}x{}",
                image.width(),
                image.height()
            );
            (position, size)
        };
        let columns = ["upcoming", "past scheduled"];
        for column in columns {
            let title = if column == "upcoming" {
                "Upcoming rotations"
            } else {
                "Past scheduled rotations"
            };
            bounds(title);
            let previous = bounds(&format!("Previous {column} rotations"));
            let page_label = if column == "upcoming" {
                format!("Upcoming {large_page}")
            } else {
                format!("Past scheduled {large_page}")
            };
            let page = bounds(&page_label);
            let next = bounds(&format!("Next {column} rotations"));
            assert!(previous.0.x + previous.1.width <= page.0.x + 1.0);
            assert!(page.0.x + page.1.width <= next.0.x + 1.0);
        }
        let upcoming_title = bounds("Upcoming rotations");
        let past_title = bounds("Past scheduled rotations");
        let upcoming_pager = bounds("Previous upcoming rotations");
        let past_pager = bounds("Previous past scheduled rotations");
        assert!((upcoming_title.0.y - past_title.0.y).abs() < 1.0);
        assert!((upcoming_title.1.width - past_title.1.width).abs() < 1.0);
        assert!((upcoming_pager.0.y - past_pager.0.y).abs() < 1.0);
        let current = bounds(ui.get_arbitrations_current().as_str());
        let first = bounds(
            "2026-11-29 08:00 UTC, Mobile Defense at an exceptionally long Arbitration location name on a distant planet, Unrated",
        );
        assert!(
            current.0.y < first.0.y,
            "current rotation should precede results"
        );
    }
    // Sparse columns must keep equal widths and pin their content under the pagers.
    ui.set_arbitrations_schedule_available(true);
    ui.set_arbitrations_tier(0);
    ui.set_arbitrations_tier_known(true);
    ui.set_arbitrations_search_text("2026-12-15 18:00 UTC".into());
    ui.set_arbitrations_search_hint("".into());
    ui.set_arbitrations_upcoming_previous(false);
    ui.set_arbitrations_upcoming_next(false);
    ui.set_arbitrations_past_previous(false);
    ui.set_arbitrations_past_next(false);
    ui.set_arbitrations_upcoming(ModelRc::new(VecModel::from(vec![ui::ArbitrationRow {
        time: "2026-12-15 18:00 UTC".into(),
        node: "Only future hit".into(),
        tier: "A".into(),
        ..Default::default()
    }])));
    ui.set_arbitrations_past(ModelRc::new(VecModel::from(Vec::new())));
    ui.set_arbitrations_upcoming_page("1 rotation · page 1 of 1".into());
    ui.set_arbitrations_past_page("0 rotations · page 1 of 1".into());
    for scale in [1.0, 1.6] {
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
                scale_factor: scale,
            });
        ui.window().set_size(slint::PhysicalSize::new(
            (900.0 * scale) as u32,
            (560.0 * scale) as u32,
        ));
        ui.window()
            .dispatch_event(slint::platform::WindowEvent::Resized {
                size: slint::LogicalSize::new(900.0, 560.0),
            });
        ui.window().take_snapshot().unwrap();
        let item = |label: &str| {
            ElementHandle::find_by_accessible_label(ui, label)
                .next()
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let upcoming = item("Upcoming rotations");
        let past = item("Past scheduled rotations");
        let upcoming_pager = item("Previous upcoming rotations");
        let past_pager = item("Previous past scheduled rotations");
        let row = item("2026-12-15 18:00 UTC, Only future hit, A");
        let empty = item("No past rotations match this search within published coverage.");
        assert!((upcoming.absolute_position().y - past.absolute_position().y).abs() < 1.0);
        assert!((upcoming.size().width - past.size().width).abs() < 1.0);
        assert!(
            (upcoming_pager.absolute_position().y - past_pager.absolute_position().y).abs() < 1.0
        );
        let pager_bottom = upcoming_pager.absolute_position().y + upcoming_pager.size().height;
        assert!((row.absolute_position().y - pager_bottom - 4.0).abs() < 1.0);
        assert!((empty.absolute_position().y - row.absolute_position().y).abs() < 1.0);
    }
    runtime.shutdown();

    let mut backends = Arc::new(FakeBackend::new()).backends();
    backends.arbitrations = Arc::new(runtime::arbitrations::NoArbitrations);
    let empty_runtime = Runtime::start(backends).unwrap();
    let empty_shell = Shell::new(
        empty_runtime.clone(),
        ShellOptions {
            page: Page::Timers,
            ..ShellOptions::default()
        },
    )
    .unwrap();
    let empty_ui = empty_shell.window();
    empty_ui.show().unwrap();
    empty_ui.invoke_page_action(Page::Timers.index() as i32);
    assert!(!empty_ui.get_arbitrations_schedule_available());
    assert_eq!(empty_ui.get_arbitrations_upcoming().row_count(), 0);
    assert_eq!(empty_ui.get_arbitrations_upcoming_page(), "—");
    assert!(
        ElementHandle::find_by_accessible_label(
            empty_ui,
            "Schedule unavailable. Expand Source & Coverage for source status."
        )
        .next()
        .is_some()
    );
    empty_runtime.shutdown();
}
