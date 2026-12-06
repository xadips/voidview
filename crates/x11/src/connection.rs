use std::io;
use std::os::unix::net::UnixStream;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use capture::CaptureError;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use rustix::net::sockopt::socket_peercred;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with};
use rustix::process::geteuid;
use x11rb::errors::{ConnectError, ConnectionError, ReplyError, ReplyOrIdError};
use x11rb::protocol::ErrorKind;
use x11rb::reexports::x11rb_protocol::parse_display::{ParsedDisplay, parse_display};
use x11rb::rust_connection::{DefaultStream, PollMode, RustConnection, Stream};
use x11rb::utils::RawFdContainer;

pub(crate) type Connection = RustConnection<DeadlineStream>;

pub(crate) fn open(
    display: Option<&str>,
    timeout: Duration,
) -> Result<(Connection, usize), CaptureError> {
    let deadline = deadline_after(timeout)?;
    let display =
        parse_display(display).map_err(|_| CaptureError::Unsupported("no X11 display"))?;
    let screen = usize::from(display.screen);
    let path =
        local_socket_path(&display).ok_or(CaptureError::Unsupported("no local X11 display"))?;
    let socket = [
        SocketAddrUnix::new_abstract_name(path.as_bytes()),
        SocketAddrUnix::new(path),
    ]
    .into_iter()
    .flatten()
    .find_map(|address| {
        let fd = socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        )
        .ok()?;
        connect(&fd, &address).ok()?;
        let peer = socket_peercred(&fd).ok()?;
        // Only a system X server or this user's server may receive the session cookie.
        (peer.uid.is_root() || peer.uid == geteuid()).then(|| UnixStream::from(fd))
    })
    .ok_or(CaptureError::Unsupported("no local X11 display"))?;
    let (inner, (family, address)) = DefaultStream::from_unix_stream(socket)
        .map_err(|_| CaptureError::Unsupported("cannot open local X11 display"))?;
    let (name, data) = crate::auth::cookie(family, &address, display.display).unwrap_or_default();
    let stream = DeadlineStream {
        inner,
        deadline: Mutex::new(deadline),
    };
    let connection = RustConnection::connect_to_stream_with_auth_info(stream, screen, name, data)
        .map_err(|error| match error {
        ConnectError::IoError(error) if error.kind() == io::ErrorKind::TimedOut => {
            CaptureError::Timeout
        }
        _ => CaptureError::Unsupported("cannot open local X11 display"),
    })?;
    Ok((connection, screen))
}

fn local_socket_path(display: &ParsedDisplay) -> Option<String> {
    // MIT-SHM AttachFd requires a local Unix socket.
    match (display.protocol.as_deref(), display.host.as_str()) {
        (Some("unix"), path) if path.starts_with('/') => Some(path.to_owned()),
        (Some("unix"), _) | (None, "" | "unix") => {
            Some(format!("/tmp/.X11-unix/X{}", display.display))
        }
        _ => None,
    }
}

pub(crate) fn deadline_after(timeout: Duration) -> Result<Instant, CaptureError> {
    let now = Instant::now();
    if timeout.is_zero() {
        return Err(CaptureError::Timeout);
    }
    Ok(now
        .checked_add(timeout)
        .unwrap_or_else(|| now + Duration::from_secs(u32::MAX.into())))
}

pub(crate) fn set_timeout(connection: &Connection, timeout: Duration) -> Result<(), CaptureError> {
    *connection.stream().deadline.lock().unwrap() = deadline_after(timeout)?;
    Ok(())
}

pub(crate) fn check_deadline(connection: &Connection) -> Result<(), CaptureError> {
    connection
        .stream()
        .remaining()
        .map_err(|_| CaptureError::Timeout)?;
    Ok(())
}

pub(crate) struct DeadlineStream {
    inner: DefaultStream,
    deadline: Mutex<Instant>,
}

impl DeadlineStream {
    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .lock()
            .unwrap()
            .checked_duration_since(Instant::now())
            .filter(|duration| !duration.is_zero())
            .ok_or(io::ErrorKind::TimedOut.into())
    }
}

impl Stream for DeadlineStream {
    fn poll(&self, mode: PollMode) -> io::Result<()> {
        let mut flags = PollFlags::empty();
        if mode.readable() {
            flags |= PollFlags::IN;
        }
        if mode.writable() {
            flags |= PollFlags::OUT;
        }
        let mut fds = [PollFd::new(&self.inner, flags)];
        loop {
            let timeout = Timespec::try_from(self.remaining()?).map_err(io::Error::other)?;
            match poll(&mut fds, Some(&timeout)) {
                Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
                Ok(_) => return Ok(()),
                Err(Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn read(&self, buf: &mut [u8], fds: &mut Vec<RawFdContainer>) -> io::Result<usize> {
        self.remaining()?;
        self.inner.read(buf, fds)
    }

    fn write(&self, buf: &[u8], fds: &mut Vec<RawFdContainer>) -> io::Result<usize> {
        self.remaining()?;
        self.inner.write(buf, fds)
    }

    fn write_vectored(
        &self,
        bufs: &[io::IoSlice<'_>],
        fds: &mut Vec<RawFdContainer>,
    ) -> io::Result<usize> {
        self.remaining()?;
        self.inner.write_vectored(bufs, fds)
    }
}

pub(crate) fn request_error(error: ConnectionError) -> CaptureError {
    match error {
        ConnectionError::IoError(error) if error.kind() == io::ErrorKind::TimedOut => {
            CaptureError::Timeout
        }
        ConnectionError::UnsupportedExtension => CaptureError::Unsupported("X11 extension"),
        _ => CaptureError::SourceLost,
    }
}

pub(crate) fn reply_error(error: ReplyError) -> CaptureError {
    match error {
        ReplyError::ConnectionError(error) => request_error(error),
        ReplyError::X11Error(error) => match error.error_kind {
            ErrorKind::Access => CaptureError::PermissionDenied("X11 request"),
            ErrorKind::Drawable | ErrorKind::Window => CaptureError::SourceLost,
            _ => CaptureError::Backend("X11 server rejected request".into()),
        },
    }
}

pub(crate) fn id_error(error: ReplyOrIdError) -> CaptureError {
    match error {
        ReplyOrIdError::IdsExhausted => CaptureError::Backend("X11 resource IDs exhausted".into()),
        ReplyOrIdError::ConnectionError(error) => request_error(error),
        ReplyOrIdError::X11Error(error) => reply_error(ReplyError::X11Error(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_only_unix_display_addresses_without_a_tcp_port() {
        let socket = |name| local_socket_path(&parse_display(Some(name)).unwrap());
        assert_eq!(socket(":65535.2").as_deref(), Some("/tmp/.X11-unix/X65535"));
        assert_eq!(socket("unix/:9").as_deref(), Some("/tmp/.X11-unix/X9"));
        assert!(socket("remote:65535").is_none());
        assert!(socket("tcp/:9").is_none());
    }
}
