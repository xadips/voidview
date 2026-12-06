//! The production riven data against a loopback server: the export (LZMA index, manifests), the
//! sheet tabs, the cache, the bounds and the cancellation. Nothing leaves the machine.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use backends::collection::{LiveInventory, LiveItemData};
use backends::rivens::{
    Endpoints, INDEX_MAX_DECODED, LiveRivenData, SHEET_TAB_MAX_BYTES, decode_lzma,
};
use runtime::fake::FakeBackend;
use runtime::rivens::RivenData;
use runtime::rivens::data::{RivenClass, SheetTab};
use runtime::{BackendError, CancelToken, Runtime, SliceId};

const UPGRADES: &str = include_str!("../../riven/tests/fixtures/export_upgrades.json");
const WEAPONS: &str = include_str!("../../riven/tests/fixtures/export_weapons.json");
const UPGRADES_NAME: &str = "ExportUpgrades_en.json!00_iIR9+Vc-4";
const WEAPONS_NAME: &str = "ExportWeapons_en.json!00_Lp7t";

#[cfg(target_os = "linux")]
#[test]
fn cached_export_fifo_does_not_wait_for_a_writer() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("export.json");
    rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RUSR).unwrap();
    let data = LiveRivenData::offline(temp.path());
    let (send, receive) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let _ = send.send(data.cached_export().is_none());
    });
    assert!(receive.recv_timeout(Duration::from_secs(2)).unwrap());
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// Waits this long before answering; the server's handler thread, not the test, sleeps.
    delay: Duration,
}

impl Reply {
    fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body: body.into(),
            delay: Duration::ZERO,
        }
    }

    fn status(status: u16) -> Self {
        Self {
            status,
            ..Self::ok(Vec::new())
        }
    }
}

type Routes = HashMap<String, Box<dyn Fn() -> Reply + Send + Sync>>;

struct Server {
    addr: SocketAddr,
    hits: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
}

impl Server {
    fn start(routes: Routes) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let hits = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let routes = Arc::new(routes);
        let (log, flag) = (Arc::clone(&hits), Arc::clone(&stop));
        thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let (routes, log) = (Arc::clone(&routes), Arc::clone(&log));
                        thread::spawn(move || serve(stream, &routes, &log));
                    }
                    Err(_) => thread::sleep(Duration::from_millis(2)),
                }
            }
        });
        Self { addr, hits, stop }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    fn hits(&self) -> Vec<String> {
        self.hits.lock().unwrap().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn serve(stream: TcpStream, routes: &Routes, log: &Mutex<Vec<String>>) {
    let _ = stream.set_nonblocking(false);
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
            break;
        }
    }
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_owned();
    log.lock().unwrap().push(path.clone());
    let reply = routes
        .get(&path)
        .map_or_else(|| Reply::status(404), |route| route());
    thread::sleep(reply.delay);
    let mut stream = stream;
    let mut head = format!(
        "HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reply.body.len()
    );
    for (name, value) in &reply.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&reply.body);
    let _ = stream.flush();
    let mut sink = Vec::new();
    let _ = reader.take(0).read_to_end(&mut sink);
}

fn lzma(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    lzma_rs::lzma_compress(&mut std::io::BufReader::new(text.as_bytes()), &mut out)
        .expect("compress");
    out
}

fn index() -> String {
    format!("ExportCustoms_en.json!00_aaaa\r\n{UPGRADES_NAME}\r\n{WEAPONS_NAME}\r\n")
}

fn constant(
    reply: impl Fn() -> Reply + Send + Sync + 'static,
) -> Box<dyn Fn() -> Reply + Send + Sync> {
    Box::new(reply)
}

