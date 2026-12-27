//! History transfer workflow. The picker supplies paths and the runtime owns file operations.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use runtime::access::AccessMode;
use runtime::data::{DataIntent, ImportReport, MergeCounts, ProfileMode};
use runtime::{IntentId, Outcome, SliceId, Slices};
use slint::{ComponentHandle, ModelRc, VecModel};

use super::super::State;
use crate::file_picker::{NativePicker, Picker, Request};
use crate::{DataImportRow, DataModel, MainWindow};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Import,
    Export { json: bool, partners: bool },
}

#[derive(Default)]
pub(in crate::shell) struct TransferState {
    serial: Cell<u64>,
    pending: Cell<Option<IntentId>>,
    preview: Cell<Option<IntentId>>,
    manual: Cell<Option<Action>>,
    picking: Cell<bool>,
    generation: Cell<u64>,
    mode: Cell<ProfileMode>,
    full: Cell<bool>,
}

fn allowed(state: &State) -> bool {
    super::profile_current(state, false)
}

fn action_allowed(state: &State, action: Action) -> bool {
    super::profile_current(state, matches!(action, Action::Import))
}

fn counts(name: &str, value: MergeCounts) -> String {
    format!(
        "{name}: {} added, {} updated, {} already present, {} not kept, {} existing removed",
        value.added, value.updated, value.already_present, value.not_kept, value.evicted
    )
}

fn report(value: ImportReport) -> String {
    [
        counts("Trades", value.trades),
        counts("Relics", value.relics),
        counts("Balances", value.balances),
    ]
    .join("\n")
}

fn preview_rows(value: ImportReport) -> ModelRc<DataImportRow> {
    ModelRc::new(VecModel::from(
        [
            ("Trades", value.trades),
            ("Relics", value.relics),
            ("Balances", value.balances),
        ]
        .into_iter()
        .map(|(name, counts)| DataImportRow {
            name: name.into(),
            added: counts.added.to_string().into(),
            updated: counts.updated.to_string().into(),
            present: counts.already_present.to_string().into(),
            not_kept: counts.not_kept.to_string().into(),
            evicted: counts.evicted.to_string().into(),
        })
        .collect::<Vec<_>>(),
    ))
}

fn clear_ui(ui: &MainWindow) {
    let model = ui.global::<DataModel>();
    model.set_transfer_busy(false);
    model.set_transfer_manual(false);
    model.set_transfer_manual_available(false);
    model.set_transfer_path("".into());
    model.set_transfer_has_preview(false);
    model.set_transfer_preview_rows(ModelRc::default());
}

pub(in crate::shell) fn refresh(state: &State, ui: &MainWindow, slices: &Slices) {
    let profile = &slices.data.profile;
    let full = slices.setup.mode == AccessMode::Full;
    if state.data_transfer.full.replace(full) != full
        || state.data_transfer.generation.get() != profile.generation
        || state.data_transfer.mode.get() != profile.mode
    {
        state.data_transfer.generation.set(profile.generation);
        state.data_transfer.mode.set(profile.mode);
        let model = ui.global::<DataModel>();
        model.set_profile_revision(model.get_profile_revision().wrapping_add(1));
        *state.market.borrow_mut() = Default::default();
        *state.composer.borrow_mut() = Default::default();
        *state.public_listings.borrow_mut() = None;
        ui.set_public_listings_open(false);
        ui.set_public_listings_price("".into());
        ui.set_public_listings_quantity("".into());
        ui.set_market_order_price("".into());
        ui.set_market_order_quantity("".into());
        model.set_query("".into());
        model.set_show_partners(false);
        model.set_feedback("".into());
        state.intents.borrow_mut().retain(|_, label| {
            !matches!(
                *label,
                "DATA RECORD"
                    | "DATA TRADE"
                    | "DATA PREVIEW"
                    | "DATA CONFIRM"
                    | "DATA CANCEL"
                    | "DATA EXPORT"
            )
        });
        state
            .data_transfer
            .serial
            .set(state.data_transfer.serial.get().wrapping_add(1));
        state.data_transfer.pending.set(None);
        state.data_transfer.preview.set(None);
        state.data_transfer.manual.set(None);
        state.data_transfer.picking.set(false);
        clear_ui(ui);
    }
    if !full {
        return;
    }
    if let Some(preview) = slices.data.preview
        && state.data_transfer.preview.get() == Some(preview.intent)
    {
        let model = ui.global::<DataModel>();
        model.set_transfer_preview_rows(preview_rows(preview.report));
        model.set_transfer_has_preview(true);
    }
}

