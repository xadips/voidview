//! A per-profile, per-session single-instance endpoint.
//!
//! The endpoint is inside an owner-only directory. The lock is held until the listener is
//! stopped and joined; a stale socket can only be removed while holding that lock.
//! FD-only `WAYLAND_SOCKET` sessions cannot be identified safely and fail visibly.

use super::ActionSender;
use super::trusted_path::{ensure_directory, private_directory};
use std::fs::{self, File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const IO_TIMEOUT: Duration = Duration::from_millis(250);
const START_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    Show,
    Quit,
    Notify,
    Shortcuts,
    Page(String),
}

impl Action {
    fn encode(&self) -> String {
        match self {
            Self::Show => "show".into(),
            Self::Quit => "quit".into(),
            Self::Notify => "notify".into(),
            Self::Shortcuts => "shortcuts".into(),
            Self::Page(page) => format!("page:{page}"),
        }
    }

    fn decode(value: &str) -> Option<Self> {
        match value {
            "show" => Some(Self::Show),
            "quit" => Some(Self::Quit),
            "notify" => Some(Self::Notify),
            "shortcuts" => Some(Self::Shortcuts),
            _ => value.strip_prefix("page:").and_then(|page| {
                [
                    "collection",
                    "rewards",
                    "market",
                    "rivens",
                    "relics",
                    "timers",
                    "setup",
                    "selling",
                    "diagnostics",
                ]
                .contains(&page)
                .then(|| Self::Page(page.to_owned()))
            }),
        }
    }
}

pub enum Start {
    Primary(Instance),
    Forwarded,
    /// The existing instance held the lock but did not accept the action.
    Occupied(io::Error),
}

pub struct Instance {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    socket: PathBuf,
    _lock: File,
}

fn short_enough(dir: &Path) -> bool {
    // slash + vv- + 32 hexadecimal digits + terminator
    dir.as_os_str().as_bytes().len() + 37 <= 108
}

fn runtime_directory() -> io::Result<PathBuf> {
    let fallback = PathBuf::from(format!("/run/user/{}", rustix::process::geteuid().as_raw()));
    runtime_directory_with(
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        &fallback,
    )
}

fn runtime_directory_with(runtime: Option<PathBuf>, fallback: &Path) -> io::Result<PathBuf> {
    if let Some(runtime) = runtime.filter(|value| !value.as_os_str().is_empty()) {
        let runtime = private_directory(&runtime)?;
        if short_enough(&runtime) {
            return Ok(runtime);
        }
    }
    let fallback = private_directory(fallback).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("no secure short desktop runtime directory: {error}"),
        )
    })?;
    if !short_enough(&fallback) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "desktop runtime path is too long",
        ));
    }
    Ok(fallback)
}

fn endpoint(state: &Path, session: &str, runtime: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let runtime = private_directory(runtime)?;
    if !short_enough(&runtime) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "desktop runtime path is too long",
        ));
    }
    let state = ensure_directory(state)?;
    let dir = state.join("desktop");
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error),
    }
    let dir = private_directory(&dir)?;
    let mut lock_hash = std::collections::hash_map::DefaultHasher::new();
    session.hash(&mut lock_hash);
    let prefix = format!("{:016x}", lock_hash.finish());
    let mut first = std::collections::hash_map::DefaultHasher::new();
    state.hash(&mut first);
    session.hash(&mut first);
    let mut second = std::collections::hash_map::DefaultHasher::new();
    1_u8.hash(&mut second);
    state.hash(&mut second);
    session.hash(&mut second);
    Ok((
        dir.join(format!("{prefix}.lock")),
        runtime.join(format!(
            "vv-{:016x}{:016x}",
            first.finish(),
            second.finish()
        )),
    ))
}

fn session() -> io::Result<String> {
    session_with(
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
        std::env::var_os("DISPLAY").as_deref(),
        std::env::var_os("WAYLAND_SOCKET").as_deref(),
    )
}

