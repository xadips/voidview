//! HTTP calls for account operations. The transport seam keeps protocol tests offline.
use std::{future::Future, pin::Pin, time::Duration};

use bytes::Bytes;
use zeroize::Zeroizing;

pub use net::USER_AGENT;
use net::{MARKET_MIN_GAP, RequestPacer};
use reqwest::header::HeaderValue;

use crate::{MarketError, MarketRequest, MarketResponse, MarketTransport, Method, RequestControl};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Longer than the price path's eight seconds because the item table is 1.61 MB against a few
/// kilobytes, and a slow connection reading it is not a failure.
const TOTAL_TIMEOUT: Duration = Duration::from_secs(30);
/// The cap on any response this transport will read.
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// One reactor and two long-lived clients. Unauthenticated reads reuse connections. A request
/// that carries credentials, or changes anything, uses a client that never pools and holds its
/// connection at the admission gate, so it leaves only after the owner has admitted it on a
/// connection that already exists.
pub struct MarketHttp {
    reactor: net::Reactor,
    client: reqwest::Client,
    gated_client: reqwest::Client,
    gate: net::AdmissionGate,
    pacer: RequestPacer,
}

type Configure = dyn Fn(reqwest::ClientBuilder) -> Result<reqwest::ClientBuilder, MarketError>;

/// Never cancelled and always admitted, for callers without an owner to cancel them.
struct Uncontrolled;

impl RequestControl for Uncontrolled {
    fn sleep(&self, duration: Duration) -> bool {
        std::thread::sleep(duration);
        true
    }

    fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(std::future::pending())
    }

    fn admit(&self) -> bool {
        true
    }
}

impl MarketHttp {
    /// A transport pacing against `pacer`.
    ///
    /// The pacer is passed in rather than created here because the anonymous price path is the
    /// other caller against the same three-per-second budget, and two clocks would jointly spend
    /// six.
    pub fn new(pacer: RequestPacer) -> Result<Self, MarketError> {
        Self::with_clients(pacer, &Ok)
    }

    fn with_clients(pacer: RequestPacer, configure: &Configure) -> Result<Self, MarketError> {
        let builder = || {
            configure(
                net::async_client_builder()
                    .connect_timeout(CONNECT_TIMEOUT)
                    .timeout(TOTAL_TIMEOUT)
                    .http1_only()
                    .retry(reqwest::retry::never()),
            )
        };
        let gate = net::AdmissionGate::default();
        let client = builder()?.build();
        let gated_client = builder()?
            .pool_max_idle_per_host(0)
            .connector_layer(gate.layer())
            .build();
        Ok(Self {
            reactor: net::Reactor::new().map_err(|_| MarketError::Unreachable)?,
            client: client.map_err(|_| MarketError::Unreachable)?,
            gated_client: gated_client.map_err(|_| MarketError::Unreachable)?,
            gate,
            pacer,
        })
    }

    fn build_request(
        client: &reqwest::Client,
        request: MarketRequest,
    ) -> Result<reqwest::Request, MarketError> {
        let mut builder = match request.method {
            Method::Get => client.get(&request.url),
            Method::Post => client.post(&request.url),
            Method::Patch => client.patch(&request.url),
            Method::Delete => client.delete(&request.url),
        };
        if is_crossplay_public_book(&request) {
            builder = builder.header("Platform", "pc").header("Crossplay", "true");
        }
        if let Some(header) = authorization_header(request.token.as_ref(), &request.url)? {
            builder = builder.header(reqwest::header::AUTHORIZATION, header);
        }
        if let Some(body) = request.body {
            builder = builder
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(Bytes::from_owner(body));
        }
        builder.build().map_err(|_| MarketError::Unreachable)
    }

