//! Dispatch discrete wheel steps without Slint's wheel animation.

use slint::winit_030::{
    CustomApplicationHandler, EventResult, WinitWindowAccessor,
    winit::{
        event::{MouseScrollDelta, TouchPhase, WindowEvent},
        event_loop::ActiveEventLoop,
        window::{Window, WindowId},
    },
};

pub(crate) struct WheelInput;

impl CustomApplicationHandler for WheelInput {
    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        _winit_window: Option<&Window>,
        slint_window: Option<&slint::Window>,
        event: &WindowEvent,
    ) -> EventResult {
        let Some(window) = slint_window else {
            return EventResult::Propagate;
        };
        let Some(instant) = instant_wheel_event(event) else {
            return EventResult::Propagate;
        };
        if window
            .dispatch_winit_window_event(event_loop, &instant)
            .is_ok()
        {
            EventResult::PreventDefault
        } else {
            EventResult::Propagate
        }
    }
}

fn instant_wheel_event(event: &WindowEvent) -> Option<WindowEvent> {
    if let WindowEvent::MouseWheel {
        device_id,
        delta: MouseScrollDelta::LineDelta(x, y),
        phase: TouchPhase::Moved,
    } = event
    {
        // Cancelled is Slint's immediate scroll phase, also used by its public
        // PointerScrolled event. Forwarding through winit keeps hit testing and modifiers.
        Some(WindowEvent::MouseWheel {
            device_id: *device_id,
            delta: MouseScrollDelta::LineDelta(*x, *y),
            phase: TouchPhase::Cancelled,
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::winit_030::winit::{dpi::PhysicalPosition, event::DeviceId};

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
    fn discrete_steps_reverse_immediately_and_stay_in_bounds() {
        use i_slint_backend_testing::{TestingBackend, TestingBackendOptions, mock_elapsed_time};
        use slint::{ComponentHandle, LogicalPosition, platform::WindowEvent as SlintEvent};
        use std::time::Duration;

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
        let step = |lines: f32| {
            let original = WindowEvent::MouseWheel {
                device_id: DeviceId::dummy(),
                delta: MouseScrollDelta::LineDelta(0.0, lines),
                phase: TouchPhase::Moved,
            };
            let Some(WindowEvent::MouseWheel {
                delta: MouseScrollDelta::LineDelta(x, y),
                phase: TouchPhase::Cancelled,
                ..
            }) = instant_wheel_event(&original)
            else {
                panic!("discrete wheel was not translated");
            };
            // Slint's winit adapter uses 60 logical pixels per line and its
            // public PointerScrolled event also dispatches the Cancelled phase.
            ui.window().dispatch_event(SlintEvent::PointerScrolled {
                position,
                delta_x: x * 60.0,
                delta_y: y * 60.0,
            });
        };
        step(-1.0);
        assert_eq!(ui.get_offset(), -60.0);
        step(1.0);
        assert_eq!(ui.get_offset(), 0.0);
        mock_elapsed_time(Duration::from_millis(250));
        assert_eq!(ui.get_offset(), 0.0);
        step(1.0);
        assert_eq!(ui.get_offset(), 0.0);
        step(-100.0);
        assert_eq!(ui.get_offset(), -800.0);
        step(-1.0);
        assert_eq!(ui.get_offset(), -800.0);
        step(1.0);
        assert_eq!(ui.get_offset(), -740.0);
    }

    #[test]
    fn only_unphased_discrete_wheel_steps_are_changed() {
        let device_id = DeviceId::dummy();
        for (x, y) in [(0.0, -1.0), (0.5, 1.0), (-2.0, 0.0)] {
            let event = WindowEvent::MouseWheel {
                device_id,
                delta: MouseScrollDelta::LineDelta(x, y),
                phase: TouchPhase::Moved,
            };
            assert!(matches!(
                instant_wheel_event(&event),
                Some(WindowEvent::MouseWheel {
                    device_id: actual_device,
                    delta: MouseScrollDelta::LineDelta(actual_x, actual_y),
                    phase: TouchPhase::Cancelled,
                }) if actual_device == device_id && actual_x == x && actual_y == y
            ));
        }
        for phase in [
            TouchPhase::Started,
            TouchPhase::Ended,
            TouchPhase::Cancelled,
        ] {
            let event = WindowEvent::MouseWheel {
                device_id,
                delta: MouseScrollDelta::LineDelta(0.0, -1.0),
                phase,
            };
            assert!(instant_wheel_event(&event).is_none());
        }
        for phase in [
            TouchPhase::Started,
            TouchPhase::Moved,
            TouchPhase::Ended,
            TouchPhase::Cancelled,
        ] {
            let event = WindowEvent::MouseWheel {
                device_id,
                delta: MouseScrollDelta::PixelDelta(PhysicalPosition::new(3.5, -7.25)),
                phase,
            };
            assert!(instant_wheel_event(&event).is_none());
        }
        assert!(instant_wheel_event(&WindowEvent::CursorLeft { device_id }).is_none());
    }
}
