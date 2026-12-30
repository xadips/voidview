//! One-shot reminders for displayed public activities during the running session.
use std::rc::Rc;

use slint::Model;

use super::{State, view};

#[derive(Clone, Debug, Eq, PartialEq)]
struct Reminder {
    identity: String,
    due_ms: i64,
    label: String,
}

#[derive(Default)]
pub(super) struct Reminders {
    timers: Vec<Reminder>,
    arbitrations: Vec<Reminder>,
}

fn now_ms() -> i64 {
    i64::try_from(platform::unix_now().unwrap_or(0))
        .unwrap_or(i64::MAX / 1_000)
        .saturating_mul(1_000)
}

fn timer_target(state: &State, now: i64, identity: &str) -> Option<Reminder> {
    let snapshot = state.runtime.snapshot();
    let changes = view::timers::imminent::changes(
        snapshot.slices.worldstate.state.as_deref(),
        &snapshot.slices.arbitrations,
        now,
    );
    let target = view::timers::imminent::target(&changes, identity)?;
    Some(Reminder {
        identity: target.reminder_identity.to_string(),
        due_ms: target.due.parse().ok()?,
        label: target.label.to_string(),
    })
}

fn toggle_timer(reminders: &mut Reminders, target: Reminder) {
    if let Some(index) = reminders
        .timers
        .iter()
        .position(|entry| entry.identity == target.identity)
    {
        reminders.timers.remove(index);
    } else {
        reminders.timers.push(target);
    }
}

fn matching_rotation<'a>(
    schedule: &'a runtime::arbitrations::Schedule,
    identity: &str,
) -> Option<&'a runtime::arbitrations::Rotation> {
    let (start, node) = identity.split_once('|')?;
    let start = start.parse::<i64>().ok()?;
    let index = schedule
        .rotations
        .binary_search_by_key(&start, |rotation| rotation.start)
        .ok()?;
    let rotation = &schedule.rotations[index];
    (rotation.node == node).then_some(rotation)
}

fn arbitration_target(
    schedule: &runtime::arbitrations::Schedule,
    identity: &str,
) -> Option<Reminder> {
    let rotation = matching_rotation(schedule, identity)?;
    if super::arbitrations::rotation_identity(rotation) != identity {
        return None;
    }
    let node = runtime::worldstate::data::names::node_info(&rotation.node)
        .map_or_else(|| rotation.node.clone(), |info| info.value.clone());
    Some(Reminder {
        identity: identity.to_owned(),
        due_ms: rotation.start.saturating_mul(1_000),
        label: format!("Arbitration started at {node}"),
    })
}

fn update_ui(state: &State) {
    if let Some(ui) = state.ui.upgrade() {
        let reminders = state.reminders.borrow();
        if !ui
            .get_timer_reminders()
            .iter()
            .map(|value| value.to_string())
            .eq(reminders
                .timers
                .iter()
                .map(|target| target.identity.clone()))
        {
            ui.set_timer_reminders(slint::ModelRc::new(slint::VecModel::from(
                reminders
                    .timers
                    .iter()
                    .map(|target| target.identity.clone().into())
                    .collect::<Vec<_>>(),
            )));
        }
        if !ui
            .get_arbitration_reminders()
            .iter()
            .map(|value| value.to_string())
            .eq(reminders
                .arbitrations
                .iter()
                .map(|target| target.identity.clone()))
        {
            ui.set_arbitration_reminders(slint::ModelRc::new(slint::VecModel::from(
                reminders
                    .arbitrations
                    .iter()
                    .map(|target| target.identity.clone().into())
                    .collect::<Vec<_>>(),
            )));
        }
    }
}