fn launch(state: &Rc<State>, action: Action) {
    launch_with_picker(state, action, &NativePicker);
}

fn launch_with_picker(state: &Rc<State>, action: Action, picker: &'static dyn Picker) {
    let Some(ui) = state.ui.upgrade() else { return };
    let model = ui.global::<DataModel>();
    if !action_allowed(state, action)
        || state.data_transfer.pending.get().is_some()
        || state.data_transfer.picking.get()
        || state.data_transfer.preview.get().is_some()
    {
        return;
    }
    state.data_transfer.manual.set(None);
    model.set_transfer_manual(false);
    model.set_transfer_manual_available(false);
    model.set_transfer_path("".into());
    model.set_feedback("".into());
    let request = match action {
        Action::Import => {
            Request::open("Import history").filter("Voidview history JSON", &["json"])
        }
        Action::Export { json: true, .. } => {
            Request::save("Export history", "voidview-history.json").filter("JSON", &["json"])
        }
        Action::Export { json: false, .. } => {
            Request::save("Export trades", "voidview-trades.csv").filter("CSV", &["csv"])
        }
    };
    let serial = state.data_transfer.serial.get().wrapping_add(1);
    state.data_transfer.serial.set(serial);
    state.data_transfer.picking.set(true);
    model.set_transfer_busy(true);
    let epoch = state.epochs.get().get(SliceId::Setup);
    let generation = state.slices.borrow().data.profile.generation;
    let weak = Rc::downgrade(state);
    let spawned = slint::spawn_local(async move {
        let selection = picker.pick(ui.window(), request).await;
        let Some(state) = weak.upgrade() else { return };
        complete_selection(&state, &ui, action, serial, epoch, generation, selection);
    });
    if spawned.is_err() {
        state.data_transfer.picking.set(false);
        if let Some(ui) = state.ui.upgrade() {
            ui.global::<DataModel>().set_transfer_busy(false);
            manual(
                state,
                &ui,
                action,
                "File selection is unavailable. Enter a path or cancel.",
            );
        }
    }
}

fn complete_selection(
    state: &State,
    ui: &MainWindow,
    action: Action,
    serial: u64,
    epoch: u64,
    generation: u64,
    selection: crate::file_picker::Selection,
) {
    if state.data_transfer.serial.get() != serial {
        return;
    }
    state.data_transfer.picking.set(false);
    let model = ui.global::<DataModel>();
    model.set_transfer_busy(false);
    if !action_allowed(state, action)
        || generation != state.slices.borrow().data.profile.generation
        || epoch != state.epochs.get().get(SliceId::Setup)
    {
        model.set_feedback("Access changed while choosing a file. Try again.".into());
        return;
    }
    match selection {
        Ok(Some(path)) => submit(state, ui, action, path),
        Ok(None) => {
            state.data_transfer.manual.set(Some(action));
            model.set_transfer_manual_available(true);
            model.set_feedback("File selection closed.".into());
        }
        Err(_) => manual(
            state,
            ui,
            action,
            "File selection is unavailable. Enter a path or cancel.",
        ),
    }
}

/// Recover only when a published slice proves the operation finished. An export without a
/// corresponding result remains busy, because it may still be writing a file.
pub(in crate::shell) fn outcomes_missed(state: &State) {
    let Some(id) = state.data_transfer.pending.get() else {
        return;
    };
    let label = state.intents.borrow().get(&id).copied();
    let snapshot = state.runtime.snapshot();
    let completed = match label {
        Some("DATA PREVIEW") => snapshot.slices.data.preview.is_some_and(|p| p.intent == id),
        Some("DATA CONFIRM") => snapshot
            .slices
            .data
            .last_import
            .is_some_and(|p| p.intent == id),
        _ => false,
    };
    if completed {
        outcome(state, id, label.unwrap_or_default(), &Outcome::Done);
        state.intents.borrow_mut().remove(&id);
    } else if let Some(ui) = state.ui.upgrade() {
        ui.global::<DataModel>().set_feedback(
            "The transfer status was missed. Wait for it to finish or restart Voidview before retrying.".into(),
        );
    }
}

