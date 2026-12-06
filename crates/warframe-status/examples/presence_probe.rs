//! Talk to the live warframe.market presence socket and print typed events, so the way the server
//! answers successive status sets on one connection can be observed without printing frame data.
//! A bug that only shows against the real server is a bug this tool exists for.
//!
//! It signs in with the credential the app already holds, walks statuses online, invisible,
//! in-game, and online again on one connection, and closes, so the app must be closed while
//! this runs, and the account reads as offline until the app reopens.
//!
//! ```sh
//! cargo run -p warframe-status --example presence_probe --release
//! ```

use std::time::{Duration, Instant};

use serde::Deserialize;
use tungstenite::Message;
use warframe_market::CredentialStore;

use warframe_status::{
    Presence, SOCKET_URL, SUBPROTOCOL, committed_status, set_status_frame, sign_in_frame,
};

/// Only fixed route names and known presence values are printed; all other frame data is private.
#[derive(Debug, PartialEq, Eq)]
enum FrameSummary {
    SignInAccepted,
    SignInRefused,
    StatusEvent(Option<Presence>),
    StatusReply(Option<Presence>),
    Other,
}

fn summarize_frame(frame: &str) -> FrameSummary {
    #[derive(Deserialize)]
    struct Route<'a> {
        #[serde(borrow)]
        route: &'a str,
    }
    let Ok(route) = serde_json::from_str::<Route<'_>>(frame) else {
        return FrameSummary::Other;
    };
    match route.route {
        "@wfm|cmd/auth/signIn:ok" => FrameSummary::SignInAccepted,
        "@wfm|cmd/auth/signIn:error" => FrameSummary::SignInRefused,
        "@wfm|event/status/set" => FrameSummary::StatusEvent(committed_status(frame)),
        "@wfm|cmd/status/set:ok" => FrameSummary::StatusReply(committed_status(frame)),
        _ => FrameSummary::Other,
    }
}

fn set_read_timeout(
    socket: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
    timeout: Duration,
) {
    match socket.get_mut() {
        tungstenite::stream::MaybeTlsStream::Plain(stream) => {
            let _ = stream.set_read_timeout(Some(timeout));
        }
        tungstenite::stream::MaybeTlsStream::Rustls(stream) => {
            let _ = stream.sock.set_read_timeout(Some(timeout));
        }
        _ => {}
    }
}

/// Print typed inbound events until a committed status for `wanted` arrives or the deadline passes.
/// Returns whether the server committed the status before the deadline.
fn probe(
    socket: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
    wanted: Presence,
    deadline: Instant,
) -> bool {
    loop {
        match socket.read() {
            Ok(Message::Text(text)) => {
                println!("[in] {:?}", summarize_frame(&text));
                if committed_status(&text) == Some(wanted) {
                    println!("[verdict] the server committed {wanted:?}");
                    return true;
                }
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => {
                println!("[in] connection error");
                return false;
            }
        }
        if Instant::now() >= deadline {
            println!("[verdict] nothing committed within the window");
            return false;
        }
    }
}

fn main() -> Result<(), String> {
    if !warframe_market::install_platform_keyring() {
        return Err("the OS keyring is unavailable".to_owned());
    }
    let store = warframe_market::KeyringStore::available()
        .ok_or_else(|| "the OS keyring is unavailable".to_owned())?;
    let token = store
        .load()
        .map_err(|_| "the credential could not be read".to_owned())?
        .ok_or_else(|| "no linked account found in the keyring".to_owned())?;
    println!("credential loaded");

    let request = tungstenite::handshake::client::Request::builder()
        .uri(SOCKET_URL)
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
        .map_err(|_| "handshake request failed".to_owned())?;
    let host = request
        .uri()
        .host()
        .ok_or_else(|| "connection failed".to_owned())?;
    let port = request.uri().port_u16().unwrap_or(443);
    let stream =
        std::net::TcpStream::connect((host, port)).map_err(|_| "connection failed".to_owned())?;
    stream
        .set_nodelay(true)
        .map_err(|_| "connection failed".to_owned())?;
    net::install_crypto_provider();
    // Match the worker: Windows retains tungstenite's native-root/WebPKI verifier.
    #[cfg(windows)]
    let connector = None;
    #[cfg(not(windows))]
    let connector = Some(tungstenite::Connector::Rustls(std::sync::Arc::new(
        net::platform_tls_config().map_err(|_| "connection failed".to_owned())?,
    )));
    let (mut socket, _) = tungstenite::client_tls_with_config(request, stream, None, connector)
        .map_err(|_| "connection failed".to_owned())?;
    set_read_timeout(&mut socket, Duration::from_millis(250));

    let sign_in = tungstenite::Bytes::from_owner(sign_in_frame(token.expose()));
    let sign_in = tungstenite::Utf8Bytes::try_from(sign_in)
        .map_err(|_| "invalid sign-in frame".to_owned())?;
    socket
        .send(Message::Text(sign_in))
        .map_err(|_| "sign-in send failed".to_owned())?;
    println!("[out] sign-in");

    let sign_in_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match socket.read() {
            Ok(Message::Text(text)) => {
                println!("[in] {:?}", summarize_frame(&text));
                if text.contains("@wfm|cmd/auth/signIn:ok") {
                    break;
                }
                if text.contains("@wfm|cmd/auth/signIn:error") {
                    return Err("the server refused the credential".to_owned());
                }
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(error))
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return Err("sign-in read failed".to_owned()),
        }
        if Instant::now() >= sign_in_deadline {
            return Err("the server never answered the sign-in".to_owned());
        }
    }
    println!("signed in; changing status on the same connection and watching for replies...");

    for (round, wanted) in [
        (1, Presence::Online),
        (2, Presence::Invisible),
        (3, Presence::Ingame),
        (4, Presence::Online),
    ] {
        println!("\n--- set #{round}: {wanted:?} ---");
        let frame = set_status_frame(wanted);
        socket
            .send(Message::Text(frame.into()))
            .map_err(|_| "status send failed".to_owned())?;
        println!("[out] set status: {wanted:?}");
        let committed = probe(&mut socket, wanted, Instant::now() + Duration::from_secs(5));
        if !committed {
            println!("(the connection survives for the next round)");
        }
    }

    println!(
        "\ndone; the socket now closes and the account reads as offline until the app reopens."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{FrameSummary, Presence, summarize_frame};

    #[test]
    fn summaries_include_only_fixed_routes_and_typed_statuses() {
        let frames = [
            (
                r#"{"route":"@wfm|cmd/auth/signIn:ok","payload":{"account":"private"}}"#,
                FrameSummary::SignInAccepted,
            ),
            (
                r#"{"route":"@wfm|event/status/set","payload":{"status":"ingame","token":"private"}}"#,
                FrameSummary::StatusEvent(Some(Presence::Ingame)),
            ),
            (
                r#"{"route":"@wfm|cmd/status/set:ok","payload":{"status":"online"}}"#,
                FrameSummary::StatusReply(Some(Presence::Online)),
            ),
            (
                r#"{"route":"private","payload":"private"}"#,
                FrameSummary::Other,
            ),
            ("private", FrameSummary::Other),
        ];
        for (frame, expected) in frames {
            let summary = summarize_frame(frame);
            assert_eq!(summary, expected);
            assert!(!format!("{summary:?}").contains("private"));
        }
    }
}
