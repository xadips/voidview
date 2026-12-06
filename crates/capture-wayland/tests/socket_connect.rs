//! Private saturated Unix sockets cannot trap a worker in connect.
#![cfg(target_os = "linux")]

use capture_wayland::wl_util::connect_unix_until;
use rustix::net::{
    AddressFamily, SocketAddrUnix, SocketFlags, SocketType, bind, listen, socket_with,
};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

fn saturated(path: &std::path::Path) -> (UnixListener, UnixStream, UnixStream) {
    let socket = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC,
        None,
    )
    .unwrap();
    bind(&socket, &SocketAddrUnix::new(path).unwrap()).unwrap();
    listen(&socket, 1).unwrap();
    let listener = UnixListener::from(socket);
    let first = UnixStream::connect(path).unwrap();
    let second = UnixStream::connect(path).unwrap();
    (listener, first, second)
}

#[test]
fn full_backlog_honours_deadline_and_cancel() {
    let directory = wayland_test_support::ipc::TempDir::new("connect-backlog");
    let path = directory.path().join("socket");
    let (_listener, _first, _second) = saturated(&path);
    let started = Instant::now();
    let result = connect_unix_until(&path, started + Duration::from_millis(120), || false);
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(1));
    let cancel = Arc::new(AtomicBool::new(false));
    let signal = cancel.clone();
    let thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        signal.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    let result = connect_unix_until(&path, started + Duration::from_secs(2), || {
        cancel.load(Ordering::SeqCst)
    });
    thread.join().unwrap();
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
    assert!(started.elapsed() < Duration::from_secs(1));
}