/// The routes of a healthy deployment.
fn healthy() -> Routes {
    let mut routes: Routes = HashMap::new();
    routes.insert("/index".into(), constant(|| Reply::ok(lzma(&index()))));
    routes.insert(
        format!("/m/{UPGRADES_NAME}"),
        constant(|| Reply::ok(UPGRADES)),
    );
    routes.insert(
        format!("/m/{WEAPONS_NAME}"),
        constant(|| Reply::ok(WEAPONS)),
    );
    let tabs = [
        (
            SheetTab::Primary,
            include_str!("../../riven/tests/fixtures/sheet_primary.csv"),
        ),
        (
            SheetTab::Secondary,
            include_str!("../../riven/tests/fixtures/sheet_secondary.csv"),
        ),
        (
            SheetTab::Melee,
            include_str!("../../riven/tests/fixtures/sheet_melee.csv"),
        ),
        (
            SheetTab::Archgun,
            include_str!("../../riven/tests/fixtures/sheet_archgun.csv"),
        ),
        (
            SheetTab::Companion,
            include_str!("../../riven/tests/fixtures/sheet_companion.csv"),
        ),
    ];
    for (tab, csv) in tabs {
        routes.insert(
            format!("/sheet/{}", tab.gid()),
            constant(move || Reply::ok(csv)),
        );
    }
    routes
}

fn endpoints(server: &Server) -> Endpoints {
    Endpoints {
        index: server.url("/index"),
        manifest: server.url("/m/"),
        sheet: SheetTab::ALL
            .into_iter()
            .map(|tab| (tab, server.url(&format!("/sheet/{}", tab.gid()))))
            .collect(),
    }
}

fn live(dir: &Path, server: &Server) -> LiveRivenData {
    LiveRivenData::new(dir).with_endpoints(endpoints(server))
}

fn unavailable(error: BackendError) -> String {
    match error {
        BackendError::Unavailable(text) => text.to_string(),
        other => panic!("expected unavailable, got {other:?}"),
    }
}

#[test]
fn the_export_is_fetched_reduced_and_cached() {
    let server = Server::start(healthy());
    let dir = tempfile::tempdir().unwrap();
    let data = live(dir.path(), &server).with_clock(|| 1_009);
    assert!(data.cached_export().is_none(), "nothing cached yet");

    let fetched = data
        .fetch_export(1_000, &CancelToken::new())
        .expect("fetch");
    assert_eq!(fetched.fetched_unix, 1_009);
    assert!(
        fetched
            .data
            .base(RivenClass::Rifle, "WeaponCritChanceMod")
            .is_some()
    );
    assert!(
        fetched
            .data
            .weapon("/Lotus/Weapons/Tenno/Rifle/Rifle")
            .is_some()
    );
    assert_eq!(
        server.hits(),
        [
            "/index".to_owned(),
            format!("/m/{UPGRADES_NAME}"),
            format!("/m/{WEAPONS_NAME}")
        ]
    );

    // A later run reads the cache without a network.
    let offline = LiveRivenData::offline(dir.path());
    let cached = offline.cached_export().expect("cached");
    assert_eq!(cached.fetched_unix, 1_009);
    assert_eq!(*cached.data, *fetched.data);
    assert_eq!(server.hits().len(), 3);
}

#[test]
fn export_component_modification_dates_are_validated_and_cached() {
    let mut routes = healthy();
    routes.insert(
        format!("/m/{UPGRADES_NAME}"),
        constant(|| Reply {
            headers: vec![(
                "Last-Modified".into(),
                "Thu, 22 Oct 2026 18:32:53 GMT".into(),
            )],
            ..Reply::ok(UPGRADES)
        }),
    );
    routes.insert(
        format!("/m/{WEAPONS_NAME}"),
        constant(|| Reply {
            headers: vec![
                ("Last-Modified".into(), "not a date".into()),
                ("Date".into(), "Thu, 22 Oct 2026 18:32:53 GMT".into()),
            ],
            ..Reply::ok(WEAPONS)
        }),
    );
    let server = Server::start(routes);
    let dir = tempfile::tempdir().unwrap();
    let fetched = live(dir.path(), &server)
        .fetch_export(1_000, &CancelToken::new())
        .unwrap();
    let expected = httpdate::parse_http_date("Thu, 22 Oct 2026 18:32:53 GMT")
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert_eq!(fetched.export_modified_unix, [Some(expected), None]);
    assert_eq!(server.hits().len(), 3);
    let offline = LiveRivenData::offline(dir.path());
    assert_eq!(
        offline.cached_export().unwrap().export_modified_unix,
        [Some(expected), None]
    );

    let path = dir.path().join("export.json");
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("export_modified_unix");
    std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert_eq!(
        offline.cached_export().unwrap().export_modified_unix,
        [None, None]
    );
}

