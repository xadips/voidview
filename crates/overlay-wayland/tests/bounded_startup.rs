//! A stalled private socket cannot trap startup or cancellation.
#![cfg(target_os = "linux")]

use overlay_wayland::LayerShellSurface;
use std::os::unix::net::UnixStream;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use wayland_client::Connection;

#[test]
fn stalled_registry_stops_on_cancellation() {
    let (client, _server) = UnixStream::pair().unwrap();
    let connection = Connection::from_socket(client).unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let signal = cancelled.clone();
    let thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        signal.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let result = LayerShellSurface::from_connection_cancellable(connection, move || {
        cancelled.load(Ordering::SeqCst)
    });
    thread.join().unwrap();
    assert!(matches!(result, Err(overlay::SurfaceError::Cancelled)));
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn stalled_registry_times_out() {
    let (client, _server) = UnixStream::pair().unwrap();
    let connection = Connection::from_socket(client).unwrap();
    let started = Instant::now();
    assert!(LayerShellSurface::from_connection(connection).is_err());
    assert!(started.elapsed() < Duration::from_secs(4));
}

#[test]
fn busy_registry_read_stops_on_cancellation_or_the_registry_limit() {
    use std::io::Write;
    use std::sync::atomic::AtomicUsize;

    // A private peer continually sends valid registry globals, without answering sync.
    let (client, mut server) = UnixStream::pair().unwrap();
    server
        .set_write_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let mut global = Vec::new();
    global.extend_from_slice(&2u32.to_ne_bytes()); // wl_registry object
    global.extend_from_slice(&(36u32 << 16).to_ne_bytes()); // global, 36 bytes
    global.extend_from_slice(&42u32.to_ne_bytes());
    global.extend_from_slice(&14u32.to_ne_bytes());
    global.extend_from_slice(b"wl_compositor\0\0\0");
    global.extend_from_slice(&4u32.to_ne_bytes());
    assert_eq!(global.len(), 36);
    let batch = global.repeat(256);
    let batch_len = batch.len();
    let sent = Arc::new(AtomicUsize::new(0));
    let sent_by_peer = Arc::clone(&sent);
    let peer = std::thread::spawn(move || {
        while server.write_all(&batch).is_ok() {
            sent_by_peer.fetch_add(batch.len(), Ordering::Relaxed);
        }
    });
    let cancelled = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&cancelled);
    let interrupter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        signal.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let result = LayerShellSurface::from_connection_cancellable(
        Connection::from_socket(client).unwrap(),
        move || cancelled.load(Ordering::SeqCst),
    );
    let elapsed = started.elapsed();
    interrupter.join().unwrap();
    peer.join().unwrap();
    assert!(matches!(
        result,
        Err(overlay::SurfaceError::Cancelled | overlay::SurfaceError::RegistryLimit)
    ));
    assert!(sent.load(Ordering::Relaxed) > batch_len);
    assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
}

#[test]
fn excessive_registry_work_fails_with_a_typed_limit() {
    use std::io::Write;

    let (client, mut server) = UnixStream::pair().unwrap();
    server
        .set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut global = Vec::new();
    global.extend_from_slice(&2u32.to_ne_bytes());
    global.extend_from_slice(&(36u32 << 16).to_ne_bytes());
    global.extend_from_slice(&42u32.to_ne_bytes());
    global.extend_from_slice(&14u32.to_ne_bytes());
    global.extend_from_slice(b"wl_compositor\0\0\0");
    global.extend_from_slice(&4u32.to_ne_bytes());
    let mut events = Vec::new();
    for name in 1..=2_048u32 {
        global[8..12].copy_from_slice(&name.to_ne_bytes());
        events.extend_from_slice(&global);
    }
    for name in 1..=2_048u32 {
        events.extend_from_slice(&2u32.to_ne_bytes());
        events.extend_from_slice(&((12u32 << 16) | 1).to_ne_bytes());
        events.extend_from_slice(&name.to_ne_bytes());
    }
    events.extend_from_slice(&global);
    let (release, released) = std::sync::mpsc::channel();
    let peer = std::thread::spawn(move || {
        let _ = server.write_all(&events);
        let _ = released.recv_timeout(Duration::from_secs(3));
    });
    let result = LayerShellSurface::from_connection(Connection::from_socket(client).unwrap());
    let _ = release.send(());
    peer.join().unwrap();
    assert!(matches!(result, Err(overlay::SurfaceError::RegistryLimit)));
}
