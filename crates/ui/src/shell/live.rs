use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::SystemTime;

use slint::{ComponentHandle, Model, ModelRc, VecModel};

use super::State;
use crate::livecheck::{
    CheckKind, CheckStatus, DisplayInfo, LiveResult, Recorder, ReflowReading, RendererReport,
    SessionInfo,
};
use crate::renderer::Selection;
use crate::view::Page;
use crate::{CheckItem, MainWindow};

#[derive(Clone, Debug)]
pub struct LiveCheckOptions {
    pub kind: CheckKind,
    pub result_path: PathBuf,
    pub fake_session: bool,
}

pub(super) struct LiveState {
    options: LiveCheckOptions,
    pub(super) recorder: RefCell<Recorder>,
    checks: Rc<VecModel<CheckItem>>,
    long_text: Cell<bool>,
}

impl State {
    fn display_info(&self, ui: &MainWindow) -> DisplayInfo {
        let size = ui.window().size();
        DisplayInfo {
            scale_factor: Some(self.scale.get()),
            scale_factors_seen: Vec::new(),
            physical_size: Some([size.width, size.height]),
        }
    }

    pub(super) fn refresh_live(&self, ui: &MainWindow) {
        let Some(live) = &self.live else { return };
        let session = SessionInfo::from_env();
        let size = ui.window().size();
        let text = format!(
            "RENDERER {} · SCALE {:.2} · {}×{} PX · {}{}",
            self.renderer_text().to_uppercase(),
            self.scale.get(),
            size.width,
            size.height,
            if session.wayland {
                "WAYLAND"
            } else if session.x11 {
                "X11"
            } else {
                "NO DISPLAY ENV"
            },
            session
                .desktop
                .map(|desktop| format!(" {}", desktop.to_uppercase()))
                .unwrap_or_default()
        );
        if ui.get_live_environment().as_str() != text {
            ui.set_live_environment(text.into());
        }
        ui.set_live_result(
            format!(
                "Written when the window closes, and by SAVE RESULT NOW, to {}",
                live.options.result_path.display()
            )
            .into(),
        );
    }

    pub(super) fn live_result(&self, ui: &MainWindow) -> Option<LiveResult> {
        let live = self.live.as_ref()?;
        let selection = self.selection.clone().unwrap_or(Selection {
            requested: None,
            selected: crate::renderer::Renderer::Software,
            fallback: None,
        });
        let renderer = RendererReport::new(
            &selection,
            self.notifier.get(),
            self.graphics_api.borrow().clone(),
        );
        Some(live.recorder.borrow().finish(
            SystemTime::now(),
            live.options.fake_session,
            renderer,
            self.display_info(ui),
        ))
    }

    pub(super) fn save_live_result(&self, ui: &MainWindow) -> Option<std::io::Result<PathBuf>> {
        let live = self.live.as_ref()?;
        let result = self.live_result(ui)?;
        let path = live.options.result_path.clone();
        Some(crate::livecheck::write_result(&path, &result).map(|()| path))
    }
}

pub(super) fn init(ui: &MainWindow, opts: Option<LiveCheckOptions>) -> Option<LiveState> {
    let live = opts.map(|options| {
        let kind = options.kind;
        let checks = Rc::new(VecModel::from(
            options
                .kind
                .checks()
                .iter()
                .map(|check| CheckItem {
                    id: check.id.into(),
                    title: check.title.into(),
                    hint: check.hint.into(),
                    status: CheckStatus::Untested.to_ui(),
                })
                .collect::<Vec<_>>(),
        ));
        ui.set_live_check(true);
        ui.set_live_title(options.kind.title().into());
        ui.set_live_intro(options.kind.intro().into());
        ui.set_live_probes(options.kind.has_probes());
        ui.set_checks(ModelRc::from(Rc::clone(&checks)));
        LiveState {
            options,
            recorder: RefCell::new(Recorder::for_kind(kind)),
            checks,
            long_text: Cell::new(false),
        }
    });
    if live
        .as_ref()
        .is_some_and(|state| !matches!(state.options.kind, CheckKind::Market | CheckKind::Selling))
    {
        ui.set_page(Page::ALL.len() as i32);
    }
    live
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    if state.live.is_none() {
        return;
    }
    let weak = Rc::downgrade(state);
    ui.on_check_status(move |row, status| {
        let Some(state) = weak.upgrade() else { return };
        let (Some(live), Ok(row)) = (&state.live, usize::try_from(row)) else {
            return;
        };
        let status = CheckStatus::from_ui(status);
        live.recorder.borrow_mut().set_status(row, status);
        if let Some(mut item) = live.checks.row_data(row) {
            item.status = status.to_ui();
            live.checks.set_row_data(row, item);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_check_notes(move |row, text| {
        let Some(state) = weak.upgrade() else { return };
        if let (Some(live), Ok(row)) = (&state.live, usize::try_from(row)) {
            live.recorder.borrow_mut().set_notes(row, &text);
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_toggle_reflow(move || {
        let Some(state) = weak.upgrade() else { return };
        let (Some(live), Some(ui)) = (&state.live, state.ui.upgrade()) else {
            return;
        };
        let long = !live.long_text.get();
        live.long_text.set(long);
        live.recorder.borrow_mut().toggles += 1;
        ui.set_reflow_long(long);
    });
    let weak = Rc::downgrade(state);
    ui.on_reflow_measured(move |long, height, gap| {
        let Some(state) = weak.upgrade() else { return };
        let Some(live) = &state.live else { return };
        let scale = state.scale.get();
        live.recorder.borrow_mut().note_reading(ReflowReading {
            long_text: long,
            height,
            gap,
            scale,
        });
        if let Some(ui) = state.ui.upgrade() {
            ui.set_live_reflow(
                format!(
                    "LAST LAYOUT: {} TEXT, HEIGHT {height:.2} PX, GAP TO THE BAR {gap:.2} PX (EXPECT 4.00), SCALE {scale:.2}",
                    if long { "LONG" } else { "SHORT" }
                )
                .into(),
            );
        }
    });
    let weak = Rc::downgrade(state);
    ui.on_save_result(move || {
        let Some(state) = weak.upgrade() else { return };
        let Some(ui) = state.ui.upgrade() else { return };
        let text = match state.save_live_result(&ui) {
            Some(Ok(path)) => format!("Saved to {}; saved again on close.", path.display()),
            Some(Err(error)) => format!("Saving failed: {error}"),
            None => return,
        };
        ui.set_live_result(text.into());
    });
}
