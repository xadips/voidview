//! Admission at connection readiness: a request that carries credentials leaves only after its
//! owner has admitted it on a connection that already exists.

use std::{
    future::Future,
    io,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    task::{Context, Poll},
};

use tower::{Layer, Service};

use crate::{Reactor, Task};

type Channels = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

/// Holds one request at a time after its connection is made, until it is admitted.
///
/// Use with a client that never pools and never retries, built with [`AdmissionGate::layer`].
#[derive(Default)]
pub struct AdmissionGate {
    channels: Arc<Mutex<Option<Channels>>>,
    one_request: tokio::sync::Mutex<()>,
}

#[derive(Clone)]
pub struct AdmissionLayer(Arc<Mutex<Option<Channels>>>);

#[derive(Clone)]
pub struct AdmissionService<S> {
    inner: S,
    channels: Arc<Mutex<Option<Channels>>>,
}

impl<S> Layer<S> for AdmissionLayer {
    type Service = AdmissionService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        AdmissionService {
            inner,
            channels: Arc::clone(&self.0),
        }
    }
}

impl<S, Request> Service<Request> for AdmissionService<S>
where
    S: Service<Request>,
    S::Future: Send + 'static,
    S::Response: Send + 'static,
    S::Error: From<io::Error> + Send + 'static,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Request) -> Self::Future {
        let channels = self
            .channels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some((ready, permit)) = channels else {
            return Box::pin(async {
                Err(io::Error::other("a second connection was refused").into())
            });
        };
        let connecting = self.inner.call(request);
        Box::pin(async move {
            let connection = connecting.await?;
            ready
                .send(())
                .map_err(|()| io::Error::other("request owner departed"))?;
            permit
                .await
                .map_err(|_| io::Error::other("request was not admitted"))?;
            Ok(connection)
        })
    }
}

impl AdmissionGate {
    pub fn layer(&self) -> AdmissionLayer {
        AdmissionLayer(Arc::clone(&self.channels))
    }

    /// Run `request` on the reactor, holding it at readiness until `admit` says it may go.
    ///
    /// `None` when cancelled, refused or lost; the task is left in `slot` so the caller can
    /// [`Reactor::abandon`] it. With `drain`, an admitted request runs to its result even if
    /// cancelled later; otherwise cancellation still drops it.
    pub async fn run<T: Send + 'static>(
        &self,
        reactor: &Reactor,
        slot: &mut Option<Task<T>>,
        cancelled: impl Future<Output = ()>,
        admit: impl FnOnce() -> bool,
        drain: bool,
        request: impl Future<Output = T> + Send + 'static,
    ) -> Option<T> {
        tokio::pin!(cancelled);
        let _one = tokio::select! {
            biased;
            () = &mut cancelled => return None,
            guard = self.one_request.lock() => guard,
        };
        let (ready_send, ready) = tokio::sync::oneshot::channel();
        let (permit, permit_receive) = tokio::sync::oneshot::channel();
        *self.channels.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((ready_send, permit_receive));
        let task = slot.insert(reactor.spawn(request));
        tokio::select! {
            biased;
            () = &mut cancelled => return None,
            result = &mut *task => return result,
            ready = ready => {
                if ready.is_err() || !admit() || permit.send(()).is_err() {
                    return None;
                }
            }
        }
        if drain {
            return task.await;
        }
        tokio::select! {
            biased;
            () = &mut cancelled => None,
            result = &mut *task => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Read,
        net::TcpListener,
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Duration,
    };

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/accept_loopback.rs"
    ));

    /// Stand-in for a certificate check that stalls readiness: the request is held until the
    /// owner's answer, and cancelling meanwhile means no request bytes ever leave.
    #[test]
    fn a_request_cancelled_while_readiness_stalls_sends_no_bytes() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://{}/private?nonce=secret",
            listener.local_addr().unwrap()
        );
        let server = std::thread::spawn(move || {
            let mut socket = accept_loopback(&listener);
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut bytes = Vec::new();
            let _ = socket.read_to_end(&mut bytes);
            bytes
        });
        let gate = AdmissionGate::default();
        let client = crate::async_client_builder()
            .no_proxy()
            .pool_max_idle_per_host(0)
            .connector_layer(gate.layer())
            .build()
            .unwrap();
        let reactor = Reactor::new().unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (stalled, entered) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let owner = std::thread::scope(|scope| {
            let owner_flag = Arc::clone(&cancelled);
            scope.spawn(move || {
                entered.recv_timeout(Duration::from_secs(60)).unwrap();
                owner_flag.store(true, Ordering::SeqCst);
                release.send(()).unwrap();
            });
            let mut task = None;
            reactor.block_on(gate.run(
                &reactor,
                &mut task,
                std::future::pending(),
                || {
                    stalled.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(60)).unwrap();
                    !cancelled.load(Ordering::SeqCst)
                },
                false,
                async move {
                    client
                        .get(url)
                        .send()
                        .await
                        .map(|response| response.status())
                },
            ))
        });
        assert!(owner.is_none());
        assert!(server.join().unwrap().is_empty(), "request bytes were sent");
    }
}
