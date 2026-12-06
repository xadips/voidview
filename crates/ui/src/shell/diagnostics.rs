use std::rc::Rc;

use super::State;
use crate::MainWindow;
use crate::view::{ModelCheck, Page};

impl State {
    pub(super) fn renderer_text(&self) -> String {
        let Some(selection) = &self.selection else {
            return "not reported".into();
        };
        let mut text = selection.selected.label().to_owned();
        if let Some(api) = self.graphics_api.borrow().as_deref() {
            text.push_str(&format!(" [{api}]"));
        }
        if let Some(reason) = &selection.fallback {
            text.push_str(&format!(" (fallback: {reason})"));
        }
        text
    }

    pub(super) fn recheck_models(&self) {
        if matches!(*self.models.borrow(), ModelCheck::Checking) {
            return;
        }
        let Some(paths) = self.paths.clone() else {
            *self.models.borrow_mut() = ModelCheck::Unavailable("App paths are unavailable".into());
            self.refresh_ages();
            return;
        };
        *self.models.borrow_mut() = ModelCheck::Checking;
        self.refresh_ages();
        let weak = self.ui.clone();
        let spawned = std::thread::Builder::new()
            .name("model-check".into())
            .spawn(move || {
                let result = backends::check_reward_models(&paths);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        match result {
                            Ok(()) => ui.invoke_models_finished(true, "".into()),
                            Err(error) => {
                                ui.invoke_models_finished(false, error.to_string().into())
                            }
                        }
                    }
                });
            });
        if let Err(error) = spawned {
            *self.models.borrow_mut() =
                ModelCheck::Unavailable(format!("could not start model check: {error}"));
            self.refresh_ages();
        }
    }

    pub(super) fn collect_report(&self) {
        if self.report_busy.get() {
            return;
        }
        let Some(paths) = self.paths.clone() else {
            *self.report_result.borrow_mut() = "Failed: app data directory is unavailable".into();
            self.refresh_ages();
            return;
        };
        let report = crate::report::Report::collect(
            &self.slices.borrow(),
            self.models.borrow().report_status(),
            self.selection.as_ref().map(|selection| selection.selected),
        );
        self.report_busy.set(true);
        *self.report_result.borrow_mut() = "Collecting…".into();
        self.refresh_ages();
        let weak = self.ui.clone();
        let spawned = std::thread::Builder::new()
            .name("collect-report".into())
            .spawn(move || {
                let result = crate::report::write(&paths.data, &report);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        match result {
                            Ok(path) => {
                                ui.invoke_report_finished(true, path.display().to_string().into())
                            }
                            Err(error) => {
                                ui.invoke_report_finished(false, error.to_string().into())
                            }
                        }
                    }
                });
            });
        if let Err(error) = spawned {
            self.report_busy.set(false);
            *self.report_result.borrow_mut() =
                format!("Failed to start report collection: {error}");
            self.refresh_ages();
        }
    }
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.on_page_secondary_action(move |index| {
        if let Some(state) = weak.upgrade()
            && usize::try_from(index).ok().and_then(Page::from_index) == Some(Page::Diagnostics)
        {
            state.recheck_models();
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_models_finished(move |ok, detail| {
        if let Some(state) = weak.upgrade() {
            *state.models.borrow_mut() = if ok {
                ModelCheck::Ready
            } else {
                ModelCheck::Unavailable(detail.to_string())
            };
            state.refresh_ages();
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_report_finished(move |ok, detail| {
        if let Some(state) = weak.upgrade() {
            state.report_busy.set(false);
            *state.report_result.borrow_mut() = if ok {
                format!("Saved to {detail}")
            } else {
                format!("Failed: {detail}")
            };
            state.refresh_ages();
        }
    });
}
