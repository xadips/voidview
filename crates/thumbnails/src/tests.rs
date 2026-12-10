use super::record::{
    CACHE_COMPRESSED_MAGIC, CACHE_MAGIC, CACHE_PNG_MAGIC, cache_digest, evict, persist,
};
use super::*;
use std::{fs::File, io::Write};
use std::{
    io::{BufRead, BufReader},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Instant,
};

fn png() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(384, 192, image::Rgba([42, 100, 200, 255]));
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn answer(mut stream: TcpStream, body: &[u8], status: &str, extra: &str) {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
    }
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(body).unwrap();
}

fn client() -> reqwest::blocking::Client {
    net::client_builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(1))
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap()
}

pub(super) fn mock_loader(dir: &Path, address: std::net::SocketAddr) -> Loader {
    Loader::start(
        dir.to_owned(),
        client(),
        Some(format!("http://{address}/")),
        Duration::from_secs(5),
    )
    .unwrap()
}

pub(super) fn wait(ticket: &Ticket) -> Outcome {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(result) = ticket.try_result() {
            return result;
        }
        assert!(Instant::now() < deadline, "worker did not finish");
        thread::yield_now();
    }
}

pub(super) fn url(name: &str) -> String {
    format!("{ARTWORK_BASE_URL}{name}")
}

#[test]
fn compressed_cache_round_trips_and_rejects_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let path = cache_path(dir.path(), &url("compressed.png"));
    let image = Thumbnail {
        width: 192,
        height: 192,
        rgba: vec![42; 192 * 192 * 4],
    };
    persist(&path, &image).unwrap();
    let bytes = fs::read(&path).unwrap();
    assert_eq!(&bytes[..8], CACHE_PNG_MAGIC);
    assert!(bytes.len() < image.rgba.len() / 10);
    assert_eq!(read_cache(&path).unwrap(), image);

    let mut corrupt = bytes.clone();
    corrupt[16] ^= 1;
    fs::write(&path, &corrupt).unwrap();
    assert!(read_cache(&path).is_none());

    let mut trailing = bytes.clone();
    trailing.push(0);
    fs::write(&path, &trailing).unwrap();
    assert!(read_cache(&path).is_none());

    let mut oversized = bytes.clone();
    oversized[8..12].copy_from_slice(&1u32.to_le_bytes());
    oversized[12..16].copy_from_slice(&1u32.to_le_bytes());
    fs::write(&path, &oversized).unwrap();
    assert!(read_cache(&path).is_none());

    fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
    assert!(read_cache(&path).is_none());
}

#[test]
fn zlib_v2_records_written_by_earlier_releases_remain_readable() {
    use flate2::{Compression, write::ZlibEncoder};
    let dir = tempfile::tempdir().unwrap();
    let path = cache_path(dir.path(), &url("zlib.png"));
    let rgba: Vec<u8> = (0..64 * 32 * 4).map(|i| (i % 251) as u8).collect();
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(&rgba).unwrap();
    let mut record = CACHE_COMPRESSED_MAGIC.to_vec();
    record.extend(64u32.to_le_bytes());
    record.extend(32u32.to_le_bytes());
    record.extend(cache_digest(64, 32, &rgba));
    record.extend(encoder.finish().unwrap());
    fs::write(&path, record).unwrap();
    let image = read_cache(&path).unwrap();
    assert_eq!((image.width, image.height), (64, 32));
    assert_eq!(image.rgba, rgba);
}

