//! Animation as pure state machines with injected time.
//!
//! The surface callback supplies time to these pure state machines; no timer or refresh-rate
//! pacing is used. Each late frame advances by elapsed time, and the host requests frames only
//! while motion remains.

use std::time::{Duration, Instant};

use crate::scene::kiosk::KioskFrame;
use crate::view::KioskView;

pub const FADE_IN: Duration = Duration::from_millis(120);
pub const FADE_OUT: Duration = Duration::from_millis(120);
/// The time constant of the scroll chase: the gap to the target shrinks by 1/e every 35 ms.
pub const SCROLL_TAU: Duration = Duration::from_millis(35);
pub const SCROLL_EPSILON: f32 = 0.05;
/// Consecutive unreadable looks before the overlay fades.
pub const NULL_STREAK_TO_FADE: u8 = 3;

pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fade {
    value: f32,
    from: f32,
    to: f32,
    start: Option<Instant>,
    duration: Duration,
}

impl Fade {
    pub fn new(value: f32) -> Self {
        Self {
            value,
            from: value,
            to: value,
            start: None,
            duration: Duration::ZERO,
        }
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    pub fn target(&self) -> f32 {
        self.to
    }

    /// Moves to `to` over `duration` starting at `now`, from where it is. A move to the current
    /// target is ignored so repeated commands do not restart it; a zero duration jumps.
    pub fn go(&mut self, to: f32, now: Instant, duration: Duration) {
        if to == self.to {
            return;
        }
        self.from = self.value;
        self.to = to;
        if duration.is_zero() {
            self.snap(to);
        } else {
            self.start = Some(now);
            self.duration = duration;
        }
    }

    pub fn snap(&mut self, value: f32) {
        *self = Self::new(value);
    }

    /// Advances to `now` (a time before the start counts as the start).
    pub fn step(&mut self, now: Instant) {
        let Some(start) = self.start else {
            return;
        };
        let elapsed = now.saturating_duration_since(start);
        if elapsed >= self.duration {
            self.value = self.to;
            self.from = self.to;
            self.start = None;
        } else {
            let t = elapsed.as_secs_f32() / self.duration.as_secs_f32();
            self.value = self.from + (self.to - self.from) * ease_out(t);
        }
    }

    pub fn is_animating(&self) -> bool {
        self.start.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollChase {
    value: f32,
    target: f32,
    last: Option<Instant>,
}

impl ScrollChase {
    pub fn new(value: f32) -> Self {
        Self {
            value,
            target: value,
            last: None,
        }
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    pub fn snap(&mut self, value: f32) {
        *self = Self::new(value);
    }

    /// Moves the target to `target`, starting the chase at `now` when it was at rest.
    pub fn set_target(&mut self, target: f32, now: Instant) {
        let was_moving = self.is_animating();
        self.target = target;
        if !self.is_animating() {
            self.last = None;
        } else if !was_moving {
            self.last = Some(now);
        }
    }

    /// Adds a delta to the target (the grid moved by `delta` since the last look).
    pub fn add(&mut self, delta: f32, now: Instant) {
        self.set_target(self.target + delta, now);
    }

    /// Advances by elapsed time using exponential easing.
    pub fn step(&mut self, now: Instant) {
        let Some(last) = self.last else {
            return;
        };
        let dt = now.saturating_duration_since(last);
        self.last = Some(last.max(now));
        let gap = self.target - self.value;
        if gap.abs() <= SCROLL_EPSILON {
            self.value = self.target;
            self.last = None;
            return;
        }
        let alpha = 1.0 - (-dt.as_secs_f32() / SCROLL_TAU.as_secs_f32()).exp();
        self.value += gap * alpha;
        if (self.target - self.value).abs() <= SCROLL_EPSILON {
            self.value = self.target;
            self.last = None;
        }
    }

    pub fn is_animating(&self) -> bool {
        self.value != self.target
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Presence {
    fade: Fade,
    shown: bool,
}

impl Default for Presence {
    fn default() -> Self {
        Self::new()
    }
}

impl Presence {
    pub fn new() -> Self {
        Self {
            fade: Fade::new(0.0),
            shown: false,
        }
    }

    /// Fades in (from the current opacity, so re-showing a fading-out overlay turns it around).
    pub fn show(&mut self, now: Instant) {
        self.shown = true;
        self.fade.go(1.0, now, FADE_IN);
    }

    /// Fades out while remaining visible until completion.
    pub fn hide(&mut self, now: Instant) {
        self.shown = false;
        self.fade.go(0.0, now, FADE_OUT);
    }

    /// Restarts the fade-in from nothing (a different session's content).
    pub fn restart(&mut self, now: Instant) {
        self.fade.snap(0.0);
        self.show(now);
    }

    pub fn step(&mut self, now: Instant) {
        self.fade.step(now);
    }

    pub fn opacity(&self) -> f32 {
        self.fade.value()
    }

    pub fn is_visible(&self) -> bool {
        self.shown || self.fade.value() > 0.0 || self.fade.is_animating()
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    pub fn is_animating(&self) -> bool {
        self.fade.is_animating()
    }
}

/// Kiosk overlay presence, scroll offset and unreadable-look fade.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KioskMotion {
    presence: Presence,
    scroll: ScrollChase,
    /// 1 when readable, fading to 0 after consecutive unreadable looks.
    sight: Fade,
    session: Option<u64>,
    null_streak: u8,
}

impl Default for KioskMotion {
    fn default() -> Self {
        Self::new()
    }
}

impl KioskMotion {
    pub fn new() -> Self {
        Self {
            presence: Presence::new(),
            scroll: ScrollChase::new(0.0),
            sight: Fade::new(1.0),
            session: None,
            null_streak: 0,
        }
    }

    /// Publishes a view. New sessions reset the offset; updates to the same session retarget it
    /// and restore chips after unreadable looks.
    pub fn show(&mut self, view: &KioskView, now: Instant) {
        if self.session != Some(view.session) || !self.presence.is_visible() {
            self.session = Some(view.session);
            self.null_streak = 0;
            self.scroll.snap(view.scroll_dy);
            self.sight.snap(1.0);
            self.presence.restart(now);
            return;
        }
        self.null_streak = 0;
        self.scroll.set_target(view.scroll_dy, now);
        self.sight.go(1.0, now, FADE_IN);
        self.presence.show(now);
    }

    /// Reports frame-to-frame movement (`None` or non-finite values are unreadable). Ignored for
    /// another session or while hidden; [`NULL_STREAK_TO_FADE`] unreadable looks fade the chips.
    pub fn scroll(&mut self, session: u64, dy: Option<f32>, now: Instant) {
        if self.session != Some(session) || !self.presence.is_shown() {
            return;
        }
        match dy {
            Some(d) if d.is_finite() => {
                self.null_streak = 0;
                self.scroll.add(d, now);
            }
            Some(_) | None => {
                self.null_streak = self.null_streak.saturating_add(1);
                if self.null_streak >= NULL_STREAK_TO_FADE {
                    self.sight.go(0.0, now, FADE_OUT);
                }
            }
        }
    }

    pub fn hide(&mut self, now: Instant) {
        self.presence.hide(now);
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn step(&mut self, now: Instant) {
        self.presence.step(now);
        self.scroll.step(now);
        self.sight.step(now);
    }

    pub fn frame(&self) -> KioskFrame {
        KioskFrame {
            scroll_dy: self.scroll.value(),
            opacity: (self.presence.opacity() * self.sight.value()).clamp(0.0, 1.0),
        }
    }

    pub fn is_animating(&self) -> bool {
        self.presence.is_animating() || self.scroll.is_animating() || self.sight.is_animating()
    }

    pub fn is_visible(&self) -> bool {
        self.presence.is_visible()
    }

    pub fn is_blank(&self) -> bool {
        self.frame().opacity <= 0.0
    }

    pub fn session(&self) -> Option<u64> {
        self.session
    }
}
