#![cfg(feature = "live-checks")]

//! Headless navigation smoke test at normal and fractional scale.

use std::sync::Arc;
use std::time::Duration;

use i_slint_backend_testing::{
    ElementHandle, TestingBackend, TestingBackendOptions, mock_elapsed_time,
};
use runtime::{Runtime, fake::FakeBackend};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};
use ui::shell::{Shell, ShellOptions};
use ui::view::Page;

fn settle(shell: &Shell) {
    mock_elapsed_time(Duration::from_millis(10));
    shell.window().window().take_snapshot().unwrap();
}

fn click(shell: &Shell, page: Page) {
    let ui = shell.window();
    let position = LogicalPosition::new(
        ui.invoke_rail_centre_x(),
        ui.invoke_rail_centre_y(page.index() as i32),
    );
    for event in [
        WindowEvent::PointerMoved { position },
        WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        },
        WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        },
    ] {
        ui.window().dispatch_event(event);
    }
}

fn checked(shell: &Shell, label: &str) -> Option<bool> {
    ElementHandle::find_by_accessible_label(shell.window(), label)
        .find(|h| h.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Tab))
        .and_then(|tab| tab.accessible_checked())
}

#[test]
fn rail_click_and_keyboard_select_the_current_page_at_fractional_scale() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let runtime = Runtime::start(Arc::new(FakeBackend::new()).backends()).unwrap();
    let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
    shell.window().show().unwrap();
    for scale in [1.0, 1.6] {
        let window = shell.window().window();
        window.dispatch_event(WindowEvent::ScaleFactorChanged {
            scale_factor: scale,
        });
        window.set_size(slint::PhysicalSize::new(
            (900.0_f32 * scale) as u32,
            (560.0_f32 * scale) as u32,
        ));
        window.dispatch_event(WindowEvent::Resized {
            size: slint::LogicalSize::new(900.0, 560.0),
        });
        settle(&shell);
        click(&shell, Page::Rewards);
        settle(&shell);
        assert_eq!(shell.window().get_page(), Page::Rewards.index() as i32);
        assert_eq!(checked(&shell, "Rewards"), Some(true));
        assert_eq!(checked(&shell, "Market"), Some(false));
        for event in [
            WindowEvent::KeyPressed {
                text: Key::DownArrow.into(),
            },
            WindowEvent::KeyReleased {
                text: Key::DownArrow.into(),
            },
        ] {
            window.dispatch_event(event);
        }
        settle(&shell);
        assert_eq!(shell.window().get_page(), Page::Market.index() as i32);
        assert_eq!(checked(&shell, "Market"), Some(true));
        assert_eq!(checked(&shell, "Rewards"), Some(false));
        assert_eq!(checked(&shell, "Selling"), None);
        assert_eq!(checked(&shell, "Inventory"), Some(true));
        assert_eq!(checked(&shell, "My orders"), Some(false));
    }
    assert_eq!(Page::from_slug("selling"), Some(Page::Market));
    shell.window().hide().unwrap();
    drop(shell);
    runtime.shutdown();
}
