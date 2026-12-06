//! Runtime handle startup, shutdown and core drain.

use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::access;
use crate::hub::{Hub, SliceUpdate, Snapshot, Subscription};
use crate::intent::{Intent, IntentError, IntentId, Outcome};
use crate::market;
use crate::model::{BackendHealth, HealthSlice, HealthState};
use crate::overlay::OverlayBackend;

use super::{Backends, Command, Core, Ctx, RUNTIME_THREAD};

impl Core {
    pub(super) fn finish_shutdown(
        &mut self,
        failure: bool,
        current: Option<IntentId>,
        commands: &mpsc::Receiver<Command>,
        closed: &Mutex<Option<IntentError>>,
    ) {
        let reason = if failure {
            IntentError::CorePanicked
        } else {
            IntentError::Shutdown
        };
        if failure {
            self.health.runtime =
                BackendHealth::new(HealthState::Failed, "The runtime failed unexpectedly");
            self.hub
                .publish([SliceUpdate::Health(Arc::new(self.health.clone()))]);
        }
        // Closing admission before the final drain prevents subsequent sends from being lost.
        *closed.lock().unwrap_or_else(PoisonError::into_inner) = Some(reason.clone());
        {
            let mut ctx = ctx!(self);
            market::prepare_shutdown(&mut self.market, &mut ctx);
        }
        access::abort_upgrade(&mut self.access);
        let mut stopped = self.workers.cancel_and_join(|_| true);
        self.backends.access.stop_screen_capture();
        stopped.extend(self.selling.take_waiting());
        let active = self.hub.active_intents();
        if !failure {
            for (intent, outcome) in self.market.shutdown_write_results() {
                if active.contains(&intent) {
                    self.hub.record(intent, outcome);
                    stopped.retain(|id| *id != intent);
                }
            }
        }
        stopped.extend(self.hub.active_intents());
        stopped.extend(current);
        stopped.extend(commands.try_iter().filter_map(|command| match command {
            Command::Intent(id, _) => Some(id),
            _ => None,
        }));
        stopped.sort_unstable();
        stopped.dedup();
        for intent in stopped {
            self.hub.record(intent, Outcome::Failed(reason.clone()));
        }
    }
}

#[derive(Default)]
struct CoreJoin {
    handle: Option<JoinHandle<()>>,
    joining: bool,
    joined: bool,
}

struct Inner {
    hub: Arc<Hub>,
    commands: mpsc::Sender<Command>,
    next_intent: AtomicU64,
    closed: Arc<Mutex<Option<IntentError>>>,
    core: Arc<(Mutex<CoreJoin>, Condvar)>,
}

impl Inner {
    /// Request shutdown once, then let a separate joiner retain the handle across timeouts.
    fn shutdown(&self, timeout: Option<Duration>) -> bool {
        let (lock, wake) = &*self.core;
        let mut core = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if !core.joining && !core.joined {
            let _ = self.commands.send(Command::Shutdown);
            core.joining = true;
            let shared = Arc::clone(&self.core);
            if thread::Builder::new()
                .name("voidview-core-join".into())
                .spawn(move || {
                    let (lock, wake) = &*shared;
                    let handle = lock
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .handle
                        .take();
                    if let Some(handle) = handle {
                        let _ = handle.join();
                    }
                    let mut core = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    core.joined = true;
                    wake.notify_all();
                })
                .is_err()
            {
                core.joining = false;
            }
        }
        if RUNTIME_THREAD.get() {
            return false;
        }
        if !core.joining && !core.joined {
            // If a joiner cannot be created, an unbounded shutdown can still join directly.
            if timeout.is_none() {
                let handle = core.handle.take();
                core.joining = true;
                drop(core);
                if let Some(handle) = handle {
                    let _ = handle.join();
                }
                let mut core = lock.lock().unwrap_or_else(PoisonError::into_inner);
                core.joined = true;
                wake.notify_all();
                return true;
            }
            return false;
        }
        if let Some(timeout) = timeout {
            let (core, _) = wake
                .wait_timeout_while(core, timeout, |core| !core.joined)
                .unwrap_or_else(PoisonError::into_inner);
            core.joined
        } else {
            drop(
                wake.wait_while(core, |core| !core.joined)
                    .unwrap_or_else(PoisonError::into_inner),
            );
            true
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.shutdown(None);
    }
}

/// A cheap, cloneable handle to the runtime; usable from any thread.
#[derive(Clone)]
pub struct Runtime {
    inner: Arc<Inner>,
}

impl Runtime {
    /// Spawns the core thread, which loads persisted state and publishes every slice once.
    pub fn start(backends: Backends) -> std::io::Result<Self> {
        Self::start_with_overlay(backends, None, false)
    }

