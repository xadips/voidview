//! Scripted riven data for tests and the CLI's fake session: no disk, no network.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use riven::{RivenExport, Sheet};

use super::{RivenData, Stamped};
use crate::model::BackendError;
use crate::worker::CancelToken;

use platform::lock;

type Script<T> = Mutex<Option<Result<Stamped<T>, BackendError>>>;

/// What the caches hold and what fetches return, set by the test. An unscripted fetch fails with
/// `BackendError::Unavailable`.
#[derive(Default)]
pub struct ScriptedRivenData {
    /// Zero reads the system clock.
    now: AtomicU64,
    cached_export: Mutex<Option<Stamped<RivenExport>>>,
    cached_sheet: Mutex<Option<Stamped<Sheet>>>,
    export: Script<RivenExport>,
    sheet: Script<Sheet>,
    fetches: [AtomicUsize; 2],
    hold: AtomicBool,
    panic_fetches: AtomicBool,
}

impl ScriptedRivenData {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    pub fn set_clock(&self, now_unix: u64) {
        self.now.store(now_unix, Ordering::SeqCst);
    }

    pub fn set_cached_export(&self, export: Option<Stamped<RivenExport>>) {
        *lock(&self.cached_export) = export;
    }

    pub fn set_cached_sheet(&self, sheet: Option<Stamped<Sheet>>) {
        *lock(&self.cached_sheet) = sheet;
    }

    /// What export fetches return from now on.
    pub fn script_export(&self, result: Result<Stamped<RivenExport>, BackendError>) {
        *lock(&self.export) = Some(result);
    }

    pub fn script_sheet(&self, result: Result<Stamped<Sheet>, BackendError>) {
        *lock(&self.sheet) = Some(result);
    }

    pub fn export_fetches(&self) -> usize {
        self.fetches[0].load(Ordering::SeqCst)
    }

    pub fn sheet_fetches(&self) -> usize {
        self.fetches[1].load(Ordering::SeqCst)
    }

    /// Makes fetches panic until cleared.
    pub fn panic_fetches(&self, panic: bool) {
        self.panic_fetches.store(panic, Ordering::SeqCst);
    }

    /// Makes fetches block until released or cancelled.
    pub fn hold_fetches(&self, hold: bool) {
        self.hold.store(hold, Ordering::SeqCst);
    }

    fn wait(&self, cancel: &CancelToken) -> Result<(), BackendError> {
        while self.hold.load(Ordering::SeqCst) {
            if cancel.is_cancelled() {
                return Err(BackendError::Cancelled);
            }
            thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }

    fn scripted<T>(
        &self,
        script: &Script<T>,
        counter: usize,
        cancel: &CancelToken,
    ) -> Result<Stamped<T>, BackendError> {
        self.fetches[counter].fetch_add(1, Ordering::SeqCst);
        assert!(
            !self.panic_fetches.load(Ordering::SeqCst),
            "fake riven fetch panic"
        );
        self.wait(cancel)?;
        lock(script)
            .clone()
            .unwrap_or_else(|| Err(BackendError::Unavailable("no scripted answer".into())))
    }
}

impl RivenData for ScriptedRivenData {
    fn now_unix(&self) -> u64 {
        match self.now.load(Ordering::SeqCst) {
            0 => platform::unix_now().unwrap_or(0),
            now => now,
        }
    }

    fn cached_export(&self) -> Option<Stamped<RivenExport>> {
        lock(&self.cached_export).clone()
    }

    fn cached_sheet(&self) -> Option<Stamped<Sheet>> {
        lock(&self.cached_sheet).clone()
    }

    fn fetch_export(
        &self,
        _now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<Stamped<RivenExport>, BackendError> {
        self.scripted(&self.export, 0, cancel)
    }

    fn fetch_sheet(
        &self,
        _now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<Stamped<Sheet>, BackendError> {
        self.scripted(&self.sheet, 1, cancel)
    }
}
