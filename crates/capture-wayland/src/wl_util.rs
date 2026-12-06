//! Shared Wayland socket, output and shared-memory operations.
use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::{AsFd, BorrowedFd};
use std::time::Duration;

use capture::{LogicalRect, OutputInfo, Scale120};
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::fs::MemfdFlags;
use wayland_client::backend::{ReadEventsGuard, WaylandError};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};

pub fn timespec(left: Duration) -> Timespec {
    Timespec::try_from(left).unwrap_or(Timespec {
        tv_sec: 1,
        tv_nsec: 0,
    })
}

pub fn dispatch_error(e: impl std::fmt::Display) -> String {
    format!("wayland: {e}")
}

/// Prepare and read one socket batch. A wake-only poll cancels the prepared read.
pub fn poll_input<S>(
    queue: &mut EventQueue<S>,
    left: Duration,
    wake: Option<BorrowedFd<'_>>,
) -> Result<bool, String> {
    poll_input_with(queue, left, wake, |guard| guard.read())
}

/// As [`poll_input`], with a wrapper around the socket read only.
pub fn poll_input_with<S>(
    queue: &mut EventQueue<S>,
    left: Duration,
    wake: Option<BorrowedFd<'_>>,
    read: impl FnOnce(ReadEventsGuard) -> Result<usize, WaylandError>,
) -> Result<bool, String> {
    let Some(guard) = queue.prepare_read() else {
        return Ok(false);
    };
    let polled = {
        let fd = guard.connection_fd();
        let watch_wake = wake.is_some();
        let wake_fd = wake.unwrap_or(fd);
        let mut fds = [
            PollFd::new(&fd, PollFlags::IN),
            PollFd::new(&wake_fd, PollFlags::IN),
        ];
        let count = if watch_wake { 2 } else { 1 };
        match rustix::event::poll(&mut fds[..count], Some(&timespec(left))) {
            Ok(_) => Ok((
                !fds[0].revents().is_empty(),
                watch_wake && !fds[1].revents().is_empty(),
            )),
            Err(rustix::io::Errno::INTR) => Ok((false, false)),
            Err(e) => Err(format!("poll on the Wayland socket: {e}")),
        }
    };
    let (socket, woken) = polled?;
    if socket {
        match read(guard) {
            Ok(_) => {}
            Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) => return Err(dispatch_error(e)),
        }
    }
    Ok(woken)
}

pub fn memfd(name: &str, len: u64) -> Result<File, String> {
    let fd = rustix::fs::memfd_create(name, MemfdFlags::CLOEXEC)
        .map_err(|e| format!("memfd_create: {e}"))?;
    rustix::fs::ftruncate(&fd, len).map_err(|e| format!("ftruncate: {e}"))?;
    Ok(File::from(fd))
}

/// Create a pool from an already sized shared-memory file.
pub fn shm_pool<S: Dispatch<WlShmPool, ()> + 'static>(
    shm: &WlShm,
    file: &File,
    len: i32,
    qh: &QueueHandle<S>,
) -> WlShmPool {
    shm.create_pool(file.as_fd(), len, qh, ())
}

/// Compositor output metadata shared by capture and overlay.
pub struct Output {
    pub global: u32,
    pub proxy: WlOutput,
    pub xdg: Option<ZxdgOutputV1>,
    wl_name: Option<String>,
    xdg_name: Option<String>,
    position: (i32, i32),
    transform: u32,
    mode: Option<(i32, i32)>,
    pub scale: i32,
    pub xdg_position: Option<(i32, i32)>,
    xdg_size: Option<(i32, i32)>,
}
impl Output {
    pub fn transform(&self) -> Option<capture::Transform> {
        capture::Transform::from_wl(self.transform)
    }