fn session_with(
    runtime: Option<&std::ffi::OsStr>,
    wayland: Option<&std::ffi::OsStr>,
    display: Option<&std::ffi::OsStr>,
    wayland_socket: Option<&std::ffi::OsStr>,
) -> io::Result<String> {
    if wayland_socket.is_some_and(|value| !value.is_empty()) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "desktop integration cannot identify a WAYLAND_SOCKET session",
        ));
    }
    Ok(session_identity(runtime, wayland, display))
}

fn session_identity(
    runtime: Option<&std::ffi::OsStr>,
    wayland: Option<&std::ffi::OsStr>,
    display: Option<&std::ffi::OsStr>,
) -> String {
    let runtime = runtime.filter(|value| !value.is_empty()).map(Path::new);
    let socket = wayland
        .filter(|value| !value.is_empty())
        .and_then(|value| {
            let path = Path::new(value);
            if path.is_absolute() {
                Some(path.to_path_buf())
            } else {
                runtime.map(|dir| dir.join(path))
            }
        })
        .or_else(|| {
            if display.is_some_and(|value| !value.is_empty()) {
                None
            } else {
                runtime
                    .map(|dir| dir.join("wayland-0"))
                    .filter(|path| path.exists())
            }
        });
    if let Some(socket) = socket {
        let socket = fs::canonicalize(&socket).unwrap_or(socket);
        return format!("wayland:{}", socket.to_string_lossy());
    }
    if let Some(display) = display.filter(|value| !value.is_empty()) {
        return format!("x11:{}", display.to_string_lossy());
    }
    "default".into()
}

fn authenticate(stream: &UnixStream) -> io::Result<()> {
    let credentials = rustix::net::sockopt::socket_peercred(stream)?;
    if credentials.uid != rustix::process::geteuid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "desktop peer has another user ID",
        ));
    }
    Ok(())
}

fn remaining(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "desktop action timed out",
        ))
    } else {
        Ok(remaining)
    }
}

fn send_to(socket: &Path, action: &Action, deadline: Instant) -> io::Result<()> {
    let message = action.encode();
    if Action::decode(&message).is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid desktop action",
        ));
    }
    let address = rustix::net::SocketAddrUnix::new(socket)?;
    let mut stream = loop {
        remaining(deadline)?;
        let fd = rustix::net::socket_with(
            rustix::net::AddressFamily::UNIX,
            rustix::net::SocketType::STREAM,
            rustix::net::SocketFlags::CLOEXEC | rustix::net::SocketFlags::NONBLOCK,
            None,
        )?;
        match rustix::net::connect(&fd, &address) {
            Ok(()) => break UnixStream::from(fd),
            // Linux Unix-domain connect reports EAGAIN when its accept queue is full.
            Err(error)
                if error == rustix::io::Errno::AGAIN || error == rustix::io::Errno::INPROGRESS =>
            {
                thread::sleep(remaining(deadline)?.min(Duration::from_millis(10)));
            }
            Err(error) => return Err(error.into()),
        }
    };
    authenticate(&stream)?;
    stream.set_nonblocking(false)?;
    stream.set_write_timeout(Some(remaining(deadline)?))?;
    stream.write_all(message.as_bytes())?;
    stream.shutdown(std::net::Shutdown::Write)?;
    stream.set_read_timeout(Some(remaining(deadline)?))?;
    let mut reply = [0];
    stream.read_exact(&mut reply)?;
    if reply[0] == 1 {
        Ok(())
    } else {
        Err(io::Error::other("desktop action rejected"))
    }
}

/// Forward a validated action to the running instance, without starting one.
pub fn forward(state: &Path, action: Action) -> io::Result<()> {
    let (_, socket) = endpoint(state, &session()?, &runtime_directory()?)?;
    send_to(&socket, &action, Instant::now() + START_TIMEOUT)
}

/// Acquire the instance lock or forward the launch action to its holder.
pub fn start(state: &Path, action: Action, actions: ActionSender) -> io::Result<Start> {
    start_for_session(state, &session()?, action, actions)
}

