#![cfg(target_os = "linux")]

mod support;

use overlay::{
    Damage, DrawList, DrawOp, OverlaySurface, PxRect, Rgba8, SurfaceEvent, SurfaceTarget,
};
use std::time::{Duration, Instant};
use support::Xvfb;
use x11::{X11Source, X11Surface, identity};
use x11rb::connection::Connection;
use x11rb::protocol::shape::{ConnectionExt as _, SK};
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, ImageFormat, ImageOrder,
    InputFocus, MapState, PropMode, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME};

#[test]
#[ignore = "requires Xvfb"]
fn argb_input_shape_and_lifecycle_on_private_x11() {
    if !support::run_as_warframe("argb_input_shape_and_lifecycle_on_private_x11") {
        return;
    }
    let server = Xvfb::spawn();
    let (producer, screen) = x11rb::connect(Some(&server.display)).unwrap();
    let root = producer.setup().roots[screen].root;
    let atom = |name: &[u8]| {
        producer
            .intern_atom(false, name)
            .unwrap()
            .reply()
            .unwrap()
            .atom
    };
    let game = producer.generate_id().unwrap();
    producer
        .create_window(
            COPY_DEPTH_FROM_PARENT,
            game,
            root,
            21,
            32,
            220,
            160,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().background_pixel(0x254362),
        )
        .unwrap()
        .check()
        .unwrap();
    producer
        .change_property8(
            PropMode::REPLACE,
            game,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"warframe\0Warframe.x64.exe\0",
        )
        .unwrap()
        .check()
        .unwrap();
    producer.map_window(game).unwrap().check().unwrap();
    producer
        .set_input_focus(InputFocus::NONE, game, CURRENT_TIME)
        .unwrap()
        .check()
        .unwrap();
    // Xvfb has no compositor. A selection owner permits testing the ARGB drawable itself;
    // this does not claim that Xvfb composites it onto the root.
    let compositor = atom(format!("_NET_WM_CM_S{screen}").as_bytes());
    producer
        .set_selection_owner(game, compositor, CURRENT_TIME)
        .unwrap()
        .check()
        .unwrap();
    let source = X11Source::connect_display(&server.display).unwrap();
    let target = source.foreground().unwrap().unwrap();
    let mut surface = X11Surface::connect_display(&server.display).unwrap();
    surface.expect_window(identity(&target));
    let overlay_window = producer
        .query_tree(root)
        .unwrap()
        .reply()
        .unwrap()
        .children
        .into_iter()
        .find(|&w| w != game)
        .unwrap();
    let shape = producer
        .shape_get_rectangles(overlay_window, SK::INPUT)
        .unwrap()
        .reply()
        .unwrap();
    assert!(shape.rectangles.is_empty());
    let attrs = producer
        .get_window_attributes(overlay_window)
        .unwrap()
        .reply()
        .unwrap();
    let hints = producer
        .get_property(
            false,
            overlay_window,
            AtomEnum::WM_HINTS,
            AtomEnum::WM_HINTS,
            0,
            9,
        )
        .unwrap()
        .reply()
        .unwrap();
    let hints: Vec<u32> = hints.value32().unwrap().collect();
    assert_eq!(&hints[..2], &[1, 0]);
    let window_type = atom(b"_NET_WM_WINDOW_TYPE");
    let notification = atom(b"_NET_WM_WINDOW_TYPE_NOTIFICATION");
    let types = producer
        .get_property(false, overlay_window, window_type, AtomEnum::ATOM, 0, 1)
        .unwrap()
        .reply()
        .unwrap();
    assert_eq!(
        types.value32().unwrap().collect::<Vec<_>>(),
        vec![notification]
    );
    assert!(attrs.override_redirect);
    assert_eq!(attrs.map_state, MapState::UNMAPPED);
    let target = SurfaceTarget {
        output: target.output.name,
        logical: target.logical_rect,
    };
    surface.map(&target).unwrap();
    let configured = surface.wait(Duration::from_millis(100)).unwrap();
    assert!(matches!(
        configured.as_slice(),
        [SurfaceEvent::Configured(_)]
    ));
    let size = surface.config().unwrap().buffer_size();
    let mut list = DrawList::new(size);
    list.push(DrawOp::Rect {
        rect: PxRect::new(15.0, 20.0, 40.0, 40.0),
        radius: 0.0,
        fill: Some(Rgba8::new(200, 100, 50, 128)),
        stroke: None,
    });
    surface.present(&list, Damage::Full).unwrap();
    assert_eq!(
        producer
            .get_window_attributes(overlay_window)
            .unwrap()
            .reply()
            .unwrap()
            .map_state,
        MapState::VIEWABLE
    );
    let geometry = producer
        .get_geometry(overlay_window)
        .unwrap()
        .reply()
        .unwrap();
    assert_eq!(
        (geometry.x, geometry.y, geometry.width, geometry.height),
        (36, 52, 40, 40)
    );
    let image = producer
        .get_image(
            ImageFormat::Z_PIXMAP,
            overlay_window,
            10,
            10,
            1,
            1,
            u32::MAX,
        )
        .unwrap()
        .reply()
        .unwrap();
    let expected = if producer.setup().image_byte_order == ImageOrder::LSB_FIRST {
        [25, 50, 100, 128]
    } else {
        [128, 100, 50, 25]
    };
    assert_eq!(&image.data[..4], &expected);
    assert!(matches!(
        surface.wait(Duration::from_millis(100)).unwrap().as_slice(),
        [SurfaceEvent::FrameReady]
    ));
    let mut moved_list = DrawList::new(size);
    moved_list.push(DrawOp::Rect {
        rect: PxRect::new(60.0, 70.0, 10.0, 10.0),
        radius: 0.0,
        fill: Some(Rgba8::new(200, 100, 50, 128)),
        stroke: None,
    });
    moved_list.push(DrawOp::Rect {
        rect: PxRect::new(80.0, 70.0, 10.0, 10.0),
        radius: 0.0,
        fill: Some(Rgba8::new(200, 100, 50, 128)),
        stroke: None,
    });
    surface.present(&moved_list, Damage::Full).unwrap();
    let geometry = producer
        .get_geometry(overlay_window)
        .unwrap()
        .reply()
        .unwrap();
    assert_eq!(
        (geometry.x, geometry.y, geometry.width, geometry.height),
        (81, 102, 30, 10)
    );
    let clear = producer
        .get_image(ImageFormat::Z_PIXMAP, overlay_window, 15, 5, 1, 1, u32::MAX)
        .unwrap()
        .reply()
        .unwrap();
    assert_eq!(&clear.data[..4], &[0, 0, 0, 0]);
    assert!(matches!(
        surface.wait(Duration::from_millis(100)).unwrap().as_slice(),
        [SurfaceEvent::FrameReady]
    ));
    // Expose must restore the retained, cropped pixels after server-side clearing.
    producer
        .clear_area(true, overlay_window, 0, 0, 30, 10)
        .unwrap()
        .check()
        .unwrap();
    surface.wait(Duration::from_millis(30)).unwrap();
    let restored = producer
        .get_image(ImageFormat::Z_PIXMAP, overlay_window, 5, 5, 1, 1, u32::MAX)
        .unwrap()
        .reply()
        .unwrap();
    assert_eq!(&restored.data[..4], &expected);
    surface.present(&DrawList::new(size), Damage::Full).unwrap();
    assert_eq!(
        producer
            .get_window_attributes(overlay_window)
            .unwrap()
            .reply()
            .unwrap()
            .map_state,
        MapState::UNMAPPED
    );
    assert!(matches!(
        surface.wait(Duration::from_millis(100)).unwrap().as_slice(),
        [SurfaceEvent::FrameReady]
    ));
    surface.present(&list, Damage::Full).unwrap();
    // A queued expose flood must not postpone focus-loss handling indefinitely.
    for _ in 0..512 {
        producer
            .clear_area(true, overlay_window, 0, 0, 1, 1)
            .unwrap();
    }
    producer.flush().unwrap();
    producer
        .set_input_focus(InputFocus::NONE, root, CURRENT_TIME)
        .unwrap()
        .check()
        .unwrap();
    let started = Instant::now();
    assert!(matches!(
        surface.wait(Duration::from_millis(100)).unwrap().as_slice(),
        [SurfaceEvent::OutputGone]
    ));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(surface.config().is_none());
    assert_eq!(
        producer
            .get_window_attributes(overlay_window)
            .unwrap()
            .reply()
            .unwrap()
            .map_state,
        MapState::UNMAPPED
    );
    // Reacquiring focus permits a new mapping; moving the game invalidates it.
    producer
        .set_input_focus(InputFocus::NONE, game, CURRENT_TIME)
        .unwrap()
        .check()
        .unwrap();
    surface.map(&target).unwrap();
    assert!(matches!(
        surface.wait(Duration::from_millis(100)).unwrap().as_slice(),
        [SurfaceEvent::Configured(_)]
    ));
    surface.present(&list, Damage::Full).unwrap();
    producer
        .configure_window(game, &ConfigureWindowAux::new().x(30))
        .unwrap()
        .check()
        .unwrap();
    assert!(matches!(
        surface.wait(Duration::from_millis(100)).unwrap().as_slice(),
        [SurfaceEvent::OutputGone]
    ));
    assert_eq!(
        producer
            .get_window_attributes(overlay_window)
            .unwrap()
            .reply()
            .unwrap()
            .map_state,
        MapState::UNMAPPED
    );

    let moved = source.foreground().unwrap().unwrap();
    let moved_target = SurfaceTarget {
        output: moved.output.name,
        logical: moved.logical_rect,
    };
    surface.map(&moved_target).unwrap();
    assert!(matches!(
        surface.wait(Duration::from_millis(100)).unwrap().as_slice(),
        [SurfaceEvent::Configured(_)]
    ));
    surface.present(&list, Damage::Full).unwrap();
    producer
        .set_selection_owner(0_u32, compositor, CURRENT_TIME)
        .unwrap()
        .check()
        .unwrap();
    assert!(matches!(
        surface.wait(Duration::from_millis(100)).unwrap().as_slice(),
        [SurfaceEvent::OutputGone]
    ));
    assert_eq!(
        producer
            .get_window_attributes(overlay_window)
            .unwrap()
            .reply()
            .unwrap()
            .map_state,
        MapState::UNMAPPED
    );
    assert!(X11Surface::connect_display(&server.display).is_err());
}
