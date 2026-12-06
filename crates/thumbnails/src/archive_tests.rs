use std::{
    io::{BufRead, BufReader, Cursor, Write},
    net::{SocketAddr, TcpListener},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use super::*;
use crate::{ARTWORK_BASE_URL, Loader, Thumbnail, cache_path, record::persist};

struct Response {
    status: &'static str,
    headers: &'static str,
    body: Vec<u8>,
}

type Handler = dyn Fn(&str, usize) -> Response + Send + Sync;

struct Server {
    address: SocketAddr,
    hits: Arc<Mutex<Vec<(String, Instant)>>>,
    peak: Arc<AtomicUsize>,
}

impl Server {
    fn start(handler: impl Fn(&str, usize) -> Response + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handler: Arc<Handler> = Arc::new(handler);
        let hits = Arc::new(Mutex::new(Vec::new()));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let (hits_in, peak_in) = (Arc::clone(&hits), Arc::clone(&peak));
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let (handler, hits, active, peak) = (
                    Arc::clone(&handler),
                    Arc::clone(&hits_in),
                    Arc::clone(&active),
                    Arc::clone(&peak_in),
                );
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut request = String::new();
                    reader.read_line(&mut request).unwrap_or(0);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                    }
                    let path = request.split(' ').nth(1).unwrap_or("").to_owned();
                    let nth = {
                        let mut hits = hits.lock().unwrap();
                        hits.push((path.clone(), Instant::now()));
                        hits.iter().filter(|(p, _)| *p == path).count()
                    };
                    peak.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    let response = handler(&path, nth);
                    active.fetch_sub(1, Ordering::SeqCst);
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n",
                        response.status,
                        response.body.len(),
                        response.headers
                    );
                    let _ = stream.write_all(&response.body);
                });
            }
        });
        Self {
            address,
            hits,
            peak,
        }
    }

    fn count(&self, path: &str) -> usize {
        self.hits
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == path)
            .count()
    }

    fn total(&self) -> usize {
        self.hits.lock().unwrap().len()
    }
}

fn png() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(64, 64, image::Rgba([42, 100, 200, 255]));
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn ok() -> Response {
    Response {
        status: "200 OK",
        headers: "",
        body: png(),
    }
}

fn status(status: &'static str, headers: &'static str) -> Response {
    Response {
        status,
        headers,
        body: Vec::new(),
    }
}

fn mock_loader(dir: &Path, address: SocketAddr) -> Loader {
    Loader::start(
        dir.to_owned(),
        net::client_builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(1))
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap(),
        Some(format!("http://{address}/")),
        Duration::from_secs(5),
    )
    .unwrap()
}

fn url(name: &str) -> String {
    format!("{ARTWORK_BASE_URL}{name}")
}

fn fast() -> ArchiveConfig {
    ArchiveConfig {
        tick: Duration::from_millis(5),
        window: 2,
        base_backoff: Duration::from_millis(40),
        max_backoff: Duration::from_millis(400),
    }
}

