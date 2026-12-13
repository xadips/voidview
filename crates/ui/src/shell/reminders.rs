//! One-shot reminders for displayed public activities during the running session.
use std::rc::Rc;

use slint::Model;

use super::{State, view};
use crate::view::Page;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Reminder {
    identity: String,
    due_ms: i64,
    label: String,
}

#[derive(Default)]
pub(super) struct Reminders {
    timers: Vec<Reminder>,
    quick: Option<String>,
    arbitration: Option<Reminder>,
}

impl Reminders {
    fn toggle(slot: &mut Option<Reminder>, candidate: Option<Reminder>, now: i64) {
        if *slot == candidate && slot.is_some() {
            *slot = None;
        } else {
            *slot = candidate.filter(|target| target.due_ms > now);
        }
    }

    fn advance(
        slot: &mut Option<Reminder>,
        current: Option<&Reminder>,
        now: i64,
    ) -> Option<String> {
        let target = slot.as_ref()?;
        if now < target.due_ms {
            if current != Some(target) {
                *slot = None;
            }
            return None;
        }
        // Avoid surprising notifications after a suspended machine resumes much later.
        let message = (now - target.due_ms <= 60_000).then(|| target.label.clone());
        *slot = None;
        message
    }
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
        if reminders.quick.as_deref() == Some(&target.identity) {
            reminders.quick = None;
        }
    } else {
        reminders.timers.push(target);
    }
}

fn arbitration_target(state: &State, now: i64) -> Option<Reminder> {
    let snapshot = state.runtime.snapshot();
    let schedule = snapshot.slices.arbitrations.schedule.as_ref()?;
    let rotation = super::arbitrations::next_rotation(schedule, now.div_euclid(1_000))?;
    let node = runtime::worldstate::data::names::node_info(&rotation.node)
        .map_or_else(|| rotation.node.clone(), |info| info.value.clone());
    Some(Reminder {
        identity: super::arbitrations::rotation_identity(rotation),
        due_ms: rotation.start.saturating_mul(1_000),
        label: format!("Arbitration started at {node}"),
    })
}

fn update_ui(state: &State) {
    if let Some(ui) = state.ui.upgrade() {
        let reminders = state.reminders.borrow();
        let displayed = state.pages.row_data(Page::Timers.index());
        let identity = reminders.quick.as_deref().or_else(|| {
            displayed
                .as_ref()
                .map(|page| page.timer_next.reminder_identity.as_str())
        });
        let quick = identity.and_then(|identity| {
            reminders
                .timers
                .iter()
                .find(|target| target.identity == identity)
        });
        ui.set_timer_reminder_active(quick.is_some());
        ui.set_timer_reminder_label(quick.map_or("", |target| target.label.as_str()).into());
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
        ui.set_arbitration_reminder_active(reminders.arbitration.is_some());
    }
}

pub(super) fn wire(state: &Rc<State>) {
    let Some(ui) = state.ui.upgrade() else { return };
    ui.set_reminder_available(true);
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
    ui.on_toggle_timer_reminder(move || {
        if let Some(state) = weak.upgrade() {
            let now = now_ms();
            let displayed = state.pages.row_data(Page::Timers.index());
            let mut reminders = state.reminders.borrow_mut();
            if let Some(identity) = reminders.quick.take() {
                reminders
                    .timers
                    .retain(|target| target.identity != identity);
            } else if let Some(identity) = displayed
                .as_ref()
                .map(|page| page.timer_next.reminder_identity.as_str())
                && let Some(target) =
                    timer_target(&state, now, identity).filter(|target| target.due_ms > now)
            {
                if reminders
                    .timers
                    .iter()
                    .any(|entry| entry.identity == target.identity)
                {
                    toggle_timer(&mut reminders, target);
                } else {
                    reminders.timers.push(target);
                    reminders.quick = Some(identity.to_owned());
                }
            }
            drop(reminders);
            update_ui(&state);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_toggle_arbitration_reminder(move || {
        if let Some(state) = weak.upgrade() {
            let now = now_ms();
            let mut reminders = state.reminders.borrow_mut();
            if reminders.arbitration.is_some() {
                reminders.arbitration = None;
            } else {
                let displayed = state
                    .ui
                    .upgrade()
                    .map(|ui| ui.get_arbitrations_next_identity());
                let target = arbitration_target(&state, now).filter(|target| {
                    displayed
                        .as_ref()
                        .is_some_and(|identity| identity.as_str() == target.identity)
                });
                if target.is_none()
                    && let Some(ui) = state.ui.upgrade()
                {
                    ui.set_reminder_message(
                        "The next Arbitration changed. Check the new rotation.".into(),
                    );
                }
                Reminders::toggle(&mut reminders.arbitration, target, now);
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
    if let Some(identity) = &reminders.quick
        && !reminders
            .timers
            .iter()
            .any(|target| &target.identity == identity)
    {
        reminders.quick = None;
    }
    (messages, changed)
}

pub(super) fn tick(state: &State) {
    let now = now_ms();
    let reminders = state.reminders.borrow();
    if reminders.timers.is_empty() && reminders.arbitration.is_none() {
        return;
    }
    let snapshot = state.runtime.snapshot();
    let changes = view::timers::imminent::changes(
        snapshot.slices.worldstate.state.as_deref(),
        &snapshot.slices.arbitrations,
        now,
    );
    let arbitration = reminders
        .arbitration
        .as_ref()
        .and_then(|_| arbitration_target(state, now));
    let arbitration_changed = reminders
        .arbitration
        .as_ref()
        .is_some_and(|target| now < target.due_ms && arbitration.as_ref() != Some(target));
    drop(reminders);
    let mut reminders = state.reminders.borrow_mut();
    let (mut messages, timer_changed) = advance_timers(&mut reminders, &changes, now);
    if let Some(message) = Reminders::advance(&mut reminders.arbitration, arbitration.as_ref(), now)
    {
        messages.push(message);
    }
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
            let message = "Warframe opened a private chat";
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event() -> Reminder {
        Reminder {
            identity: "one".into(),
            due_ms: 10_000,
            label: "Event starts".into(),
        }
    }

    #[test]
    fn toggles_cancels_and_fires_once() {
        let mut slot = None;
        Reminders::toggle(&mut slot, Some(event()), 5_000);
        assert_eq!(Reminders::advance(&mut slot, Some(&event()), 9_999), None);
        assert_eq!(
            Reminders::advance(&mut slot, None, 10_000),
            Some("Event starts".into())
        );
        assert_eq!(Reminders::advance(&mut slot, None, 10_001), None);
        Reminders::toggle(&mut slot, Some(event()), 5_000);
        Reminders::toggle(&mut slot, Some(event()), 5_000);
        assert!(slot.is_none());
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
        reminders.quick = Some(reminders.timers[0].identity.clone());
        let (messages, changed) = advance_timers(&mut reminders, &[], due);
        assert!(!changed);
        assert_eq!(messages.len(), 2);
        assert!(messages.iter().any(|message| message.starts_with("Cetus")));
        assert!(
            messages
                .iter()
                .any(|message| message.starts_with("Cambion Drift"))
        );
        assert!(reminders.quick.is_none());
        assert!(advance_timers(&mut reminders, &[], due).0.is_empty());
    }

    #[test]
    fn discards_changed_and_stale_events() {
        let mut slot = Some(event());
        assert_eq!(Reminders::advance(&mut slot, None, 5_000), None);
        assert!(slot.is_none());
        slot = Some(event());
        assert_eq!(Reminders::advance(&mut slot, None, 70_001), None);
        assert!(slot.is_none());
    }
}
