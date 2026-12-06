use std::io::{self, Read};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use runtime::CancelToken;
use warframe_acquisition::{CatalogFetch, CatalogSource};

/// Only a bounded public read is allowed to outlive the owning worker; no cache or store writes
/// and no game access run on this helper.
pub(super) fn public_read<T: Send + 'static>(
    cancel: &CancelToken,
    fetch: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    if cancel.is_cancelled() {
        return None;
    }
    let (reply, result) = PublicReadReply::channel();
    thread::Builder::new()
        .name("voidview-public-fetch".into())
        .spawn(move || reply.run(fetch))
        .ok()?;
    result.wait(cancel)
}

struct PublicReadReply<T> {
    send: mpsc::SyncSender<T>,
    finished: CancelToken,
}

struct PublicReadResult<T> {
    receive: mpsc::Receiver<T>,
    finished: CancelToken,
}

impl<T> PublicReadReply<T> {
    fn channel() -> (Self, PublicReadResult<T>) {
        let (send, receive) = mpsc::sync_channel(1);
        let finished = CancelToken::new();
        let reply = Self {
            send,
            finished: finished.clone(),
        };
        (reply, PublicReadResult { receive, finished })
    }

    fn run(self, fetch: impl FnOnce() -> T) {
        if let Ok(value) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(fetch)) {
            let _ = self.send.send(value);
        }
    }
}

impl<T> Drop for PublicReadReply<T> {
    fn drop(&mut self) {
        self.finished.cancel();
    }
}

impl<T> PublicReadResult<T> {
    fn wait(self, cancel: &CancelToken) -> Option<T> {
        while CancelToken::sleep_any(&[cancel, &self.finished], Duration::from_secs(3600)) {}
        if cancel.is_cancelled() {
            None
        } else {
            self.receive.try_recv().ok()
        }
    }
}

pub(super) struct CancellableCatalog<'a> {
    pub(super) source: Arc<dyn CatalogSource + Send + Sync>,
    pub(super) cancel: &'a CancelToken,
}

impl CatalogSource for CancellableCatalog<'_> {
    fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
        let source = Arc::clone(&self.source);
        public_read(self.cancel, move || source.fetch()).unwrap_or(Err(CatalogFetch::Unavailable))
    }

    fn open(&self) -> Result<Box<dyn Read + Send>, CatalogFetch> {
        let source = Arc::clone(&self.source);
        open_catalog(self.cancel, move || source.open())
    }
}

pub(super) fn open_catalog(
    cancel: &CancelToken,
    open: impl FnOnce() -> Result<Box<dyn Read + Send>, CatalogFetch> + Send + 'static,
) -> Result<Box<dyn Read + Send>, CatalogFetch> {
    if cancel.is_cancelled() {
        return Err(CatalogFetch::Unavailable);
    }
    let (request, requests) = mpsc::channel::<CatalogReadRequest>();
    let (opened, result) = PublicReadReply::channel();
    let worker_cancel = cancel.clone();
    thread::Builder::new()
        .name("voidview-public-catalog".into())
        .spawn(move || {
            let mut body = None;
            opened.run(|| {
                body = Some(open()?);
                Ok(())
            });
            if let Some(mut body) = body {
                for request in requests {
                    if worker_cancel.is_cancelled() {
                        break;
                    }
                    request.read(&mut body);
                }
            }
        })
        .map_err(|_| CatalogFetch::Unavailable)?;
    result.wait(cancel).ok_or(CatalogFetch::Unavailable)??;
    Ok(Box::new(CatalogBody {
        request,
        cancel: cancel.clone(),
        buffer: Vec::new(),
    }))
}

struct CatalogReadRequest {
    buffer: Vec<u8>,
    reply: PublicReadReply<(Vec<u8>, io::Result<usize>)>,
}

impl CatalogReadRequest {
    fn read(self, body: &mut dyn Read) {
        let Self { mut buffer, reply } = self;
        reply.run(|| {
            let result = body.read(&mut buffer);
            (buffer, result)
        });
    }
}

/// Drives at most one read at a time, keeping the helper off the cache and store.
struct CatalogBody {
    request: mpsc::Sender<CatalogReadRequest>,
    cancel: CancelToken,
    buffer: Vec<u8>,
}

impl Read for CatalogBody {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        const MAX_CHUNK: usize = 64 * 1024;
        if output.is_empty() {
            return Ok(0);
        }
        if self.cancel.is_cancelled() {
            return Err(io::Error::other("catalogue read cancelled"));
        }
        let unavailable = || io::Error::other("catalogue read unavailable");
        self.buffer.resize(output.len().min(MAX_CHUNK), 0);
        let (reply, result) = PublicReadReply::channel();
        self.request
            .send(CatalogReadRequest {
                buffer: std::mem::take(&mut self.buffer),
                reply,
            })
            .map_err(|_| unavailable())?;
        let (buffer, read) = result.wait(&self.cancel).ok_or_else(unavailable)?;
        self.buffer = buffer;
        let size = read?;
        output[..size].copy_from_slice(&self.buffer[..size]);
        Ok(size)
    }
}