fn wait_until(archive: &Archive, what: &str, done: impl Fn(&ArchiveProgress) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(&archive.progress()) {
        assert!(
            Instant::now() < deadline,
            "{what}: stuck at {:?}",
            archive.progress()
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn complete(archive: &Archive) -> ArchiveProgress {
    wait_until(archive, "complete", |p| p.status == ArchiveStatus::Complete);
    archive.progress()
}

fn seed(dir: &Path, name: &str) {
    let pixel = Thumbnail {
        width: 1,
        height: 1,
        rgba: vec![1, 2, 3, 255],
    };
    persist(&cache_path(dir, &url(name)), &pixel).unwrap();
}

#[test]
fn downloads_missing_urls_and_skips_cached_ones_without_network() {
    let dir = tempfile::tempdir().unwrap();
    seed(dir.path(), "have-1.png");
    seed(dir.path(), "have-2.png");
    let server = Server::start(|_, _| ok());
    let loader = mock_loader(dir.path(), server.address);
    let names = [
        "have-1.png",
        "have-2.png",
        "a.png",
        "b.png",
        "c.png",
        "d.png",
    ];
    let mut urls: Vec<_> = names.iter().map(|name| url(name)).collect();
    urls.push(url("a.png"));
    urls.push("https://example.invalid/not-artwork.png".into());
    let archive = Archive::start_with(&loader, urls, fast());
    let progress = complete(&archive);
    assert_eq!(
        (progress.total, progress.cached, progress.unavailable),
        (6, 6, 0)
    );
    assert_eq!(server.total(), 4);
    assert_eq!(server.count("/have-1.png") + server.count("/have-2.png"), 0);
    assert!(names.iter().all(|name| loader.is_cached(&url(name))));
    // A restart finds everything on disk and never touches the network.
    let before = server.total();
    drop(archive);
    let again = Archive::start_with(&loader, names.iter().map(|name| url(name)), fast());
    assert_eq!(complete(&again).cached, 6);
    assert_eq!(server.total(), before);
}

#[test]
fn background_requests_respect_the_loader_window() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(|_, _| {
        thread::sleep(Duration::from_millis(30));
        ok()
    });
    let loader = mock_loader(dir.path(), server.address);
    let urls: Vec<_> = (0..10).map(|i| url(&format!("w{i}.png"))).collect();
    let archive = Archive::start_with(
        &loader,
        urls,
        ArchiveConfig {
            window: 64,
            ..fast()
        },
    );
    assert_eq!(complete(&archive).cached, 10);
    assert!(server.peak.load(Ordering::SeqCst) <= MAX_BACKGROUND_NETWORK);
}

#[test]
fn pauses_while_a_foreground_request_is_pending_and_resumes_after() {
    let dir = tempfile::tempdir().unwrap();
    let gate = Arc::new(Mutex::new(false));
    let handler_gate = Arc::clone(&gate);
    let server = Server::start(move |path, _| {
        if path == "/front.png" {
            let deadline = Instant::now() + Duration::from_secs(4);
            while !*handler_gate.lock().unwrap() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
        }
        ok()
    });
    let loader = mock_loader(dir.path(), server.address);
    let ticket = loader.request(&url("front.png")).unwrap();
    while server.count("/front.png") == 0 {
        thread::sleep(Duration::from_millis(2));
    }
    let archive = Archive::start_with(&loader, [url("x.png"), url("y.png")], fast());
    wait_until(&archive, "paused", |p| {
        p.status == ArchiveStatus::PausedForeground
    });
    thread::sleep(Duration::from_millis(150));
    assert_eq!(server.count("/x.png") + server.count("/y.png"), 0);
    assert_eq!(archive.progress().status, ArchiveStatus::PausedForeground);

    *gate.lock().unwrap() = true;
    let deadline = Instant::now() + Duration::from_secs(5);
    while ticket.try_result().is_none() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(complete(&archive).cached, 2);
}

#[test]
fn backs_off_on_429_then_completes() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(|path, nth| {
        if path == "/limited.png" && nth <= 2 {
            status("429 Too Many Requests", "")
        } else {
            ok()
        }
    });
    let loader = mock_loader(dir.path(), server.address);
    let archive = Archive::start_with(&loader, [url("limited.png"), url("free.png")], fast());
    wait_until(&archive, "rate limited", |p| {
        p.status == ArchiveStatus::PausedRateLimited
    });
    let progress = complete(&archive);
    assert_eq!((progress.cached, progress.unavailable), (2, 0));
    assert_eq!(server.count("/limited.png"), 3);
    let hits = server.hits.lock().unwrap();
    let times: Vec<_> = hits
        .iter()
        .filter(|(path, _)| path == "/limited.png")
        .map(|(_, at)| *at)
        .collect();
    // Exponential: the second pause is longer than the first.
    assert!(times[1] - times[0] >= Duration::from_millis(40));
    assert!(times[2] - times[1] >= Duration::from_millis(80));
}

#[test]
fn honors_retry_after_up_to_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(|_, nth| {
        if nth == 1 {
            status("503 Service Unavailable", "Retry-After: 1\r\n")
        } else {
            ok()
        }
    });
    let loader = mock_loader(dir.path(), server.address);
    let config = ArchiveConfig {
        max_backoff: Duration::from_secs(5),
        ..fast()
    };
    let archive = Archive::start_with(&loader, [url("slow.png")], config);
    assert_eq!(complete(&archive).cached, 1);
    {
        let hits = server.hits.lock().unwrap();
        assert!(hits[1].1 - hits[0].1 >= Duration::from_millis(900));
    }

    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(|_, nth| {
        if nth == 1 {
            status("429 Too Many Requests", "Retry-After: 3600\r\n")
        } else {
            ok()
        }
    });
    let loader = mock_loader(dir.path(), server.address);
    let started = Instant::now();
    let archive = Archive::start_with(&loader, [url("capped.png")], fast());
    assert_eq!(complete(&archive).cached, 1);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn does_not_retry_missing_images_in_the_same_run() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(|path, _| {
        if path == "/gone.png" {
            status("404 Not Found", "")
        } else {
            ok()
        }
    });
    let loader = mock_loader(dir.path(), server.address);
    let archive = Archive::start_with(&loader, [url("gone.png"), url("here.png")], fast());
    let progress = complete(&archive);
    assert_eq!(
        (progress.total, progress.cached, progress.unavailable),
        (2, 1, 1)
    );
    thread::sleep(Duration::from_millis(100));
    assert_eq!(server.count("/gone.png"), 1);
}

#[test]
fn transient_failures_give_up_on_one_url_without_blocking_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(|path, _| {
        if path == "/broken.png" {
            status("500 Internal Server Error", "")
        } else {
            ok()
        }
    });
    let loader = mock_loader(dir.path(), server.address);
    let config = ArchiveConfig {
        base_backoff: Duration::from_millis(1),
        max_backoff: Duration::from_millis(5),
        ..fast()
    };
    let archive = Archive::start_with(&loader, [url("broken.png"), url("fine.png")], config);
    let progress = complete(&archive);
    assert_eq!((progress.cached, progress.unavailable), (1, 1));
    assert_eq!(server.count("/broken.png"), usize::from(MAX_ATTEMPTS));
}

#[test]
fn dropping_the_archive_stops_requests() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start(|_, _| {
        thread::sleep(Duration::from_millis(20));
        ok()
    });
    let loader = mock_loader(dir.path(), server.address);
    let urls: Vec<_> = (0..200).map(|i| url(&format!("s{i}.png"))).collect();
    let archive = Archive::start_with(&loader, urls, fast());
    while server.total() < 3 {
        thread::sleep(Duration::from_millis(2));
    }
    drop(archive);
    thread::sleep(Duration::from_millis(100));
    let settled = server.total();
    thread::sleep(Duration::from_millis(200));
    assert_eq!(server.total(), settled);
    assert!(settled < 50);
}
