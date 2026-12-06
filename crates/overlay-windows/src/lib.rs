//! Owns a capture-excluded, click-through layered window on the overlay worker.
#![cfg(windows)]

mod window;

use std::io;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use capture::{GameWindow, Scale120, WindowHandle};
use overlay::{
    Damage, DrawList, OverlaySurface, Renderer, SurfaceConfig, SurfaceError, SurfaceEvent,
    SurfaceKind, SurfaceTarget, Wake,
};
use window::{Bitmap, NativeWindow};

#[derive(Default)]
struct Signal {
    pending: Mutex<bool>,
    ready: Condvar,
}

impl Wake for Signal {
    fn wake(&self) {
        *self.pending.lock().unwrap() = true;
        self.ready.notify_one();
    }
}

impl Signal {
    fn wait(&self, timeout: Duration) {
        let pending = self.pending.lock().unwrap();
        let (mut pending, _) = self
            .ready
            .wait_timeout_while(pending, timeout, |p| !*p)
            .unwrap();
        *pending = false;
    }
}

pub struct Win32Surface {
    window: NativeWindow,
    foreground: fn() -> Option<GameWindow>,
    expected: Option<(u64, u32)>,
    target: Option<GameWindow>,
    config: Option<SurfaceConfig>,
    pending: Option<SurfaceEvent>,
    ready: bool,
    signal: Arc<Signal>,
    renderer: Renderer,
    bitmap: Option<Bitmap>,
    commits: u64,
    next_frame_at: Instant,
}

impl Win32Surface {
    /// The callback returns verified geometry for the foreground game window only.
    pub fn new(foreground: fn() -> Option<GameWindow>) -> Result<Self, SurfaceError> {
        Ok(Self {
            window: NativeWindow::new()?,
            foreground,
            expected: None,
            target: None,
            config: None,
            pending: None,
            ready: false,
            signal: Arc::default(),
            renderer: Renderer::new(),
            bitmap: None,
            commits: 0,
            next_frame_at: Instant::now(),
        })
    }

    /// Binds the next mapping to the same foreground identity the host placed its views against.
    pub fn expect_window(&mut self, identity: Option<(u64, u32)>) {
        if self.expected != identity {
            self.unmap();
            self.expected = identity;
        }
    }

    fn expects(&self, game: &GameWindow) -> bool {
        matches!(
            (&game.handle, game.pid, self.expected),
            (WindowHandle::Win32 { hwnd }, Some(pid), Some(expected)) if (*hwnd, pid) == expected
        )
    }

    pub fn buffer_count(&self) -> usize {
        usize::from(self.bitmap.is_some())
    }

    pub fn commits(&self) -> u64 {
        self.commits
    }

    fn validate_target(&mut self) -> bool {
        let valid = self.target.as_ref().is_some_and(|target| {
            (self.foreground)().is_some_and(|current| {
                self.expects(&current)
                    && target.logical_rect == current.logical_rect
                    && target.output == current.output
            })
        });
        if !valid {
            self.unmap();
            self.pending = Some(SurfaceEvent::OutputGone);
        }
        valid
    }

    fn pump(&mut self) -> Result<(), SurfaceError> {
        let result = self.window.pump();
        if result.is_err() {
            self.unmap();
        }
        result
    }

    fn render(&mut self, list: &DrawList, damage: Damage) -> Result<(), SurfaceError> {
        let config = self.config.as_ref().ok_or(SurfaceError::NotMapped)?;
        if !self.ready {
            return Err(SurfaceError::NotReady);
        }
        let expected = config.buffer_size();
        if list.size() != expected {
            return Err(SurfaceError::SizeMismatch {
                expected,
                got: list.size(),
            });
        }
        if damage == Damage::None {
            return Ok(());
        }
        let rect = config.logical;
        let new_bitmap = self.bitmap.is_none();
        if new_bitmap {
            self.bitmap = Some(Bitmap::new(expected)?);
        }
        let damage = if new_bitmap { Damage::Full } else { damage };
        let Some(region) = self.renderer.render(list, damage).map_err(backend)? else {
            return Ok(());
        };
        self.bitmap.as_mut().unwrap().copy(&self.renderer, region)?;
        // Recheck after rendering. Focus, monitor and size can change while preparing a frame.
        if self.validate_target() {
            self.window.present(rect, self.bitmap.as_ref().unwrap())?;
            self.commits += 1;
            self.next_frame_at = Instant::now() + Duration::from_millis(16);
            self.ready = false;
            self.pending = Some(SurfaceEvent::FrameReady);
        }
        Ok(())
    }
}

impl OverlaySurface for Win32Surface {
    fn kind(&self) -> SurfaceKind {
        SurfaceKind::Win32
    }

    fn map(&mut self, target: &SurfaceTarget) -> Result<(), SurfaceError> {
        self.unmap();
        let Some(game) = (self.foreground)().filter(|game| {
            self.expects(game)
                && game.output.name == target.output
                && game.output.scale == Scale120::ONE
                && game.logical_rect == target.logical
        }) else {
            // Foreground or geometry changed between tracking and mapping.
            self.pending = Some(SurfaceEvent::OutputGone);
            return Ok(());
        };
        let config = SurfaceConfig {
            output: target.output.clone(),
            logical: target.logical,
            scale: Scale120::ONE,
        };
        self.target = Some(game);
        self.config = Some(config.clone());
        self.pending = Some(SurfaceEvent::Configured(config));
        Ok(())
    }

    fn unmap(&mut self) {
        self.window.hide();
        self.target = None;
        self.config = None;
        self.pending = None;
        self.ready = false;
        self.bitmap = None;
    }

    fn config(&self) -> Option<&SurfaceConfig> {
        self.config.as_ref()
    }

    fn waker(&self) -> Arc<dyn Wake> {
        self.signal.clone()
    }

    fn wait(&mut self, timeout: Duration) -> Result<Vec<SurfaceEvent>, SurfaceError> {
        self.pump()?;
        let delay = match &self.pending {
            Some(SurfaceEvent::FrameReady) => {
                self.next_frame_at.saturating_duration_since(Instant::now())
            }
            Some(_) => Duration::ZERO,
            None => timeout,
        };
        if !delay.is_zero() {
            self.signal.wait(timeout.min(delay));
            self.pump()?;
        }
        if self.config.is_some() {
            self.validate_target();
        }
        if self.pending == Some(SurfaceEvent::FrameReady) && Instant::now() < self.next_frame_at {
            return Ok(Vec::new());
        }
        self.ready |= matches!(
            self.pending,
            Some(SurfaceEvent::Configured(_) | SurfaceEvent::FrameReady)
        );
        Ok(self.pending.take().into_iter().collect())
    }

    fn present(&mut self, list: &DrawList, damage: Damage) -> Result<(), SurfaceError> {
        let result = self.render(list, damage);
        if result.is_err() {
            self.unmap();
        }
        result
    }
}

fn backend(error: impl std::fmt::Display) -> SurfaceError {
    SurfaceError::Backend(error.to_string())
}

fn last_error(operation: &str) -> SurfaceError {
    backend(format_args!("{operation}: {}", io::Error::last_os_error()))
}
