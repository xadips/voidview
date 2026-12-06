//! `ext-image-copy-capture` session lifecycle and `wl_shm` memfd buffers.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};

use capture::CaptureError;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_shm;
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1;

use super::{
    COPY_CAPTURE, Constraints, FailReason, FrameState, OUTPUT_SOURCES, SHM, SessionState,
    TOPLEVEL_SOURCES, Wl, backend_error,
};

/// An open `ext_image_copy_capture_session_v1` and its source.
pub(crate) struct Session {
    key: u32,
    proxy: ExtImageCopyCaptureSessionV1,
    source: ExtImageCaptureSourceV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameOutcome {
    Ready {
        transform: u32,
        requested: Instant,
        ready: Instant,
    },
    Failed(FailReason),
    Stopped,
    Timeout,
}

/// A `wl_buffer` over a memfd that outlives it.
pub(crate) struct ShmBuffer {
    pool: WlShmPool,
    pub buffer: WlBuffer,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
}

impl Wl {
    pub fn toplevel_session(
        &mut self,
        handle: &ExtForeignToplevelHandleV1,
    ) -> Result<Session, CaptureError> {
        let manager = self
            .globals
            .toplevel_sources
            .as_ref()
            .ok_or(CaptureError::Unsupported(TOPLEVEL_SOURCES))?;
        let source = manager.create_source(handle, &self.qh, ());
        self.session_for(source)
    }

    pub fn output_session(&mut self, output: &WlOutput) -> Result<Session, CaptureError> {
        let manager = self
            .globals
            .output_sources
            .as_ref()
            .ok_or(CaptureError::Unsupported(OUTPUT_SOURCES))?;
        let source = manager.create_source(output, &self.qh, ());
        self.session_for(source)
    }

    fn session_for(&mut self, source: ExtImageCaptureSourceV1) -> Result<Session, CaptureError> {
        let manager = self
            .globals
            .copy_capture
            .as_ref()
            .ok_or(CaptureError::Unsupported(COPY_CAPTURE))?;
        self.state.next_key += 1;
        let key = self.state.next_key;
        self.state.sessions.insert(key, SessionState::default());
        let proxy = manager.create_session(
            &source,
            ext_image_copy_capture_manager_v1::Options::empty(),
            &self.qh,
            key,
        );
        Ok(Session { key, proxy, source })
    }

    fn session_state(&self, session: &Session) -> Option<&SessionState> {
        self.state.sessions.get(&session.key)
    }

    pub fn stopped(&self, session: &Session) -> bool {
        self.session_state(session).is_none_or(|s| s.stopped)
    }

    pub fn session_error(&self, session: &Session) -> Option<CaptureError> {
        self.session_state(session).and_then(|s| s.error.clone())
    }

    /// The latest complete set of buffer constraints and its generation (1 for the first).
    pub fn constraints(&self, session: &Session) -> Option<(u32, Constraints)> {
        let s = self.session_state(session)?;
        s.constraints.clone().map(|c| (s.generation, c))
    }

    /// Waits for a constraint batch newer than `generation` (0 waits for the first), or for the
    /// session to stop. `Ok(None)` on timeout.
    pub fn wait_constraints(
        &mut self,
        session: &Session,
        generation: u32,
        deadline: Instant,
    ) -> Result<Option<(u32, Constraints)>, CaptureError> {
        let key = session.key;
        self.wait_until(deadline, |s| {
            s.sessions
                .get(&key)
                .is_none_or(|s| s.stopped || s.error.is_some() || s.generation > generation)
        })?;
        if let Some(err) = self.session_error(session) {
            return Err(err);
        }
        if self.stopped(session) {
            return Err(CaptureError::SourceLost);
        }
        Ok(self.constraints(session).filter(|(g, _)| *g > generation))
    }

