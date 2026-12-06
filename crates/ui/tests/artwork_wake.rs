//! Artwork delivery on the headless event loop with the polling timer frozen.
use std::cell::RefCell;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use i_slint_backend_testing::{TestingBackend, TestingBackendOptions, mock_elapsed_time};
use platform::paths::Paths;
use runtime::{Runtime, fake::FakeBackend};
use slint::{ComponentHandle, Model};
use ui::shell::{Shell, ShellOptions};
use warframe_acquisition::CatalogIndex;

thread_local! {
    static SHELL: RefCell<Option<Shell>> = const { RefCell::new(None) };
}

fn on_ui<T: Send + 'static>(f: impl FnOnce(&Shell) -> T + Send + 'static) -> T {
    let (send, receive) = mpsc::channel();
    slint::invoke_from_event_loop(move || {
        SHELL.with(|shell| send.send(f(shell.borrow().as_ref().unwrap())).unwrap());
    })
    .unwrap();
    receive.recv_timeout(Duration::from_secs(10)).unwrap()
}

#[test]
fn cached_art_arrives_without_advancing_poll_timer() {
    if !super::in_subprocess("artwork_wake::cached_art_arrives_without_advancing_poll_timer") {
        return;
    }
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: true,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::under(temp.path());
    std::fs::create_dir_all(paths.thumbnails_dir()).unwrap();
    // Cache v1 contains a 1x1 RGBA image. Names and digest match artwork-wake.png.
    let mut bytes = b"VVTHMB01\x01\0\0\0\x01\0\0\0".to_vec();
    bytes.extend_from_slice(&[
        0xf1, 0x58, 0x77, 0x4f, 0xf8, 0xa1, 0x7c, 0x09, 0x5c, 0xf7, 0x01, 0xfd, 0x47, 0xc5, 0x59,
        0x93, 0xeb, 0xe3, 0x0c, 0x40, 0x46, 0xc5, 0xe6, 0x23, 0x47, 0xe8, 0xd7, 0xad, 0x50, 0x74,
        0xf9, 0x30,
    ]);
    bytes.extend_from_slice(&[42, 100, 200, 255]);
    std::fs::write(
        paths
            .thumbnails_dir()
            .join("v1-00ed961981cb76d8517ec315883d9c9fca311f5f204b552122e627f4bfa44a9c.rgba"),
        bytes,
    )
    .unwrap();
    let items = (0..48)
        .map(|id| {
            let mut item = serde_json::json!({
                "uniqueName": format!("/Lotus/Powersuits/Test/Frame{id:03}"),
                "name": format!("Fixture frame {id:03}"),
                "type": "Warframe", "category": "Warframes", "masterable": true
            });
            if id == 47 {
                item["imageName"] = "artwork-wake.png".into();
            }
            item
        })
        .collect::<Vec<_>>();
    let catalog =
        Arc::new(CatalogIndex::from_wfcd_json(&serde_json::to_vec(&items).unwrap()).unwrap());
    let fake = Arc::new(
        FakeBackend::new()
            .with_clock(100)
            .with_cached_catalog(catalog, 100),
    );
    let runtime = Runtime::start(fake.backends()).unwrap();
    let shell = Shell::new(
        runtime.clone(),
        ShellOptions {
            paths: Some(paths),
            artwork: true,
            ..Default::default()
        },
    )
    .unwrap();
    shell.window().show().unwrap();
    SHELL.with(|slot| *slot.borrow_mut() = Some(shell));

    let driver = std::thread::spawn(move || {
        let result = std::panic::catch_unwind(|| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if on_ui(|shell| shell.window().get_collection_cards().row_count() == 48) {
                    break;
                }
                assert!(Instant::now() < deadline, "catalogue did not arrive");
                std::thread::sleep(Duration::from_millis(3));
            }
            // Drain runtime notifications before the scroll so a slice refresh
            // cannot publish the image in place of the thumbnail worker wake.
            runtime.shutdown();
            on_ui(|shell| {
                // Settle initial layout callbacks before injecting the scroll geometry.
                mock_elapsed_time(Duration::ZERO);
                let cards = shell.window().get_collection_cards();
                assert_eq!(cards.row_data(47).unwrap().name, "Fixture frame 047");
                assert!(!cards.row_data(47).unwrap().has_image);
                shell
                    .window()
                    .invoke_collection_geometry(170.0, 190.0, 47.0 * 190.0);
                // Fire the geometry debounce once, then freeze the clock while waiting for
                // the worker. A later polling pass cannot publish the result for it.
                mock_elapsed_time(Duration::from_millis(1));
            });
            loop {
                if on_ui(|shell| {
                    shell
                        .window()
                        .get_collection_cards()
                        .row_data(47)
                        .is_some_and(|card| card.has_image)
                }) {
                    break;
                }
                assert!(Instant::now() < deadline, "cached image did not arrive");
                std::thread::sleep(Duration::from_millis(3));
            }
        });
        slint::quit_event_loop().unwrap();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    });
    slint::run_event_loop().unwrap();
    driver.join().unwrap();
}
