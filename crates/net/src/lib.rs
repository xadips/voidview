#![forbid(unsafe_code)]

//! Shared HTTP defaults, TLS provider and market request pacing.

mod admission;
mod reactor;
pub use admission::{AdmissionGate, AdmissionLayer};
pub use reactor::{Reactor, Task};

use rustls_platform_verifier::ConfigVerifierExt;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const USER_AGENT: &str = concat!(
    "Voidview/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/xadips/voidview)"
);

/// Read a body of at most `limit` bytes. Reads one byte beyond the limit to detect an oversized
/// body and returns `None` for it; a read error is returned as is.
pub fn read_bounded(body: impl std::io::Read, limit: usize) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    body.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() <= limit).then_some(bytes))
}

/// Install the workspace's one crypto provider, idempotently.
pub fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// A TLS configuration using the same platform verifier as reqwest.
pub fn platform_tls_config() -> Result<rustls::ClientConfig, rustls::Error> {
    install_crypto_provider();
    rustls::ClientConfig::with_platform_verifier()
}

/// Refuse redirects unless they remain HTTPS, within the bound, and on an allowed host.
pub fn redirect_policy(
    hosts: &'static [&'static str],
    max_redirects: usize,
) -> reqwest::redirect::Policy {
    if hosts.is_empty() {
        return reqwest::redirect::Policy::none();
    }
    reqwest::redirect::Policy::custom(move |attempt| {
        if !allowed_redirect(
            attempt.url(),
            attempt.previous().len(),
            hosts,
            max_redirects,
        ) {
            attempt.error("redirect refused")
        } else {
            attempt.follow()
        }
    })
}

fn allowed_redirect(url: &reqwest::Url, previous: usize, hosts: &[&str], max: usize) -> bool {
    previous < max
        && url.scheme() == "https"
        && url.host_str().is_some_and(|host| hosts.contains(&host))
}

/// Start a blocking client with common identity and no redirects.
#[expect(clippy::disallowed_methods, reason = "centralized client constructor")]
pub fn client_builder() -> reqwest::blocking::ClientBuilder {
    install_crypto_provider();
    reqwest::blocking::Client::builder()
        .user_agent(USER_AGENT)
        .redirect(redirect_policy(&[], 0))
}

/// Start an async client with the same defaults, for cancellable transports.
#[expect(clippy::disallowed_methods, reason = "centralized client constructor")]
pub fn async_client_builder() -> reqwest::ClientBuilder {
    install_crypto_provider();
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .redirect(redirect_policy(&[], 0))
}

/// The closest together two requests may leave this process, whatever the caller asked for.
///
/// warframe.market documents three per second for the public API. That is a limit on the client,
/// not on one caller: the relic pool warm, a collection page refresh and a reward screen fill all
/// share this cache and can run at once, and three callers each politely pacing themselves at
/// 334ms is still nine requests a second arriving at the API.
pub const MARKET_MIN_GAP: Duration = Duration::from_millis(334);

/// When the last request left this process, shared by every caller so the documented three per
/// second is the client's budget rather than each caller's own.
///
/// Held as a separate type rather than as a field on the price cache because the authenticated
/// account client is a second caller against the same API and the same limit. Two callers each
/// pacing themselves correctly still arrive together.
#[derive(Clone, Default)]
pub struct RequestPacer {
    last_request: Arc<Mutex<Option<Instant>>>,
}

