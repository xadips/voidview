//! warframe.market account, orders and presence through the runtime, against a scripted transport,
//! an in-memory secret store and a fake presence socket. Nothing here touches the real keyring,
//! the real warframe.market or the internet; the one HTTP test talks to a listener on loopback.

#[expect(
    dead_code,
    reason = "Adapter cases share a scripted harness with the runtime behavior suite"
)]
mod adapter_tests {
    // The adapter cases reuse the runtime's scripted market harness.
    use backends::market::LiveMarket;
    use runtime::Backends;
    use std::io::{self, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use warframe_market::MarketHttp;
    include!("../../runtime/tests/support/market.rs");

    fn sign_in_intent() -> MarketIntent {
        MarketIntent::SignIn {
            email: Secret::new("player@example.invalid"),
            password: Secret::new("fake-password"),
        }
    }

    #[test]
    fn unavailable_startup_keyring_can_be_reopened_only_for_deletion() {
        let keyring = MemoryKeyring::new(Some("stored-fake-token"));
        let available = Arc::new(AtomicBool::new(false));
        let attempts = Arc::new(AtomicUsize::new(0));
        let net = Arc::new(Scripted::default());
        let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
        let presence = Arc::new(FakePresence::default());
        let retry = {
            let keyring = Arc::clone(&keyring);
            let available = Arc::clone(&available);
            let attempts = Arc::clone(&attempts);
            move || -> Result<Box<dyn SecretStore>, SecretError> {
                attempts.fetch_add(1, Ordering::SeqCst);
                if !available.load(Ordering::SeqCst) {
                    return Err(SecretError("keyring unavailable".into()));
                }
                Ok(Box::new(Keyring(Arc::clone(&keyring))))
            }
        };
        let market = LiveMarket::with_parts_and_clear_retry(
            Err(SecretError("keyring unavailable".into())),
            Box::new(Net(Arc::clone(&net))),
            Arc::clone(&presence) as Arc<dyn PresenceConnector>,
            retry,
        );
        let runtime = Runtime::start(Backends {
            market: Arc::new(market),
            ..fake.backends()
        })
        .expect("core thread");
        let mut probe = Probe::new(&runtime);
        probe.initial();
        let mut h = Harness {
            fake,
            runtime,
            probe,
            net,
            keyring,
            presence,
            pair_calls: Arc::default(),
            current_profile: Arc::new(AtomicUsize::new(1)),
            managed_hold: Arc::default(),
            managed_running: Arc::default(),
            managed_quantity: Arc::default(),
        };

        assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
        assert_eq!(h.market().link, LinkState::Unlinked);
        assert_eq!(attempts.load(Ordering::SeqCst), 0);
        assert_eq!(
            h.run(MarketIntent::SignOut),
            market_error(MarketError::CredentialUnavailable)
        );
        assert!(h.market().clear_failed);
        assert!(h.keyring.token().is_some());

        available.store(true, Ordering::SeqCst);
        h.keyring.fail.store(true, Ordering::SeqCst);
        assert_eq!(
            h.run(MarketIntent::SignOut),
            market_error(MarketError::CredentialUnavailable)
        );
        assert!(h.market().clear_failed);
        assert!(h.keyring.token().is_some());
        h.keyring.fail.store(false, Ordering::SeqCst);
        assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
        assert_eq!(h.market().link, LinkState::Unlinked);
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
        assert!(!h.market().clear_failed);
        assert!(h.keyring.token().is_none());
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        assert_eq!(h.keyring.loads.load(Ordering::SeqCst), 0);
        assert_eq!(h.market().backing, Some(SecretBacking::Session));
        assert_eq!(h.net.total(), 0);
    }

    fn live(keyring: Result<Box<dyn SecretStore>, SecretError>, net: Arc<Scripted>) -> Harness {
        let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
        let presence = Arc::new(FakePresence::default());
        let market = LiveMarket::with_parts(
            keyring,
            Box::new(Net(Arc::clone(&net))),
            Arc::clone(&presence) as Arc<dyn PresenceConnector>,
        );
        let backends = Backends {
            market: Arc::new(market),
            ..fake.backends()
        };
        let runtime = Runtime::start(backends).expect("core thread");
        let mut probe = Probe::new(&runtime);
        probe.initial();
        Harness {
            fake,
            runtime,
            probe,
            net,
            keyring: MemoryKeyring::new(None),
            presence,
            pair_calls: Arc::default(),
            current_profile: Arc::new(AtomicUsize::new(1)),
            managed_hold: Arc::default(),
            managed_running: Arc::default(),
            managed_quantity: Arc::default(),
        }
    }

    #[test]
    fn the_production_backend_shows_why_there_is_no_keyring() {
        let net = Arc::new(Scripted::default());
        let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
        let presence = Arc::new(FakePresence::default());
        let market = LiveMarket::with_parts_and_clear_retry(
            Err(SecretError("No OS keyring is available".into())),
            Box::new(Net(Arc::clone(&net))),
            Arc::clone(&presence) as Arc<dyn PresenceConnector>,
            || Err(SecretError("No OS keyring is available".into())),
        );
        let runtime = Runtime::start(Backends {
            market: Arc::new(market),
            ..fake.backends()
        })
        .expect("core thread");
        let mut probe = Probe::new(&runtime);
        probe.initial();
        let mut h = Harness {
            fake,
            runtime,
            probe,
            net,
            keyring: MemoryKeyring::new(None),
            presence,
            pair_calls: Arc::default(),
            current_profile: Arc::new(AtomicUsize::new(1)),
            managed_hold: Arc::default(),
            managed_running: Arc::default(),
            managed_quantity: Arc::default(),
        };

        let market = h.market();
        assert_eq!(market.backing, Some(SecretBacking::Session));
        assert_eq!(
            market.backing_note.as_deref(),
            Some("No OS keyring is available")
        );

        h.net
            .script("POST /v1/auth/signin", ok_with("{}", "JWT live-fake-token"));
        h.script_account(&[sell("000000000000000000000001", BRATON_ID, 1)]);
        assert_eq!(h.run(sign_in_intent()), Outcome::Done);
        assert_eq!(h.market().orders.len(), 1);
        assert_eq!(h.market().backing, Some(SecretBacking::Session));
        assert_eq!(
            h.run(MarketIntent::SignOut),
            market_error(MarketError::CredentialUnavailable)
        );
        assert!(h.market().clear_failed);
    }

    #[test]
    fn the_production_backend_uses_a_working_keyring() {
        let keyring = MemoryKeyring::new(Some("stored-fake-token"));
        let mut h = live(Ok(Box::new(Keyring(Arc::clone(&keyring)))), Arc::default());
        assert_eq!(h.market().backing, Some(SecretBacking::Keyring));
        assert_eq!(h.market().backing_note, None);

        h.script_account(&[]);
        assert_eq!(h.refresh(), Outcome::Done);
        assert_eq!(
            h.net.tokens("GET /v2/orders/my"),
            vec![Some("stored-fake-token".to_owned())]
        );
    }

    // MarketHttp against a loopback HTTP server

    struct Recorded {
        request_line: String,
        authorization: Option<String>,
        body: String,
    }

    struct MockServer {
        base: String,
        seen: Arc<Mutex<Vec<Recorded>>>,
    }

    /// Serves `routes` ("METHOD /path" to status, extra header and body) on loopback until the test
    /// process ends.
    fn serve(routes: Vec<(&'static str, u16, Option<&'static str>, String)>) -> MockServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("loopback listener");
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = answer(stream, &routes, &record);
            }
        });
        MockServer { base, seen }
    }

    fn answer(
        mut stream: TcpStream,
        routes: &[(&'static str, u16, Option<&'static str>, String)],
        seen: &Mutex<Vec<Recorded>>,
    ) -> io::Result<()> {
        stream.set_read_timeout(Some(WAIT))?;
        let mut raw = Vec::new();
        let mut chunk = [0u8; 1024];
        let head_end = loop {
            let read = stream.read(&mut chunk)?;
            if read == 0 {
                return Ok(());
            }
            raw.extend_from_slice(&chunk[..read]);
            if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break at + 4;
            }
        };
        let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
        let length = head
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
            })
            .unwrap_or(0);
        while raw.len() < head_end + length {
            let read = stream.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..read]);
        }
        let request_line = head.lines().next().unwrap_or_default().to_owned();
        let authorization = head.lines().find_map(|l| {
            l.to_ascii_lowercase()
                .starts_with("authorization:")
                .then(|| l.split_once(':').unwrap().1.trim().to_owned())
        });
        lock(seen).push(Recorded {
            request_line: request_line.clone(),
            authorization,
            body: String::from_utf8_lossy(&raw[head_end..]).into_owned(),
        });
        let key = request_line
            .rsplit_once(' ')
            .map_or(request_line.as_str(), |(key, _)| key);
        let (status, header, body) = routes
            .iter()
            .find(|(route, ..)| *route == key)
            .map_or((404, None, String::new()), |(_, status, header, body)| {
                (*status, *header, body.clone())
            });
        let extra = header.map(|h| format!("{h}\r\n")).unwrap_or_default();
        write!(
            stream,
            "HTTP/1.1 {status} X\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )?;
        stream.flush()
    }

    /// The production transport, pointed at the loopback server: only the origin is rewritten, so
    /// `MarketHttp` still builds the request, picks the authorization scheme and reads the response.
    struct Loopback {
        http: MarketHttp,
        base: String,
    }

    impl MarketTransport for Loopback {
        fn send(&self, mut request: MarketRequest) -> Reply {
            let path = request
                .url
                .strip_prefix("https://api.warframe.market")
                .expect("a warframe.market url")
                .to_owned();
            request.url = format!("{}{path}", self.base);
            self.http.send(request)
        }
    }

    fn http_world(server: &MockServer) -> Harness {
        let transport = Loopback {
            http: MarketHttp::new(net::RequestPacer::new()).expect("http client"),
            base: server.base.clone(),
        };
        let keyring = MemoryKeyring::new(None);
        let presence = Arc::new(FakePresence::default());
        let fake = Arc::new(FakeBackend::new().with_setup(setup(AccessMode::Full)));
        let market = LiveMarket::with_parts(
            Ok(Box::new(Keyring(Arc::clone(&keyring)))),
            Box::new(transport),
            Arc::clone(&presence) as Arc<dyn PresenceConnector>,
        );
        let backends = Backends {
            market: Arc::new(market),
            ..fake.backends()
        };
        let runtime = Runtime::start(backends).expect("core thread");
        let mut probe = Probe::new(&runtime);
        probe.initial();
        Harness {
            fake,
            runtime,
            probe,
            net: Arc::default(),
            keyring,
            presence,
            pair_calls: Arc::default(),
            current_profile: Arc::new(AtomicUsize::new(1)),
            managed_hold: Arc::default(),
            managed_running: Arc::default(),
            managed_quantity: Arc::default(),
        }
    }

    #[test]
    fn the_http_transport_signs_in_and_reads_orders_against_a_loopback_server() {
        let server = serve(vec![
            (
                "POST /v1/auth/signin",
                200,
                Some("Authorization: JWT loopback-fake-token"),
                "{}".into(),
            ),
            ("GET /v2/items", 200, None, ITEMS.into()),
            (
                "GET /v2/orders/my",
                200,
                Some("Authorization: Bearer loopback-renewed-token"),
                orders_json(&[sell("000000000000000000000001", BRATON_ID, 1)]),
            ),
        ]);
        let mut h = http_world(&server);

        assert_eq!(h.run(sign_in_intent()), Outcome::Done);

        assert_eq!(h.market().link, LinkState::Linked);
        assert_eq!(h.market().orders.len(), 1);
        assert_eq!(
            h.keyring.token().as_deref(),
            Some("loopback-renewed-token"),
            "the renewal in the response header is kept"
        );
        let seen = lock(&server.seen);
        let signin = &seen[0];
        assert_eq!(signin.request_line, "POST /v1/auth/signin HTTP/1.1");
        assert!(signin.body.contains("player@example.invalid"));
        let items = seen
            .iter()
            .find(|r| r.request_line.contains("/v2/items"))
            .unwrap();
        assert!(items.request_line.starts_with("GET "));
        let orders = seen
            .iter()
            .find(|r| r.request_line.contains("/v2/orders/my"))
            .unwrap();
        assert_eq!(
            orders.authorization.as_deref(),
            Some("Bearer loopback-fake-token")
        );
    }

    #[test]
    fn the_http_transport_maps_a_refused_token_to_a_relink() {
        let mut server = mockito::Server::new();
        let me = server
            .mock("GET", "/v2/me")
            .match_header("authorization", "Bearer loopback-fake-token")
            .with_status(200)
            .with_body("{}")
            .create();
        let items = server
            .mock("GET", "/v2/items")
            .with_status(200)
            .with_body(ITEMS)
            .create();
        let orders = server
            .mock("GET", "/v2/orders/my")
            .with_status(401)
            .create();
        let fixture = MockServer {
            base: server.url(),
            seen: Arc::new(Mutex::new(Vec::new())),
        };
        let mut h = http_world(&fixture);

        let outcome = h.run(MarketIntent::LinkToken {
            token: Secret::new("loopback-fake-token"),
        });

        assert_eq!(outcome, Outcome::Done);
        assert_eq!(h.market().link, LinkState::NeedsRelink);
        assert!(h.orders().is_empty());
        me.assert();
        items.assert();
        orders.assert();
    }

    // Intents that are not the market's, for the record
}
