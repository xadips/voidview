//! One long-lived Tokio runtime per transport.

use std::{
    future::Future,
    io,
    pin::Pin,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};

use tokio::runtime::{Builder, Handle, Runtime};

/// A small multi-thread runtime owned by one transport.
///
/// Two workers, so a certificate check that blocks one of them (rustls-platform-verifier 0.7.1
/// can block in Windows revocation retrieval) does not stop the other from driving I/O. Callers
/// wait on their own thread and race the request against cancellation, so the wait never
/// depends on a worker that is stuck.
pub struct Reactor {
    runtime: Mutex<Option<Runtime>>,
    handle: Mutex<Handle>,
    in_flight: Arc<AtomicUsize>,
    abandons: bool,
}

/// A spawned request that is aborted when dropped, which is how a cancelled request is dropped.
pub struct Task<T>(tokio::task::JoinHandle<T>, Arc<AtomicUsize>);

impl<T> Future for Task<T> {
    /// `None` when the task was aborted or panicked.
    type Output = Option<T>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0).poll(cx).map(Result::ok)
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.0.abort();
        self.1.fetch_sub(1, Ordering::SeqCst);
    }
}

fn build() -> io::Result<Runtime> {
    Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("net-reactor")
        .enable_all()
        .build()
}

impl Reactor {
    pub fn new() -> io::Result<Self> {
        Self::with_abandonment(cfg!(windows))
    }

    /// `abandons` makes [`Reactor::abandon`] replace the runtime, leaving the old workers behind.
    pub fn with_abandonment(abandons: bool) -> io::Result<Self> {
        let runtime = build()?;
        let handle = runtime.handle().clone();
        Ok(Self {
            runtime: Mutex::new(Some(runtime)),
            handle: Mutex::new(handle),
            in_flight: Arc::default(),
            abandons,
        })
    }

    fn handle(&self) -> Handle {
        self.handle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn spawn<T: Send + 'static>(
        &self,
        future: impl Future<Output = T> + Send + 'static,
    ) -> Task<T> {
        let handle = self.handle.lock().unwrap_or_else(PoisonError::into_inner);
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        Task(handle.spawn(future), Arc::clone(&self.in_flight))
    }

    /// Drive `future` on the calling thread while the workers serve I/O and timers.
    pub fn block_on<T>(&self, future: impl Future<Output = T>) -> T {
        self.handle().block_on(future)
    }

    /// Drop a cancelled request. On platforms where verification can block a worker, and only
    /// when nothing else is in flight, also leave the old workers behind rather than wait for
    /// them.
    pub fn abandon<T>(&self, task: Option<Task<T>>) {
        drop(task);
        if !self.abandons {
            return;
        }
        let mut handle = self.handle.lock().unwrap_or_else(PoisonError::into_inner);
        if self.in_flight.load(Ordering::SeqCst) != 0 {
            return;
        }
        let Ok(fresh) = build() else { return };
        *handle = fresh.handle().clone();
        let old = self
            .runtime
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(fresh);
        drop(handle);
        if let Some(old) = old {
            old.shutdown_background();
        }
    }
}

impl Drop for Reactor {
    fn drop(&mut self) {
        let runtime = self
            .runtime
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(runtime) = runtime {
            // A system DNS lookup or a blocked verifier can outlive the transport.
            runtime.shutdown_background();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::{Duration, Instant},
    };

    #[test]
    fn a_dropped_task_is_aborted() {
        struct Flag(Arc<AtomicBool>);
        impl Drop for Flag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let reactor = Reactor::with_abandonment(false).unwrap();
        let dropped = Arc::new(AtomicBool::new(false));
        let flag = Flag(Arc::clone(&dropped));
        let task = reactor.spawn(async move {
            let _flag = flag;
            std::future::pending::<()>().await;
        });
        drop(task);
        let start = Instant::now();
        while !dropped.load(Ordering::SeqCst) {
            assert!(start.elapsed() < Duration::from_secs(1));
            std::thread::yield_now();
        }
    }

    #[test]
    fn a_blocked_worker_is_left_behind_and_the_reactor_keeps_working() {
        let reactor = Reactor::with_abandonment(true).unwrap();
        let (release, blocked) = mpsc::channel::<()>();
        let (started, running) = mpsc::channel();
        let stuck = reactor.spawn(async move {
            started.send(()).unwrap();
            let _ = blocked.recv();
        });
        running.recv_timeout(Duration::from_secs(1)).unwrap();
        reactor.abandon(Some(stuck));
        assert_eq!(reactor.block_on(reactor.spawn(async { 7 })), Some(7));
        drop(release);
    }

    #[test]
    fn abandoning_one_request_leaves_a_concurrent_one_running() {
        let reactor = Reactor::with_abandonment(true).unwrap();
        let (finish, finished) = tokio::sync::oneshot::channel::<()>();
        let other = reactor.spawn(async move {
            let _ = finished.await;
            1
        });
        let cancelled = reactor.spawn(std::future::pending::<()>());
        reactor.abandon(Some(cancelled));
        finish.send(()).unwrap();
        assert_eq!(reactor.block_on(other), Some(1));
    }
}