#[test]
fn the_sheet_is_fetched_whole_and_cached() {
    let server = Server::start(healthy());
    let dir = tempfile::tempdir().unwrap();
    let data = live(dir.path(), &server).with_clock(|| 2_009);
    let fetched = data.fetch_sheet(2_000, &CancelToken::new()).expect("fetch");
    assert_eq!(server.hits().len(), 5, "one request per tab");
    assert!(
        fetched
            .data
            .lookup("Braton Prime", RivenClass::Rifle, None)
            .is_some()
    );
    assert!(
        fetched
            .data
            .lookup("Verglas", RivenClass::Pistol, Some("SentinelWeapons"))
            .is_some()
    );

    let cached = LiveRivenData::offline(dir.path())
        .cached_sheet()
        .expect("cached");
    assert_eq!(fetched.fetched_unix, 2_009);
    assert_eq!(cached.fetched_unix, 2_009);
    assert_eq!(cached.data.len(), fetched.data.len());
}

#[test]
fn an_offline_backend_serves_the_cache_and_never_connects() {
    let server = Server::start(healthy());
    let dir = tempfile::tempdir().unwrap();
    let data = LiveRivenData::offline(dir.path()).with_endpoints(endpoints(&server));
    let error = data.fetch_export(1, &CancelToken::new()).unwrap_err();
    assert!(unavailable(error).contains("offline"));
    assert!(data.fetch_sheet(1, &CancelToken::new()).is_err());
    assert!(server.hits().is_empty());
}

#[test]
fn server_failures_are_unavailable_and_leave_the_cache_alone() {
    for (status, text) in [(404, "HTTP 404"), (429, "HTTP 429"), (503, "HTTP 503")] {
        let mut server = mockito::Server::new();
        let index = server.mock("GET", "/index").with_status(status).create();
        let sheet = server.mock("GET", "/sheet/0").with_status(status).create();
        let base = server.url();
        let endpoints = Endpoints {
            index: format!("{base}/index"),
            manifest: format!("{base}/m/"),
            sheet: SheetTab::ALL
                .into_iter()
                .map(|tab| (tab, format!("{base}/sheet/{}", tab.gid())))
                .collect(),
        };
        let dir = tempfile::tempdir().unwrap();
        let data = LiveRivenData::new(dir.path()).with_endpoints(endpoints);
        assert!(unavailable(data.fetch_export(1, &CancelToken::new()).unwrap_err()).contains(text));
        assert!(unavailable(data.fetch_sheet(1, &CancelToken::new()).unwrap_err()).contains(text));
        assert!(data.cached_export().is_none() && data.cached_sheet().is_none());
        index.assert();
        sheet.assert();
    }
}

#[test]
fn a_failed_fetch_keeps_the_previous_cache() {
    let dir = tempfile::tempdir().unwrap();
    let good = Server::start(healthy());
    live(dir.path(), &good)
        .with_clock(|| 1_000)
        .fetch_export(1_000, &CancelToken::new())
        .unwrap();
    live(dir.path(), &good)
        .with_clock(|| 1_000)
        .fetch_sheet(1_000, &CancelToken::new())
        .unwrap();

    let mut routes = healthy();
    routes.insert("/index".into(), constant(|| Reply::status(500)));
    routes.insert(
        "/sheet/0".into(),
        constant(|| Reply::ok("<html>Sign in</html>")),
    );
    let bad = Server::start(routes);
    let data = live(dir.path(), &bad);
    assert!(data.fetch_export(9_000, &CancelToken::new()).is_err());
    let text = unavailable(data.fetch_sheet(9_000, &CancelToken::new()).unwrap_err());
    assert!(text.contains("not as expected"), "{text}");
    assert_eq!(data.cached_export().unwrap().fetched_unix, 1_000);
    assert_eq!(data.cached_sheet().unwrap().fetched_unix, 1_000);
}