fn manual(state: &State, ui: &MainWindow, action: Action, message: &str) {
    state.data_transfer.manual.set(Some(action));
    let model = ui.global::<DataModel>();
    model.set_transfer_manual(true);
    model.set_transfer_manual_available(false);
    model.set_transfer_manual_description(
        match action {
            Action::Import => "Import JSON history",
            Action::Export {
                json: true,
                partners: true,
            } => "Export JSON history including partners",
            Action::Export {
                json: false,
                partners: true,
            } => "Export CSV trades including partners",
            Action::Export {
                json: true,
                partners: false,
            } => "Export JSON history without partners",
            Action::Export {
                json: false,
                partners: false,
            } => "Export CSV trades without partners",
        }
        .into(),
    );
    model.set_feedback(message.into());
}

fn submit(state: &State, ui: &MainWindow, action: Action, mut path: PathBuf) {
    if !action_allowed(state, action) {
        return;
    }
    if matches!(action, Action::Export { partners: true, .. })
        && !ui.global::<DataModel>().get_show_partners()
    {
        state.data_transfer.manual.set(None);
        clear_ui(ui);
        ui.global::<DataModel>().set_feedback(
            "Partners are hidden. Start the export again to use the current setting.".into(),
        );
        return;
    }
    if let Action::Export { json, .. } = action
        && path.extension().is_none()
    {
        path.set_extension(if json { "json" } else { "csv" });
    }
    let (intent, label) = match action {
        Action::Import => (DataIntent::PreviewHistory(path), "DATA PREVIEW"),
        Action::Export { json, partners } => (
            DataIntent::ExportHistory {
                path,
                json,
                partners,
            },
            "DATA EXPORT",
        ),
    };
    let id = super::dispatch(state, intent);
    state.data_transfer.pending.set(Some(id));
    state.data_transfer.manual.set(None);
    let model = ui.global::<DataModel>();
    model.set_transfer_manual(false);
    model.set_transfer_manual_available(false);
    model.set_transfer_path("".into());
    model.set_transfer_busy(true);
    model.set_feedback(
        if action == Action::Import {
            "Reading history…"
        } else {
            "Saving export…"
        }
        .into(),
    );
    state.intents.borrow_mut().insert(id, label);
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    let weak = Rc::downgrade(state);
    ui.global::<DataModel>().on_import_file(move || {
        if let Some(state) = weak.upgrade() {
            launch(&state, Action::Import);
        }
    });
    let weak = Rc::downgrade(state);
    ui.global::<DataModel>().on_export_file(move |json| {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            launch(
                &state,
                Action::Export {
                    json,
                    partners: ui.global::<DataModel>().get_show_partners(),
                },
            );
        }
    });
    let weak = Rc::downgrade(state);
    ui.global::<DataModel>().on_transfer_manual_open(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
            && let Some(action) = state.data_transfer.manual.get()
            && action_allowed(&state, action)
            && state.data_transfer.pending.get().is_none()
            && !state.data_transfer.picking.get()
        {
            manual(&state, &ui, action, "Enter a path or cancel.");
        }
    });
    let weak = Rc::downgrade(state);
    ui.global::<DataModel>()
        .on_transfer_manual_submit(move |path| {
            if let Some(state) = weak.upgrade()
                && let Some(ui) = state.ui.upgrade()
                && let Some(action) = state.data_transfer.manual.get()
            {
                if path.trim().is_empty() {
                    ui.global::<DataModel>()
                        .set_feedback("Enter a file path.".into());
                } else {
                    submit(&state, &ui, action, PathBuf::from(path.as_str()));
                }
            }
        });
    let weak = Rc::downgrade(state);
    ui.global::<DataModel>().on_transfer_manual_cancel(move || {
        if let Some(state) = weak.upgrade()
            && let Some(ui) = state.ui.upgrade()
        {
            state.data_transfer.manual.set(None);
            clear_ui(&ui);
            ui.global::<DataModel>().set_feedback("".into());
        }
    });
    let weak = Rc::downgrade(state);
    ui.global::<DataModel>().on_import_confirm(move || {
        if let Some(state) = weak.upgrade()
            && super::profile_current(&state, true)
            && state.data_transfer.pending.get().is_none()
            && let Some(preview) = state.data_transfer.preview.take()
            && let Some(ui) = state.ui.upgrade()
        {
            let id = super::dispatch(&state, DataIntent::ConfirmHistory(preview));
            state.data_transfer.pending.set(Some(id));
            state.intents.borrow_mut().insert(id, "DATA CONFIRM");
            let model = ui.global::<DataModel>();
            model.set_transfer_has_preview(false);
            model.set_transfer_busy(true);
            model.set_feedback("Merging history…".into());
        }
    });
    let weak = Rc::downgrade(state);
    ui.global::<DataModel>().on_import_cancel(move || {
        if let Some(state) = weak.upgrade()
            && super::profile_current(&state, true)
            && let Some(preview) = state.data_transfer.preview.take()
            && let Some(ui) = state.ui.upgrade()
        {
            let id = super::dispatch(&state, DataIntent::CancelPreview(preview));
            state.data_transfer.pending.set(Some(id));
            state.intents.borrow_mut().insert(id, "DATA CANCEL");
            let model = ui.global::<DataModel>();
            model.set_transfer_has_preview(false);
            model.set_transfer_busy(true);
            model.set_feedback("Cancelling import…".into());
        }
    });
}