pub(super) fn wire(state: &Rc<State>) {
    let Some(ui) = state.ui.upgrade() else { return };
    ui.set_reminder_available(true);
    let weak = Rc::downgrade(state);
    ui.on_setup_test_whisper_notification(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            deliver_whisper(&ui, "Test notification from Voidview");
        }
    });
    ui.on_timer_reminder_armed(|identities, identity| {
        identities.iter().any(|entry| entry == identity)
    });
    let weak = Rc::downgrade(state);
    ui.on_toggle_timer_event(move |identity| {
        if let Some(state) = weak.upgrade() {
            let now = now_ms();
            let target = timer_target(&state, now, identity.as_str());
            let mut reminders = state.reminders.borrow_mut();
            if let Some(index) = reminders
                .timers
                .iter()
                .position(|entry| entry.identity == identity.as_str())
            {
                let target = reminders.timers[index].clone();
                toggle_timer(&mut reminders, target);
            } else if let Some(target) = target.filter(|entry| entry.due_ms > now) {
                toggle_timer(&mut reminders, target);
            } else if let Some(ui) = state.ui.upgrade() {
                ui.set_reminder_message("The event changed. Check its current time.".into());
            }
            drop(reminders);
            update_ui(&state);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_toggle_arbitration_reminder(move |identity| {
        if let Some(state) = weak.upgrade() {
            let now = now_ms();
            let mut reminders = state.reminders.borrow_mut();
            if let Some(index) = reminders
                .arbitrations
                .iter()
                .position(|target| target.identity == identity.as_str())
            {
                reminders.arbitrations.remove(index);
            } else if let Some(target) = state
                .runtime
                .snapshot()
                .slices
                .arbitrations
                .schedule
                .as_deref()
                .and_then(|schedule| arbitration_target(schedule, identity.as_str()))
                .filter(|target| target.due_ms > now)
            {
                reminders.arbitrations.push(target);
            } else if let Some(ui) = state.ui.upgrade() {
                ui.set_reminder_message(
                    "The Arbitration changed. Check its current schedule.".into(),
                );
            }
            drop(reminders);
            update_ui(&state);
        }
    });
}

fn advance_timers(
    reminders: &mut Reminders,
    changes: &[view::timers::imminent::Change],
    now: i64,
) -> (Vec<String>, bool) {
    let mut messages = Vec::new();
    let mut changed = false;
    reminders.timers.retain(|target| {
        if now >= target.due_ms {
            if now - target.due_ms <= 60_000 {
                messages.push(target.label.clone());
            }
            false
        } else if view::timers::imminent::has_identity(changes, &target.identity) {
            true
        } else {
            changed = true;
            false
        }
    });
    (messages, changed)
}

fn advance_arbitrations(
    reminders: &mut Reminders,
    schedule: Option<&runtime::arbitrations::Schedule>,
    now: i64,
) -> (Vec<String>, bool) {
    let mut messages = Vec::new();
    let mut changed = false;
    reminders.arbitrations.retain(|target| {
        if schedule
            .and_then(|schedule| matching_rotation(schedule, &target.identity))
            .is_none_or(|rotation| rotation.start.saturating_mul(1_000) != target.due_ms)
        {
            changed = true;
            false
        } else if now >= target.due_ms {
            if now - target.due_ms <= 60_000 {
                messages.push(target.label.clone());
            }
            false
        } else {
            true
        }
    });
    (messages, changed)
}

pub(super) fn tick(state: &State) {
    let now = now_ms();
    let reminders = state.reminders.borrow();
    if reminders.timers.is_empty() && reminders.arbitrations.is_empty() {
        return;
    }
    let snapshot = state.runtime.snapshot();
    let changes = view::timers::imminent::changes(
        snapshot.slices.worldstate.state.as_deref(),
        &snapshot.slices.arbitrations,
        now,
    );
    let schedule = snapshot.slices.arbitrations.schedule.as_deref();
    drop(reminders);
    let mut reminders = state.reminders.borrow_mut();
    let (mut messages, timer_changed) = advance_timers(&mut reminders, &changes, now);
    let (arbitration_messages, arbitration_changed) =
        advance_arbitrations(&mut reminders, schedule, now);
    messages.extend(arbitration_messages);
    drop(reminders);
    if let Some(ui) = state.ui.upgrade() {
        if timer_changed || arbitration_changed {
            ui.set_reminder_message("A reminder was cancelled because its event changed.".into());
        }
        let message = messages.join(" · ");
        if !message.is_empty() {
            let previous = ui.get_reminder_message();
            let banner = if previous.is_empty() {
                message.clone()
            } else {
                format!("{previous} · {message}")
            };
            ui.set_reminder_message(banner.into());
            #[cfg(windows)]
            {
                use slint::ComponentHandle;
                use slint::winit_030::{WinitWindowAccessor, winit::window::UserAttentionType};
                ui.window().with_winit_window(|window| {
                    window.request_user_attention(Some(UserAttentionType::Informational));
                });
            }
            ui.invoke_reminder_notification(message.into());
        }
    }
    update_ui(state);
}

/// Show a fresh content-free private-chat cue while its setting remains active.
pub(super) fn whisper(
    state: &State,
    ui: &crate::MainWindow,
    cue: Option<&runtime::overlay::WhisperCue>,
) {
    if let Some(cue) = cue {
        let previous = state.last_whisper.replace(cue.sequence);
        let current = state.runtime.snapshot();
        if cue.sequence != previous
            && state.setup_pending.get().is_none()
            && current.slices.setup.preferences.whisper_notifications
            && current.slices.setup.mode != runtime::access::AccessMode::Companion
            && cue
                .observed_at
                .is_some_and(|at| at.elapsed() <= std::time::Duration::from_secs(2))
        {
            deliver_whisper(ui, "Warframe opened a private chat");
        }
    }
}

fn deliver_whisper(ui: &crate::MainWindow, message: &str) {
    #[cfg(target_os = "linux")]
    if !ui.get_native_notification_available() {
        ui.set_reminder_message(message.into());
    }
    #[cfg(not(target_os = "linux"))]
    ui.set_reminder_message(message.into());
    #[cfg(windows)]
    {
        use slint::ComponentHandle;
        use slint::winit_030::{WinitWindowAccessor, winit::window::UserAttentionType};
        ui.window().with_winit_window(|window| {
            window.request_user_attention(Some(UserAttentionType::Informational));
        });
    }
    ui.invoke_reminder_notification(message.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click_test_button(ui: &crate::MainWindow) -> i_slint_backend_testing::ElementHandle {
        use i_slint_backend_testing::ElementHandle;
        use slint::ComponentHandle;

        for _ in 0..20 {
            if let Some(button) =
                ElementHandle::find_by_accessible_label(ui, "Test notification").next()
                && button.absolute_position().y >= 40.0
                && button.absolute_position().y + button.size().height <= 560.0
            {
                break;
            }
            ui.window()
                .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                    position: slint::LogicalPosition::new(500.0, 300.0),
                    delta_x: 0.0,
                    delta_y: -120.0,
                });
            ui.window().take_snapshot().unwrap();
        }
        let button = ElementHandle::find_by_accessible_label(ui, "Test notification")
            .next()
            .expect("test button should become visible while scrolling");
        let position = button.absolute_position();
        let size = button.size();
        assert!(position.y >= 40.0 && position.y + size.height <= 560.0);
        assert!(position.x >= 0.0 && position.x + size.width <= 900.0);
        let position = slint::LogicalPosition::new(
            position.x + size.width / 2.0,
            position.y + size.height / 2.0,
        );
        for event in [
            slint::platform::WindowEvent::PointerMoved { position },
            slint::platform::WindowEvent::PointerPressed {
                position,
                button: slint::platform::PointerEventButton::Left,
            },
            slint::platform::WindowEvent::PointerReleased {
                position,
                button: slint::platform::PointerEventButton::Left,
            },
        ] {
            ui.window().dispatch_event(event);
        }
        button
    }

    #[test]
    fn whisper_test_button_and_real_cue_share_delivery() {
        use crate::shell::{Shell, ShellOptions};
        use crate::view::Page;
        use runtime::access::{AccessIntent, AccessMode, PersistedSetup, Preferences};
        use runtime::fake::FakeBackend;
        use runtime::{Runtime, SliceId};
        use slint::ComponentHandle;
        use std::cell::RefCell;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        crate::test_support::set_headless_platform(false);
        let fake = Arc::new(FakeBackend::new().with_setup(PersistedSetup {
            mode: AccessMode::Overlay,
            preferences: Preferences::default(),
        }));
        let runtime = Runtime::start(fake.backends()).unwrap();
        let shell = Shell::new(
            runtime.clone(),
            ShellOptions {
                page: Page::Setup,
                ..Default::default()
            },
        )
        .unwrap();
        let ui = shell.window();
        ui.show().unwrap();
        ui.window().set_size(slint::LogicalSize::new(900.0, 560.0));
        ui.window().take_snapshot().unwrap();
        let messages = Rc::new(RefCell::new(Vec::<String>::new()));
        let delivered = messages.clone();
        ui.on_reminder_notification(move |message| {
            delivered.borrow_mut().push(message.to_string())
        });
        let wait = |condition: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !condition() {
                shell.pump();
                assert!(Instant::now() < deadline, "timed out waiting for fixture");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        wait(&|| !fake.monitor_sinks().is_empty());
        let button = click_test_button(ui);
        assert_eq!(&*messages.borrow(), &["Test notification from Voidview"]);
        assert_eq!(ui.get_reminder_message(), "Test notification from Voidview");
        assert!(
            !runtime
                .snapshot()
                .slices
                .setup
                .preferences
                .whisper_notifications
        );

        let sink = fake.monitor_sinks().pop().unwrap();
        let observe = || runtime::Observation::WhisperTab {
            at: runtime::LogStamp {
                observed_at: Some(Instant::now()),
                ..Default::default()
            },
        };
        let before = runtime.snapshot().epoch(SliceId::Whisper);
        assert!(sink.send(observe()));
        assert!(sink.send(runtime::Observation::LogMonitor(
            runtime::BackendHealth::new(runtime::HealthState::Ready, "fixture")
        )));
        wait(&|| runtime.snapshot().slices.health.log_monitor.message == "fixture");
        shell.pump();
        assert_eq!(runtime.snapshot().epoch(SliceId::Whisper), before);
        assert_eq!(messages.borrow().len(), 1);

        runtime.dispatch(AccessIntent::SetWhisperNotifications(true));
        wait(&|| {
            runtime
                .snapshot()
                .slices
                .setup
                .preferences
                .whisper_notifications
        });
        assert!(sink.send(observe()));
        wait(&|| messages.borrow().len() == 2);
        assert_eq!(messages.borrow()[1], "Warframe opened a private chat");

        runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
        wait(&|| runtime.snapshot().slices.setup.mode == AccessMode::Companion);
        let cue = runtime::overlay::WhisperCue {
            sequence: 10_000,
            observed_at: Some(Instant::now()),
        };
        whisper(&shell.state, ui, Some(&cue));
        assert_eq!(messages.borrow().len(), 2);
        button.invoke_accessible_default_action();
        assert_eq!(messages.borrow().len(), 3);
        assert!(
            runtime
                .snapshot()
                .slices
                .setup
                .preferences
                .whisper_notifications
        );
    }

    #[test]
    fn independent_cycle_reminders_cancel_and_deliver_once() {
        let now = 1_794_941_225_000;
        let world = runtime::worldstate::data::Worldstate {
            bounty_end_ms: Some(now + 3_600_000),
            ..Default::default()
        };
        let arbitration = runtime::arbitrations::ArbitrationSlice::default();
        let changes = view::timers::imminent::changes(Some(&world), &arbitration, now);
        let mut reminders = Reminders::default();
        for row in [1, 3] {
            let identity = view::timers::imminent::identity_for(
                &changes,
                crate::TimerSection::Cycles,
                row,
                -1,
            );
            let projected = view::timers::imminent::target(&changes, &identity).unwrap();
            toggle_timer(
                &mut reminders,
                Reminder {
                    identity,
                    due_ms: projected.due.parse().unwrap(),
                    label: projected.label.to_string(),
                },
            );
        }
        assert_eq!(reminders.timers.len(), 2);
        let cancelled = reminders.timers[0].clone();
        toggle_timer(&mut reminders, cancelled.clone());
        assert_eq!(reminders.timers.len(), 1);
        toggle_timer(&mut reminders, cancelled);
        let due = reminders.timers[0].due_ms;
        assert_eq!(reminders.timers[1].due_ms, due);
        let (messages, changed) = advance_timers(&mut reminders, &[], due);
        assert!(!changed);
        assert_eq!(messages.len(), 2);
        assert!(messages.iter().any(|message| message.starts_with("Cetus")));
        assert!(
            messages
                .iter()
                .any(|message| message.starts_with("Cambion Drift"))
        );
        assert!(advance_timers(&mut reminders, &[], due).0.is_empty());
    }
    #[test]
    fn arbitration_reminders_advance_independently_and_reject_schedule_changes() {
        use runtime::arbitrations::{Rotation, Schedule};
        let schedule = Schedule {
            rotations: vec![
                Rotation {
                    start: 10,
                    node: "One".into(),
                },
                Rotation {
                    start: 20,
                    node: "Two".into(),
                },
                Rotation {
                    start: 30,
                    node: "Three".into(),
                },
            ],
            source: "fixture".into(),
        };
        let mut reminders = Reminders {
            arbitrations: ["10|One", "20|Two", "30|Three"]
                .into_iter()
                .map(|id| arbitration_target(&schedule, id).unwrap())
                .collect(),
            ..Default::default()
        };
        assert!(arbitration_target(&schedule, "20|Wrong").is_none());
        let (messages, changed) = advance_arbitrations(&mut reminders, Some(&schedule), 10_000);
        assert!(!changed);
        assert_eq!(messages, ["Arbitration started at One"]);
        assert_eq!(reminders.arbitrations.len(), 2);
        let mut updated = schedule.clone();
        updated.rotations[1].node = "Changed".into();
        let (messages, changed) = advance_arbitrations(&mut reminders, Some(&updated), 20_000);
        assert!(messages.is_empty());
        assert!(changed);
        assert_eq!(reminders.arbitrations.len(), 1);
        let (messages, changed) = advance_arbitrations(&mut reminders, Some(&updated), 100_001);
        assert!(messages.is_empty());
        assert!(!changed);
        assert!(reminders.arbitrations.is_empty());
    }
}
