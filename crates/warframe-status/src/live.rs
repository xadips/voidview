use super::*;
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{
    Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError, channel, sync_channel,
};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

/// A presence connection, held for as long as one is wanted.
///
/// The socket worker holds the token in a zeroizing buffer for reconnects until it stops.
pub struct StatusLink {
    commands: Sender<Command>,
    committed: Arc<Mutex<Option<Presence>>>,
    socket: Arc<Mutex<SocketState>>,
    done: Mutex<Option<Receiver<()>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct SocketState {
    closed: bool,
    signed_in: bool,
    active: Option<TcpStream>,
}

impl SocketState {
    fn register(&mut self, stream: &TcpStream) -> Result<bool, SessionError> {
        if self.closed {
            return Ok(false);
        }
        self.active = Some(stream.try_clone().map_err(|_| SessionError::Socket)?);
        Ok(true)
    }

    fn close(&mut self) {
        self.closed = true;
        self.signed_in = false;
        if let Some(socket) = self.active.take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

#[derive(Debug)]
enum SessionError {
    Request,
    Resolve,
    Socket,
    Handshake,
    Send,
    Read,
    Unanswered,
}

fn socket_connector(secure: bool) -> Result<Option<tungstenite::Connector>, SessionError> {
    if !secure {
        return Ok(None);
    }
    net::install_crypto_provider();
    // Windows platform verification can block on synchronous revocation retrieval even after
    // socket shutdown. Preserve tungstenite's native-root/WebPKI verifier to keep joins bounded.
    #[cfg(windows)]
    {
        Ok(None)
    }
    #[cfg(not(windows))]
    {
        let tls = net::platform_tls_config().map_err(|_| SessionError::Handshake)?;
        Ok(Some(tungstenite::Connector::Rustls(std::sync::Arc::new(
            tls,
        ))))
    }
}

enum Command {
    Set(Presence),
    Close,
}

impl StatusLink {
    /// Open the socket and hold the given status on it.
    ///
    /// Returns immediately; the connection is made on its own thread, and `committed` stays `None`
    /// until the server has said what it committed.
    pub fn connect(token: String, initial: Presence) -> Self {
        Self::connect_url(SOCKET_URL.to_owned(), token, initial)
    }

    fn connect_url(url: String, token: String, initial: Presence) -> Self {
        let (commands, inbox) = channel();
        let (done_tx, done_rx) = channel();
        let committed = Arc::new(Mutex::new(None));
        let held = Arc::clone(&committed);
        let socket = Arc::new(Mutex::new(SocketState::default()));
        let worker_socket = Arc::clone(&socket);
        let token = Zeroizing::new(token);
        let worker = std::thread::spawn(move || {
            run_controlled(&url, &token, initial, &inbox, &held, &worker_socket);
            let _ = done_tx.send(());
        });
        Self {
            commands,
            committed,
            socket,
            done: Mutex::new(Some(done_rx)),
            worker: Mutex::new(Some(worker)),
        }
    }

    /// What the server last said the status is, as opposed to what was asked for.
    pub fn committed(&self) -> Option<Presence> {
        *self
            .committed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set(&self, status: Presence) {
        let _ = self.commands.send(Command::Set(status));
    }

    /// Stop and join the socket worker. Safe to call even while another handle is watching.
    pub fn close(&self) {
        let _ = self.commands.send(Command::Close);
        let signed_in = self
            .socket
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .signed_in;
        if signed_in
            && let Some(done) = self
                .done
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
        {
            let _ = done.recv_timeout(Duration::from_secs(2));
        }
        self.socket
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .close();
        let mut worker = self.worker.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(worker) = worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for StatusLink {
    fn drop(&mut self) {
        self.close();
    }
}

type Lookup = (String, u16, Sender<std::io::Result<Vec<SocketAddr>>>);

/// The OS resolver may block indefinitely. Keep at most one credential-free resolver helper per
/// link, rather than creating another thread on every reconnect when DNS is stuck.
struct Resolver(SyncSender<Lookup>);

impl Resolver {
    fn new() -> Self {
        let (send, receive) = sync_channel::<Lookup>(1);
        std::thread::spawn(move || {
            while let Ok((host, port, reply)) = receive.recv() {
                let _ = reply.send(
                    (host.as_str(), port)
                        .to_socket_addrs()
                        .map(|addresses| addresses.collect()),
                );
            }
        });
        Self(send)
    }

    fn resolve(&self, host: String, port: u16) -> Result<Vec<SocketAddr>, SessionError> {
        let (reply, receive) = channel();
        self.0
            .try_send((host, port, reply))
            .map_err(|_| SessionError::Resolve)?;
        receive
            .recv_timeout(Duration::from_secs(1))
            .map_err(|_| SessionError::Resolve)?
            .map_err(|_| SessionError::Resolve)
    }
}

/// [`run_controlled`] with a fresh socket registry, for tests.
#[cfg(test)]
fn run(
    url: &str,
    token: &str,
    initial: Presence,
    inbox: &Receiver<Command>,
    committed: &Mutex<Option<Presence>>,
) {
    run_controlled(
        url,
        token,
        initial,
        inbox,
        committed,
        &Mutex::new(SocketState::default()),
    );
}

/// Connect, sign in, then pump commands until told to stop, reconnecting with backoff in between.
///
/// ponytail: fixed backoff doubling to a minute, no jitter. This is one connection per client, not
/// a fleet; add jitter if warframe.market ever asks for it.
fn run_controlled(
    url: &str,
    token: &str,
    initial: Presence,
    inbox: &Receiver<Command>,
    committed: &Mutex<Option<Presence>>,
    socket: &Mutex<SocketState>,
) {
    // Held across sessions rather than inside one: a status set just before the connection dropped
    // is still what the player asked for, and the reconnect should arrive already holding it.
    let mut wanted = initial;
    let mut backoff = Duration::from_secs(1);
    let resolver = Resolver::new();
    loop {
        // A clean exit is the caller dropping the link, and a refused credential is just as final:
        // reconnecting with the same token that was refused would hammer the server to be told the
        // same thing, and the token only changes by the player linking again, which builds a new
        // link anyway.
        let result = session(url, token, &mut wanted, inbox, committed, socket, &resolver);
        let mut state = socket.lock().unwrap_or_else(PoisonError::into_inner);
        state.active = None;
        state.signed_in = false;
        if state.closed {
            return;
        }
        drop(state);
        let Err(reason) = result else {
            return;
        };
        tracing::debug!(?reason, "presence session ended; retrying");
        *committed.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let deadline = std::time::Instant::now() + backoff;
        loop {
            match inbox.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            {
                Ok(Command::Close) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Command::Set(next)) => wanted = next,
                Err(RecvTimeoutError::Timeout) => break,
            }
        }
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

/// Connect a cancellable socket, returning `None` when the caller closes the link.
fn connect_presence(
    url: &str,
    wanted: &mut Presence,
    inbox: &Receiver<Command>,
    active_socket: &Mutex<SocketState>,
    resolver: &Resolver,
) -> Result<
    Option<tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>>,
    SessionError,
> {
    let request = tungstenite::handshake::client::Request::builder()
        .uri(url)
        .header("User-Agent", net::USER_AGENT)
        .header("Sec-WebSocket-Protocol", SUBPROTOCOL)
        .header("Host", "ws.warframe.market")
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header(
            "Sec-WebSocket-Key",
            tungstenite::handshake::client::generate_key(),
        )
        .body(())
        .map_err(|_| SessionError::Request)?;
    // DNS never sees the token. A stuck OS resolver cannot hold the socket worker on shutdown.
    let host = request
        .uri()
        .host()
        .ok_or(SessionError::Request)?
        .to_owned();
    let port = request
        .uri()
        .port_u16()
        .unwrap_or(if request.uri().scheme_str() == Some("wss") {
            443
        } else {
            80
        });
    let addresses = resolver.resolve(host, port)?;
    let mut stream = None;
    for address in addresses {
        if active_socket
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .closed
        {
            return Ok(None);
        }
        match inbox.try_recv() {
            Ok(Command::Close) | Err(TryRecvError::Disconnected) => return Ok(None),
            Ok(Command::Set(next)) => *wanted = next,
            Err(TryRecvError::Empty) => {}
        }
        if let Ok(connected) = TcpStream::connect_timeout(&address, Duration::from_secs(1)) {
            stream = Some(connected);
            break;
        }
    }
    let stream = stream.ok_or(SessionError::Socket)?;
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .map_err(|_| SessionError::Socket)?;
    stream
        .set_write_timeout(Some(Duration::from_secs(1)))
        .map_err(|_| SessionError::Socket)?;
    if !active_socket
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .register(&stream)?
    {
        return Ok(None);
    }
    match inbox.try_recv() {
        Ok(Command::Close) | Err(TryRecvError::Disconnected) => return Ok(None),
        Ok(Command::Set(next)) => *wanted = next,
        Err(TryRecvError::Empty) => {}
    }
    let connector = socket_connector(request.uri().scheme_str() == Some("wss"))?;
    let (mut socket, _) = tungstenite::client_tls_with_config(request, stream, None, connector)
        .map_err(|_| SessionError::Handshake)?;
    // Reads would otherwise block until the server says something, which can be minutes, and a
    // close asked for in the meantime would sit unsent that whole time. A short read timeout
    // turns the read into a poll the command channel gets a turn between.
    match socket.get_mut() {
        tungstenite::stream::MaybeTlsStream::Plain(stream) => {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
        }
        tungstenite::stream::MaybeTlsStream::Rustls(stream) => {
            let _ = stream
                .sock
                .set_read_timeout(Some(Duration::from_millis(250)));
        }
        _ => {}
    }
    Ok(Some(socket))
}

/// One connection, from handshake to close. `Ok` means the caller asked to stop; `Err` means the
/// connection failed or dropped and is worth retrying.
fn session(
    url: &str,
    token: &str,
    wanted: &mut Presence,
    inbox: &Receiver<Command>,
    committed: &Mutex<Option<Presence>>,
    active_socket: &Mutex<SocketState>,
    resolver: &Resolver,
) -> Result<(), SessionError> {
    let Some(mut socket) = connect_presence(url, wanted, inbox, active_socket, resolver)? else {
        return Ok(());
    };
    let sign_in = tungstenite::Bytes::from_owner(sign_in_frame(token));
    let sign_in = tungstenite::Utf8Bytes::try_from(sign_in).map_err(|_| SessionError::Request)?;
    socket
        .send(tungstenite::Message::Text(sign_in))
        .map_err(|_| SessionError::Send)?;

    let mut signed_in = false;
    let signin_deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut pending_since: Option<std::time::Instant> = None;
    let mut last_retry: Option<std::time::Instant> = None;
    loop {
        let now = std::time::Instant::now();
        if !signed_in && now >= signin_deadline {
            return Err(SessionError::Unanswered);
        }
        if signed_in && *committed.lock().unwrap_or_else(PoisonError::into_inner) != Some(*wanted) {
            let since = *pending_since.get_or_insert(now);
            if now.duration_since(since) >= Duration::from_secs(5) {
                return Err(SessionError::Unanswered);
            }
            if last_retry.is_none_or(|last| now.duration_since(last) >= Duration::from_secs(2)) {
                socket
                    .send(tungstenite::Message::Text(set_status_frame(*wanted).into()))
                    .map_err(|_| SessionError::Send)?;
                last_retry = Some(now);
            }
        } else {
            pending_since = None;
            last_retry = None;
        }
        match inbox.try_recv() {
            Ok(Command::Close) => {
                if signed_in {
                    let _ = socket.send(tungstenite::Message::Text(
                        set_status_frame(Presence::Invisible).into(),
                    ));
                }
                let _ = socket.close(None);
                return Ok(());
            }
            Ok(Command::Set(next)) => {
                // A fresh ask invalidates any in-flight stall count.
                pending_since = None;
                last_retry = Some(std::time::Instant::now());
                *wanted = next;
                if signed_in {
                    socket
                        .send(tungstenite::Message::Text(set_status_frame(next).into()))
                        .map_err(|_| SessionError::Send)?;
                }
            }
            // The sender lives in `StatusLink`, so a disconnected channel is the link dropped.
            Err(TryRecvError::Disconnected) => return Ok(()),
            Err(TryRecvError::Empty) => {}
        }
        let text = match socket.read() {
            Ok(tungstenite::Message::Text(text)) => Some(text),
            // A ping, pong, or close is inbound traffic that answers no status request.
            Ok(_) => None,
            // The read timeout firing is the ordinary quiet case, not a dead connection.
            Err(tungstenite::Error::Io(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                None
            }
            Err(_) => return Err(SessionError::Read),
        };
        if let Some(text) = text {
            if is_signin_refusal(&text) {
                let _ = socket.close(None);
                return Ok(());
            }
            if is_sign_in_success(&text) {
                // The credential was accepted. Ask for the status this socket holds now, rather
                // than waiting for the server to volunteer one: the status event is the server's
                // answer to a set request, not a greeting a fresh connection is guaranteed, so
                // nothing would ever be sent, and the app would have committed a status that was
                // never asked for.
                signed_in = true;
                active_socket
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .signed_in = true;
                pending_since = None;
                last_retry = Some(std::time::Instant::now());
                if *committed.lock().unwrap_or_else(PoisonError::into_inner) != Some(*wanted) {
                    socket
                        .send(tungstenite::Message::Text(set_status_frame(*wanted).into()))
                        .map_err(|_| SessionError::Send)?;
                }
                continue;
            }
            if let Some(status) = committed_status(&text) {
                // The ask was answered.
                if status == *wanted {
                    pending_since = None;
                    last_retry = None;
                }
                *committed.lock().unwrap_or_else(PoisonError::into_inner) = Some(status);
                // Normally a status event is read after the set request answered it. It can also
                // arrive unasked, when the server announces the account's current status. In
                // which case asking for what is already held would be a wasted frame.
                if !signed_in {
                    signed_in = true;
                    active_socket
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .signed_in = true;
                    if status != *wanted {
                        socket
                            .send(tungstenite::Message::Text(set_status_frame(*wanted).into()))
                            .map_err(|_| SessionError::Send)?;
                    }
                }
                continue;
            }
            // Any other frame (the server's periodic reports, orders, chat) answers no status
            // ask, so it must not quiet the stall count below: a chatty server would otherwise
            // mask a status ask whose answer was lost.
        }
    }
}

#[cfg(test)]
mod handshake_tests {
    use std::net::TcpListener;
    use std::sync::Mutex;
    use std::thread;
    use std::time::{Duration, Instant};

    use super::{
        Command, Presence, Resolver, SocketState, StatusLink, run, set_status_frame, sign_in_frame,
    };

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../net/tests/support/accept_loopback.rs"
    ));

    #[test]
    fn socket_connector_uses_the_target_verifier_only_for_wss() {
        assert!(super::socket_connector(false).unwrap().is_none());
        let connector = super::socket_connector(true).unwrap();
        #[cfg(windows)]
        assert!(connector.is_none());
        #[cfg(not(windows))]
        assert!(matches!(connector, Some(tungstenite::Connector::Rustls(_))));
    }

    #[test]
    fn a_poisoned_socket_or_status_lock_does_not_panic_callers() {
        let (commands, _inbox) = std::sync::mpsc::channel();
        let link = StatusLink {
            commands,
            committed: std::sync::Arc::new(Mutex::new(Some(Presence::Online))),
            socket: std::sync::Arc::new(Mutex::new(SocketState::default())),
            done: Mutex::new(None),
            worker: Mutex::new(None),
        };
        std::thread::scope(|scope| {
            let _ = scope
                .spawn(|| {
                    let _held = link.committed.lock().unwrap();
                    panic!("poison status");
                })
                .join();
            let _ = scope
                .spawn(|| {
                    let _held = link.socket.lock().unwrap();
                    panic!("poison socket");
                })
                .join();
            let _ = scope
                .spawn(|| {
                    let _held = link.worker.lock().unwrap();
                    panic!("poison worker");
                })
                .join();
        });
        assert_eq!(link.committed(), Some(Presence::Online));
        link.close();
        link.close();
    }

    #[test]
    fn closed_socket_state_refuses_late_registration_and_shuts_down_registered_socket() {
        use std::io::Read;
        use std::net::TcpStream;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();

        let mut closed_first = SocketState::default();
        closed_first.close();
        assert!(!closed_first.register(&client).unwrap());
        assert!(closed_first.active.is_none());

        let mut registered_first = SocketState::default();
        assert!(registered_first.register(&client).unwrap());
        registered_first.close();
        assert!(!registered_first.register(&client).unwrap());
        assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0);
    }

    #[test]
    fn stalled_dns_has_a_bounded_queue() {
        let (send, _receive) = std::sync::mpsc::sync_channel(1);
        let (reply, _answer) = std::sync::mpsc::channel();
        send.try_send(("unused".to_owned(), 443, reply)).unwrap();
        let resolver = Resolver(send);
        assert!(resolver.resolve("unused".into(), 443).is_err());
    }

    #[test]
    fn close_interrupts_reconnect_backoff_and_joins() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let link = StatusLink::connect_url(
            format!("ws://{address}/"),
            "test-token".into(),
            Presence::Online,
        );
        thread::sleep(Duration::from_millis(150));
        link.close();
        assert!(link.worker.lock().unwrap().is_none());
        link.close();
    }

    #[test]
    fn close_interrupts_a_stalled_websocket_handshake() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (accepted, ready) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            accepted.send(()).unwrap();
            let mut bytes = [0; 1024];
            use std::io::Read;
            let mut stream = stream;
            while stream.read(&mut bytes).unwrap_or(0) != 0 {}
        });
        let link = StatusLink::connect_url(
            format!("ws://{address}/"),
            "test-token".into(),
            Presence::Online,
        );
        ready.recv_timeout(Duration::from_secs(30)).unwrap();
        link.close();
        assert!(link.worker.lock().unwrap().is_none());
        server.join().unwrap();
    }