    async fn fetch(
        client: reqwest::Client,
        request: reqwest::Request,
    ) -> Result<MarketResponse, MarketError> {
        let mut response = client
            .execute(request)
            .await
            .map_err(|_| MarketError::Unreachable)?;
        let status = response.status().as_u16();
        let authorization = response
            .headers()
            .get(reqwest::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(|value| Zeroizing::new(value.to_owned()));
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| MarketError::Unreachable)?
        {
            if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(body.len()) {
                return Err(MarketError::Malformed);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(MarketResponse {
            status,
            authorization,
            body,
        })
    }

    fn send_read(
        &self,
        request: MarketRequest,
        control: &dyn RequestControl,
    ) -> Result<MarketResponse, MarketError> {
        let request = Self::build_request(&self.client, request)?;
        if !control.admit() {
            return Err(MarketError::Unreachable);
        }
        let mut task = self
            .reactor
            .spawn(Self::fetch(self.client.clone(), request));
        let result = self.reactor.block_on(async {
            tokio::select! {
                biased;
                () = control.cancelled() => None,
                result = &mut task => Some(result),
            }
        });
        let Some(result) = result else {
            self.reactor.abandon(Some(task));
            return Err(MarketError::Unreachable);
        };
        result.unwrap_or(Err(MarketError::Unreachable))
    }

    /// The request is held after its connection is made. An unadmitted request is dropped
    /// there, so it never reaches the server; an admitted mutation runs to its bounded result.
    fn send_gated(
        &self,
        request: MarketRequest,
        control: &dyn RequestControl,
        drain: bool,
    ) -> Result<MarketResponse, MarketError> {
        let request = Self::build_request(&self.gated_client, request)?;
        let mut task = None;
        let result = self.reactor.block_on(self.gate.run(
            &self.reactor,
            &mut task,
            control.cancelled(),
            || control.admit(),
            drain,
            Self::fetch(self.gated_client.clone(), request),
        ));
        let Some(result) = result else {
            self.reactor.abandon(task);
            return Err(MarketError::Unreachable);
        };
        result
    }
}

impl MarketTransport for MarketHttp {
    fn send_controlled(
        &self,
        request: MarketRequest,
        control: &dyn RequestControl,
        mutation: bool,
    ) -> Result<MarketResponse, MarketError> {
        if !self
            .pacer
            .take_slot_with(MARKET_MIN_GAP, |duration| control.sleep(duration))
        {
            return Err(MarketError::Unreachable);
        }
        let changes = request.method != Method::Get;
        if changes || request.token.is_some() {
            self.send_gated(request, control, changes || mutation)
        } else {
            self.send_read(request, control)
        }
    }

    fn send(&self, request: MarketRequest) -> Result<MarketResponse, MarketError> {
        self.send_controlled(request, &Uncontrolled, false)
    }
}

// These headers apply only to the anonymous public order-book endpoint.
fn is_crossplay_public_book(request: &MarketRequest) -> bool {
    if request.method != Method::Get || request.token.is_some() {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(&request.url) else {
        return false;
    };
    if url.scheme() != "https"
        || url.host_str() != Some("api.warframe.market")
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    let Some(segments) = url.path_segments() else {
        return false;
    };
    let segments: Vec<_> = segments.collect();
    matches!(segments.as_slice(), ["v2", "orders", "itemId", id, "top"] if !id.is_empty())
}

/// Label the credential with the scheme the route being called expects.
///
/// One token authenticates both versions, but under different names: v1 issued it and calls it
/// `JWT`, and v2 wants `Bearer`. Sending the wrong label is a 401 that looks exactly like an
/// expired credential, which would send the player to re-link an account that was fine.
fn authorization_header(
    token: Option<&crate::MarketToken>,
    url: &str,
) -> Result<Option<HeaderValue>, MarketError> {
    let Some(token) = token else {
        return Ok(None);
    };
    let scheme = if url.contains("/v1/") {
        "JWT"
    } else {
        "Bearer"
    };
    let token = token.expose().trim_end();
    let capacity = scheme.len().saturating_add(1).saturating_add(token.len());
    let mut value = Zeroizing::new(Vec::with_capacity(capacity));
    value.extend_from_slice(scheme.as_bytes());
    if !token.is_empty() {
        value.push(b' ');
        value.extend_from_slice(token.as_bytes());
    }
    let bytes = Bytes::from_owner(value);
    let mut header = HeaderValue::from_maybe_shared(bytes).map_err(|_| MarketError::Unreachable)?;
    header.set_sensitive(true);
    Ok(Some(header))
}

#[cfg(test)]
mod tests {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../net/tests/support/accept_loopback.rs"
    ));

    #[test]
    fn authenticated_transport_sends_identity_and_does_not_forward_credentials_on_redirect() {
        use crate::{MarketRequest, MarketToken, MarketTransport, Method};
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v2/test", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut stream = accept_loopback(&listener);
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut chunk).unwrap();
                assert_ne!(n, 0);
                request.extend_from_slice(&chunk[..n]);
            }
            stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            String::from_utf8(request).unwrap()
        });
        let transport = loopback_transport(net::RequestPacer::new());
        let response = transport
            .send(MarketRequest {
                method: Method::Get,
                url,
                token: Some(MarketToken::new("test-token".into())),
                body: None,
            })
            .unwrap();
        assert_eq!(response.status, 302);
        let request = server.join().unwrap().to_ascii_lowercase();
        assert!(request.contains(&format!(
            "user-agent: {}\r\n",
            net::USER_AGENT.to_ascii_lowercase()
        )));
        assert!(request.contains("authorization: bearer test-token\r\n"));
    }

    use super::*;
    use crate::MarketToken;
    #[cfg(not(windows))]
    use std::{io, sync::Arc};

    fn loopback_transport(pacer: RequestPacer) -> MarketHttp {
        MarketHttp::with_clients(pacer, &|client| Ok(client.no_proxy())).unwrap()
    }

    #[test]
    fn public_books_request_crossplay_without_affecting_other_routes() {
        let client = net::async_client_builder().build().unwrap();
        let top = "https://api.warframe.market/v2/orders/itemId/abc/top?rank=3&subtype=blueprint";
        let request = |url: &str, method, token| MarketRequest {
            method,
            url: url.into(),
            token,
            body: None,
        };
        let built = MarketHttp::build_request(&client, request(top, Method::Get, None)).unwrap();
        assert_eq!(built.url().as_str(), top);
        assert_eq!(built.headers()["platform"], "pc");
        assert_eq!(built.headers()["crossplay"], "true");
        assert!(!built.headers().contains_key("authorization"));
        for request in [
            request(top, Method::Get, Some(MarketToken::new("test".into()))),
            request(top, Method::Post, None),
            request(
                "https://api.warframe.market/v2/orders/itemId/abc",
                Method::Get,
                None,
            ),
            request(
                "https://api.warframe.market/v2/orders/itemId/abc/top/extra",
                Method::Get,
                None,
            ),
            request(
                "https://api.warframe.market:444/v2/orders/itemId/abc/top",
                Method::Get,
                None,
            ),
            request(
                "https://example.com/v2/orders/itemId/abc/top",
                Method::Get,
                None,
            ),
        ] {
            let built = MarketHttp::build_request(&client, request).unwrap();
            assert!(!built.headers().contains_key("platform"));
            assert!(!built.headers().contains_key("crossplay"));
        }
    }

    #[test]
    fn authorization_is_sensitive_and_uses_the_route_scheme() {
        for (url, token, expected) in [
            ("https://example.invalid/v1/auth/signin", "", "JWT"),
            (
                "https://example.invalid/v1/test",
                "test-token",
                "JWT test-token",
            ),
            (
                "https://example.invalid/v2/test",
                "test-token",
                "Bearer test-token",
            ),
        ] {
            let header = authorization_header(Some(&MarketToken::new(token.into())), url)
                .unwrap()
                .unwrap();
            assert!(header.is_sensitive());
            assert_eq!(header.to_str().unwrap(), expected);
        }
    }

    #[test]
    fn invalid_token_reports_unreachable_without_sending() {
        assert!(matches!(
            authorization_header(
                Some(&MarketToken::new("bad\nheader".into())),
                "https://example.invalid/v2/test"
            ),
            Err(MarketError::Unreachable)
        ));
    }

    #[derive(Default)]
    struct Control {
        state: std::sync::Mutex<(bool, Option<std::task::Waker>, usize)>,
        changed: std::sync::Condvar,
        waiting: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
        superseded: std::sync::atomic::AtomicBool,
    }

    impl Control {
        fn cancel(&self) {
            let mut state = self.state.lock().unwrap();
            state.0 = true;
            if let Some(waker) = state.1.take() {
                waker.wake();
            }
            self.changed.notify_all();
        }
    }

    impl RequestControl for Control {
        fn sleep(&self, duration: Duration) -> bool {
            if !duration.is_zero()
                && let Some(waiting) = self.waiting.lock().unwrap().take()
            {
                let _ = waiting.send(());
            }
            let state = self.state.lock().unwrap();
            let (state, _) = self
                .changed
                .wait_timeout_while(state, duration, |state| !state.0)
                .unwrap();
            !state.0
        }

        fn cancelled(
            &self,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
            Box::pin(std::future::poll_fn(|cx| {
                let mut state = self.state.lock().unwrap();
                if state.0 {
                    std::task::Poll::Ready(())
                } else {
                    state.1 = Some(cx.waker().clone());
                    std::task::Poll::Pending
                }
            }))
        }

        fn admit(&self) -> bool {
            let mut state = self.state.lock().unwrap();
            if state.0 || self.superseded.load(std::sync::atomic::Ordering::SeqCst) {
                return false;
            }
            state.2 += 1;
            true
        }
    }

    #[cfg(not(windows))]
    fn proxied_transport(proxy: String, root: &'static [u8]) -> MarketHttp {
        MarketHttp::with_clients(RequestPacer::new(), &move |client| {
            let root =
                reqwest::Certificate::from_der(root).map_err(|_| MarketError::Unreachable)?;
            let proxy = reqwest::Proxy::all(&proxy).map_err(|_| MarketError::Unreachable)?;
            Ok(client.proxy(proxy).add_root_certificate(root))
        })
        .unwrap()
    }

    fn request(url: String, method: Method) -> MarketRequest {
        MarketRequest {
            method,
            url,
            token: Some(MarketToken::new("fixture-token".into())),
            body: None,
        }
    }

    #[test]
    fn sequential_requests_reuse_one_connection() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v2/test", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut socket = accept_loopback(&listener);
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut chunk = [0; 1024];
            for _ in 0..2 {
                let mut request = Vec::new();
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = socket.read(&mut chunk).unwrap();
                    assert_ne!(n, 0, "the second request needed a new connection");
                    request.extend_from_slice(&chunk[..n]);
                }
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                    .unwrap();
            }
        });
        let transport = loopback_transport(RequestPacer::new());
        for _ in 0..2 {
            assert_eq!(
                transport
                    .send(MarketRequest {
                        token: None,
                        ..request(url.clone(), Method::Get)
                    })
                    .unwrap()
                    .status,
                200
            );
        }
        server.join().unwrap();
    }

    #[test]
    fn cancelling_while_paced_prevents_mutation_admission_and_send() {
        use std::sync::{Arc, mpsc};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/v2/test", listener.local_addr().unwrap());
        let pacer = RequestPacer::new();
        pacer.take_slot(MARKET_MIN_GAP);
        let transport = loopback_transport(pacer);
        let control = Arc::new(Control::default());
        let (waiting, waited) = mpsc::channel();
        *control.waiting.lock().unwrap() = Some(waiting);
        let worker_control = Arc::clone(&control);
        let worker = std::thread::spawn(move || {
            transport.send_controlled(request(url, Method::Delete), &*worker_control, true)
        });
        waited.recv_timeout(Duration::from_secs(30)).unwrap();
        control.cancel();
        assert!(matches!(
            worker.join().unwrap(),
            Err(MarketError::Unreachable)
        ));
        assert_eq!(control.state.lock().unwrap().2, 0);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    // The DER files are synthetic, public test material used only by this loopback server.
    #[cfg(not(windows))]
    #[test]
    fn proxy_connect_gate_enforces_cancellation_generation_and_one_admission() {
        use std::io::{Read, Write};
        use std::sync::atomic::Ordering;
        use std::sync::mpsc;
        let cert = include_bytes!("../tests/fixtures/synthetic-loopback-server.der");
        let key = include_bytes!("../tests/fixtures/synthetic-loopback-server.key.der");
        let ca = include_bytes!("../tests/fixtures/synthetic-loopback-ca.der");
        for scenario in ["cancel", "supersede", "supersede-read", "admitted"] {
            let superseded = scenario.starts_with("supersede");
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let proxy = format!("http://{}", listener.local_addr().unwrap());
            let (connect_seen, connected) = mpsc::channel();
            let (release_proxy, proxy_released) = mpsc::channel();
            let (request_seen, requested) = mpsc::channel();
            let (release_response, response_released) = mpsc::channel();
            let server = std::thread::spawn(move || {
                let mut socket = accept_loopback(&listener);
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut proxy_request = Vec::new();
                let mut byte = [0; 1];
                while !proxy_request.ends_with(b"\r\n\r\n") {
                    assert_eq!(socket.read(&mut byte).unwrap(), 1);
                    proxy_request.push(byte[0]);
                }
                assert!(proxy_request.starts_with(b"CONNECT localhost:443 "));
                assert!(!String::from_utf8_lossy(&proxy_request).contains("fixture-token"));
                connect_seen.send(()).unwrap();
                proxy_released
                    .recv_timeout(Duration::from_secs(30))
                    .unwrap();
                if scenario == "cancel" {
                    match socket.read(&mut byte) {
                        Ok(0) => {}
                        Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
                        other => panic!("expected cancelled proxy connection: {other:?}"),
                    }
                    return;
                }
                socket
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .unwrap();
                let config = rustls::ServerConfig::builder()
                    .with_no_client_auth()
                    .with_single_cert(
                        vec![rustls::pki_types::CertificateDer::from(cert.to_vec())],
                        rustls::pki_types::PrivatePkcs8KeyDer::from(key.to_vec()).into(),
                    )
                    .unwrap();
                let session = rustls::ServerConnection::new(Arc::new(config)).unwrap();
                let mut tls = rustls::StreamOwned::new(session, socket);
                let mut request = Vec::new();
                let mut chunk = [0; 2048];
                loop {
                    match tls.read(&mut chunk) {
                        Ok(0) if superseded => return,
                        Err(error)
                            if superseded
                                && matches!(
                                    error.kind(),
                                    io::ErrorKind::ConnectionReset | io::ErrorKind::UnexpectedEof
                                ) =>
                        {
                            return;
                        }
                        Ok(0) => panic!("no admitted request"),
                        Ok(n) => {
                            request.extend_from_slice(&chunk[..n]);
                            assert!(!superseded, "stale request reached TLS server");
                            if request.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                        Err(error) => panic!("TLS request failed: {error}"),
                    }
                }
                let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
                assert!(request.starts_with("delete /v2/test "));
                assert!(request.contains("authorization: bearer fixture-token\r\n"));
                request_seen.send(()).unwrap();
                response_released
                    .recv_timeout(Duration::from_secs(30))
                    .unwrap();
                tls.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                )
                .unwrap();
            });
            let control = Arc::new(Control::default());
            let worker_control = Arc::clone(&control);
            let transport = proxied_transport(proxy, ca);
            let worker = std::thread::spawn(move || {
                let read = scenario == "supersede-read";
                let method = if read { Method::Get } else { Method::Delete };
                transport.send_controlled(
                    request("https://localhost/v2/test".into(), method),
                    &*worker_control,
                    !read,
                )
            });
            connected.recv_timeout(Duration::from_secs(30)).unwrap();
            if scenario == "cancel" {
                control.cancel();
            }
            if superseded {
                control.superseded.store(true, Ordering::SeqCst);
            }
            release_proxy.send(()).unwrap();
            if scenario == "admitted" {
                requested.recv_timeout(Duration::from_secs(30)).unwrap();
                control.cancel();
                assert!(!worker.is_finished());
                release_response.send(()).unwrap();
                assert_eq!(worker.join().unwrap().unwrap().status, 200);
                assert_eq!(control.state.lock().unwrap().2, 1);
            } else {
                assert!(matches!(
                    worker.join().unwrap(),
                    Err(MarketError::Unreachable)
                ));
                assert_eq!(control.state.lock().unwrap().2, 0);
            }
            server.join().unwrap();
        }
    }

    #[test]
    fn reads_cancel_during_headers_and_body_but_admitted_mutations_drain() {
        use std::io::{Read, Write};
        use std::sync::{Arc, mpsc};
        for (mutation, body_gate) in [(false, false), (false, true), (true, false)] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/v2/test", listener.local_addr().unwrap());
            let (ready, waiting) = mpsc::sync_channel(0);
            let (release, released) = mpsc::channel();
            let server = std::thread::spawn(move || {
                let mut stream = accept_loopback(&listener);
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                let mut chunk = [0; 2048];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = stream.read(&mut chunk).unwrap();
                    assert_ne!(n, 0);
                    request.extend_from_slice(&chunk[..n]);
                }
                if body_gate {
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial")
                        .unwrap();
                }
                ready.send(()).unwrap();
                if mutation {
                    released.recv_timeout(Duration::from_secs(30)).unwrap();
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                        .unwrap();
                } else {
                    match stream.read(&mut chunk) {
                        Ok(0) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
                        other => panic!("expected client disconnect, got {other:?}"),
                    }
                }
            });
            let control = Arc::new(Control::default());
            let worker_control = Arc::clone(&control);
            let worker = std::thread::spawn(move || {
                let transport = loopback_transport(RequestPacer::new());
                let method = if mutation {
                    Method::Delete
                } else {
                    Method::Get
                };
                transport.send_controlled(request(url, method), &*worker_control, mutation)
            });
            waiting.recv_timeout(Duration::from_secs(30)).unwrap();
            control.cancel();
            if mutation {
                release.send(()).unwrap();
                assert_eq!(worker.join().unwrap().unwrap().status, 200);
            } else {
                assert!(matches!(
                    worker.join().unwrap(),
                    Err(MarketError::Unreachable)
                ));
            }
            server.join().unwrap();
            assert_eq!(control.state.lock().unwrap().2, 1);
        }
    }
}