impl RequestPacer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Block until a request may be sent, then claim that slot.
    ///
    /// The claim is made under the lock and before the request is sent, so two threads arriving
    /// together are spaced rather than both cleared: the second one waits out the first's slot.
    pub fn take_slot(&self, gap: Duration) {
        self.take_slot_with(gap, |duration| {
            std::thread::sleep(duration);
            true
        });
    }

    /// Claims a slot only if the caller's interruptible wait has not been cancelled.
    pub fn take_slot_with(&self, gap: Duration, wait: impl Fn(Duration) -> bool) -> bool {
        let gap = gap.max(MARKET_MIN_GAP);
        loop {
            if !wait(Duration::ZERO) {
                return false;
            }
            let Ok(mut last) = self.last_request.lock() else {
                return wait(gap);
            };
            if let Some(previous) = *last
                && let Some(remaining) = gap.checked_sub(previous.elapsed())
            {
                drop(last);
                if !wait(remaining) {
                    return false;
                }
            } else {
                if !wait(Duration::ZERO) {
                    return false;
                }
                *last = Some(Instant::now());
                return true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/accept_loopback.rs"
    ));

    #[test]
    fn allowlist_requires_https_exact_hosts_and_respects_the_limit() {
        let hosts = &["huggingface.co", "us.aws.cdn.hf.co"];
        for (url, count, expected) in [
            ("https://huggingface.co/file", 1, true),
            ("https://us.aws.cdn.hf.co/file?signature=private", 4, true),
            ("https://us.aws.cdn.hf.co/file", 5, false),
            ("http://huggingface.co/file", 1, false),
            ("https://huggingface.co.evil.invalid/file", 1, false),
            ("https://huggingface.co@evil.invalid/file", 1, false),
        ] {
            assert_eq!(
                allowed_redirect(&reqwest::Url::parse(url).unwrap(), count, hosts, 5),
                expected
            );
        }
    }

    #[test]
    fn async_client_sends_identity_and_refuses_redirects() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/first", listener.local_addr().unwrap());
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
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let client = async_client_builder().no_proxy().build().unwrap();
            assert_eq!(client.get(url).send().await.unwrap().status(), 302);
        });
        let request = server.join().unwrap().to_ascii_lowercase();
        assert!(request.contains(&format!(
            "user-agent: {}\r\n",
            USER_AGENT.to_ascii_lowercase()
        )));
    }

    #[test]
    fn a_bounded_read_accepts_the_limit_and_refuses_one_byte_over() {
        use std::io::Read;
        let body = |length: u64| std::io::repeat(b'x').take(length);
        assert_eq!(read_bounded(body(0), 4).unwrap(), Some(Vec::new()));
        assert_eq!(read_bounded(body(4), 4).unwrap(), Some(vec![b'x'; 4]));
        assert_eq!(read_bounded(body(5), 4).unwrap(), None);
        assert_eq!(read_bounded(body(u64::MAX / 2), 4).unwrap(), None);
    }

    #[test]
    fn a_bounded_read_reports_the_read_error() {
        struct Failing;
        impl std::io::Read for Failing {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::TimedOut.into())
            }
        }
        assert_eq!(
            read_bounded(Failing, 4).unwrap_err().kind(),
            std::io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn async_builder_and_platform_verifier_initialize() {
        assert!(async_client_builder().build().is_ok());
        assert!(platform_tls_config().is_ok());
    }

    #[test]
    fn a_cancelled_waiter_does_not_wait_behind_another_paced_waiter() {
        use std::sync::mpsc;
        let pacer = RequestPacer::new();
        pacer.take_slot(MARKET_MIN_GAP);
        let (entered, waiting) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let first = pacer.clone();
        let worker = std::thread::spawn(move || {
            first.take_slot_with(MARKET_MIN_GAP, |duration| {
                if duration.is_zero() {
                    return true;
                }
                entered.send(()).unwrap();
                blocked.recv().unwrap();
                false
            })
        });
        waiting.recv_timeout(Duration::from_secs(30)).unwrap();
        let second = pacer.clone();
        let (finished, result) = mpsc::channel();
        let other = std::thread::spawn(move || {
            finished
                .send(second.take_slot_with(MARKET_MIN_GAP, |_| false))
                .unwrap();
        });
        let cancelled = result.recv_timeout(Duration::from_secs(1));
        release.send(()).unwrap();
        assert!(!worker.join().unwrap());
        other.join().unwrap();
        assert!(!cancelled.unwrap());
    }
}
