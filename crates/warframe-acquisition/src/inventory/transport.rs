#[cfg(feature = "live")]
use std::time::Duration;
#[cfg(feature = "live")]
use url::Url;

#[cfg(feature = "live")]
use crate::{AcquisitionError, InventoryAuthorization, InventoryCancellation, InventoryTransport};

pub const INVENTORY_ENDPOINT: &str = "https://mobile.warframe.com/api/inventory.php";
pub const MAX_INVENTORY_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
#[cfg(feature = "live")]
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(feature = "live")]
const TOTAL_TIMEOUT: Duration = Duration::from_secs(20);

/// HTTPS adapter for the one pinned Warframe inventory endpoint.
///
/// Redirects are rejected so credentials in the query cannot be forwarded to
/// another origin. The returned bytes exist only in the caller's memory.
#[cfg(feature = "live")]
pub struct InventoryHttpTransport {
    reactor: net::Reactor,
    client: reqwest::Client,
    gate: net::AdmissionGate,
    test_url: Option<Url>,
}

/// For callers with nothing to cancel the request.
#[cfg(feature = "live")]
struct NeverCancelled;

#[cfg(feature = "live")]
impl InventoryCancellation for NeverCancelled {
    fn is_cancelled(&self) -> bool {
        false
    }

    fn cancelled(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(std::future::pending())
    }
}

#[cfg(feature = "live")]
impl InventoryHttpTransport {
    pub fn new() -> Result<Self, AcquisitionError> {
        Self::with_endpoint(None)
    }

    /// A loopback-only endpoint for controlled transport fixtures.
    #[cfg(feature = "test-fixtures")]
    #[doc(hidden)]
    pub fn for_loopback_test(url: &str) -> Result<Self, AcquisitionError> {
        let url = Url::parse(url).map_err(|_| AcquisitionError::InventoryRequestFailed)?;
        let allowed = url.scheme() == "http"
            && url
                .host_str()
                .and_then(|host| host.parse::<std::net::IpAddr>().ok())
                .is_some_and(|ip| ip.is_loopback());
        if !allowed {
            return Err(AcquisitionError::InventoryRequestFailed);
        }
        Self::with_endpoint(Some(url))
    }

    fn with_endpoint(test_url: Option<Url>) -> Result<Self, AcquisitionError> {
        let gate = net::AdmissionGate::default();
        let mut builder = net::async_client_builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TOTAL_TIMEOUT)
            .pool_max_idle_per_host(0)
            .retry(reqwest::retry::never())
            .connector_layer(gate.layer());
        if test_url.is_some() {
            builder = builder.no_proxy();
        }
        Ok(Self {
            reactor: net::Reactor::new().map_err(|_| AcquisitionError::InventoryRequestFailed)?,
            client: builder
                .build()
                .map_err(|_| AcquisitionError::InventoryRequestFailed)?,
            gate,
            test_url,
        })
    }

    fn endpoint(&self) -> Result<Url, AcquisitionError> {
        match &self.test_url {
            Some(url) => Ok(url.clone()),
            None => inventory_url(),
        }
    }

    pub const fn connect_timeout(&self) -> Duration {
        CONNECT_TIMEOUT
    }

    pub const fn total_timeout(&self) -> Duration {
        TOTAL_TIMEOUT
    }

    pub const fn response_limit(&self) -> usize {
        MAX_INVENTORY_RESPONSE_BYTES
    }

    pub const fn follows_redirects(&self) -> bool {
        false
    }

    /// The request carries the account id and nonce, so it is held at connection readiness and
    /// leaves only if the token is still live; cancelled, it is dropped with its connection.
    fn fetch_url(
        &self,
        url: Url,
        cancel: &dyn InventoryCancellation,
    ) -> Result<Vec<u8>, AcquisitionError> {
        if cancel.is_cancelled() {
            return Err(AcquisitionError::InventoryRequestFailed);
        }
        let mut task = None;
        let result = self.reactor.block_on(self.gate.run(
            &self.reactor,
            &mut task,
            cancel.cancelled(),
            || !cancel.is_cancelled(),
            false,
            fetch_body(self.client.clone(), url),
        ));
        let Some(result) = result else {
            self.reactor.abandon(task);
            return Err(AcquisitionError::InventoryRequestFailed);
        };
        result
    }
}

#[cfg(feature = "live")]
impl InventoryTransport for InventoryHttpTransport {
    fn fetch(&self, authorization: &InventoryAuthorization) -> Result<Vec<u8>, AcquisitionError> {
        self.fetch_cancellable(authorization, &NeverCancelled)
    }

    fn fetch_cancellable(
        &self,
        authorization: &InventoryAuthorization,
        cancel: &dyn InventoryCancellation,
    ) -> Result<Vec<u8>, AcquisitionError> {
        let mut url = self.endpoint()?;
        url.query_pairs_mut()
            .append_pair("accountId", authorization.account_id())
            .append_pair("nonce", authorization.nonce());
        self.fetch_url(url, cancel)
    }
}