#[test]
fn malformed_answers_are_rejected_before_anything_is_cached() {
    let cases: Vec<(&str, Routes)> = vec![
        ("not LZMA", {
            let mut routes = healthy();
            routes.insert("/index".into(), constant(|| Reply::ok("plain text")));
            routes
        }),
        ("an index without the export", {
            let mut routes = healthy();
            routes.insert(
                "/index".into(),
                constant(|| Reply::ok(lzma("ExportGear_en.json!00_x\r\n"))),
            );
            routes
        }),
        ("a manifest that is not JSON", {
            let mut routes = healthy();
            routes.insert(
                format!("/m/{UPGRADES_NAME}"),
                constant(|| Reply::ok("nope")),
            );
            routes
        }),
        ("an export with no bases", {
            let mut routes = healthy();
            routes.insert(
                format!("/m/{UPGRADES_NAME}"),
                constant(|| Reply::ok(r#"{"ExportUpgrades":[]}"#)),
            );
            routes
        }),
    ];
    for (what, routes) in cases {
        let server = Server::start(routes);
        let dir = tempfile::tempdir().unwrap();
        let data = live(dir.path(), &server);
        let error = data.fetch_export(1, &CancelToken::new()).unwrap_err();
        assert!(unavailable(error).contains("not as expected"), "{what}");
        assert!(data.cached_export().is_none(), "{what}");
    }
}

#[test]
fn bodies_are_bounded_after_decoding() {
    // A sheet tab over the cap.
    let mut routes = healthy();
    routes.insert(
        "/sheet/0".into(),
        constant(|| Reply::ok(vec![b'a'; SHEET_TAB_MAX_BYTES + 10])),
    );
    // An index that decodes to far more than its compressed size.
    routes.insert(
        "/index".into(),
        constant(|| Reply::ok(lzma(&"x".repeat(INDEX_MAX_DECODED + 1)))),
    );
    let server = Server::start(routes);
    let dir = tempfile::tempdir().unwrap();
    let data = live(dir.path(), &server);
    let text = unavailable(data.fetch_sheet(1, &CancelToken::new()).unwrap_err());
    assert!(text.contains("larger than"), "{text}");
    let text = unavailable(data.fetch_export(1, &CancelToken::new()).unwrap_err());
    assert!(
        text.contains("not as expected"),
        "a decompression bomb is refused: {text}"
    );

    assert!(decode_lzma(&lzma("abc"), 3).is_ok());
    assert!(decode_lzma(&lzma("abcd"), 3).is_err());
}

#[test]
fn redirects_off_google_are_not_followed() {
    let elsewhere = Server::start(healthy());
    let target = elsewhere.url("/index");
    let mut routes = healthy();
    routes.insert(
        "/index".into(),
        constant(move || Reply {
            status: 302,
            headers: vec![("Location".into(), target.clone())],
            ..Reply::ok(Vec::new())
        }),
    );
    let server = Server::start(routes);
    let dir = tempfile::tempdir().unwrap();
    let error = live(dir.path(), &server)
        .fetch_export(1, &CancelToken::new())
        .unwrap_err();
    assert!(unavailable(error).contains("HTTP 302"));
    assert!(
        elsewhere.hits().is_empty(),
        "the redirect target was never contacted"
    );
}

#[test]
fn a_cancelled_worker_stops_waiting_for_a_slow_server() {
    let mut routes = healthy();
    routes.insert(
        "/index".into(),
        constant(|| Reply {
            delay: Duration::from_secs(10),
            ..Reply::ok(Vec::new())
        }),
    );
    let server = Server::start(routes);
    let dir = tempfile::tempdir().unwrap();
    let data = live(dir.path(), &server);
    let cancel = CancelToken::new();
    let canceller = cancel.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        canceller.cancel();
    });
    let started = Instant::now();
    let error = data.fetch_export(1, &cancel).unwrap_err();
    assert!(matches!(error, BackendError::Cancelled), "{error:?}");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    // A token cancelled up front never opens a connection.
    let before = server.hits().len();
    assert!(matches!(
        data.fetch_sheet(1, &cancel),
        Err(BackendError::Cancelled)
    ));
    assert_eq!(server.hits().len(), before);
}

