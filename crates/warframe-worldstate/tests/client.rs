//! The client against a loopback server (no real network) and against a scripted transport.

use std::io::Write;
use std::net::TcpListener;
use std::sync::{Mutex, PoisonError};

use warframe_worldstate::{
    Client, FetchError, MAX_BODY_BYTES, ParseError, Response, Transport, TransportError, USER_AGENT,
};

const FIXTURE: &[u8] = include_bytes!("fixtures/worldstate.json");

struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn ok(body: &[u8]) -> Self {
        Self::status(200, body)
    }

    fn status(status: u16, body: &[u8]) -> Self {
        Self {
            status,
            headers: vec![("Content-Type", "text/html; charset=UTF-8".to_owned())],
            body: body.to_vec(),
        }
    }

    fn header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.to_owned()));
        self
    }
}

struct Server {
    _server: mockito::ServerGuard,
    response: mockito::Mock,
    url: String,
}

fn serve(reply: Reply) -> Server {
    let mut server = mockito::Server::new();
    let mut response = server
        .mock("GET", "/cdn/worldState.php")
        .with_status(usize::from(reply.status))
        .with_body(reply.body);
    for (name, value) in reply.headers {
        response = response.with_header(name, &value);
    }
    let response = response.create();
    let url = format!("{}/cdn/worldState.php", server.url());
    Server {
        _server: server,
        response,
        url,
    }
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).expect("compress gzip");
    encoder.finish().expect("finish gzip")
}

fn fetch(server: &Server) -> Result<warframe_worldstate::Worldstate, FetchError> {
    Client::live_at(&server.url).expect("client").fetch()
}

#[test]
fn a_200_is_parsed_and_the_request_is_plain() {
    let mut server = mockito::Server::new();
    let request = server
        .mock("GET", "/cdn/worldState.php")
        .match_header("user-agent", USER_AGENT)
        .match_header("accept-encoding", mockito::Matcher::Regex("gzip".into()))
        .match_header("if-none-match", mockito::Matcher::Missing)
        .match_header("if-modified-since", mockito::Matcher::Missing)
        .with_status(200)
        .with_body(FIXTURE)
        .create();
    let url = format!("{}/cdn/worldState.php", server.url());
    let state = Client::live_at(&url)
        .expect("client")
        .fetch()
        .expect("worldstate");
    assert_eq!(state.time_s, 1_794_941_225);
    assert!(
        USER_AGENT.starts_with("Voidview/") && USER_AGENT.contains("github.com/xadips/voidview")
    );
    request.assert();
}

#[test]
fn a_gzip_body_is_decoded() {
    let server = serve(Reply::ok(&gzip(FIXTURE)).header("Content-Encoding", "gzip"));
    let state = fetch(&server).expect("worldstate");
    assert_eq!(state.time_s, 1_794_941_225);
    assert!(state.sortie.is_some());
}

#[test]
fn a_body_over_the_limit_is_refused_plain_and_after_decoding() {
    let big = vec![b' '; MAX_BODY_BYTES + 1];
    let server = serve(Reply::ok(&big));
    assert_eq!(
        fetch(&server),
        Err(FetchError::Transport(TransportError::TooLarge))
    );
    // Small on the wire, huge decoded: the cap applies to what is read after decoding.
    let server = serve(Reply::ok(&gzip(&big)).header("Content-Encoding", "gzip"));
    assert_eq!(
        fetch(&server),
        Err(FetchError::Transport(TransportError::TooLarge))
    );
}

#[test]
fn a_body_at_the_limit_is_not_too_large() {
    let mut body = FIXTURE.to_vec();
    body.resize(MAX_BODY_BYTES, b' ');
    let server = serve(Reply::ok(&body));
    assert!(fetch(&server).is_ok());
}

#[test]
fn refusals_server_errors_and_other_statuses_are_told_apart() {
    for (status, expected) in [
        (403, FetchError::Refused(403)),
        (429, FetchError::Refused(429)),
        (500, FetchError::Server(500)),
        (503, FetchError::Server(503)),
        (404, FetchError::Status(404)),
        // Nothing here ever asks conditionally, so a 304 is not a valid answer.
        (304, FetchError::Status(304)),
    ] {
        let server = serve(Reply::status(status, b"<html>no</html>"));
        assert_eq!(fetch(&server), Err(expected), "HTTP {status}");
    }
    assert!(FetchError::Refused(429).is_refusal());
    assert!(!FetchError::Server(503).is_refusal());
}

#[test]
fn a_redirect_is_not_followed() {
    let server = serve(Reply::status(302, b"").header("Location", "http://127.0.0.1:1/elsewhere"));
    assert_eq!(fetch(&server), Err(FetchError::Status(302)));
    server.response.assert();
}

#[test]
fn a_challenge_page_with_200_is_malformed_not_a_worldstate() {
    let server = serve(Reply::ok(b"<html>Just a moment...</html>"));
    assert!(matches!(
        fetch(&server),
        Err(FetchError::Malformed(ParseError::Json(_)))
    ));
}

#[test]
fn an_unreachable_server_is_reported() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let url = format!(
        "http://{}/cdn/worldState.php",
        listener.local_addr().expect("addr")
    );
    drop(listener);
    assert_eq!(
        Client::live_at(url).expect("client").fetch(),
        Err(FetchError::Transport(TransportError::Unreachable))
    );
}

struct Scripted(Mutex<Vec<Result<Response, TransportError>>>);

impl Transport for Scripted {
    fn get(&self, _url: &str) -> Result<Response, TransportError> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(0)
    }
}

#[test]
fn any_transport_can_stand_in() {
    let client = Client::new(
        Scripted(Mutex::new(vec![
            Ok(Response {
                status: 200,
                body: FIXTURE.to_vec(),
            }),
            Err(TransportError::Timeout),
        ])),
        "http://unused.invalid/",
    );
    assert_eq!(client.fetch().expect("first").time_s, 1_794_941_225);
    assert_eq!(
        client.fetch(),
        Err(FetchError::Transport(TransportError::Timeout))
    );
}
