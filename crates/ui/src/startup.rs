use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, Timer, TimerMode};

use crate::shell::Shell;

pub fn start(shell: &Rc<Shell>) -> Rc<Timer> {
    let ui = shell.window();
    ui.set_startup_loading(true);
    let weak_shell = Rc::downgrade(shell);
    let weak_ui = ui.as_weak();
    let timer = Rc::new(Timer::default());
    let weak_timer = Rc::downgrade(&timer);
    timer.start(TimerMode::Repeated, Duration::from_millis(50), move || {
        let (Some(shell), Some(ui)) = (weak_shell.upgrade(), weak_ui.upgrade()) else {
            return;
        };
        let (done, total) = shell.startup_progress();
        let progress = if total == 0 {
            1.0
        } else {
            done.min(total) as f32 / total as f32
        };
        ui.set_startup_progress(progress);
        ui.set_startup_status("Preparing pages and images".into());
        if done >= total {
            ui.set_startup_loading(false);
            if let Some(timer) = weak_timer.upgrade() {
                timer.stop();
            }
        }
    });
    timer
}
