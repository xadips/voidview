//! Glides discrete wheel steps over a few frames, replacing Slint's slower wheel animation.

use std::time::{Duration, Instant};

use slint::winit_030::{
    CustomApplicationHandler, EventResult, WinitWindowAccessor,
    winit::{
        event::{DeviceId, MouseScrollDelta, TouchPhase, WindowEvent},
        event_loop::ActiveEventLoop,
        window::{Window, WindowId},
    },
};

/// Slint's winit adapter scrolls 60 logical pixels per line.
const LINE_PIXELS: f32 = 60.0;
/// The remaining distance shrinks by e each time constant: about 190 ms for one step.
const TIME_CONSTANT: Duration = Duration::from_millis(40);
/// The first step is applied when the wheel event arrives, as if a 60 Hz frame had passed, so
/// that no later step is larger.
const FIRST_FRAME: Duration = Duration::from_millis(16);
const SETTLED_LINES: f32 = 0.5 / LINE_PIXELS;

#[derive(Default)]
pub(crate) struct WheelInput {
    glide: Glide,
    target: Option<(WindowId, DeviceId)>,
}

impl CustomApplicationHandler for WheelInput {
    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        winit_window: Option<&Window>,
        slint_window: Option<&slint::Window>,
        event: &WindowEvent,
    ) -> EventResult {
        let (Some(winit_window), Some(window)) = (winit_window, slint_window) else {
            return EventResult::Propagate;
        };
        match event {
            WindowEvent::MouseWheel {
                device_id,
                delta: MouseScrollDelta::LineDelta(x, y),
                phase: TouchPhase::Moved,
            } => {
                if self.target.is_some_and(|(id, _)| id != window_id) {
                    self.glide = Glide::default();
                }
                self.target = Some((window_id, *device_id));
                self.glide.push([*x, *y], Instant::now());
                self.step(event_loop, winit_window, window);
                EventResult::PreventDefault
            }
            // Advancing just before Slint draws keeps the glide in step with the compositor.
            WindowEvent::RedrawRequested
                if self.glide.is_active() && self.target.is_some_and(|(id, _)| id == window_id) =>
            {
                self.step(event_loop, winit_window, window);
                EventResult::Propagate
            }
            _ => EventResult::Propagate,
        }
    }
}

impl WheelInput {
    fn step(
        &mut self,
        event_loop: &ActiveEventLoop,
        winit_window: &Window,
        window: &slint::Window,
    ) {
        let Some((_, device_id)) = self.target else {
            return;
        };
        if let Some(lines) = self.glide.advance(Instant::now())
            && window
                .dispatch_winit_window_event(event_loop, &instant_wheel_event(device_id, lines))
                .is_err()
        {
            self.glide = Glide::default();
        }
        if self.glide.is_active() {
            winit_window.request_redraw();
        }
    }
}

/// Cancelled is Slint's immediate scroll phase, also used by its public PointerScrolled event.
/// Forwarding through winit keeps hit testing at the current cursor and the modifiers.
fn instant_wheel_event(device_id: DeviceId, [x, y]: [f32; 2]) -> WindowEvent {
    WindowEvent::MouseWheel {
        device_id,
        delta: MouseScrollDelta::LineDelta(x, y),
        phase: TouchPhase::Cancelled,
    }
}

/// The distance still to scroll on each axis, in lines, eased out exponentially over time.
#[derive(Default)]
struct Glide {
    remaining: [f32; 2],
    last: Option<Instant>,
}

impl Glide {
    fn is_active(&self) -> bool {
        self.last.is_some()
    }

    /// Adds a wheel step; a step against the current direction drops what is left.
    fn push(&mut self, lines: [f32; 2], now: Instant) {
        for (remaining, step) in self.remaining.iter_mut().zip(lines) {
            if *remaining * step < 0.0 {
                *remaining = 0.0;
            }
            *remaining += step;
        }
        if self.last.is_none() && self.remaining != [0.0; 2] {
            self.last = Some(now.checked_sub(FIRST_FRAME).unwrap_or(now));
        }
    }