    #[test]
    fn close_interrupts_a_stalled_tls_handshake() {
        use std::io::Read;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (hello, ready) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let mut stream = accept_loopback(&listener);
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut header = [0_u8; 5];
            stream.read_exact(&mut header).unwrap();
            assert_eq!(header[0], 0x16, "expected TLS handshake record");
            let mut handshake_type = [0_u8; 1];
            stream.read_exact(&mut handshake_type).unwrap();
            assert_eq!(handshake_type[0], 0x01, "expected ClientHello");
            hello.send(()).unwrap();
            let mut bytes = [0_u8; 1024];
            while stream.read(&mut bytes).unwrap_or(0) != 0 {}
        });
        let link = StatusLink::connect_url(
            format!("wss://{address}/"),
            "test-token".into(),
            Presence::Online,
        );
        ready.recv_timeout(Duration::from_secs(30)).unwrap();
        let (closed, done) = std::sync::mpsc::channel();
        let closer = thread::spawn(move || {
            link.close();
            closed.send(link.worker.lock().unwrap().is_none()).unwrap();
        });
        assert!(done.recv_timeout(Duration::from_secs(30)).unwrap());
        closer.join().unwrap();
        server.join().unwrap();
    }

    /// Keep reading the socket until a text frame arrives, or the timeout closes it.
    fn read_text(socket: &mut tungstenite::WebSocket<std::net::TcpStream>) -> Option<String> {
        loop {
            match socket.read() {
                Ok(tungstenite::Message::Text(text)) => return Some(text.to_string()),
                Ok(_) => continue,
                Err(_) => return None,
            }
        }
    }

    /// Stand in for warframe.market's own socket server, which echoes the `wfm` subprotocol the
    /// client talked during the handshake.
    // The closure's `Err` is a large HTTP error type, a shape tungstenite forces on this callback.
    #[expect(
        clippy::result_large_err,
        reason = "test handshake preserves the tungstenite error"
    )]
    fn accept_socket(stream: std::net::TcpStream) -> tungstenite::WebSocket<std::net::TcpStream> {
        tungstenite::accept_hdr(
            stream,
            |request: &tungstenite::handshake::server::Request,
             mut response: tungstenite::handshake::server::Response| {
                assert_eq!(
                    request.headers().get("User-Agent").unwrap(),
                    net::USER_AGENT
                );
                let headers = response.headers_mut();
                headers.insert(
                    "Sec-WebSocket-Protocol",
                    "wfm".parse().expect("a valid header value"),
                );
                Ok(response)
            },
        )
        .expect("the server handshakes")
    }

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../net/tests/support/observed_redirects.rs"
    ));

    #[test]
    fn presence_handshake_sends_identity_and_refuses_redirect() {
        use std::io::{Read, Write};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let url = format!("ws://{address}/socket");
        let (finished, done) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let mut stream = accept_loopback(&listener);
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut chunk).unwrap();
                assert_ne!(n, 0);
                request.extend_from_slice(&chunk[..n]);
            }
            write!(stream, "HTTP/1.1 302 Found\r\nLocation: ws://{address}/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            drop(stream);
            let redirected = observed_redirects(listener, done);
            (String::from_utf8(request).unwrap(), redirected)
        });
        let (_commands, inbox) = std::sync::mpsc::channel();
        let result = super::session(
            &url,
            "test-token",
            &mut Presence::Online,
            &inbox,
            &Mutex::new(None),
            &Mutex::new(SocketState::default()),
            &Resolver::new(),
        );
        finished.send(()).unwrap();
        let (request, redirected) = server.join().unwrap();
        assert_eq!(redirected, 0, "the socket followed a redirect");
        assert!(matches!(result, Err(super::SessionError::Handshake)));
        let request = request.to_ascii_lowercase();
        assert!(request.contains(&format!(
            "user-agent: {}\r\n",
            net::USER_AGENT.to_ascii_lowercase()
        )));
        assert!(!request.contains("test-token"));
    }

    #[test]
    fn unrelated_frames_do_not_exhaust_status_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = accept_socket(stream);
            assert!(read_text(&mut socket).is_some());
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|cmd/auth/signIn:ok"}"#.into(),
                ))
                .unwrap();
            assert_eq!(
                read_text(&mut socket),
                Some(set_status_frame(Presence::Online))
            );
            for _ in 0..50 {
                socket
                    .send(tungstenite::Message::Text(
                        r#"{"route":"@wfm|event/reports/online"}"#.into(),
                    ))
                    .unwrap();
            }
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|cmd/status/set:ok","payload":"online"}"#.into(),
                ))
                .unwrap();
            while socket.read().is_ok() {}
        });
        let link = StatusLink::connect_url(url, "test-token".into(), Presence::Online);
        let deadline = Instant::now() + Duration::from_secs(30);
        while link.committed() != Some(Presence::Online) {
            assert!(Instant::now() < deadline, "status did not settle");
            thread::sleep(Duration::from_millis(10));
        }
        link.close();
        server.join().unwrap();
    }

    #[test]
    fn closing_a_signed_in_link_sets_invisible_before_closing() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut socket = accept_socket(stream);
            assert!(read_text(&mut socket).is_some());
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|cmd/auth/signIn:ok"}"#.into(),
                ))
                .unwrap();
            assert_eq!(
                read_text(&mut socket),
                Some(set_status_frame(Presence::Online))
            );
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|cmd/status/set:ok","payload":"online"}"#.into(),
                ))
                .unwrap();
            assert_eq!(
                read_text(&mut socket),
                Some(set_status_frame(Presence::Invisible)),
                "going offline must tell warframe.market to go invisible before closing"
            );
            let mut saw_close = false;
            loop {
                match socket.read() {
                    Ok(tungstenite::Message::Close(_)) => {
                        saw_close = true;
                        break;
                    }
                    Ok(_) => continue,
                    Err(_) => break,
                }
            }
            assert!(saw_close, "going offline must send a WebSocket close frame");
        });
        let link = StatusLink::connect_url(url, "test-token".into(), Presence::Online);
        let deadline = Instant::now() + Duration::from_secs(30);
        while link.committed() != Some(Presence::Online) {
            assert!(Instant::now() < deadline, "status did not settle");
            thread::sleep(Duration::from_millis(10));
        }
        link.close();
        server.join().unwrap();
    }

    #[test]
    fn silent_signin_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut socket = accept_socket(stream);
            assert!(read_text(&mut socket).is_some());
            let _ = socket.read();
        });
        let (_commands, inbox) = std::sync::mpsc::channel();
        let start = Instant::now();
        let result = super::session(
            &url,
            "test-token",
            &mut Presence::Online,
            &inbox,
            &Mutex::new(None),
            &Mutex::new(SocketState::default()),
            &Resolver::new(),
        );
        assert!(matches!(result, Err(super::SessionError::Unanswered)));
        assert!(start.elapsed() >= Duration::from_secs(5));
        server.join().unwrap();
    }

    #[test]
    fn a_link_settles_on_the_status_hand_picked_after_following() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("test listener binds");
        let address = listener.local_addr().expect("listener has an address");
        let url = format!("ws://{}/", address);

        let (commands, inbox) = std::sync::mpsc::channel();
        let committed = std::sync::Arc::new(Mutex::new(None));

        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("the client connects");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("socket timeout is set");
            let mut socket = accept_socket(stream);
            assert_eq!(
                read_text(&mut socket),
                Some(String::from_utf8_lossy(&sign_in_frame("test-token")).into_owned()),
                "the client announces its credential"
            );
            // Sign-in succeeds without an unsolicited status; the client must request its own.
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|cmd/auth/signIn:ok","payload":{}}"#.into(),
                ))
                .expect("the go-ahead is sent");
            assert_eq!(
                read_text(&mut socket),
                Some(set_status_frame(Presence::Ingame)),
                "accepted clients ask for the status they hold"
            );
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|event/status/set","payload":"ingame"}"#.into(),
                ))
                .expect("the committed status is echoed");
            // The uncheck: the same status is asked for again, this time as a hand-picked one.
            assert_eq!(
                read_text(&mut socket),
                Some(set_status_frame(Presence::Ingame)),
                "flipping to manual re-asks for the status being held"
            );
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|event/status/set","payload":"ingame"}"#.into(),
                ))
                .expect("the committed status is echoed");
            // The hand-pick: a new status is asked for and must be committed.
            assert_eq!(
                read_text(&mut socket),
                Some(set_status_frame(Presence::Online)),
                "the hand-picked status is asked for"
            );
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|event/status/set","payload":"online"}"#.into(),
                ))
                .expect("the committed status is echoed");
            let _ = socket.get_ref().set_read_timeout(None);
            while socket.read().is_ok() {}
        });

        let client_committed = std::sync::Arc::clone(&committed);
        let client = thread::spawn(move || {
            run(
                &url,
                "test-token",
                Presence::Ingame,
                &inbox,
                &client_committed,
            )
        });

        let deadline = Instant::now() + Duration::from_secs(30);
        while *committed.lock().expect("committed status") != Some(Presence::Ingame) {
            assert!(
                Instant::now() < deadline,
                "the held status was never committed"
            );
            thread::sleep(Duration::from_millis(10));
        }

        let _ = commands.send(Command::Set(Presence::Ingame));
        thread::sleep(Duration::from_millis(100));
        let _ = commands.send(Command::Set(Presence::Online));

        let deadline = Instant::now() + Duration::from_secs(30);
        while *committed.lock().expect("committed status") != Some(Presence::Online) {
            assert!(
                Instant::now() < deadline,
                "the hand-picked status was never committed"
            );
            thread::sleep(Duration::from_millis(10));
        }

        let _ = commands.send(Command::Close);
        client.join().expect("the client thread finishes");
        server.join().expect("the server thread finishes");
    }

    #[test]
    fn a_late_switch_reads_the_committed_status_from_the_command_echo() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("test listener binds");
        let address = listener.local_addr().expect("listener has an address");
        let url = format!("ws://{}/", address);

        let (commands, inbox) = std::sync::mpsc::channel();
        let committed = std::sync::Arc::new(Mutex::new(None));

        let (stale_sent, stale_received) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("the client connects");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("socket timeout is set");
            let mut socket = accept_socket(stream);
            assert_eq!(
                read_text(&mut socket),
                Some(String::from_utf8_lossy(&sign_in_frame("test-token")).into_owned()),
                "the client announces its credential"
            );
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|cmd/auth/signIn:ok","payload":{}}"#.into(),
                ))
                .expect("the go-ahead is sent");
            assert_eq!(
                read_text(&mut socket),
                Some(set_status_frame(Presence::Ingame)),
                "the first set goes out"
            );
            // The real server answers the first set with an event carrying the status held at
            // connect time, then the echo of what it committed.
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|event/status/set","payload":{"status":"online"}}"#.into(),
                ))
                .expect("the opening event is sent");
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|cmd/status/set:ok","payload":{"status":"ingame"}}"#.into(),
                ))
                .expect("the echo is sent");
            // A stale previous status must not stand in for the delayed invisible echo.
            assert_eq!(
                read_text(&mut socket),
                Some(set_status_frame(Presence::Invisible)),
                "the switch goes out"
            );
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|event/status/set","payload":{"status":"online"}}"#.into(),
                ))
                .expect("the stale status is sent");
            stale_sent.send(()).unwrap();
            released.recv_timeout(Duration::from_secs(2)).unwrap();
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|cmd/status/set:ok","payload":{"status":"invisible"}}"#.into(),
                ))
                .expect("the echo is sent");
            let _ = socket.get_ref().set_read_timeout(None);
            while socket.read().is_ok() {}
        });

        let client_committed = std::sync::Arc::clone(&committed);
        let client = thread::spawn(move || {
            run(
                &url,
                "test-token",
                Presence::Ingame,
                &inbox,
                &client_committed,
            )
        });

        let deadline = Instant::now() + Duration::from_secs(30);
        while *committed.lock().expect("committed status") != Some(Presence::Ingame) {
            assert!(
                Instant::now() < deadline,
                "the opening status was never committed"
            );
            thread::sleep(Duration::from_millis(10));
        }

        let _ = commands.send(Command::Set(Presence::Invisible));
        stale_received.recv_timeout(Duration::from_secs(2)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while *committed.lock().expect("committed status") != Some(Presence::Online) {
            assert!(Instant::now() < deadline, "stale status was not read");
            thread::sleep(Duration::from_millis(10));
        }
        release.send(()).unwrap();

        let deadline = Instant::now() + Duration::from_secs(30);
        while *committed.lock().expect("committed status") != Some(Presence::Invisible) {
            assert!(
                Instant::now() < deadline,
                "the switch was never committed: the echo was not read"
            );
            thread::sleep(Duration::from_millis(10));
        }

        let _ = commands.send(Command::Close);
        client.join().expect("the client thread finishes");
        server.join().expect("the server thread finishes");
    }

    #[test]
    fn a_dropped_status_answer_is_recovered_from_on_a_fresh_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("test listener binds");
        let address = listener.local_addr().expect("listener has an address");
        let url = format!("ws://{}/", address);

        let (commands, inbox) = std::sync::mpsc::channel();
        let committed = std::sync::Arc::new(Mutex::new(None));

        let server = thread::spawn(move || {
            {
                let (stream, _) = listener.accept().expect("the client connects");
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .expect("socket timeout is set");
                let mut socket = accept_socket(stream);
                assert_eq!(
                    read_text(&mut socket),
                    Some(String::from_utf8_lossy(&sign_in_frame("test-token")).into_owned()),
                    "the first connection announces its credential"
                );
                socket
                    .send(tungstenite::Message::Text(
                        r#"{"route":"@wfm|cmd/auth/signIn:ok","payload":{}}"#.into(),
                    ))
                    .expect("the go-ahead is sent");
                assert_eq!(
                    read_text(&mut socket),
                    Some(set_status_frame(Presence::Ingame)),
                    "the first connection holds the wanted status"
                );
                socket
                    .send(tungstenite::Message::Text(
                        r#"{"route":"@wfm|event/status/set","payload":"ingame"}"#.into(),
                    ))
                    .expect("the committed status is echoed");
                // The manual pick, answer dropped on purpose. The real server keeps pushing its
                // periodic report frames while it stays connected, and those must not quiet the
                // stall count: the ask is still unanswered.
                assert_eq!(
                    read_text(&mut socket),
                    Some(set_status_frame(Presence::Online)),
                    "the switch asks for the new status"
                );
                socket
                    .get_ref()
                    .set_read_timeout(Some(Duration::from_millis(250)))
                    .expect("socket timeout is set");
                let reports_deadline = Instant::now() + Duration::from_secs(10);
                while Instant::now() < reports_deadline && socket.read().is_ok() {
                    socket
                        .send(tungstenite::Message::Text(
                            r#"{"route":"@wfm|event/reports/online","payload":{"connections":1}}"#
                                .into(),
                        ))
                        .expect("the report is pushed");
                }
            }
            let (stream, _) = listener.accept().expect("the client reconnects");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("socket timeout is set");
            let mut socket = accept_socket(stream);
            assert_eq!(
                read_text(&mut socket),
                Some(String::from_utf8_lossy(&sign_in_frame("test-token")).into_owned()),
                "the fresh connection announces its credential"
            );
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|cmd/auth/signIn:ok","payload":{}}"#.into(),
                ))
                .expect("the go-ahead is sent");
            assert_eq!(
                read_text(&mut socket),
                Some(set_status_frame(Presence::Online)),
                "the fresh connection re-asks for the status it holds"
            );
            socket
                .send(tungstenite::Message::Text(
                    r#"{"route":"@wfm|event/status/set","payload":"online"}"#.into(),
                ))
                .expect("the committed status is echoed");
            let _ = socket.get_ref().set_read_timeout(None);
            while socket.read().is_ok() {}
        });

        let client_committed = std::sync::Arc::clone(&committed);
        let client = thread::spawn(move || {
            run(
                &url,
                "test-token",
                Presence::Ingame,
                &inbox,
                &client_committed,
            )
        });

        let deadline = Instant::now() + Duration::from_secs(30);
        while *committed.lock().expect("committed status") != Some(Presence::Ingame) {
            assert!(
                Instant::now() < deadline,
                "the held status was never committed"
            );
            thread::sleep(Duration::from_millis(10));
        }

        let _ = commands.send(Command::Set(Presence::Online));

        // The answer is dropped, so this has to survive re-asking and a reconnect.
        let deadline = Instant::now() + Duration::from_secs(15);
        while *committed.lock().expect("committed status") != Some(Presence::Online) {
            assert!(
                Instant::now() < deadline,
                "the hand-picked status was never committed"
            );
            thread::sleep(Duration::from_millis(10));
        }

        let _ = commands.send(Command::Close);
        client.join().expect("the client thread finishes");
        server.join().expect("the server thread finishes");
    }
}