#[test]
fn png_records_are_much_smaller_than_zlib_for_photographic_art() {
    // Smooth gradients with noise resemble game artwork better than flat colour.
    let rgba: Vec<u8> = (0..192 * 192)
        .flat_map(|i| {
            let (x, y) = (i % 192, i / 192);
            [
                (x * 255 / 191) as u8,
                (y * 255 / 191) as u8,
                ((x + y) / 2) as u8,
                255,
            ]
        })
        .collect();
    let image = Thumbnail {
        width: 192,
        height: 192,
        rgba,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = cache_path(dir.path(), &url("gradient.png"));
    let size = persist(&path, &image).unwrap();
    assert_eq!(&fs::read(&path).unwrap()[..8], CACHE_PNG_MAGIC);
    assert!(size < image.rgba.len() as u64 / 4, "{size}");
    assert_eq!(read_cache(&path).unwrap(), image);
}

#[test]
fn legacy_and_incompressible_records_remain_readable_and_share_eviction() {
    let dir = tempfile::tempdir().unwrap();
    let legacy = cache_path(dir.path(), &url("legacy.png"));
    let compact = cache_path(dir.path(), &url("compact.png"));
    let raw = Thumbnail {
        width: 1,
        height: 1,
        rgba: vec![12, 34, 56, 255],
    };
    // PNG costs more than four pixels, so preserve raw v1 format.
    persist(&legacy, &raw).unwrap();
    assert_eq!(&fs::read(&legacy).unwrap()[..8], CACHE_MAGIC);
    assert_eq!(read_cache(&legacy).unwrap(), raw);
    let image = Thumbnail {
        width: 192,
        height: 192,
        rgba: vec![7; 192 * 192 * 4],
    };
    persist(&compact, &image).unwrap();
    assert_eq!(&fs::read(&compact).unwrap()[..8], CACHE_PNG_MAGIC);
    File::options()
        .write(true)
        .open(&legacy)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH))
        .unwrap();
    evict(dir.path(), fs::metadata(&compact).unwrap().len(), None);
    assert!(!legacy.exists());
    assert_eq!(read_cache(&compact).unwrap(), image);
}

#[test]
fn wake_runs_after_result_is_delivered() {
    let dir = tempfile::tempdir().unwrap();
    let name = url("cached.png");
    let image = Thumbnail {
        width: 1,
        height: 1,
        rgba: vec![42, 100, 200, 255],
    };
    persist(&cache_path(dir.path(), &name), &image).unwrap();
    let (send, receive) = mpsc::channel();
    let loader = Loader::new_with_wake(
        dir.path(),
        Arc::new(move || {
            send.send(()).unwrap();
        }),
    )
    .unwrap();
    let ticket = loader.request(&name).unwrap();
    receive.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(*ticket.try_result().unwrap().unwrap(), image);
}

#[test]
fn accepts_only_single_canonical_artwork_names() {
    assert_eq!(validate_url(&url("Lavos Prime.png")), Ok("Lavos Prime.png"));
    assert!(validate_url(&url(&"a".repeat(256))).is_ok());
    assert!(validate_url(&url("NewLokaAmaryn'sRetreat.png")).is_ok());
    assert!(
        request_target("NewLokaAmaryn'sRetreat.png", None)
            .unwrap()
            .as_str()
            .ends_with("NewLokaAmaryn%27sRetreat.png")
    );
    assert_eq!(
        request_target(" edge name ", None).unwrap().as_str(),
        format!("{ARTWORK_BASE_URL}%20edge%20name%20")
    );
    for invalid in [
        "http://raw.githubusercontent.com/WFCD/warframe-items/master/data/img/a.png".to_owned(),
        "https://raw.githubusercontent.com.evil/WFCD/warframe-items/master/data/img/a.png"
            .to_owned(),
        url(""),
        url(".."),
        url("../a.png"),
        url("a%2fb.png"),
        url("a.png?token=x"),
        url("a.png#fragment"),
        url("a\\b.png"),
        url("a\nb.png"),
        url(&"a".repeat(257)),
    ] {
        assert_eq!(
            validate_url(&invalid),
            Err(Error::InvalidUrl),
            "{invalid:?}"
        );
    }
}

