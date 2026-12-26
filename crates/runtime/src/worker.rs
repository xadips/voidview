//! Runtime-owned worker threads, tagged with the capability they exercise.

use std::collections::HashMap;
use std::io;
use std::thread::{self, JoinHandle};

use crate::intent::IntentId;
pub use runtime_api::CancelToken;

/// What a worker touches, checked against the [`crate::AccessPolicy`] before it starts and
/// again on every downgrade.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Capability {
    /// Catalogue, prices and warframe.market: allowed in every mode.
    Network,
    ProcessPresence,
    EeLog,
    Capture,
    Overlay,
    /// Memory reads, including inventory acquisition.
    ProcessMemory,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct WorkerId(u64);

struct Entry {
    capability: Capability,
    intent: Option<IntentId>,
    cancel: CancelToken,
    handle: JoinHandle<()>,
    retired: bool,
}

#[derive(Default)]
pub(crate) struct Workers {
    next: u64,
    live: HashMap<WorkerId, Entry>,
}

pub(crate) struct Retiring(Vec<(WorkerId, Entry)>);

impl Retiring {
    pub(crate) fn join(self) -> Vec<IntentId> {
        self.0
            .into_iter()
            .filter_map(|(_, entry)| {
                let _ = entry.handle.join();
                entry.intent
            })
            .collect()
    }
}

impl Workers {
    pub(crate) fn spawn(
        &mut self,
        name: &str,
        capability: Capability,
        intent: Option<IntentId>,
        run: impl FnOnce(WorkerId, CancelToken) + Send + 'static,
    ) -> io::Result<WorkerId> {
        let id = WorkerId(self.next);
        self.next += 1;
        let cancel = CancelToken::new();
        let token = cancel.clone();
        let handle = thread::Builder::new()
            .name(format!("voidview-{name}"))
            .spawn(move || run(id, token))?;
        self.live.insert(
            id,
            Entry {
                capability,
                intent,
                cancel,
                handle,
                retired: false,
            },
        );
        Ok(id)
    }

    /// Reaps a worker that reported back. `None` if it was already stopped by
    /// [`Self::cancel_and_join`], in which case its result is stale and must be dropped.
    pub(crate) fn finished(&mut self, id: WorkerId) -> Option<(bool, Option<IntentId>)> {
        let entry = self.live.remove(&id)?;
        let _ = entry.handle.join();
        Some((entry.retired, entry.intent))
    }

    pub(crate) fn has_retired(&self, capability: Capability) -> bool {
        self.live
            .values()
            .any(|entry| entry.retired && entry.capability == capability)
    }

    /// Cancel prohibited work while retaining each handle when a retirement worker cannot start.
    pub(crate) fn cancel_retained(&mut self, mut matches: impl FnMut(Capability) -> bool) {
        for entry in self
            .live
            .values_mut()
            .filter(|entry| matches(entry.capability))
        {
            entry.retired = true;
            entry.cancel.cancel();
        }
    }

    /// Removes and cancels workers so their results are stale while a separate worker joins them.
    pub(crate) fn retire(&mut self, mut matches: impl FnMut(Capability) -> bool) -> Retiring {
        let ids: Vec<_> = self
            .live
            .iter()
            .filter(|(_, entry)| matches(entry.capability))
            .map(|(id, _)| *id)
            .collect();
        let entries: Vec<_> = ids
            .into_iter()
            .filter_map(|id| self.live.remove(&id).map(|entry| (id, entry)))
            .collect();
        for (_, entry) in &entries {
            entry.cancel.cancel();
        }
        Retiring(entries)
    }

    pub(crate) fn restore_retired(&mut self, retiring: Retiring) {
        for (id, mut entry) in retiring.0 {
            entry.retired = true;
            self.live.insert(id, entry);
        }
    }

    pub(crate) fn cancel_and_join(
        &mut self,
        matches: impl FnMut(Capability) -> bool,
    ) -> Vec<IntentId> {
        self.retire(matches).join()
    }

    pub(crate) fn count(&self, capability: Capability) -> usize {
        self.live
            .values()
            .filter(|e| e.capability == capability)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::task::{Context, Waker};
    use std::time::Duration;

    #[test]
    fn sleep_wakes_for_either_token_and_already_cancelled() {
        let a = CancelToken::new();
        let b = CancelToken::new();
        let cancel = b.clone();
        let thread = thread::spawn(move || cancel.cancel());
        assert!(!CancelToken::sleep_any(&[&a, &b], Duration::from_secs(600)));
        thread.join().unwrap();
        assert!(!b.sleep(Duration::ZERO));
        assert!(a.sleep(Duration::ZERO));
    }

    #[test]
    fn future_wakes_if_cancellation_races_registration() {
        use std::sync::atomic::AtomicUsize;
        use std::task::Wake;
        struct Signal(AtomicUsize);
        impl Wake for Signal {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        for _ in 0..100 {
            let token = CancelToken::new();
            let mut future = Box::pin(token.cancelled());
            let signal = Arc::new(Signal(AtomicUsize::new(0)));
            let waker = Waker::from(Arc::clone(&signal));
            let mut context = Context::from_waker(&waker);
            assert!(future.as_mut().poll(&mut context).is_pending());
            let cancel = token.clone();
            let thread = thread::spawn(move || cancel.cancel());
            thread.join().unwrap();
            assert_eq!(signal.0.load(Ordering::SeqCst), 1);
            assert!(future.as_mut().poll(&mut context).is_ready());
        }
    }
}