    /// The lines to scroll since the previous call, or `None` when nothing moves.
    fn advance(&mut self, now: Instant) -> Option<[f32; 2]> {
        let last = self.last?;
        let elapsed = now.saturating_duration_since(last).as_secs_f32();
        self.last = Some(now);
        let fraction = 1.0 - (-elapsed / TIME_CONSTANT.as_secs_f32()).exp();
        let mut lines = [0.0; 2];
        for (remaining, step) in self.remaining.iter_mut().zip(&mut lines) {
            *step = *remaining * fraction;
            if (*remaining - *step).abs() < SETTLED_LINES {
                *step = *remaining;
            }
            *remaining -= *step;
        }
        if self.remaining == [0.0; 2] {
            self.last = None;
        }
        (lines != [0.0; 2]).then_some(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_millis(16);

    /// Advances a frame at a time until the glide settles; returns each frame's vertical lines.
    fn run(glide: &mut Glide, start: Instant) -> Vec<f32> {
        let mut steps = Vec::new();
        let mut now = start;
        while glide.is_active() {
            if let Some([_, y]) = glide.advance(now) {
                steps.push(y);
            }
            now += FRAME;
            assert!(now - start < Duration::from_secs(1), "glide never settled");
        }
        steps
    }

    #[test]
    fn a_step_starts_at_once_and_settles_quickly() {
        let start = Instant::now();
        let mut glide = Glide::default();
        glide.push([0.0, -1.0], start);
        let steps = run(&mut glide, start);
        let first = -steps[0] * LINE_PIXELS;
        assert!((10.0..30.0).contains(&first), "first frame moved {first}px");
        let (last, easing) = steps.split_last().unwrap();
        assert!(easing.windows(2).all(|pair| pair[1].abs() <= pair[0].abs()));
        assert!(
            last.abs() * LINE_PIXELS < 1.0,
            "settled with a {}px step",
            last * LINE_PIXELS
        );
        assert!(steps.len() * 16 <= 200, "took {} frames", steps.len());
        assert!((steps.iter().sum::<f32>() + 1.0).abs() < 1e-6);
    }

    #[test]
    fn quick_steps_add_up_and_reversal_drops_the_rest() {
        let start = Instant::now();
        let mut glide = Glide::default();
        glide.push([0.0, -1.0], start);
        let first = glide.advance(start).unwrap()[1];
        glide.push([0.0, -1.0], start + FRAME);
        let total = first + run(&mut glide, start + FRAME).iter().sum::<f32>();
        assert!((total + 2.0).abs() < 1e-5, "moved {total}");

        let mut glide = Glide::default();
        glide.push([0.0, -1.0], start);
        let down = glide.advance(start).unwrap()[1];
        glide.push([0.0, 1.0], start + FRAME);
        let up: f32 = run(&mut glide, start + FRAME).iter().sum();
        assert!(down < 0.0);
        assert!((up - 1.0).abs() < 1e-6);
    }

    #[test]
    fn axes_glide_independently() {
        let start = Instant::now();
        let mut glide = Glide::default();
        glide.push([2.0, 0.0], start);
        let mut now = start;
        let mut moved = [0.0; 2];
        while let Some([x, y]) = glide.advance(now) {
            moved[0] += x;
            moved[1] += y;
            now += FRAME;
        }
        assert!((moved[0] - 2.0).abs() < 1e-6);
        assert_eq!(moved[1], 0.0);
        assert!(!glide.is_active());
    }

    slint::slint! {
        #[edition = "1.19"]
        export component ScrollFixture inherits Window {
            width: 300px;
            height: 200px;
            out property <length> offset: scroll.content-y;
            scroll := Flickable {
                width: 300px;
                height: 200px;
                content-width: 300px;
                content-height: 1000px;
                Rectangle { width: 300px; height: 1000px; background: #333; }
            }
        }
    }

    #[test]
    fn glided_steps_reach_whole_steps_and_stay_in_bounds() {
        use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
        use slint::{ComponentHandle, LogicalPosition, platform::WindowEvent as SlintEvent};

        slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        })))
        .unwrap();
        let ui = ScrollFixture::new().unwrap();
        ui.show().unwrap();
        let position = LogicalPosition::new(100.0, 100.0);
        ui.window()
            .dispatch_event(SlintEvent::PointerMoved { position });
        let start = Instant::now();
        let mut glide = Glide::default();
        let mut now = start;
        // The same lines `instant_wheel_event` forwards, through Slint's equivalent public event.
        let mut wheel = |lines: f32, frames: Option<usize>| {
            glide.push([0.0, lines], now);
            let mut frame = 0;
            while frames.is_none_or(|limit| frame < limit)
                && let Some([x, y]) = glide.advance(now)
            {
                ui.window().dispatch_event(SlintEvent::PointerScrolled {
                    position,
                    delta_x: x * LINE_PIXELS,
                    delta_y: y * LINE_PIXELS,
                });
                now += FRAME;
                frame += 1;
            }
        };
        wheel(-1.0, Some(1));
        let partial = ui.get_offset();
        assert!(partial < 0.0 && partial > -60.0, "first frame at {partial}");
        wheel(0.0, None);
        assert!((ui.get_offset() + 60.0).abs() < 0.01);
        wheel(-100.0, None);
        assert!((ui.get_offset() + 800.0).abs() < 0.01);
        wheel(1.0, None);
        assert!((ui.get_offset() + 740.0).abs() < 0.01);
    }
}