#[test]
fn damaged_caches_read_as_empty() {
    let dir = tempfile::tempdir().unwrap();
    let data = LiveRivenData::offline(dir.path());
    std::fs::write(dir.path().join("export.json"), "{ not json").unwrap();
    std::fs::write(
        dir.path().join("sheet.json"),
        r#"{"version":99,"fetched_unix":1,"tabs":[]}"#,
    )
    .unwrap();
    assert!(data.cached_export().is_none());
    assert!(data.cached_sheet().is_none());
    std::fs::write(
        dir.path().join("sheet.json"),
        r#"{"version":1,"fetched_unix":1,"tabs":[["Primary","<html></html>"]]}"#,
    )
    .unwrap();
    assert!(
        data.cached_sheet().is_none(),
        "a cache that parses to no rows is no cache"
    );
}

#[test]
fn the_runtime_loads_and_refreshes_through_the_live_backend() {
    let server = Server::start(healthy());
    let dir = tempfile::tempdir().unwrap();
    let rivens = dir.path().join("rivens");
    let items = LiveItemData::offline(dir.path().join("catalog"), dir.path().join("prices"));
    let inventory = LiveInventory::open(&dir.path().join("voidview.db"), items)
        .expect("store")
        .with_rivens(live(&rivens, &server));
    let fake = Arc::new(FakeBackend::new());
    let mut backends = fake.backends();
    backends.inventory = Arc::new(inventory);
    let runtime = Runtime::start(backends).expect("core");

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let slice = runtime.snapshot().slices.rivens;
        if slice.export.fetched_unix.is_some() && slice.sheet.fetched_unix.is_some() {
            assert!(slice.export.entries > 5 && slice.sheet.entries >= 6);
            break;
        }
        assert!(Instant::now() < deadline, "the live data never arrived");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(runtime.snapshot().epoch(SliceId::Rivens).get() > 1);
    assert!(rivens.join("export.json").exists() && rivens.join("sheet.json").exists());
    runtime.shutdown();

    // A second run finds both fresh in the cache and asks the server for nothing more.
    let asked = server.hits().len();
    let items = LiveItemData::offline(dir.path().join("catalog"), dir.path().join("prices"));
    let inventory = LiveInventory::open(&dir.path().join("voidview.db"), items)
        .expect("store")
        .with_rivens(live(&rivens, &server));
    let mut backends = fake.backends();
    backends.inventory = Arc::new(inventory);
    let runtime = Runtime::start(backends).expect("core");
    let deadline = Instant::now() + Duration::from_secs(10);
    while runtime
        .snapshot()
        .slices
        .rivens
        .sheet
        .fetched_unix
        .is_none()
    {
        assert!(Instant::now() < deadline, "the cache never loaded");
        thread::sleep(Duration::from_millis(5));
    }
    runtime.shutdown();
    assert_eq!(server.hits().len(), asked, "fresh caches need no request");
}