#[test]
fn fresh_loader_uses_cache_offline_and_repairs_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        answer(stream, &png(), "200 OK", "");
    });
    let image_url = url("Braton.png");
    let loader = mock_loader(dir.path(), addr);
    let first = wait(&loader.request(&image_url).unwrap()).unwrap();
    assert_eq!((first.width, first.height), (192, 96));
    server.join().unwrap();
    drop(loader);
    assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_err());
    // New pool and a now-closed listener: success proves no network request is needed.
    let offline = mock_loader(dir.path(), addr);
    assert_eq!(wait(&offline.request(&image_url).unwrap()).unwrap(), first);
    drop(offline);
    fs::write(cache_path(dir.path(), &image_url), b"broken").unwrap();
    let mut server = mockito::Server::new();
    let addr = server.socket_address();
    let response = server.mock("GET", "/Braton.png").with_body(png()).create();
    let repaired = mock_loader(dir.path(), addr);
    assert_eq!(wait(&repaired.request(&image_url).unwrap()).unwrap(), first);
    response.assert();
    let cache = cache_path(dir.path(), &image_url);
    let deadline = Instant::now() + Duration::from_secs(30);
    while read_cache(&cache).is_none() {
        assert!(Instant::now() < deadline, "thumbnail persistence timed out");
        thread::yield_now();
    }
    assert_eq!(read_cache(&cache).unwrap(), *first);
}

#[test]
fn coalesces_independent_consumers_and_grid_updates_during_a_stall() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let requests = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&requests);
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        count.fetch_add(1, Ordering::SeqCst);
        started_tx.send(()).unwrap();
        release_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        answer(stream, &png(), "200 OK", "");
        listener.set_nonblocking(true).unwrap();
        let end = Instant::now() + Duration::from_millis(150);
        while Instant::now() < end {
            if let Ok((stream, _)) = listener.accept() {
                count.fetch_add(1, Ordering::SeqCst);
                answer(stream, &png(), "200 OK", "");
            }
            thread::yield_now();
        }
    });
    let loader = mock_loader(dir.path(), addr);
    let other = loader.clone();
    let image_url = url("Braton.png");
    let one = loader.request(&image_url).unwrap();
    started_rx.recv_timeout(Duration::from_secs(30)).unwrap();
    let two = other.request(&image_url).unwrap();
    // A headless grid consumer processes scroll updates and polls the two cards while the
    // server deliberately never responds, so a poll that blocks on IO deadlocks.
    let mut scroll = 0usize;
    for _ in 0..20_001 {
        scroll = (scroll + 17) % 10_000;
        assert!(one.try_result().is_none());
        assert!(two.try_result().is_none());
    }
    assert_ne!(scroll, 0);
    release_tx.send(()).unwrap();
    let first = wait(&one).unwrap();
    let second = wait(&two).unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    server.join().unwrap();
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

#[test]
fn cache_hit_makes_no_request_to_an_online_server() {
    let dir = tempfile::tempdir().unwrap();
    let image_url = url("Cached.png");
    let image = Thumbnail {
        width: 1,
        height: 1,
        rgba: vec![1, 2, 3, 255],
    };
    persist(&cache_path(dir.path(), &image_url), &image).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let loader = mock_loader(dir.path(), addr);
    assert_eq!(*wait(&loader.request(&image_url).unwrap()).unwrap(), image);
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    // A damaged metadata field must be detected even if the pixel length still matches.
    let path = cache_path(dir.path(), &image_url);
    let mut bytes = fs::read(&path).unwrap();
    bytes[12] = 2;
    fs::write(&path, bytes).unwrap();
    assert!(read_cache(&path).is_none());
}

#[test]
fn bounded_queue_and_waiters_report_busy_without_blocking() {
    // No workers: test queue and observer capacity without scheduling races.
    let loader = Loader {
        shared: Arc::new(Shared::new(
            PathBuf::new(),
            Arc::new(Mutex::new(CacheBudget::default())),
            None,
        )),
    };
    let name = url("same.png");
    let mut tickets = Vec::new();
    for _ in 0..WAITERS_PER_IMAGE {
        tickets.push(loader.request(&name).unwrap());
    }
    assert!(matches!(loader.request(&name), Err(Error::Busy)));
    drop(tickets.pop());
    tickets.push(loader.request(&name).unwrap());
    for i in 1..QUEUE_CAPACITY {
        tickets.push(loader.request(&url(&format!("{i}.png"))).unwrap());
    }
    assert!(matches!(loader.request(&url("full.png")), Err(Error::Busy)));
    drop(tickets.pop());
    tickets.push(loader.request(&url("full.png")).unwrap());
    assert_eq!(tickets.len(), WAITERS_PER_IMAGE + QUEUE_CAPACITY - 1);
}

