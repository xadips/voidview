//! Fetching `worldState.php`: one GET behind a small transport trait, so everything above it is
//! tested without sockets.
//!
//! DE's endpoint ignores conditional requests (no `ETag`, no `Last-Modified`), so there is nothing
//! to send but the plain request. Cloudflare may challenge a client it dislikes: a 403, 429 or 5xx
//! is reported as such and the caller backs off.

#[cfg(feature = "live")]
use std::io::Read;
#[cfg(feature = "live")]
use std::time::Duration;

#[cfg(feature = "live")]
pub use net::USER_AGENT;

use crate::model::Worldstate;
use crate::parse::{self, ParseError};

/// The worldstate DE's own clients read.
pub const WORLDSTATE_URL: &str = "https://api.warframe.com/cdn/worldState.php";

#[cfg(feature = "live")]
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(feature = "live")]
const TOTAL_TIMEOUT: Duration = Duration::from_secs(30);
/// The cap on the body after decoding. The payload is about 165 KB.
pub const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

/// One response, already decompressed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Why no response came back.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum TransportError {
    #[error("could not reach the server")]
    Unreachable,
    #[error("the request timed out")]
    Timeout,
    #[error("the response is larger than the {MAX_BODY_BYTES}-byte limit")]
    TooLarge,
}

/// Sends one GET.
pub trait Transport: Send + Sync {
    fn get(&self, url: &str) -> Result<Response, TransportError>;
}

/// Why a fetch gave no worldstate.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum FetchError {
    #[error(transparent)]
    Transport(#[from] TransportError),
    /// 403 or 429: Cloudflare or the rate limiter is refusing this client.
    #[error("the server refused the request (HTTP {0})")]
    Refused(u16),
    #[error("the server failed (HTTP {0})")]
    Server(u16),
    #[error("unexpected HTTP status {0}")]
    Status(u16),
    #[error("the response is not a worldstate: {0}")]
    Malformed(#[from] ParseError),
    /// No source is configured (the offline backend).
    #[error("no worldstate source is available")]
    Unavailable,
}

impl FetchError {
    /// Whether the server is pushing back, so the caller should wait longer than usual.
    pub const fn is_refusal(&self) -> bool {
        matches!(self, Self::Refused(_))
    }
}

/// The real transport: blocking reqwest from the workspace's one client builder, gzip, no
/// redirects, bounded time and body.
#[cfg(feature = "live")]
pub struct HttpTransport {
    client: reqwest::blocking::Client,
}

#[cfg(feature = "live")]
impl HttpTransport {
    pub fn new() -> Result<Self, FetchError> {
        let client = net::client_builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TOTAL_TIMEOUT)
            .gzip(true)
            .build()
            .map_err(|_| TransportError::Unreachable)?;
        Ok(Self { client })
    }
}

#[cfg(feature = "live")]
fn classify(error: &reqwest::Error) -> TransportError {
    if error.is_timeout() {
        TransportError::Timeout
    } else {
        TransportError::Unreachable
    }
}

#[cfg(feature = "live")]
impl Transport for HttpTransport {
    fn get(&self, url: &str) -> Result<Response, TransportError> {
        let response = self.client.get(url).send().map_err(|e| classify(&e))?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        response
            .take(MAX_BODY_BYTES as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::TimedOut {
                    TransportError::Timeout
                } else {
                    TransportError::Unreachable
                }
            })?;
        if body.len() > MAX_BODY_BYTES {
            return Err(TransportError::TooLarge);
        }
        Ok(Response { status, body })
    }
}

/// Fetches and parses the worldstate.
pub struct Client {
    transport: Box<dyn Transport>,
    url: String,
}

impl Client {
    /// The live client against [`WORLDSTATE_URL`].
    #[cfg(feature = "live")]
    pub fn live() -> Result<Self, FetchError> {
        Self::live_at(WORLDSTATE_URL)
    }

    /// The real transport against another URL (a loopback server in tests).
    #[cfg(feature = "live")]
    pub fn live_at(url: impl Into<String>) -> Result<Self, FetchError> {
        Ok(Self::new(HttpTransport::new()?, url))
    }

    pub fn new(transport: impl Transport + 'static, url: impl Into<String>) -> Self {
        Self {
            transport: Box::new(transport),
            url: url.into(),
        }
    }

    /// One request. Only a 200 with a parsable body is a worldstate.
    pub fn fetch(&self) -> Result<Worldstate, FetchError> {
        self.fetch_with_body().map(|(worldstate, _)| worldstate)
    }

    /// Returns the validated body as well, for a cache of the exact source generation.
    pub fn fetch_with_body(&self) -> Result<(Worldstate, Vec<u8>), FetchError> {
        let response = self.transport.get(&self.url)?;
        match response.status {
            200 if response.body.len() > MAX_BODY_BYTES => Err(TransportError::TooLarge.into()),
            200 => Ok((parse::parse(&response.body)?, response.body)),
            status @ (403 | 429) => Err(FetchError::Refused(status)),
            status @ 500..=599 => Err(FetchError::Server(status)),
            status => Err(FetchError::Status(status)),
        }
    }
}

#[cfg(feature = "live")]
#[cfg(test)]
mod tests {
    use super::{HttpTransport, Transport};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    #[cfg(feature = "live")]
    use std::time::Duration;

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../net/tests/support/accept_loopback.rs"
    ));

    #[test]
    fn transport_sends_identity_and_refuses_redirects() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/worldstate", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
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
            stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            String::from_utf8(request).unwrap()
        });
        let transport = HttpTransport {
            client: net::client_builder().no_proxy().build().unwrap(),
        };
        let response = transport.get(&url);
        let request = server.join().unwrap().to_ascii_lowercase();
        assert_eq!(response.unwrap().status, 302);
        assert!(request.contains(&format!(
            "user-agent: {}\r\n",
            net::USER_AGENT.to_ascii_lowercase()
        )));
    }
}