#[cfg(feature = "live")]
fn inventory_url() -> Result<Url, AcquisitionError> {
    let url =
        Url::parse(INVENTORY_ENDPOINT).map_err(|_| AcquisitionError::InventoryRequestFailed)?;
    if url.scheme() != "https" || url.host_str() != Some("mobile.warframe.com") {
        return Err(AcquisitionError::InventoryRequestFailed);
    }
    Ok(url)
}

#[cfg(feature = "live")]
async fn fetch_body(client: reqwest::Client, url: Url) -> Result<Vec<u8>, AcquisitionError> {
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|_| AcquisitionError::InventoryRequestFailed)?;
    if !response.status().is_success() {
        return Err(AcquisitionError::InventoryRequestFailed);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| AcquisitionError::InventoryRequestFailed)?
    {
        if chunk.len() > MAX_INVENTORY_RESPONSE_BYTES.saturating_sub(bytes.len()) {
            return Err(AcquisitionError::InventoryResponseTooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "live")]
    fn loopback_transport() -> super::InventoryHttpTransport {
        super::InventoryHttpTransport::with_endpoint(Some(
            super::Url::parse("http://127.0.0.1/").unwrap(),
        ))
        .unwrap()
    }

    #[test]
    #[cfg(feature = "live")]
    fn inventory_client_sends_identity_and_refuses_redirects() {
        let inventory = loopback_transport();
        let result = crate::test_http::assert_defaults(|url| {
            inventory.fetch_url(super::Url::parse(url).unwrap(), &super::NeverCancelled)
        });
        assert!(matches!(
            result,
            Err(crate::AcquisitionError::InventoryRequestFailed)
        ));
    }

    #[test]
    #[cfg(feature = "live")]
    fn cancelled_requests_disconnect_during_headers_and_body() {
        use std::future::Future;
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::pin::Pin;
        use std::sync::{Arc, Mutex, mpsc};
        use std::task::{Context, Poll, Waker};
        use std::thread;
        use std::time::Duration;

        #[derive(Default)]
        struct Cancel(Mutex<(bool, Option<Waker>)>);
        impl Cancel {
            fn cancel(&self) {
                let mut state = self.0.lock().unwrap();
                state.0 = true;
                if let Some(waker) = state.1.take() {
                    waker.wake();
                }
            }
        }
        impl crate::InventoryCancellation for Cancel {
            fn is_cancelled(&self) -> bool {
                self.0.lock().unwrap().0
            }
            fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
                Box::pin(std::future::poll_fn(|cx: &mut Context<'_>| {
                    let mut state = self.0.lock().unwrap();
                    if state.0 {
                        Poll::Ready(())
                    } else {
                        state.1 = Some(cx.waker().clone());
                        Poll::Pending
                    }
                }))
            }
        }
        for body_gate in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let (ready, reached) = mpsc::sync_channel(0);
            let server = thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut bytes = [0; 4096];
                let mut request = Vec::new();
                while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                    let count = socket.read(&mut bytes).unwrap();
                    assert_ne!(count, 0);
                    request.extend_from_slice(&bytes[..count]);
                }
                if body_gate {
                    socket
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial")
                        .unwrap();
                }
                ready.send(()).unwrap();
                match socket.read(&mut bytes) {
                    Ok(0) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
                    other => panic!("expected client disconnect, got {other:?}"),
                }
            });
            let cancel = Arc::new(Cancel::default());
            let token = Arc::clone(&cancel);
            let request = thread::spawn(move || {
                loopback_transport().fetch_url(
                    super::Url::parse(&format!("http://{address}/")).unwrap(),
                    &*token,
                )
            });
            reached.recv_timeout(Duration::from_secs(30)).unwrap();
            cancel.cancel();
            assert!(request.join().unwrap().is_err());
            server.join().unwrap();
        }
    }

    #[test]
    #[cfg(feature = "live")]
    fn oversize_bodies_are_refused() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url =
            super::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            let mut chunk = [0; 1024];
            let length = super::MAX_INVENTORY_RESPONSE_BYTES + 1;
            let mut request = Vec::new();
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = socket.read(&mut chunk).unwrap();
                assert_ne!(n, 0);
                request.extend_from_slice(&chunk[..n]);
            }
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
            socket.write_all(head.as_bytes()).unwrap();
            let _ = socket.write_all(&vec![b'x'; length]);
        });
        let transport = loopback_transport();
        assert_eq!(
            transport.fetch_url(url, &super::NeverCancelled),
            Err(crate::AcquisitionError::InventoryResponseTooLarge)
        );
        server.join().unwrap();
    }
}
