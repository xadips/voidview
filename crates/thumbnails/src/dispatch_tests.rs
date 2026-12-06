use super::*;
use crate::record::persist;
use std::net::TcpListener;

fn url(name: &str) -> String {
    format!("{ARTWORK_BASE_URL}{name}")
}

#[test]
fn cached_thumbnails_finish_while_all_network_workers_are_blocked() {
    let directory = tempfile::tempdir().unwrap();
    let image = Thumbnail {
        width: 192,
        height: 192,
        rgba: vec![128; 192 * 192 * 4],
    };
    for n in 0..24 {
        persist(
            &cache_path(directory.path(), &url(&format!("cached{n}.png"))),
            &image,
        )
        .unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (started, received) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let server = thread::spawn(move || {
        let mut streams = Vec::new();
        for _ in 0..WORKERS {
            let (stream, _) = listener.accept().unwrap();
            streams.push(stream);
            started.send(()).unwrap();
        }
        let _ = wait.recv_timeout(Duration::from_secs(3));
        drop(streams);
    });
    let client = net::client_builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let loader = Loader::start(
        directory.path().to_path_buf(),
        client,
        Some(format!("http://{addr}/")),
        Duration::from_secs(4),
    )
    .unwrap();
    let network: Vec<_> = (0..WORKERS)
        .map(|n| loader.request(&url(&format!("network{n}.png"))).unwrap())
        .collect();
    for _ in 0..WORKERS {
        received.recv_timeout(Duration::from_secs(3)).unwrap();
    }
    let started = Instant::now();
    let cached: Vec<_> = (0..24)
        .map(|n| loader.request(&url(&format!("cached{n}.png"))).unwrap())
        .collect();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut results = vec![false; cached.len()];
    while results.iter().any(|ready| !ready) && Instant::now() < deadline {
        for (index, ticket) in cached.iter().enumerate() {
            if !results[index]
                && let Some(result) = ticket.try_result()
            {
                results[index] = result.is_ok_and(|loaded| *loaded == image);
            }
        }
        thread::yield_now();
    }
    let elapsed = started.elapsed();
    release.send(()).unwrap();
    server.join().unwrap();
    drop(network);
    assert!(
        results.iter().all(|ready| *ready),
        "cached hits stalled behind network"
    );
    eprintln!("24 192px cache hits while four network requests were held: {elapsed:?}");
}

#[test]
fn visible_request_promotes_prefetch_and_precedes_other_queued_work() {
    let loader = Loader {
        shared: Arc::new(Shared {
            state: Mutex::new(State {
                cache_foreground: VecDeque::new(),
                cache_background: VecDeque::new(),
                network_foreground: VecDeque::new(),
                network_background: VecDeque::new(),
                pending: HashMap::new(),
                loaders: 1,
                shutdown: false,
            }),
            ready: Condvar::new(),
            wake: None,
            cache_lock: Arc::new(Mutex::new(CacheBudget::default())),
            cache_init: OnceLock::new(),
            directory: PathBuf::new(),
            retry_after: Mutex::new(None),
            stopped_hook: Mutex::new(None),
            before_persist_hook: Mutex::new(None),
        }),
    };
    let old = url("old.png");
    let promoted = url("promoted.png");
    let foreground = url("foreground.png");
    let _old = loader.prefetch(&old).unwrap();
    let prefetch = loader.prefetch(&promoted).unwrap();
    let _visible = loader.request(&foreground).unwrap();
    let _promoted = loader.request(&promoted).unwrap();
    drop(prefetch);
    let mut state = loader.shared.state.lock().unwrap();
    assert_eq!(state.next(true).as_deref(), Some(foreground.as_str()));
    assert_eq!(state.next(true).as_deref(), Some(promoted.as_str()));
    assert_eq!(state.next(true).as_deref(), Some(old.as_str()));
    state.pending.get_mut(&old).unwrap().stage = Stage::NetworkQueued;
    state.network_background.push_back(old.clone());
    state.pending.get_mut(&promoted).unwrap().stage = Stage::NetworkQueued;
    state.pending.get_mut(&promoted).unwrap().foreground = false;
    state.network_background.push_back(promoted.clone());
    state.promote(&promoted);
    assert_eq!(state.next(false).as_deref(), Some(promoted.as_str()));
    assert_eq!(state.next(false).as_deref(), Some(old.as_str()));
}

#[test]
fn promoting_inflight_prefetch_keeps_one_http_request_alive() {
    use std::io::{BufRead, Write};

    let directory = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (started, received) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
        }
        started.send(()).unwrap();
        wait.recv_timeout(Duration::from_secs(3)).unwrap();
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 2, image::Rgba([12, 34, 56, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let body = png.into_inner();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(&body).unwrap();
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut count = 1;
        while Instant::now() < deadline {
            match listener.accept() {
                Ok(_) => count += 1,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2))
                }
                Err(error) => panic!("accept failed: {error}"),
            }
        }
        count
    });
    let client = net::client_builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let loader = Loader::start(
        directory.path().to_path_buf(),
        client,
        Some(format!("http://{addr}/")),
        Duration::from_secs(4),
    )
    .unwrap();
    let image_url = url("promoted-inflight.png");
    let prefetch = loader.prefetch(&image_url).unwrap();
    received.recv_timeout(Duration::from_secs(3)).unwrap();
    let visible = loader.request(&image_url).unwrap();
    drop(prefetch);
    assert!(visible.try_result().is_none());
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let image = loop {
        if let Some(result) = visible.try_result() {
            break result.unwrap();
        }
        assert!(Instant::now() < deadline, "promoted request stalled");
        thread::yield_now();
    };
    assert_eq!((image.width, image.height), (192, 192));
    assert_eq!(
        server.join().unwrap(),
        1,
        "promotion made a duplicate request"
    );
}

