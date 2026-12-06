//! The overlay thread's wake-up: an eventfd that `wait` polls next to the Wayland socket.

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use overlay::Wake;
use rustix::event::{EventfdFlags, eventfd};

pub(crate) struct EventWaker {
    fd: OwnedFd,
}

impl EventWaker {
    pub(crate) fn new() -> io::Result<Self> {
        let fd = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
        Ok(Self { fd })
    }

    pub(crate) fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Consumes every wake so far.
    pub(crate) fn clear(&self) {
        let mut counter = [0u8; 8];
        // EAGAIN: nothing was pending.
        let _ = rustix::io::read(&self.fd, &mut counter);
    }
}

impl Wake for EventWaker {
    fn wake(&self) {
        // A full counter (EAGAIN) already holds a wake.
        let _ = rustix::io::write(&self.fd, &1u64.to_ne_bytes());
    }
}
