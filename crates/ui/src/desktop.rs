use crate::{
    MainWindow,
    shell::{Shell, clear_desktop_credentials, request_minimize},
    view::Page,
};
use platform::desktop::{
    ActionReceiver, ActionSender,
    instance::Action,
    services::{Command, Services},
    tray::Tray,
};
use slint::ComponentHandle;
use std::cell::{Cell, RefCell};
use std::future::poll_fn;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::task::Poll;

pub fn run(
    shell: &Shell,
    sender: ActionSender,
    receiver: ActionReceiver,
) -> Result<(), slint::PlatformError> {
    let _desktop = Desktop::attach(shell, sender, receiver)?;
    shell.window().show()?;
    slint::run_event_loop_until_quit()
}

struct Desktop {
    _dispatch: Rc<RefCell<Dispatch>>,
    _tray: Option<Tray>,
}

impl Desktop {
    fn attach(
        shell: &Shell,
        sender: ActionSender,
        receiver: ActionReceiver,
    ) -> Result<Self, slint::PlatformError> {
        let tray = Tray::start(sender.clone(), build_info::BUILD_ID).ok();
        let available = tray
            .as_ref()
            .map(|tray| Arc::clone(&tray.available))
            .unwrap_or_default();
        let services = Services::start(sender).ok();
        let hyprland = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .any(|part| part.eq_ignore_ascii_case("hyprland"));
        let dispatch = Self::wire(shell, receiver, services, available, hyprland)?;
        Ok(Self {
            _dispatch: dispatch,
            _tray: tray,
        })
    }

    fn wire(
        shell: &Shell,
        receiver: ActionReceiver,
        services: Option<Services>,
        available: Arc<AtomicBool>,
        hyprland: bool,
    ) -> Result<Rc<RefCell<Dispatch>>, slint::PlatformError> {
        let hidden = Rc::new(Cell::new(false));
        let weak = shell.window().as_weak();
        let minimize_hidden = Rc::clone(&hidden);
        let minimize_available = Arc::clone(&available);
        shell.window().on_minimize_clicked(move || {
            if let Some(ui) = weak.upgrade() {
                if hyprland && minimize_available.load(Ordering::Acquire) {
                    if ui.hide().is_ok() {
                        minimize_hidden.set(true);
                    }
                } else {
                    request_minimize(&ui);
                }
            }
        });
        let weak = shell.window().as_weak();
        shell.window().on_close_clicked(move || {
            if let Some(ui) = weak.upgrade() {
                clear_desktop_credentials(&ui);
                let _ = ui.hide();
            }
            let _ = slint::quit_event_loop();
        });
        let weak = shell.window().as_weak();
        shell.window().window().on_close_requested(move || {
            if let Some(ui) = weak.upgrade() {
                clear_desktop_credentials(&ui);
            }
            let _ = slint::quit_event_loop();
            slint::CloseRequestResponse::HideWindow
        });
        let dispatch = Rc::new(RefCell::new(Dispatch { receiver, services }));
        // Desktop owns the receiver and services so they are dropped
        // synchronously even if the event loop exits with a wake pending.
        shell
            .window()
            .set_reminder_available(dispatch.borrow().services.is_some());
        shell
            .window()
            .set_native_notification_available(dispatch.borrow().services.is_some());
        let reminder_dispatch = Rc::downgrade(&dispatch);
        shell.window().on_reminder_notification(move |message| {
            if let Some(dispatch) = reminder_dispatch.upgrade() {
                dispatch
                    .borrow()
                    .send(Command::Reminder(message.to_string()));
            }
        });
        let state = Rc::downgrade(&dispatch);
        let weak = shell.window().as_weak();
        slint::spawn_local(poll_fn(move |cx| {
            let (Some(ui), Some(dispatch)) = (weak.upgrade(), state.upgrade()) else {
                return Poll::Ready(());
            };
            let mut dispatch = dispatch.borrow_mut();
            for _ in 0..16 {
                let action = match dispatch.receiver.poll_recv(cx) {
                    Poll::Ready(Some(action)) => action,
                    Poll::Ready(None) => return Poll::Ready(()),
                    Poll::Pending => return Poll::Pending,
                };
                // The tray queues Show on host loss. If the queue was full, an
                // already queued action provides the wake to recover the window.
                if hidden.get() && !available.load(Ordering::Acquire) {
                    let _ = ui.show();
                    hidden.set(false);
                }
                match action {
                    Action::Show => show(&ui, &hidden),
                    Action::Page(name) => {
                        if let Some(page) = Page::from_slug(&name) {
                            ui.set_page(page.index() as i32);
                        }
                        show(&ui, &hidden);
                    }
                    Action::Quit => {
                        dispatch.receiver.close();
                        clear_desktop_credentials(&ui);
                        let _ = ui.hide();
                        let _ = slint::quit_event_loop();
                        return Poll::Ready(());
                    }
                    Action::Notify => dispatch.send(Command::Notify),
                    Action::Shortcuts => dispatch.send(Command::BindShortcuts),
                }
            }
            // Yield to the event loop even when senders keep the queue full.
            cx.waker().wake_by_ref();
            Poll::Pending
        }))
        .map_err(|error| slint::PlatformError::OtherError(Box::new(error)))?;
        Ok(dispatch)
    }
}

