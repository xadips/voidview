//! Bounded-read watchdog that interrupts an always-readable Wayland socket on cancel or timeout.

use std::os::fd::BorrowedFd;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use overlay::SurfaceError;
use wayland_client::backend::WaylandError;
use wayland_client::{Connection, EventQueue};

use super::backend;
use crate::state::State;

#[derive(Clone, Copy)]
enum Interruption {
    Cancelled,
    Deadline,
}

#[derive(Default)]
struct WatchState {
    deadline: Option<Instant>,
    interruption: Option<Interruption>,
    stop: bool,
}

/// Interrupts a backend read that keeps draining an always-readable socket.
pub(super) struct ReadWatchdog {
    state: Arc<(Mutex<WatchState>, Condvar)>,
    thread: Option<JoinHandle<()>>,
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl ReadWatchdog {
    pub(super) fn new(
        conn: &Connection,
        cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Self, SurfaceError> {
        let fd = conn
            .backend()
            .poll_fd()
            .try_clone_to_owned()
            .map_err(backend)?;
        let socket = std::os::unix::net::UnixStream::from(fd);
        let state = Arc::new((Mutex::new(WatchState::default()), Condvar::new()));
        let worker_state = Arc::clone(&state);
        let worker_cancelled = Arc::clone(&cancelled);
        let thread = std::thread::Builder::new()
            .name("overlay-read-watch".into())
            .spawn(move || {
                let (lock, wake) = &*worker_state;
                let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if state.stop {
                        break;
                    }
                    if state.deadline.is_none() {
                        state = wake.wait(state).unwrap_or_else(|e| e.into_inner());
                        continue;
                    }
                    let reason = if worker_cancelled() {
                        Some(Interruption::Cancelled)
                    } else if state.deadline.is_some_and(|end| Instant::now() >= end) {
                        Some(Interruption::Deadline)
                    } else {
                        None
                    };
                    if let Some(reason) = reason {
                        state.interruption = Some(reason);
                        drop(state);
                        let _ = socket.shutdown(std::net::Shutdown::Both);
                        break;
                    }
                    let wait = state
                        .deadline
                        .map(|end| end.saturating_duration_since(Instant::now()))
                        .unwrap_or(Duration::from_millis(25))
                        .min(Duration::from_millis(25));
                    state = wake
                        .wait_timeout(state, wait)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
            })
            .map_err(backend)?;
        Ok(Self {
            state,
            thread: Some(thread),
            cancelled,
        })
    }

    pub(super) fn interruption(&self) -> Option<SurfaceError> {
        let state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        match state.interruption {
            Some(Interruption::Cancelled) => Some(SurfaceError::Cancelled),
            Some(Interruption::Deadline) => Some(backend("the compositor read timed out")),
            None => None,
        }
    }

    pub(super) fn poll(
        &self,
        queue: &mut EventQueue<State>,
        wait: Duration,
        wake: Option<BorrowedFd<'_>>,
        deadline: Instant,
    ) -> Result<bool, SurfaceError> {
        if (self.cancelled)() {
            return Err(SurfaceError::Cancelled);
        }
        let mut cancelled_before_read = false;
        let result = crate::shared_poll(queue, wait, wake, |guard| {
            if (self.cancelled)() {
                cancelled_before_read = true;
                return Err(WaylandError::Io(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "overlay read cancelled",
                )));
            }
            {
                let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
                state.deadline = Some(deadline);
                self.state.1.notify_one();
            }
            let result = guard.read();
            {
                let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
                state.deadline = None;
                self.state.1.notify_one();
            }
            result
        });
        if cancelled_before_read {
            return Err(SurfaceError::Cancelled);
        }
        if let Some(reason) = self.interruption() {
            return Err(reason);
        }
        result.map_err(backend)
    }
}

impl Drop for ReadWatchdog {
    fn drop(&mut self) {
        {
            let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
            state.stop = true;
            self.state.1.notify_one();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod watchdog_tests {
    use super::*;
    use crate::state::CallbackKind;
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[test]
    fn watchdog_interrupts_an_armed_busy_backend_read() {
        let (client, mut server) = UnixStream::pair().unwrap();
        server
            .set_write_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let connection = Connection::from_socket(client).unwrap();
        let queue = connection.new_event_queue::<State>();
        let qh = queue.handle();
        let _registry = connection.display().get_registry(&qh, ());
        connection.display().sync(&qh, CallbackKind::Sync(1));
        queue.flush().unwrap();

        let mut global = Vec::new();
        global.extend_from_slice(&2u32.to_ne_bytes());
        global.extend_from_slice(&(36u32 << 16).to_ne_bytes());
        global.extend_from_slice(&42u32.to_ne_bytes());
        global.extend_from_slice(&14u32.to_ne_bytes());
        global.extend_from_slice(b"wl_compositor\0\0\0");
        global.extend_from_slice(&4u32.to_ne_bytes());
        let batch = global.repeat(256);
        let sent = Arc::new(AtomicUsize::new(0));
        let peer_sent = Arc::clone(&sent);
        let peer = std::thread::spawn(move || {
            while server.write_all(&batch).is_ok() {
                peer_sent.fetch_add(batch.len(), Ordering::Relaxed);
            }
        });

        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let watchdog =
            ReadWatchdog::new(&connection, Arc::new(move || flag.load(Ordering::SeqCst))).unwrap();
        {
            let mut state = watchdog.state.0.lock().unwrap();
            state.deadline = Some(Instant::now() + Duration::from_secs(3600));
            watchdog.state.1.notify_one();
        }
        let progress = Arc::clone(&sent);
        let signal = std::thread::spawn(move || {
            while progress.load(Ordering::Relaxed) <= 9_216 {
                std::thread::sleep(Duration::from_millis(1));
            }
            cancel.store(true, Ordering::SeqCst);
        });
        loop {
            if let Some(guard) = queue.prepare_read() {
                let _ = guard.read();
            }
            if watchdog.interruption().is_some() {
                break;
            }
        }
        signal.join().unwrap();
        peer.join().unwrap();
        assert!(matches!(
            watchdog.interruption(),
            Some(SurfaceError::Cancelled)
        ));
        assert!(sent.load(Ordering::Relaxed) > 9_216);
    }
}