#[test]
fn rejects_images_above_the_decoder_dimension_limit() {
    let image = image::RgbaImage::from_pixel(MAX_SOURCE_SIDE + 1, 1, image::Rgba([0, 0, 0, 255]));
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut server = mockito::Server::new();
    let addr = server.socket_address();
    let response = server
        .mock("GET", "/huge.png")
        .with_body(bytes.into_inner())
        .create();
    assert_eq!(
        wait(
            &mock_loader(dir.path(), addr)
                .request(&url("huge.png"))
                .unwrap()
        ),
        Err(Error::InvalidImage)
    );
    response.assert();
}

#[test]
fn dropping_last_loader_abandons_buffered_requests() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let mut streams = Vec::new();
        for _ in 0..WORKERS {
            let (stream, _) = listener.accept().unwrap();
            streams.push(stream);
            started_tx.send(()).unwrap();
        }
        release_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        for stream in streams {
            let _ = std::panic::catch_unwind(|| answer(stream, &png(), "200 OK", ""));
        }
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            assert!(
                matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
                "a queued fetch started after drop"
            );
            thread::yield_now();
        }
    });
    let loader = mock_loader(dir.path(), addr);
    let mut tickets = Vec::new();
    for i in 0..WORKERS {
        tickets.push(loader.request(&url(&format!("active{i}.png"))).unwrap());
    }
    for _ in 0..WORKERS {
        started_rx.recv_timeout(Duration::from_secs(30)).unwrap();
    }
    let mut queued = Vec::new();
    for i in 0..20 {
        queued.push(loader.request(&url(&format!("queued{i}.png"))).unwrap());
    }
    drop(loader);
    release_tx.send(()).unwrap();
    server.join().unwrap();
    for ticket in queued {
        assert_eq!(wait(&ticket), Err(Error::Stopped));
    }
    for ticket in tickets {
        assert!(matches!(wait(&ticket), Ok(_) | Err(Error::Stopped)));
    }
}

#[test]
fn dropping_loader_prevents_a_decoded_image_recreating_cache() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("cache");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        answer(stream, &png(), "200 OK", "");
    });
    let loader = mock_loader(&directory, address);
    let (ready_tx, ready_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    *loader.shared.before_persist_hook.lock().unwrap() = Some((ready_tx, resume_rx));
    let ticket = loader.request(&url("late.png")).unwrap();
    ready_rx.recv_timeout(Duration::from_secs(30)).unwrap();
    drop(loader);
    if directory.exists() {
        fs::remove_dir_all(&directory).unwrap();
    }
    resume_tx.send(()).unwrap();
    let _ = wait(&ticket);
    assert!(!directory.exists());
    server.join().unwrap();
}