    /// One frame: create, attach, damage everything, capture, wait for `ready` or `failed`.
    pub fn capture_frame(
        &mut self,
        session: &Session,
        buffer: &ShmBuffer,
        deadline: Instant,
    ) -> Result<FrameOutcome, CaptureError> {
        let key = session.key;
        if self.stopped(session) {
            return Ok(FrameOutcome::Stopped);
        }
        self.state.next_frame += 1;
        let serial = self.state.next_frame;
        if let Some(s) = self.state.sessions.get_mut(&key) {
            s.frame = FrameState::Waiting {
                serial,
                transform: 0,
            };
        }
        let frame = session.proxy.create_frame(&self.qh, (key, serial));
        frame.attach_buffer(&buffer.buffer);
        frame.damage_buffer(0, 0, buffer.width as i32, buffer.height as i32);
        frame.capture();
        let requested = Instant::now();
        let waited = self.wait_until(deadline, |s| {
            s.sessions.get(&key).is_none_or(|s| {
                s.stopped
                    || s.error.is_some()
                    || matches!(s.frame, FrameState::Ready { serial: n, .. } | FrameState::Failed { serial: n, .. } if n == serial)
            })
        });
        frame.destroy();
        let _ = self.queue.flush();
        waited?;
        let Some(s) = self.state.sessions.get_mut(&key) else {
            return Ok(FrameOutcome::Stopped);
        };
        if let Some(err) = s.error.clone() {
            return Err(err);
        }
        let outcome = match s.frame {
            FrameState::Ready {
                serial: n,
                transform,
                at,
            } if n == serial => FrameOutcome::Ready {
                transform,
                requested,
                ready: at,
            },
            FrameState::Failed { serial: n, reason } if n == serial => FrameOutcome::Failed(reason),
            _ if s.stopped => FrameOutcome::Stopped,
            _ => FrameOutcome::Timeout,
        };
        s.frame = FrameState::Idle;
        Ok(outcome)
    }

    /// Destroys the session and its source and waits briefly for the compositor to process it.
    pub fn close_session(&mut self, session: Session) {
        session.proxy.destroy();
        session.source.destroy();
        self.state.sessions.remove(&session.key);
        if self.broken.is_none() {
            let _ = self.roundtrip(Instant::now() + Duration::from_millis(250));
        }
    }

    /// A `wl_buffer` over `memfd`, growing the file when it is too small. Buffers are
    /// `width * 4` bytes per row.
    pub fn shm_buffer(
        &self,
        memfd: &mut Option<(File, u64)>,
        width: u32,
        height: u32,
        format: u32,
    ) -> Result<ShmBuffer, CaptureError> {
        let shm = self
            .globals
            .shm
            .as_ref()
            .ok_or(CaptureError::Unsupported(SHM))?;
        let stride = width
            .checked_mul(4)
            .ok_or_else(|| backend_error(format_args!("buffer width {width} overflows")))?;
        let size = u64::from(stride) * u64::from(height);
        if size == 0 || size > i32::MAX as u64 {
            return Err(backend_error(format_args!(
                "unusable buffer size {width}x{height}"
            )));
        }
        let shm_format = wl_shm::Format::try_from(format)
            .map_err(|_| backend_error(format_args!("{format:#x} is not a wl_shm format code")))?;
        let (file, len) = match memfd {
            Some(pair) => pair,
            None => {
                let file = crate::wl_util::memfd("voidview-capture", 0).map_err(backend_error)?;
                memfd.insert((file, 0))
            }
        };
        if *len < size {
            rustix::fs::ftruncate(&*file, size)
                .map_err(|e| backend_error(format_args!("ftruncate: {e}")))?;
            *len = size;
        }
        let pool = crate::wl_util::shm_pool(shm, file, size as i32, &self.qh);
        let buffer = pool.create_buffer(
            0,
            width as i32,
            height as i32,
            stride as i32,
            shm_format,
            &self.qh,
            (),
        );
        Ok(ShmBuffer {
            pool,
            buffer,
            width,
            height,
            stride,
            format,
        })
    }
}

impl ShmBuffer {
    pub fn len(&self) -> usize {
        self.stride as usize * self.height as usize
    }

    /// Reads the whole buffer from the memfd into `out`.
    pub fn read(&self, file: &File, out: &mut [u8]) -> Result<(), CaptureError> {
        file.read_exact_at(out, 0)
            .map_err(|e| backend_error(format_args!("reading the capture buffer: {e}")))
    }

    pub fn destroy(self) {
        self.buffer.destroy();
        self.pool.destroy();
    }
}
