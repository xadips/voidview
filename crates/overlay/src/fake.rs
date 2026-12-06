//! A scripted in-memory surface for tests of this crate and the chunks built on it.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use capture::Scale120;

use crate::draw::{Damage, DrawList};
use crate::message::Wake;
use crate::surface::{
    OverlaySurface, SurfaceConfig, SurfaceError, SurfaceEvent, SurfaceKind, SurfaceTarget,
};

/// A `Mutex<bool>` + `Condvar` waker: `wake` sets the flag and notifies; a `wait` consumes it.
#[derive(Default)]
struct FakeWaker {
    woken: Mutex<bool>,
    condvar: Condvar,
}

impl Wake for FakeWaker {
    fn wake(&self) {
        *self.woken.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.condvar.notify_all();
    }
}

/// A surface that follows the [`OverlaySurface`] rules without a platform behind it.
///
/// `map` queues `Configured`; every `present` is recorded and queues `FrameReady`; `close` and
/// `lose_output` inject events. The scale is fixed at construction and the logical area comes
/// from the mapped target.
pub struct FakeSurface {
    output: String,
    scale: Scale120,
    waker: Arc<FakeWaker>,
    events: VecDeque<SurfaceEvent>,
    mapped: bool,
    ready: bool,
    closed: bool,
    config: Option<SurfaceConfig>,
    pending_config: Option<SurfaceConfig>,
    presented: Vec<(DrawList, Damage)>,
    map_count: usize,
    unmap_count: usize,
}

impl FakeSurface {
    /// A surface on `output` at `scale`.
    pub fn new(output: impl Into<String>, scale: Scale120) -> Self {
        Self {
            output: output.into(),
            scale,
            waker: Arc::new(FakeWaker::default()),
            events: VecDeque::new(),
            mapped: false,
            ready: false,
            closed: false,
            config: None,
            pending_config: None,
            presented: Vec::new(),
            map_count: 0,
            unmap_count: 0,
        }
    }

    /// Queues [`SurfaceEvent::Closed`]; once `wait` returns it, `present` fails with
    /// [`SurfaceError::Closed`] and `config` returns `None` until `map` (`wait` keeps working).
    pub fn close(&mut self) {
        self.events.push_back(SurfaceEvent::Closed);
    }

    /// Queues [`SurfaceEvent::OutputGone`].
    pub fn lose_output(&mut self) {
        self.events.push_back(SurfaceEvent::OutputGone);
    }

    /// Every frame presented so far, with the damage it was given, across mappings.
    pub fn presented(&self) -> &[(DrawList, Damage)] {
        &self.presented
    }

    /// The most recent presented frame.
    pub fn last_presented(&self) -> Option<&(DrawList, Damage)> {
        self.presented.last()
    }

    /// The number of `map` calls.
    pub fn map_count(&self) -> usize {
        self.map_count
    }

    /// The number of `unmap` calls that actually unmapped something (idempotent repeats do not
    /// count).
    pub fn unmap_count(&self) -> usize {
        self.unmap_count
    }

    pub fn is_mapped(&self) -> bool {
        self.mapped
    }

    fn reset(&mut self) {
        self.mapped = false;
        self.ready = false;
        self.config = None;
        self.pending_config = None;
        self.events.clear();
    }

    fn apply(&mut self, event: &SurfaceEvent) {
        match event {
            SurfaceEvent::Configured(config) => {
                self.config = Some(config.clone());
                self.ready = true;
            }
            SurfaceEvent::FrameReady => self.ready = true,
            SurfaceEvent::Closed => {
                self.closed = true;
                self.ready = false;
                self.config = None;
            }
            SurfaceEvent::OutputGone => {}
        }
    }
}

impl OverlaySurface for FakeSurface {
    fn kind(&self) -> SurfaceKind {
        SurfaceKind::Fake
    }

    fn map(&mut self, target: &SurfaceTarget) -> Result<(), SurfaceError> {
        self.map_count += 1;
        self.reset();
        self.closed = false;
        self.mapped = true;
        let config = SurfaceConfig {
            output: if target.output.is_empty() {
                self.output.clone()
            } else {
                target.output.clone()
            },
            logical: target.logical,
            scale: self.scale,
        };
        self.pending_config = Some(config.clone());
        self.events.push_back(SurfaceEvent::Configured(config));
        Ok(())
    }

    fn unmap(&mut self) {
        if self.mapped {
            self.unmap_count += 1;
        }
        self.reset();
    }

    fn config(&self) -> Option<&SurfaceConfig> {
        self.config.as_ref()
    }

    fn waker(&self) -> Arc<dyn Wake> {
        Arc::clone(&self.waker) as Arc<dyn Wake>
    }

    fn wait(&mut self, timeout: Duration) -> Result<Vec<SurfaceEvent>, SurfaceError> {
        if self.events.is_empty() {
            let deadline = Instant::now() + timeout;
            let mut woken = self
                .waker
                .woken
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            while !*woken {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                woken = self
                    .waker
                    .condvar
                    .wait_timeout(woken, left)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            *woken = false;
        } else {
            *self
                .waker
                .woken
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = false;
        }
        let events: Vec<_> = self.events.drain(..).collect();
        for event in &events {
            self.apply(event);
        }
        Ok(events)
    }

    fn present(&mut self, list: &DrawList, damage: Damage) -> Result<(), SurfaceError> {
        if self.closed {
            return Err(SurfaceError::Closed);
        }
        if !self.mapped {
            return Err(SurfaceError::NotMapped);
        }
        let (true, Some(config)) = (self.ready, self.config.as_ref()) else {
            return Err(SurfaceError::NotReady);
        };
        let expected = config.buffer_size();
        if list.size() != expected {
            return Err(SurfaceError::SizeMismatch {
                expected,
                got: list.size(),
            });
        }
        self.ready = false;
        self.presented.push((list.clone(), damage));
        self.events.push_back(SurfaceEvent::FrameReady);
        Ok(())
    }
}