#[test]
fn decoded_image_waits_for_persistence_and_coalesces_during_write() {
    use std::io::Write;

    let directory = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut png = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(2, 2, image::Rgba([12, 34, 56, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let body = png.into_inner();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            use std::io::BufRead;
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
        }
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(&body).unwrap();
    });
    let client = net::client_builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let loader = Loader::start(
        directory.path().to_path_buf(),
        client,
        Some(format!("http://{addr}/")),
        Duration::from_secs(4),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while loader.shared.cache_init.get().is_none() {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    let guard = loader.shared.cache_lock.lock().unwrap();
    let image_url = url("blocked-write.png");
    let first = loader.request(&image_url).unwrap();
    server.join().unwrap();
    let second = loader.request(&image_url).unwrap();
    assert!(first.try_result().is_none());
    assert!(second.try_result().is_none());
    drop(guard);
    let deadline = Instant::now() + Duration::from_secs(2);
    let image = loop {
        if let Some(result) = first.try_result() {
            break result.unwrap();
        }
        assert!(Instant::now() < deadline, "image did not arrive");
        thread::yield_now();
    };
    let second_image = loop {
        if let Some(result) = second.try_result() {
            break result.unwrap();
        }
        assert!(Instant::now() < deadline, "second ticket did not arrive");
        thread::yield_now();
    };
    assert!(Arc::ptr_eq(&image, &second_image));
    assert_eq!(
        read_cache(&cache_path(directory.path(), &image_url)).unwrap(),
        *image
    );
}

#[test]
fn network_image_is_delivered_when_cache_write_fails() {
    use std::io::Write;

    let temp = tempfile::tempdir().unwrap();
    let not_a_directory = temp.path().join("blocked-cache");
    fs::write(&not_a_directory, b"file").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            use std::io::BufRead;
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
        }
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 2, image::Rgba([12, 34, 56, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let body = png.into_inner();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(&body).unwrap();
    });
    let client = net::client_builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let loader = Loader::start(
        not_a_directory,
        client,
        Some(format!("http://{addr}/")),
        Duration::from_secs(4),
    )
    .unwrap();
    let ticket = loader.request(&url("cache-failure.png")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let image = loop {
        if let Some(result) = ticket.try_result() {
            break result.unwrap();
        }
        assert!(Instant::now() < deadline, "image did not arrive");
        thread::yield_now();
    };
    assert_eq!((image.width, image.height), (192, 192));
    server.join().unwrap();
}

#[test]
fn prefetch_network_work_keeps_two_workers_available_for_visible_requests() {
    let mut state = State {
        cache_foreground: VecDeque::new(),
        cache_background: VecDeque::new(),
        network_foreground: VecDeque::new(),
        network_background: VecDeque::new(),
        pending: HashMap::new(),
        loaders: 1,
        shutdown: false,
    };
    let tokens: Vec<_> = (0..4).map(|_| Arc::new(())).collect();
    for (index, token) in tokens.iter().enumerate() {
        let name = url(&format!("item{index}.png"));
        let (sender, _) = mpsc::sync_channel(1);
        state.pending.insert(
            name.clone(),
            Job {
                waiters: vec![Waiter {
                    token: Arc::downgrade(token),
                    sender,
                }],
                stage: Stage::NetworkQueued,
                foreground: index == 3,
            },
        );
        state.network_background.push_back(name);
    }
    // Put a visible request behind the speculative work and confirm it starts first.
    let visible = url("item3.png");
    state.network_background.pop_back();
    state.network_foreground.push_back(visible.clone());
    assert_eq!(state.next(false), Some(visible));
    assert_eq!(state.next(false), Some(url("item0.png")));
    assert_eq!(state.next(false), Some(url("item1.png")));
    assert_eq!(state.next(false), None);
    state.promote(&url("item0.png"));
    assert_eq!(state.next(false), Some(url("item2.png")));
}