    /// Configure an optional host and whether allowed access starts it automatically.
    pub fn start_with_overlay(
        backends: Backends,
        overlay: Option<Arc<dyn OverlayBackend>>,
        auto_start: bool,
    ) -> std::io::Result<Self> {
        let hub = Hub::new();
        let (commands, queue) = mpsc::channel();
        let closed = Arc::new(Mutex::new(None));
        let thread_closed = Arc::clone(&closed);
        let thread_hub = Arc::clone(&hub);
        let thread_commands = commands.clone();
        let handle = thread::Builder::new()
            .name("voidview-core".into())
            .spawn(move || {
                RUNTIME_THREAD.set(true);
                match panic::catch_unwind(AssertUnwindSafe(|| {
                    Core::new(
                        Arc::clone(&thread_hub),
                        thread_commands,
                        backends,
                        overlay,
                        auto_start,
                    )
                })) {
                    Ok(core) => core.run(&queue, &thread_closed),
                    Err(_) => {
                        let health = HealthSlice {
                            runtime: BackendHealth::new(
                                HealthState::Failed,
                                "The runtime failed unexpectedly",
                            ),
                            ..HealthSlice::default()
                        };
                        thread_hub.publish([SliceUpdate::Health(Arc::new(health))]);
                        *thread_closed.lock().unwrap_or_else(PoisonError::into_inner) =
                            Some(IntentError::CorePanicked);
                        for command in queue.try_iter() {
                            if let Command::Intent(id, _) = command {
                                thread_hub.record(id, Outcome::Failed(IntentError::CorePanicked));
                            }
                        }
                    }
                }
            })?;
        Ok(Self {
            inner: Arc::new(Inner {
                hub,
                commands,
                next_intent: AtomicU64::new(1),
                closed,
                core: Arc::new((
                    Mutex::new(CoreJoin {
                        handle: Some(handle),
                        ..CoreJoin::default()
                    }),
                    Condvar::new(),
                )),
            }),
        })
    }

    /// Queues `intent` and returns at once; its outcomes arrive through [`Subscription::changes`].
    pub fn dispatch(&self, intent: impl Into<Intent>) -> IntentId {
        let id = IntentId(self.inner.next_intent.fetch_add(1, Ordering::Relaxed));
        let intent = intent.into();
        let failure = {
            let closed = self
                .inner
                .closed
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match &*closed {
                Some(reason) => Some(reason.clone()),
                None if self
                    .inner
                    .commands
                    .send(Command::Intent(id, intent))
                    .is_err() =>
                {
                    Some(IntentError::Shutdown)
                }
                None => None,
            }
        };
        if let Some(error) = failure {
            self.inner.hub.record(id, Outcome::Failed(error));
        }

        id
    }

    /// Waits until the core has applied commands queued before this call.
    #[doc(hidden)]
    pub fn flush(&self) -> Result<(), IntentError> {
        if RUNTIME_THREAD.get() {
            return Err(IntentError::Denied(
                "a runtime thread cannot wait for the core",
            ));
        }
        let (reply, result) = mpsc::sync_channel(0);
        {
            let closed = self
                .inner
                .closed
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(error) = &*closed {
                return Err(error.clone());
            }
            self.inner
                .commands
                .send(Command::Flush(reply))
                .map_err(|_| IntentError::Shutdown)?;
        }
        result.recv().map_err(|_| {
            self.inner
                .closed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
                .unwrap_or(IntentError::Shutdown)
        })
    }

    /// `notify` runs on whichever thread published, at most once until the consumer calls
    /// [`Subscription::changes`]. It must not block; a UI forwards it to its event loop.
    pub fn subscribe(&self, notify: impl Fn() + Send + Sync + 'static) -> Subscription {
        self.inner.hub.subscribe(notify)
    }

    pub fn snapshot(&self) -> Snapshot {
        self.inner.hub.snapshot()
    }

    /// Stops and joins every worker, then the core thread. Intents still running or queued, and
    /// worker results not yet applied, fail with `Shutdown`, except confirmed market mutations,
    /// whose own results are retained. Every later intent fails with `Shutdown`. Called
    /// from a subscriber callback or a worker, it only requests the stop and returns.
    pub fn shutdown(&self) {
        self.inner.shutdown(None);
    }

    /// Requests shutdown and waits at most `timeout` for the core and all workers to join.
    /// Returns false on timeout or when called from a runtime-owned thread. A later external
    /// caller can wait again; the join handle remains owned until the join completes.
    pub fn shutdown_within(&self, timeout: Duration) -> bool {
        self.inner.shutdown(Some(timeout))
    }
}