#[test]
fn reattached_observer_retries_a_cancelled_active_request() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (started_tx, started_rx) = mpsc::channel();
    let (advance_tx, advance_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut first, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(first.try_clone().unwrap());
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
        }
        first
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n")
            .unwrap();
        started_tx.send(()).unwrap();
        advance_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        // Wake a worker already reading, or harmlessly fail if it has already cancelled.
        let _ = first.write_all(b"x");
        let (second, _) = listener.accept().unwrap();
        answer(second, &png(), "200 OK", "");
    });
    let loader = mock_loader(dir.path(), addr);
    let (cancelled_tx, cancelled_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    *loader.shared.stopped_hook.lock().unwrap() = Some((cancelled_tx, resume_rx));
    let image_url = url("again.png");
    let abandoned = loader.request(&image_url).unwrap();
    started_rx.recv_timeout(Duration::from_secs(30)).unwrap();
    drop(abandoned);
    advance_tx.send(()).unwrap();
    // The actual worker has returned Stopped and is paused before taking the state lock.
    cancelled_rx.recv_timeout(Duration::from_secs(30)).unwrap();
    let fresh = loader.request(&image_url).unwrap();
    {
        let state = loader.shared.state.lock().unwrap();
        assert_eq!(state.queued_count(), 0);
        assert_eq!(state.pending[&image_url].stage, Stage::NetworkRunning);
    }
    resume_tx.send(()).unwrap();
    assert!(wait(&fresh).is_ok());
    server.join().unwrap();
}

#[test]
fn slow_progress_cannot_extend_the_total_fetch_budget() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let body = png();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            let chunk_size = body.len().div_ceil(20);
            for chunk in body.chunks(chunk_size) {
                if stream.write_all(chunk).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(30));
            }
        }
    });
    let short = Loader::start(
        dir.path().to_owned(),
        client(),
        Some(format!("http://{addr}/")),
        Duration::from_millis(300),
    )
    .unwrap();
    assert_eq!(
        wait(&short.request(&url("slow.png")).unwrap()),
        Err(Error::Network)
    );
    // The identical complete stream must decode with a longer budget; otherwise an invalid
    // payload or a prematurely closed server could make the deadline test pass spuriously.
    let long = Loader::start(
        dir.path().to_owned(),
        client(),
        Some(format!("http://{addr}/")),
        Duration::from_secs(5),
    )
    .unwrap();
    assert!(wait(&long.request(&url("control.png")).unwrap()).is_ok());
    server.join().unwrap();
}

#[test]
fn visible_window_turnover_cancels_stale_work_and_accepts_new_cards() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let mut held = Vec::new();
        for _ in 0..WORKERS {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n")
                .unwrap();
            held.push(stream);
            started_tx.send(()).unwrap();
        }
        release_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        for mut stream in held {
            let _ = stream.write_all(b"x");
        }
        for _ in 0..WORKERS {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            assert!(
                first.starts_with("GET /visible"),
                "stale request reached server: {first}"
            );
            // Read the remaining request headers before replying.
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let mut stream = stream;
            let body = png();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        }
    });
    let loader = mock_loader(dir.path(), addr);
    let mut active = Vec::new();
    for i in 0..WORKERS {
        active.push(loader.request(&url(&format!("active{i}.png"))).unwrap());
    }
    for _ in 0..WORKERS {
        started_rx.recv_timeout(Duration::from_secs(30)).unwrap();
    }
    let mut queued = Vec::new();
    for i in 0..QUEUE_CAPACITY {
        queued.push(loader.request(&url(&format!("stale{i}.png"))).unwrap());
    }
    assert!(matches!(loader.request(&url("full.png")), Err(Error::Busy)));
    // Cancel the queue while the active tickets still occupy every worker.
    drop(queued);
    drop(active);
    let visible: Vec<_> = (0..WORKERS)
        .map(|i| loader.request(&url(&format!("visible{i}.png"))).unwrap())
        .collect();
    release_tx.send(()).unwrap();
    for ticket in visible {
        assert!(wait(&ticket).is_ok());
    }
    server.join().unwrap();
}