struct Dispatch {
    receiver: ActionReceiver,
    services: Option<Services>,
}

impl Dispatch {
    fn send(&self, command: Command) {
        if let Some(services) = &self.services {
            services.send(command);
        }
    }
}

fn show(ui: &MainWindow, hidden: &Cell<bool>) {
    ui.window().set_minimized(false);
    let _ = ui.show();
    hidden.set(false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::ShellOptions;
    use platform::desktop::action_channel;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn inspect<T: Send + 'static>(
        window: slint::Weak<MainWindow>,
        f: impl FnOnce(&MainWindow) -> T + Send + 'static,
    ) -> T {
        let (sender, receiver) = mpsc::channel();
        slint::invoke_from_event_loop(move || {
            let _ = sender.send(f(&window.unwrap()));
        })
        .unwrap();
        receiver.recv_timeout(Duration::from_secs(30)).unwrap()
    }

    #[test]
    fn hidden_window_survives_and_recovers_after_host_loss() {
        i_slint_backend_testing::init_integration_test_with_system_time();
        let runtime =
            runtime::Runtime::start(Arc::new(runtime::fake::FakeBackend::new()).backends())
                .unwrap();
        let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
        shell.window().show().unwrap();
        let (sender, receiver) = action_channel(32);
        sender.try_send(Action::Page("relics".into())).unwrap();
        sender.try_send(Action::Page("timers".into())).unwrap();
        let available = Arc::new(AtomicBool::new(true));
        let _dispatch = Desktop::wire(&shell, receiver, None, available.clone(), true).unwrap();
        let weak = shell.window().as_weak();
        let driver = std::thread::spawn(move || {
            struct QuitOnUnwind;
            impl Drop for QuitOnUnwind {
                fn drop(&mut self) {
                    if std::thread::panicking() {
                        let _ = slint::quit_event_loop();
                    }
                }
            }
            let _guard = QuitOnUnwind;
            assert_eq!(
                inspect(weak.clone(), |ui| ui.get_page()),
                Page::Timers.index() as i32
            );
            inspect(weak.clone(), |ui| ui.invoke_minimize_clicked());
            assert!(!inspect(weak.clone(), |ui| ui.window().is_visible()));
            // Simulate host loss while the queue is full on the UI thread.
            let loss_sender = sender.clone();
            let loss_available = Arc::clone(&available);
            inspect(weak.clone(), move |_| {
                for _ in 0..32 {
                    loss_sender.try_send(Action::Notify).unwrap();
                }
                loss_available.store(false, Ordering::Release);
                assert!(loss_sender.try_send(Action::Show).is_err());
            });
            let deadline = Instant::now() + Duration::from_secs(30);
            while !inspect(weak.clone(), |ui| ui.window().is_visible()) || sender.capacity() != 32 {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(20));
            }
            inspect(weak.clone(), |ui| ui.window().set_minimized(true));
            sender.try_send(Action::Page("relics".into())).unwrap();
            while inspect(weak.clone(), |ui| ui.get_page()) != Page::Relics.index() as i32 {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(!inspect(weak.clone(), |ui| ui.window().is_minimized()));
            inspect(weak.clone(), |ui| ui.window().set_minimized(true));
            sender.try_send(Action::Show).unwrap();
            while inspect(weak.clone(), |ui| ui.window().is_minimized()) {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(20));
            }
            available.store(true, Ordering::Release);
            inspect(weak.clone(), |ui| ui.invoke_minimize_clicked());
            assert!(!inspect(weak.clone(), |ui| ui.window().is_visible()));
            sender.try_send(Action::Show).unwrap();
            while !inspect(weak.clone(), |ui| ui.window().is_visible()) {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(20));
            }
            sender.try_send(Action::Quit).unwrap();
        });
        slint::run_event_loop_until_quit().unwrap();
        driver.join().unwrap();
        runtime.shutdown();
    }
}
