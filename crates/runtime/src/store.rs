//! The store thread: the only thread that touches the SQLite connection.

use std::io;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use thiserror::Error;

type Job<S> = Box<dyn FnOnce(&mut S) + Send>;

#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
#[error("the store thread has stopped")]
pub struct StoreClosed;

/// Why a synchronous store job did not return a value.
#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
pub enum StoreCallError {
    #[error("the store thread has stopped")]
    Closed,
    #[error("the store job failed unexpectedly")]
    Panicked,
}

/// Owns a store value `S` (in production `local_store::SqliteStore`) on a dedicated thread and
/// runs closures against it in submission order. Never call [`Self::call`] from inside a job: it
/// would wait on itself.
pub struct StoreThread<S> {
    jobs: Option<mpsc::Sender<Job<S>>>,
    handle: Option<JoinHandle<()>>,
}

impl<S: Send + 'static> StoreThread<S> {
    pub fn spawn(mut store: S) -> io::Result<Self> {
        let (jobs, queue) = mpsc::channel::<Job<S>>();
        let handle = thread::Builder::new()
            .name("voidview-store".into())
            .spawn(move || {
                for job in queue {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        job(&mut store);
                    }));
                }
            })?;
        Ok(Self {
            jobs: Some(jobs),
            handle: Some(handle),
        })
    }

    /// Runs `job` on the store thread and waits for its result.
    pub fn call<R: Send + 'static>(
        &self,
        job: impl FnOnce(&mut S) -> R + Send + 'static,
    ) -> Result<R, StoreCallError> {
        let (reply, result) = mpsc::sync_channel(1);
        self.exec(move |store| {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(store)))
                .map_err(|_| StoreCallError::Panicked);
            let _ = reply.send(outcome);
        })
        .map_err(|_| StoreCallError::Closed)?;
        result.recv().map_err(|_| StoreCallError::Closed)?
    }

    /// Queues `job` without waiting.
    pub fn exec(&self, job: impl FnOnce(&mut S) + Send + 'static) -> Result<(), StoreClosed> {
        self.jobs
            .as_ref()
            .ok_or(StoreClosed)?
            .send(Box::new(job))
            .map_err(|_| StoreClosed)
    }
}

impl<S> Drop for StoreThread<S> {
    /// Finishes queued jobs, then joins the thread.
    fn drop(&mut self) {
        self.jobs.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{StoreCallError, StoreClosed, StoreThread};

    #[test]
    fn closed_store_keeps_exec_and_call_errors_distinct() {
        let (jobs, queue) = std::sync::mpsc::channel();
        drop(queue);
        let store = StoreThread::<()> {
            jobs: Some(jobs),
            handle: None,
        };
        assert_eq!(store.exec(|_| {}), Err(StoreClosed));
        assert_eq!(store.call(|_| ()), Err(StoreCallError::Closed));
    }
}