    pub fn new(global: u32, proxy: WlOutput, xdg: Option<ZxdgOutputV1>) -> Self {
        Self {
            global,
            proxy,
            xdg,
            wl_name: None,
            xdg_name: None,
            position: (0, 0),
            transform: 0,
            mode: None,
            scale: 1,
            xdg_position: None,
            xdg_size: None,
        }
    }
    pub fn name(&self) -> Option<&str> {
        self.wl_name.as_deref().or(self.xdg_name.as_deref())
    }
    pub fn capture_name(&self) -> String {
        self.name()
            .map_or_else(|| format!("wl_output-{}", self.global), str::to_owned)
    }
    pub fn logical(&self) -> Option<LogicalRect> {
        let (x, y) = self.xdg_position?;
        let (w, h) = self.xdg_size?;
        Some(LogicalRect::new(
            x,
            y,
            u32::try_from(w).ok()?,
            u32::try_from(h).ok()?,
        ))
    }
    fn oriented(&self) -> Option<(i32, i32)> {
        let (w, h) = self.mode?;
        Some(if self.transform % 2 == 1 {
            (h, w)
        } else {
            (w, h)
        })
    }
    pub fn info(&self) -> Option<OutputInfo> {
        let logical_rect = match (self.xdg_position, self.xdg_size) {
            (Some(_), Some(_)) => self.logical()?,
            _ => {
                let (w, h) = self.oriented()?;
                let scale = self.scale.max(1);
                LogicalRect::new(
                    self.position.0,
                    self.position.1,
                    u32::try_from(w / scale).ok()?,
                    u32::try_from(h / scale).ok()?,
                )
            }
        };
        let scale = if let (Some((mw, _)), Some((lw, _))) = (self.oriented(), self.xdg_size)
            && lw > 0
            && mw > 0
        {
            Scale120::from_f64(f64::from(mw) / f64::from(lw))?
        } else {
            Scale120::new(self.scale.max(1) as u32 * 120)?
        };
        Some(OutputInfo {
            name: self.capture_name(),
            logical_rect,
            scale,
        })
    }
    /// Returns whether the event affects the overlay's output state.
    pub fn wl_event(&mut self, event: wl_output::Event) -> bool {
        match event {
            wl_output::Event::Geometry {
                x, y, transform, ..
            } => {
                self.position = (x, y);
                self.transform = match transform {
                    WEnum::Value(v) => v as u32,
                    WEnum::Unknown(v) => v,
                };
                false
            }
            wl_output::Event::Mode {
                flags,
                width,
                height,
                ..
            } => {
                if match flags {
                    WEnum::Value(f) => f.contains(wl_output::Mode::Current),
                    WEnum::Unknown(v) => v & 1 != 0,
                } {
                    self.mode = Some((width, height));
                }
                false
            }
            wl_output::Event::Scale { factor } => {
                self.scale = factor;
                true
            }
            wl_output::Event::Name { name } => {
                self.wl_name = Some(name);
                true
            }
            _ => false,
        }
    }
    pub fn xdg_event(&mut self, event: zxdg_output_v1::Event) -> bool {
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => self.xdg_position = Some((x, y)),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                self.xdg_size = Some((width, height))
            }
            zxdg_output_v1::Event::Name { name } => self.xdg_name = Some(name),
            _ => return false,
        }
        true
    }
}

/// Connects to a Unix socket without allowing a full listen backlog to block startup.
/// The deadline and cancellation are checked between bounded attempts.
pub fn connect_unix_until(
    path: &std::path::Path,
    deadline: std::time::Instant,
    cancelled: impl Fn() -> bool,
) -> std::io::Result<std::os::unix::net::UnixStream> {
    use rustix::io::Errno;
    use rustix::net::{
        AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with,
    };
    let address = SocketAddrUnix::new(path).map_err(std::io::Error::from)?;
    loop {
        if cancelled() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "connection cancelled",
            ));
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "connection timed out",
            ));
        }
        let fd = socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        )
        .map_err(std::io::Error::from)?;
        match connect(&fd, &address) {
            Ok(()) => {
                let stream = std::os::unix::net::UnixStream::from(fd);
                stream.set_nonblocking(false)?;
                return Ok(stream);
            }
            Err(Errno::INPROGRESS) => loop {
                if cancelled() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Interrupted,
                        "connection cancelled",
                    ));
                }
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "connection timed out",
                    ));
                }
                let mut fds = [PollFd::new(&fd, PollFlags::OUT)];
                match rustix::event::poll(
                    &mut fds,
                    Some(&timespec(left.min(Duration::from_millis(25)))),
                ) {
                    Ok(0) | Err(Errno::INTR) => continue,
                    Ok(_) => {
                        rustix::net::sockopt::socket_error(&fd)
                            .map_err(std::io::Error::from)?
                            .map_err(std::io::Error::from)?;
                        let stream = std::os::unix::net::UnixStream::from(fd);
                        stream.set_nonblocking(false)?;
                        return Ok(stream);
                    }
                    Err(error) => return Err(error.into()),
                }
            },
            Err(Errno::AGAIN) | Err(Errno::INTR) => {
                std::thread::sleep(left.min(Duration::from_millis(25)));
            }
            Err(error) => return Err(error.into()),
        }
    }
}