pub(in crate::shell) fn outcome(state: &State, id: IntentId, label: &str, outcome: &Outcome) {
    if state.data_transfer.pending.get() != Some(id) || !outcome.is_final() {
        return;
    }
    state.data_transfer.pending.set(None);
    let Some(ui) = state.ui.upgrade() else { return };
    let model = ui.global::<DataModel>();
    model.set_transfer_busy(false);
    if !allowed(state) {
        return;
    }
    let message = match (label, outcome) {
        ("DATA PREVIEW", Outcome::Done) => {
            let snapshot = state.runtime.snapshot();
            if let Some(preview) = snapshot.slices.data.preview.filter(|p| p.intent == id) {
                state.data_transfer.preview.set(Some(id));
                model.set_transfer_preview_rows(preview_rows(preview.report));
                model.set_transfer_has_preview(true);
                "".to_owned()
            } else {
                "The import preview is no longer available. Try again.".to_owned()
            }
        }
        ("DATA CONFIRM", Outcome::Done) => {
            let snapshot = state.runtime.snapshot();
            snapshot
                .slices
                .data
                .last_import
                .filter(|p| p.intent == id)
                .map_or_else(
                    || "History imported.".to_owned(),
                    |result| format!("History imported.\n{}", report(result.report)),
                )
        }
        ("DATA EXPORT", Outcome::Done) => "Export saved.".to_owned(),
        ("DATA CANCEL", Outcome::Done) => "Import cancelled.".to_owned(),
        (_, Outcome::Failed(error)) => {
            format!("History transfer failed: {error}. Choose a new file to retry.")
        }
        _ => return,
    };
    model.set_feedback(message.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_shows_all_outcomes_including_unchanged() {
        let value = ImportReport {
            trades: MergeCounts {
                added: 2,
                updated: 1,
                already_present: 3,
                not_kept: 4,
                evicted: 5,
            },
            ..Default::default()
        };
        let rendered = report(value);
        assert!(rendered.contains(
            "Trades: 2 added, 1 updated, 3 already present, 4 not kept, 5 existing removed"
        ));
        assert!(rendered.contains("Relics: 0 added, 0 updated, 0 already present, 0 not kept"));
        assert!(rendered.contains("Balances: 0 added, 0 updated, 0 already present, 0 not kept"));
    }
}

#[cfg(test)]
mod workflow_tests {
    use super::*;
    use std::future::Future;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};
    use std::time::{Duration, Instant};

    use crate::file_picker::{Selection, SelectionFuture};
    use crate::shell::{Shell, ShellOptions};
    use runtime::access::{AccessIntent, PersistedSetup, Preferences};
    use runtime::collection::{InventoryBackend, InventoryRead};
    use runtime::data::{DataSlice, History, HistoryFile};
    use runtime::fake::FakeBackend;
    use runtime::{BackendError, CancelToken, Runtime};

    struct MockPicker(Selection);

    impl Picker for MockPicker {
        fn pick<'a>(&self, _: &'a slint::Window, _: Request) -> SelectionFuture<'a> {
            let selection = self.0.clone();
            Box::pin(async move { selection })
        }
    }

    #[derive(Default)]
    struct HistoryBackend {
        previews: Mutex<Vec<PathBuf>>,
        exports: Mutex<Vec<(PathBuf, bool, bool)>>,
        imports: AtomicUsize,
    }

    impl InventoryBackend for HistoryBackend {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            Ok(InventoryRead::default())
        }

        fn acquire_inventory(&self, _: &CancelToken) -> Result<InventoryRead, BackendError> {
            Ok(InventoryRead::default())
        }

        fn preview_history(
            &self,
            path: PathBuf,
        ) -> Result<(HistoryFile, ImportReport), BackendError> {
            self.previews.lock().unwrap().push(path);
            let report = ImportReport {
                trades: MergeCounts {
                    added: 2,
                    ..Default::default()
                },
                ..Default::default()
            };
            Ok((
                HistoryFile::from_slice(&DataSlice::default(), false),
                report,
            ))
        }

        fn import_history(&self, _: History) -> Result<ImportReport, BackendError> {
            self.imports.fetch_add(1, Ordering::SeqCst);
            Ok(ImportReport {
                trades: MergeCounts {
                    added: 2,
                    ..Default::default()
                },
                ..Default::default()
            })
        }

        fn export_history(
            &self,
            path: PathBuf,
            json: bool,
            partners: bool,
            _: &CancelToken,
        ) -> Result<(), BackendError> {
            self.exports.lock().unwrap().push((path, json, partners));
            Ok(())
        }
    }

    fn wait(shell: &Shell, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            shell.pump();
            if done() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for history transfer"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn choose(shell: &Shell, action: Action, picker: &dyn Picker) {
        let mut future = picker.pick(shell.ui.window(), Request::open("fixture"));
        let selection = match Future::poll(future.as_mut(), &mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("the fixture picker must complete immediately"),
        };
        let serial = shell.state.data_transfer.serial.get().wrapping_add(1);
        shell.state.data_transfer.serial.set(serial);
        let epoch = shell.state.epochs.get().get(SliceId::Setup);
        let generation = shell.state.slices.borrow().data.profile.generation;
        complete_selection(
            &shell.state,
            &shell.ui,
            action,
            serial,
            epoch,
            generation,
            selection,
        );
    }

    #[test]
    fn mocked_selection_preview_confirmation_cancellation_and_privacy() {
        crate::test_support::set_headless_platform(false);
        let fake = Arc::new(FakeBackend::new().with_setup(PersistedSetup {
            mode: AccessMode::Full,
            preferences: Preferences::default(),
        }));
        let fixture = Arc::new(HistoryBackend::default());
        let mut backends = fake.backends();
        backends.inventory = fixture.clone();
        let runtime = Runtime::start(backends).unwrap();
        let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
        shell.ui.show().unwrap();
        wait(&shell, || allowed(&shell.state));
        let model = shell.ui.global::<DataModel>();
        shell
            .ui
            .window()
            .set_size(slint::LogicalSize::new(900.0, 560.0));
        shell.pump();
        let serial = shell.state.data_transfer.serial.get().wrapping_add(1);
        shell.state.data_transfer.serial.set(serial);
        let epoch = shell.state.epochs.get().get(SliceId::Setup);
        complete_selection(
            &shell.state,
            &shell.ui,
            Action::Import,
            serial,
            epoch,
            shell
                .state
                .slices
                .borrow()
                .data
                .profile
                .generation
                .wrapping_add(1),
            Ok(Some(PathBuf::from("stale.json"))),
        );
        assert!(fixture.previews.lock().unwrap().is_empty());

        choose(&shell, Action::Import, &MockPicker(Ok(None)));
        assert!(!model.get_transfer_manual());
        assert!(model.get_transfer_manual_available());
        assert!(fixture.previews.lock().unwrap().is_empty());
        model.invoke_transfer_manual_open();
        assert!(model.get_transfer_manual());
        model.invoke_transfer_manual_cancel();

        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStringExt;
            PathBuf::from(std::ffi::OsString::from_vec(b"history-\xff.json".to_vec()))
        };
        #[cfg(not(unix))]
        let path = PathBuf::from("history-unicode-ä.json");
        choose(&shell, Action::Import, &MockPicker(Ok(Some(path.clone()))));
        wait(&shell, || model.get_transfer_has_preview());
        assert_eq!(
            &*fixture.previews.lock().unwrap(),
            std::slice::from_ref(&path)
        );
        let rows = model.get_transfer_preview_rows();
        use slint::Model;
        let first = rows.row_data(0).unwrap();
        assert_eq!(first.name, "Trades");
        assert_eq!(first.added, "2");
        model.invoke_import_cancel();
        wait(&shell, || !model.get_transfer_busy());
        assert_eq!(fixture.imports.load(Ordering::SeqCst), 0);

        choose(&shell, Action::Import, &MockPicker(Ok(Some(path.clone()))));
        wait(&shell, || model.get_transfer_has_preview());
        model.invoke_import_confirm();
        wait(&shell, || !model.get_transfer_busy());
        assert_eq!(fixture.imports.load(Ordering::SeqCst), 1);
        assert!(model.get_feedback().contains("Trades: 2 added"));

        model.set_show_partners(true);
        manual(
            &shell.state,
            &shell.ui,
            Action::Export {
                json: true,
                partners: true,
            },
            "Choose a path",
        );
        model.set_show_partners(false);
        model.invoke_transfer_manual_submit("out.json".into());
        assert!(fixture.exports.lock().unwrap().is_empty());
        assert!(model.get_feedback().contains("Partners are hidden"));
        model.set_show_partners(true);
        choose(
            &shell,
            Action::Export {
                json: true,
                partners: false,
            },
            &MockPicker(Ok(Some(path.clone()))),
        );
        wait(&shell, || !model.get_transfer_busy());
        assert_eq!(
            &*fixture.exports.lock().unwrap(),
            &[(path.clone(), true, false)]
        );

        let serial = shell.state.data_transfer.serial.get();
        let epoch = shell.state.epochs.get().get(SliceId::Setup);
        runtime.dispatch(AccessIntent::SetAccessMode(AccessMode::Companion));
        wait(&shell, || {
            shell.slices().setup.mode == AccessMode::Companion
        });
        complete_selection(
            &shell.state,
            &shell.ui,
            Action::Import,
            serial,
            epoch,
            shell.state.slices.borrow().data.profile.generation,
            Ok(Some(path)),
        );
        assert_eq!(fixture.previews.lock().unwrap().len(), 2);

        // Project a managed offline profile into the headless window and verify its controls.
        {
            let mut slices = shell.state.slices.borrow_mut();
            Arc::make_mut(&mut slices.setup).mode = AccessMode::Full;
            Arc::make_mut(&mut slices.data).profile = runtime::data::ProfileStatus {
                generation: 42,
                mode: ProfileMode::Saved,
                id: Some(0),
                available: vec![0, 1],
                ..Default::default()
            };
        }
        shell.ui.set_page(crate::view::Page::Data.index() as i32);
        super::refresh(&shell.state, &shell.ui, &shell.state.slices.borrow());
        super::super::refresh(&shell.ui, &shell.state.slices.borrow(), 0);
        shell
            .ui
            .window()
            .set_size(slint::LogicalSize::new(900.0, 560.0));
        assert!(model.get_profile_selectable());
        assert!(model.get_profile_readable());
        assert!(!model.get_profile_writable());
        assert!(model.get_profile_status().contains("read-only"));
        assert_eq!(model.get_profile_name(), "Legacy data");
        let snapshot = shell.ui.window().take_snapshot().unwrap();
        assert_eq!((snapshot.width(), snapshot.height()), (900, 560));
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-output/account-profiles/offline-900x560.png");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut encoder = png::Encoder::new(
            std::fs::File::create(path).unwrap(),
            snapshot.width(),
            snapshot.height(),
        );
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(snapshot.as_bytes())
            .unwrap();
    }
    #[derive(Clone)]
    struct ManagedProfiles {
        current: Arc<std::sync::atomic::AtomicU32>,
        previews: Arc<AtomicUsize>,
        bound: Option<u32>,
    }

    impl InventoryBackend for ManagedProfiles {
        fn manages_profiles(&self) -> bool {
            true
        }
        fn profile_id(&self) -> Option<u32> {
            self.bound
        }
        fn profile_ids(&self) -> Result<Vec<u32>, BackendError> {
            Ok(vec![0, 1, 2])
        }
        fn open_saved_profile(
            &self,
            id: u32,
        ) -> Result<runtime::collection::ProfileBinding, BackendError> {
            Ok(runtime::collection::ProfileBinding(Arc::new(Self {
                bound: Some(id),
                ..self.clone()
            })))
        }
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            Ok(InventoryRead::default())
        }
        fn acquire_inventory(&self, _: &CancelToken) -> Result<InventoryRead, BackendError> {
            Ok(InventoryRead {
                profile: Some(self.open_saved_profile(self.current.load(Ordering::SeqCst))?),
                ..Default::default()
            })
        }
        fn preview_history(&self, _: PathBuf) -> Result<(HistoryFile, ImportReport), BackendError> {
            self.previews.fetch_add(1, Ordering::SeqCst);
            Ok((
                HistoryFile::from_slice(&DataSlice::default(), false),
                ImportReport::default(),
            ))
        }
    }

    #[test]
    fn managed_profiles_select_offline_and_reject_stale_picker() {
        crate::test_support::set_headless_platform(false);
        let fake = Arc::new(FakeBackend::new().with_setup(PersistedSetup {
            mode: AccessMode::Full,
            preferences: Preferences::default(),
        }));
        let current = Arc::new(std::sync::atomic::AtomicU32::new(1));
        let previews = Arc::new(AtomicUsize::new(0));
        let mut backends = fake.backends();
        backends.inventory = Arc::new(ManagedProfiles {
            current: current.clone(),
            previews: previews.clone(),
            bound: None,
        });
        let runtime = Runtime::start(backends).unwrap();
        let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
        shell
            .ui
            .window()
            .set_size(slint::LogicalSize::new(900.0, 560.0));
        shell.ui.show().unwrap();
        shell.ui.set_page(crate::view::Page::Data.index() as i32);
        let model = shell.ui.global::<DataModel>();
        wait(&shell, || model.get_profile_selectable());
        model.invoke_select_profile(0);
        wait(&shell, || {
            shell.slices().data.profile.mode == ProfileMode::Saved
        });
        assert_eq!(model.get_profile_name(), "Legacy data");
        assert!(model.get_profile_readable());
        assert!(!model.get_profile_writable());
        let image = shell.ui.window().take_snapshot().unwrap();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-output/account-profiles/managed-900x560.png");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut encoder = png::Encoder::new(
            std::fs::File::create(path).unwrap(),
            image.width(),
            image.height(),
        );
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(image.as_bytes())
            .unwrap();
        runtime.dispatch(runtime::collection::CollectionIntent::RefreshInventory);
        wait(&shell, || {
            shell.slices().data.profile.mode == ProfileMode::Live
                && shell.slices().data.profile.id == Some(1)
        });
        shell.ui.set_public_listings_open(true);
        shell.ui.set_public_listings_price("25".into());
        shell.ui.set_public_listings_quantity("2".into());
        shell.ui.set_market_order_price("30".into());
        shell.ui.set_market_order_quantity("3".into());
        let generation = shell.slices().data.profile.generation;
        let epoch = shell.state.epochs.get().get(SliceId::Setup);
        let serial = shell.state.data_transfer.serial.get().wrapping_add(1);
        shell.state.data_transfer.serial.set(serial);
        current.store(2, Ordering::SeqCst);
        runtime.dispatch(runtime::collection::CollectionIntent::RefreshInventory);
        wait(&shell, || {
            shell.slices().data.profile.mode == ProfileMode::Live
                && shell.slices().data.profile.id == Some(2)
        });
        assert!(!shell.ui.get_public_listings_open());
        assert!(shell.ui.get_public_listings_price().is_empty());
        assert!(shell.ui.get_public_listings_quantity().is_empty());
        assert!(shell.ui.get_market_order_price().is_empty());
        assert!(shell.ui.get_market_order_quantity().is_empty());
        complete_selection(
            &shell.state,
            &shell.ui,
            Action::Import,
            serial,
            epoch,
            generation,
            Ok(Some(PathBuf::from("stale.json"))),
        );
        assert_eq!(previews.load(Ordering::SeqCst), 0);
    }
}