#[test]
fn partial_failure_and_offline_restart_keep_each_sources_evidence() {
    let sheet_fails = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&sheet_fails);
    let mut routes = healthy();
    routes.insert(
        format!("/sheet/{}", SheetTab::Primary.gid()),
        constant(move || {
            if flag.load(Ordering::SeqCst) {
                Reply::status(503)
            } else {
                Reply::ok(include_str!("../../riven/tests/fixtures/sheet_primary.csv"))
            }
        }),
    );
    let server = Server::start(routes);
    let dir = tempfile::tempdir().unwrap();
    let rivens = dir.path().join("rivens");
    let fake = Arc::new(FakeBackend::new());
    let start = |riven_data| {
        let items = LiveItemData::offline(dir.path().join("catalog"), dir.path().join("prices"));
        let inventory = LiveInventory::open(&dir.path().join("voidview.db"), items)
            .unwrap()
            .with_rivens(riven_data);
        let mut backends = fake.backends();
        backends.inventory = Arc::new(inventory);
        Runtime::start(backends).unwrap()
    };
    let runtime = start(live(&rivens, &server));
    let wait = |predicate: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !predicate() {
            assert!(Instant::now() < deadline, "waiting for dataset state");
            thread::sleep(Duration::from_millis(5));
        }
    };
    wait(&|| {
        let data = runtime.snapshot().slices.rivens;
        data.export.fetched_unix.is_some() && data.sheet.fetched_unix.is_some()
    });
    let first = runtime.snapshot().slices.rivens;
    let sheet_success = first.sheet.fetched_unix;
    sheet_fails.store(true, Ordering::SeqCst);
    runtime.dispatch(runtime::rivens::RivensIntent::RefreshData);
    wait(&|| {
        let data = runtime.snapshot().slices.rivens;
        data.sheet.error.is_some() && !data.sheet.refreshing && !data.export.refreshing
    });
    let failed = runtime.snapshot().slices.rivens;
    assert_eq!(failed.sheet.fetched_unix, sheet_success);
    assert!(failed.sheet.attempt_unix.is_some());
    assert!(failed.export.error.is_none());
    runtime.shutdown();

    let asked = server.hits().len();
    let runtime = start(LiveRivenData::offline(&rivens));
    wait(&|| {
        let data = runtime.snapshot().slices.rivens;
        data.export.fetched_unix.is_some() && data.sheet.error.is_some()
    });
    let cached = runtime.snapshot().slices.rivens;
    assert_eq!(cached.sheet.fetched_unix, sheet_success);
    assert_eq!(cached.sheet.attempt_unix, failed.sheet.attempt_unix);
    assert!(cached.export.error.is_none());
    runtime.dispatch(runtime::rivens::RivensIntent::RefreshData);
    thread::sleep(Duration::from_millis(30));
    let denied = runtime.snapshot().slices.rivens;
    assert_eq!(denied.sheet.attempt_unix, failed.sheet.attempt_unix);
    assert!(denied.sheet.error.is_some());
    assert!(denied.export.error.is_none());
    runtime.shutdown();
    assert_eq!(server.hits().len(), asked);
}

#[test]
fn shutdown_during_refresh_keeps_last_completed_attempts() {
    use runtime::collection::DatasetAttempt;
    use runtime::rivens::Source;
    let dir = tempfile::tempdir().unwrap();
    let rivens = dir.path().join("rivens");
    let healthy_server = Server::start(healthy());
    let seed = live(&rivens, &healthy_server).with_clock(|| 1_000);
    seed.fetch_export(1_000, &CancelToken::new()).unwrap();
    seed.fetch_sheet(1_000, &CancelToken::new()).unwrap();
    let completed = DatasetAttempt {
        at_unix: 1_000,
        failed: false,
    };
    seed.save_attempt(Source::Export, completed);
    seed.save_attempt(Source::Sheet, completed);
    let mut routes = healthy();
    routes.insert(
        "/index".into(),
        constant(|| Reply {
            delay: Duration::from_secs(2),
            ..Reply::ok(lzma(&index()))
        }),
    );
    routes.insert(
        format!("/sheet/{}", SheetTab::Primary.gid()),
        constant(|| Reply {
            delay: Duration::from_secs(2),
            ..Reply::ok(include_str!("../../riven/tests/fixtures/sheet_primary.csv"))
        }),
    );
    let slow_server = Server::start(routes);
    let items = LiveItemData::offline(dir.path().join("catalog"), dir.path().join("prices"));
    let inventory = LiveInventory::open(&dir.path().join("voidview.db"), items)
        .unwrap()
        .with_rivens(live(&rivens, &slow_server).with_clock(|| 2_000));
    let mut backends = Arc::new(FakeBackend::new()).backends();
    backends.inventory = Arc::new(inventory);
    let runtime = Runtime::start(backends).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while runtime
        .snapshot()
        .slices
        .rivens
        .sheet
        .fetched_unix
        .is_none()
    {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    runtime.dispatch(runtime::rivens::RivensIntent::RefreshData);
    while slow_server.hits().len() < 2 {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    runtime.shutdown();
    let offline = LiveRivenData::offline(&rivens);
    assert_eq!(offline.cached_attempt(Source::Export), Some(completed));
    assert_eq!(offline.cached_attempt(Source::Sheet), Some(completed));
    assert_eq!(offline.cached_export().unwrap().fetched_unix, 1_000);
    assert_eq!(offline.cached_sheet().unwrap().fetched_unix, 1_000);
}