/// Start with an explicitly supplied session identity.
pub fn start_for_session(
    state: &Path,
    session: &str,
    action: Action,
    actions: ActionSender,
) -> io::Result<Start> {
    start_for_session_in(state, session, &runtime_directory()?, action, actions)
}

/// Start using an explicitly supplied private runtime directory (also used by private fixtures).
#[doc(hidden)]
pub fn start_for_session_in(
    state: &Path,
    session: &str,
    runtime: &Path,
    action: Action,
    actions: ActionSender,
) -> io::Result<Start> {
    let (lock_path, socket) = endpoint(state, session, runtime)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    if match lock.try_lock() {
        Ok(()) => false,
        Err(std::fs::TryLockError::WouldBlock) => true,
        Err(std::fs::TryLockError::Error(error)) => return Err(error),
    } {
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            match send_to(&socket, &action, deadline.min(Instant::now() + IO_TIMEOUT)) {
                Ok(()) => return Ok(Start::Forwarded),
                Err(error) => {
                    match lock.try_lock() {
                        Ok(()) => break,
                        Err(std::fs::TryLockError::Error(error)) => {
                            return Ok(Start::Occupied(error));
                        }
                        Err(std::fs::TryLockError::WouldBlock) => (),
                    }
                    if Instant::now() >= deadline {
                        return Ok(Start::Occupied(error));
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }
    match fs::remove_file(&socket) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(&socket)?;
    listener.set_nonblocking(true)?;
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let worker = thread::Builder::new()
        .name("desktop-instance".into())
        .spawn(move || {
            while !worker_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        if authenticate(&stream).is_err() {
                            continue;
                        }
                        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                        let mut data = Vec::new();
                        let deadline = Instant::now() + IO_TIMEOUT;
                        let valid = loop {
                            let remaining = deadline.saturating_duration_since(Instant::now());
                            if remaining.is_zero() {
                                break false;
                            }
                            let _ = stream.set_read_timeout(Some(remaining));
                            let mut byte = [0; 1];
                            match stream.read(&mut byte) {
                                Ok(0) => break true,
                                Ok(_) if data.len() < 128 => data.push(byte[0]),
                                _ => break false,
                            }
                        };
                        let accepted = valid
                            && std::str::from_utf8(&data)
                                .ok()
                                .and_then(Action::decode)
                                .is_some_and(|action| actions.try_send(action).is_ok());
                        let _ = stream.write_all(&[u8::from(accepted)]);
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(20))
                    }
                    Err(_) => break,
                }
            }
        })?;
    Ok(Start::Primary(Instance {
        stop,
        worker: Some(worker),
        socket,
        _lock: lock,
    }))
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let _ = fs::remove_file(&self.socket);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::action_channel;
    use std::os::unix::fs::PermissionsExt;
    fn private_tempdir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap()
    }

    fn test_runtime(state: &Path) -> &Path {
        state
            .ancestors()
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name.as_bytes().starts_with(b".tmp"))
            })
            .expect("temporary test root")
    }
    fn endpoint(state: &Path, session: &str) -> io::Result<(PathBuf, PathBuf)> {
        super::endpoint(state, session, test_runtime(state))
    }
    fn start_for_session(
        state: &Path,
        session: &str,
        action: Action,
        actions: ActionSender,
    ) -> io::Result<Start> {
        super::start_for_session_in(state, session, test_runtime(state), action, actions)
    }

    #[test]
    fn session_identity_canonicalizes_the_wayland_socket() {
        let root = private_tempdir();
        let socket = root.path().join("wayland-1");
        fs::write(&socket, "").unwrap();
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(&socket, &alias).unwrap();
        let first = session_identity(
            Some(root.path().as_os_str()),
            Some("wayland-1".as_ref()),
            None,
        );
        let second = session_identity(None, Some(alias.as_os_str()), None);
        assert_eq!(first, second);
        assert_eq!(session_identity(None, None, None), "default");
        assert!(session_with(None, None, Some(":7".as_ref()), Some("5".as_ref())).is_err());
        assert!(
            session_with(
                None,
                Some("wayland-0".as_ref()),
                Some(":7".as_ref()),
                Some("5".as_ref())
            )
            .is_err()
        );
        fs::write(root.path().join("wayland-0"), "").unwrap();
        assert_eq!(
            session_identity(Some(root.path().as_os_str()), None, Some(":7".as_ref())),
            "x11::7"
        );
        assert!(
            session_identity(Some(root.path().as_os_str()), None, None).starts_with("wayland:")
        );
    }

    #[test]
    fn held_lock_with_missing_endpoint_reports_occupied() {
        let root = private_tempdir();
        let (lock_path, _) = endpoint(root.path(), "test").unwrap();
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .unwrap();
        lock.try_lock().unwrap();
        let (actions, _) = action_channel(1);
        assert!(matches!(
            start_for_session(root.path(), "test", Action::Show, actions).unwrap(),
            Start::Occupied(_)
        ));
    }

    #[test]
    fn forwards_pages_and_reclaims_stale_socket() {
        let root = private_tempdir();
        let (tx, mut rx) = action_channel(4);
        let Start::Primary(first) =
            start_for_session(root.path(), "test", Action::Show, tx.clone()).unwrap()
        else {
            panic!()
        };
        assert!(matches!(
            start_for_session(
                root.path(),
                "test",
                Action::Page("relics".into()),
                tx.clone()
            )
            .unwrap(),
            Start::Forwarded
        ));
        assert_eq!(rx.try_recv().unwrap(), Action::Page("relics".into()));
        drop(first);
        let (_, socket) = endpoint(root.path(), "test").unwrap();
        fs::write(&socket, "stale").unwrap();
        assert!(matches!(
            start_for_session(root.path(), "test", Action::Show, tx).unwrap(),
            Start::Primary(_)
        ));
    }

    #[test]
    fn concurrent_starts_elect_exactly_one_primary() {
        let root = private_tempdir();
        let (actions, mut received) = action_channel(32);
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let (results, done) = std::sync::mpsc::channel();
        let mut threads = Vec::new();
        for _ in 0..8 {
            let state = root.path().to_path_buf();
            let sender = actions.clone();
            let ready = Arc::clone(&barrier);
            let results = results.clone();
            threads.push(thread::spawn(move || {
                ready.wait();
                results
                    .send(start_for_session(&state, "same-session", Action::Show, sender).unwrap())
                    .unwrap();
            }));
        }
        drop(results);
        let starts: Vec<_> = done.iter().collect();
        for worker in threads {
            worker.join().unwrap();
        }
        assert_eq!(
            starts
                .iter()
                .filter(|start| matches!(start, Start::Primary(_)))
                .count(),
            1
        );
        assert_eq!(
            starts
                .iter()
                .filter(|start| matches!(start, Start::Forwarded))
                .count(),
            7
        );
        for _ in 0..7 {
            assert_eq!(received.try_recv().unwrap(), Action::Show);
        }
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn contender_takes_over_when_startup_lock_is_released() {
        let root = private_tempdir();
        let (lock_path, _) = endpoint(root.path(), "test").unwrap();
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .unwrap();
        lock.try_lock().unwrap();
        let state = root.path().to_path_buf();
        let (actions, _receiver) = action_channel(4);
        let contender =
            thread::spawn(move || start_for_session(&state, "test", Action::Show, actions));
        thread::sleep(Duration::from_millis(80));
        drop(lock);
        assert!(matches!(
            contender.join().unwrap().unwrap(),
            Start::Primary(_)
        ));
    }

    #[test]
    fn stalled_or_malformed_peer_does_not_block_following_launch() {
        let root = private_tempdir();
        let (tx, mut rx) = action_channel(4);
        let Start::Primary(_first) =
            start_for_session(root.path(), "test", Action::Show, tx.clone()).unwrap()
        else {
            panic!()
        };
        let (_, endpoint) = endpoint(root.path(), "test").unwrap();
        let mut stalled = UnixStream::connect(endpoint).unwrap();
        stalled.write_all(b"sh").unwrap();
        let before = Instant::now();
        assert!(matches!(
            start_for_session(root.path(), "test", Action::Show, tx).unwrap(),
            Start::Forwarded
        ));
        assert!(before.elapsed() < Duration::from_secs(2));
        assert_eq!(rx.try_recv().unwrap(), Action::Show);
    }

    #[test]
    fn long_profile_path_does_not_limit_endpoint() {
        let root = private_tempdir();
        let long = root.path().join("a".repeat(150)).join("b".repeat(150));
        let (tx, mut rx) = action_channel(4);
        let Start::Primary(_first) =
            start_for_session(&long, "test", Action::Show, tx.clone()).unwrap()
        else {
            panic!()
        };
        assert!(matches!(
            start_for_session(&long, "test", Action::Show, tx).unwrap(),
            Start::Forwarded
        ));
        assert_eq!(rx.try_recv().unwrap(), Action::Show);
    }

    #[test]
    fn long_runtime_uses_a_private_short_fallback() {
        let root = private_tempdir();
        let long = root.path().join("r".repeat(100));
        fs::DirBuilder::new().mode(0o700).create(&long).unwrap();
        let fallback = runtime_directory_with(Some(long), root.path()).unwrap();
        assert_eq!(fallback, root.path());
        assert!(short_enough(&fallback));
        assert!(runtime_directory_with(None, &root.path().join("missing")).is_err());
        let (tx, mut rx) = action_channel(4);
        let Start::Primary(_first) =
            super::start_for_session_in(root.path(), "test", &fallback, Action::Show, tx.clone())
                .unwrap()
        else {
            panic!()
        };
        assert!(matches!(
            super::start_for_session_in(root.path(), "test", &fallback, Action::Show, tx).unwrap(),
            Start::Forwarded
        ));
        assert_eq!(rx.try_recv().unwrap(), Action::Show);
    }

    #[test]
    fn trusted_profile_and_runtime_aliases_forward_to_the_same_instance() {
        let root = private_tempdir();
        let profile = root.path().join("profile");
        let state = profile.join("state");
        let runtime = root.path().join("runtime");
        fs::DirBuilder::new().mode(0o700).create(&runtime).unwrap();
        fs::create_dir(root.path().join("work")).unwrap();
        std::os::unix::fs::symlink("profile", root.path().join("home-alias")).unwrap();
        std::os::unix::fs::symlink("runtime", root.path().join("runtime-alias")).unwrap();
        let alias_state = root.path().join("home-alias/state");
        let relative_state = root.path().join("work/../profile/state");
        let runtime_alias = root.path().join("runtime-alias");
        let (tx, mut rx) = action_channel(4);
        let Start::Primary(_first) =
            super::start_for_session_in(&state, "test", &runtime, Action::Show, tx.clone())
                .unwrap()
        else {
            panic!()
        };
        assert_eq!(
            super::endpoint(&state, "test", &runtime).unwrap(),
            super::endpoint(&alias_state, "test", &runtime_alias).unwrap()
        );
        assert_eq!(
            super::endpoint(&state, "test", &runtime).unwrap(),
            super::endpoint(&relative_state, "test", &runtime).unwrap()
        );
        assert!(matches!(
            super::start_for_session_in(
                &alias_state,
                "test",
                &runtime_alias,
                Action::Show,
                tx.clone()
            )
            .unwrap(),
            Start::Forwarded
        ));
        assert!(matches!(
            super::start_for_session_in(&relative_state, "test", &runtime, Action::Show, tx)
                .unwrap(),
            Start::Forwarded
        ));
        assert_eq!(rx.try_recv().unwrap(), Action::Show);
        assert_eq!(rx.try_recv().unwrap(), Action::Show);
    }

    #[test]
    fn full_accept_queue_cannot_block_forwarding_or_a_second_launch() {
        const TEST_ROOT: &str = "VOIDVIEW_PRIVATE_QUEUE_ROOT";
        if let Some(root) = std::env::var_os(TEST_ROOT) {
            let before = Instant::now();
            assert!(forward(Path::new(&root), Action::Show).is_err());
            assert!(before.elapsed() < START_TIMEOUT + Duration::from_secs(1));
            return;
        }
        let root = private_tempdir();
        let identity = "wayland:/private-test-session";
        let (lock_path, socket) = endpoint(root.path(), identity).unwrap();
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .unwrap();
        lock.try_lock().unwrap();
        let address = rustix::net::SocketAddrUnix::new(&socket).unwrap();
        let fd = rustix::net::socket_with(
            rustix::net::AddressFamily::UNIX,
            rustix::net::SocketType::STREAM,
            rustix::net::SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        rustix::net::bind(&fd, &address).unwrap();
        rustix::net::listen(&fd, 1).unwrap();
        let _listener = UnixListener::from(fd);
        let mut clients = Vec::new();
        for _ in 0..512 {
            let fd = rustix::net::socket_with(
                rustix::net::AddressFamily::UNIX,
                rustix::net::SocketType::STREAM,
                rustix::net::SocketFlags::CLOEXEC | rustix::net::SocketFlags::NONBLOCK,
                None,
            )
            .unwrap();
            match rustix::net::connect(&fd, &address) {
                Ok(()) => clients.push(fd),
                Err(error) if error == rustix::io::Errno::AGAIN => break,
                Err(error) => panic!("unexpected connect error: {error}"),
            }
        }
        assert!(clients.len() < 512, "fixture did not fill the accept queue");
        let before = Instant::now();
        assert!(send_to(&socket, &Action::Show, before + IO_TIMEOUT).is_err());
        assert!(before.elapsed() < Duration::from_secs(1));
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "desktop::instance::tests::full_accept_queue_cannot_block_forwarding_or_a_second_launch"])
            .env_clear()
            .env(TEST_ROOT, root.path())
            .env("XDG_RUNTIME_DIR", root.path())
            .env("WAYLAND_DISPLAY", "/private-test-session")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn().unwrap();
        let deadline = Instant::now() + START_TIMEOUT + Duration::from_secs(2);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("CLI forwarding exceeded its deadline");
            }
            thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success(), "CLI forwarding child failed: {status}");
        let (actions, _) = action_channel(1);
        let before = Instant::now();
        assert!(matches!(
            start_for_session(root.path(), identity, Action::Show, actions).unwrap(),
            Start::Occupied(_)
        ));
        assert!(before.elapsed() < START_TIMEOUT + Duration::from_secs(1));
    }

    #[test]
    fn runtime_directory_accepts_trusted_aliases_and_rejects_nonprivate_permissions() {
        let root = private_tempdir();
        let link = root.path().join("link");
        std::os::unix::fs::symlink(root.path(), &link).unwrap();
        assert_eq!(
            super::endpoint(root.path(), "test", &link).unwrap(),
            super::endpoint(root.path(), "test", root.path()).unwrap()
        );
        let dir = root.path().join("open");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(super::endpoint(root.path(), "test", &dir).is_err());
    }

    #[test]
    fn foreign_writable_ancestor_is_rejected_for_runtime_and_profile() {
        let root = private_tempdir();
        let unsafe_parent = root.path().join("shared");
        fs::create_dir(&unsafe_parent).unwrap();
        fs::set_permissions(&unsafe_parent, fs::Permissions::from_mode(0o777)).unwrap();
        let leaf = unsafe_parent.join("private");
        fs::DirBuilder::new().mode(0o700).create(&leaf).unwrap();
        assert!(runtime_directory_with(Some(leaf.clone()), root.path()).is_err());
        assert!(super::endpoint(&leaf, "test", root.path()).is_err());
        assert!(!leaf.join("desktop").exists());
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(&leaf, &alias).unwrap();
        assert!(super::endpoint(&alias, "test", root.path()).is_err());
    }

    #[test]
    fn rejects_unknown_and_unbounded_actions() {
        assert!(Action::decode("page:../../other").is_none());
        assert!(Action::decode(&"x".repeat(1000)).is_none());
    }
}
