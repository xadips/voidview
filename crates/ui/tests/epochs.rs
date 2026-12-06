//! The epochs the window shows are those of its last read, never of a later publish, and the
//! minimize button asks again on every press. Headless testing backend, no event loop: the
//! test decides when the window reads (`Shell::pump`). No display server is touched. One test
//! per process because the platform can only be set once.

use std::sync::Arc;
use std::time::{Duration, Instant};

use i_slint_backend_testing::{TestingBackend, TestingBackendOptions, mock_elapsed_time};
use runtime::collection::CollectionIntent;
use runtime::fake::FakeBackend;
use runtime::{Runtime, SliceId};
use slint::{ComponentHandle, Model};
use ui::PageData;
use ui::shell::{Shell, ShellOptions};
use ui::view::Page;

fn shown_epoch(shell: &Shell, id: SliceId) -> u64 {
    let data: PageData = shell.page_data(Page::Diagnostics).expect("page built");
    let name = ui::view::slice_name(id).to_uppercase();
    let line = data
        .sections
        .iter()
        .flat_map(|section| section.rows.iter().collect::<Vec<_>>())
        .find(|row| row.label == name)
        .expect("a row per slice")
        .value
        .to_string();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
fn displayed_epochs_never_exceed_what_the_window_applied() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();

    let runtime = Runtime::start(Arc::new(FakeBackend::new()).backends()).unwrap();
    let shell = Shell::new(runtime.clone(), ShellOptions::default()).unwrap();
    let ui = shell.window();
    ui.show().unwrap();

    // Settle: read until the window has seen every slice and the runtime is quiet.
    let start = Instant::now();
    while SliceId::ALL
        .into_iter()
        .any(|id| runtime.snapshot().epoch(id).get() == 0)
    {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no first publish"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(100));
    shell.pump();
    let applied = shown_epoch(&shell, SliceId::Collection);
    assert_eq!(applied, runtime.snapshot().epoch(SliceId::Collection).get());
    assert_eq!(shell.slices().collection.total_entries, 0);

    // The runtime publishes; the window has not read it (nothing runs the event loop).
    runtime.dispatch(CollectionIntent::LoadFakeSession);
    let start = Instant::now();
    while runtime.snapshot().epoch(SliceId::Collection).get() <= applied {
        assert!(start.elapsed() < Duration::from_secs(10), "no publish");
        std::thread::sleep(Duration::from_millis(5));
    }

    // Anything that redraws the pages (the age timer, a scale change) must not show the runtime's
    // newer epoch beside the older slices it still holds.
    ui.invoke_scale_changed(1.25);
    assert_eq!(shown_epoch(&shell, SliceId::Collection), applied);
    assert_eq!(shell.slices().collection.total_entries, 0);

    // Reading applies the slice and the epoch it was published at, together.
    shell.pump();
    let now = shown_epoch(&shell, SliceId::Collection);
    assert!(now > applied);
    assert!(now <= runtime.snapshot().epoch(SliceId::Collection).get());
    assert!(shell.slices().collection.total_entries > 0);

    minimize_asks_again_on_every_press(&shell);
    runtime.shutdown();
}

fn minimize_asks_again_on_every_press(shell: &Shell) {
    let window = shell.window().window();
    assert!(!window.is_minimized());

    shell.window().invoke_minimize_clicked();
    mock_elapsed_time(Duration::from_millis(10));
    assert!(window.is_minimized(), "the first press minimizes");

    // winit cannot report a restore on Wayland, so the flag stays true. The next press must still
    // be a request: the flag is cleared at once and set again once that has reached the platform.
    shell.window().invoke_minimize_clicked();
    assert!(
        !window.is_minimized(),
        "a press clears the flag before it asks again"
    );
    mock_elapsed_time(Duration::from_millis(10));
    assert!(window.is_minimized(), "the second press minimizes again");
}
