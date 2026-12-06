use std::rc::Rc;
use std::time::Duration;

use slint::Model;

use super::{State, view};
use view::Page;

pub(super) fn start(state: &Rc<State>) -> slint::Timer {
    let weak = Rc::downgrade(state);
    if let Some(ui) = state.ui.upgrade() {
        ui.on_timer_target_current(move |identity| {
            weak.upgrade().is_some_and(|state| {
                let snapshot = state.runtime.snapshot();
                let next = view::page(Page::Timers, &snapshot.slices, &state.context()).timer_next;
                !identity.is_empty() && next.identity == identity
            })
        });
    }
    let timer = slint::Timer::default();
    let weak = Rc::downgrade(state);
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_secs(1),
        move || {
            if let Some(state) = weak.upgrade()
                && let Some(ui) = state.ui.upgrade()
                && ui.get_page() == Page::Timers.index() as i32
                && !ui.get_arbitrations_open()
            {
                let data = view::page(Page::Timers, &state.slices.borrow(), &state.context());
                state.pages.set_row_data(Page::Timers.index(), data);
            }
        },
    );
    timer
}