#[test]
fn headless_slint_grid_scrolls_and_renders_while_fetch_is_stalled() {
    use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
    use slint::ComponentHandle;
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        started_tx.send(()).unwrap();
        release_rx.recv_timeout(Duration::from_secs(20)).unwrap();
        answer(stream, &png(), "200 OK", "");
    });
    let loader = mock_loader(dir.path(), addr);
    let ticket = loader.request(&url("grid.png")).unwrap();
    started_rx.recv_timeout(Duration::from_secs(30)).unwrap();
    let grid = thumbnail_grid_harness::ThumbnailGridHarness::new().unwrap();
    grid.show().unwrap();
    let started = Instant::now();
    let mut snapshots = Vec::new();
    let mut frame_times = Vec::new();
    for frame in 0..32 {
        let frame_start = Instant::now();
        grid.set_scroll((frame * 10) as f32);
        assert!(ticket.try_result().is_none());
        let rendered = grid.window().take_snapshot().unwrap();
        snapshots.push(rendered.as_slice()[0]);
        frame_times.push(frame_start.elapsed());
    }
    frame_times.sort();
    let elapsed = started.elapsed();
    assert!(
        snapshots.iter().any(|pixel| *pixel != snapshots[0]),
        "scroll changed rendered pixels"
    );
    println!(
        "32 software-rendered grid updates while fetch stalled: total {elapsed:?}, p95 {:?}, max {:?}",
        frame_times[30], frame_times[31]
    );
    release_tx.send(()).unwrap();
    let image = wait(&ticket).unwrap();
    let pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
        &image.rgba,
        image.width,
        image.height,
    );
    grid.set_artwork(slint::Image::from_rgba8(pixels));
    grid.set_scroll(0.0);
    let rendered = grid.window().take_snapshot().unwrap();
    let pixel = rendered.as_slice()[(12 * rendered.width() + 12) as usize];
    assert_eq!([pixel.r, pixel.g, pixel.b], [42, 100, 200]);
    server.join().unwrap();
}

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../net/tests/support/observed_redirects.rs"
));
include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../net/tests/support/accept_loopback.rs"
));

#[test]
fn rejects_redirects_and_oversized_or_invalid_images() {
    for (status, extra, body, expected) in [
        ("302 Found", "", Vec::new(), Error::HttpStatus(302)),
        (
            "200 OK",
            "",
            vec![0; MAX_BODY as usize + 1],
            Error::TooLarge,
        ),
        ("200 OK", "", b"not an image".to_vec(), Error::InvalidImage),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (finished, done) = mpsc::channel();
        let server = thread::spawn(move || {
            let stream = accept_loopback(&listener);
            if status == "302 Found" {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut headers = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    headers.push_str(&line);
                }
                assert!(headers.to_ascii_lowercase().contains(&format!(
                    "user-agent: {}\r\n",
                    net::USER_AGENT.to_ascii_lowercase()
                )));
                drop(reader);
                let mut stream = stream;
                write!(stream, "HTTP/1.1 302 Found\r\nLocation: http://{addr}/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                drop(stream);
                observed_redirects(listener, done)
            } else {
                // A size cap can make the client close before the body is written.
                let _ = std::panic::catch_unwind(|| answer(stream, &body, status, extra));
                0
            }
        });
        assert_eq!(
            wait(
                &mock_loader(dir.path(), addr)
                    .request(&url("x.png"))
                    .unwrap()
            ),
            Err(expected)
        );
        let _ = finished.send(());
        assert_eq!(
            server.join().unwrap(),
            0,
            "the thumbnail client followed a redirect"
        );
    }
}

#[test]
fn official_artwork_accepts_only_bounded_texture_paths() {
    let good = "https://content.warframe.com/PublicExport/Lotus/Icons/KullervoPrime.png!00_a+b";
    assert!(validate_url(good).is_ok());
    assert_eq!(
        request_target(validate_url(good).unwrap(), None)
            .unwrap()
            .as_str(),
        good
    );
    for bad in [
        "https://content.warframe.com.evil/PublicExport/Lotus/Icons/x.png!00_a",
        "https://content.warframe.com/PublicExport/Lotus/../x.png!00_a",
        "https://content.warframe.com/PublicExport/Lotus/%2e%2e/x.png!00_a",
        "https://content.warframe.com/PublicExport/Lotus/x.png!00_a?x=1",
        "https://content.warframe.com/PublicExport/Lotus/x.svg!00_a",
    ] {
        assert!(validate_url(bad).is_err(), "{bad}");
    }
}
