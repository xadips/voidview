#![cfg(target_os = "linux")]

mod support;

use std::time::Duration;

use capture::{
    BufferRect, BufferSize, CaptureBackend, CaptureError, GameWindowSource, LogicalRect, Scale120,
};
use support::Xvfb;
use x11::{X11Source, identity};
use x11rb::connection::Connection;
use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, InputFocus, PropMode,
    WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME};

const TIMEOUT: Duration = Duration::from_secs(30);

#[test]
fn xvfb_display_reservations_skip_existing_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir(root.join(".X11-unix")).unwrap();
    let first = 20_000 + std::process::id() % 40_000;
    let second = 20_000 + (std::process::id() + 1) % 40_000;
    std::os::unix::fs::symlink("missing", root.join(format!(".X11-unix/X{first}"))).unwrap();
    std::fs::write(root.join(format!(".X{second}-lock")), "occupied").unwrap();
    let (a, reservation_a) = support::reserve_display(root);
    let (b, reservation_b) = support::reserve_display(root);
    assert_ne!(u32::from(a), first);
    assert_ne!(u32::from(a), second);
    assert_ne!(a, b);
    let reserved_a = root.join(format!("voidview-xvfb-{a}.reserve"));
    let reserved_b = root.join(format!("voidview-xvfb-{b}.reserve"));
    assert!(reserved_a.is_dir() && reserved_b.is_dir());
    drop((reservation_a, reservation_b));
    assert!(!reserved_a.exists() && !reserved_b.exists());
}

#[test]
#[ignore = "requires Xvfb"]
fn capture_wine_child_excludes_covering_windows_and_checks_identity_and_geometry() {
    if !support::run_as_warframe(
        "capture_wine_child_excludes_covering_windows_and_checks_identity_and_geometry",
    ) {
        return;
    }
    let pid = std::process::id();
    let xvfb = Xvfb::spawn();
    let (producer, screen) = x11rb::connect(Some(&xvfb.display)).unwrap();
    let root = producer.setup().roots[screen].root;
    let wm_pid = producer
        .intern_atom(false, b"_NET_WM_PID")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    let active = producer
        .intern_atom(false, b"_NET_ACTIVE_WINDOW")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    let desktop = producer.generate_id().unwrap();
    let game = producer.generate_id().unwrap();
    let cover = producer.generate_id().unwrap();

    producer
        .create_window(
            COPY_DEPTH_FROM_PARENT,
            desktop,
            root,
            21,
            32,
            450,
            320,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().background_pixel(0x515151),
        )
        .unwrap()
        .check()
        .unwrap();
    producer
        .change_property8(
            PropMode::REPLACE,
            desktop,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"explorer.exe\0Wine\0",
        )
        .unwrap()
        .check()
        .unwrap();
    producer
        .create_window(
            COPY_DEPTH_FROM_PARENT,
            game,
            desktop,
            12,
            14,
            220,
            160,
            2,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new()
                .background_pixel(0x2a7085)
                .border_pixel(0xd0d0d0),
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
    producer
        .change_property32(PropMode::REPLACE, game, wm_pid, AtomEnum::CARDINAL, &[pid])
        .unwrap()
        .check()
        .unwrap();
    producer.map_window(desktop).unwrap().check().unwrap();
    producer.map_window(game).unwrap().check().unwrap();
    producer
        .create_window(
            COPY_DEPTH_FROM_PARENT,
            cover,
            root,
            60,
            70,
            180,
            130,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().background_pixel(0xda2900),
        )
        .unwrap()
        .check()
        .unwrap();
    producer.map_window(cover).unwrap().check().unwrap();
    producer
        .change_property32(
            PropMode::REPLACE,
            root,
            active,
            AtomEnum::WINDOW,
            &[desktop],
        )
        .unwrap()
        .check()
        .unwrap();
    producer
        .set_input_focus(InputFocus::NONE, desktop, CURRENT_TIME)
        .unwrap()
        .check()
        .unwrap();

    let gamescope_server = producer
        .intern_atom(false, b"GAMESCOPE_XWAYLAND_SERVER_ID")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    producer
        .change_property32(
            PropMode::REPLACE,
            root,
            gamescope_server,
            AtomEnum::CARDINAL,
            &[1],
        )
        .unwrap()
        .check()
        .unwrap();
    let mut discovery = X11Source::connect_gamescope_displays(&xvfb.display, None).unwrap();
    let target = discovery.foreground().unwrap().unwrap();
    assert_eq!(identity(&target), Some((game, Some(pid))));
    assert_eq!(target.logical_rect, LogicalRect::new(35, 48, 220, 160));
    let monitors = producer
        .randr_get_monitors(root, true)
        .unwrap()
        .reply()
        .unwrap();
    assert_eq!(monitors.monitors.len(), 1);
    let monitor = &monitors.monitors[0];
    assert_eq!(
        target.output.logical_rect,
        LogicalRect::new(
            monitor.x.into(),
            monitor.y.into(),
            monitor.width.into(),
            monitor.height.into()
        )
    );
    assert_eq!(target.output.scale, Scale120::ONE);
    let mut capture = discovery.capture_backend();
    let assert_game_pixels = |frame: capture::Frame| {
        assert_eq!(frame.geometry().x11_window(), Some((game, Some(pid))));
        let mut pixels = Vec::new();
        frame
            .rgba8(BufferRect::new(0, 0, 220, 160), &mut pixels)
            .unwrap();
        assert_eq!(pixels.len(), 220 * 160 * 4);
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == [0x2a, 0x70, 0x85, 0xff])
        );
    };
    assert_game_pixels(capture.capture(&target, TIMEOUT).unwrap());

    // A compositing window manager may already own the backing pixmap.
    producer
        .composite_query_version(0, 4)
        .unwrap()
        .reply()
        .unwrap();
    producer
        .composite_redirect_window(game, Redirect::AUTOMATIC)
        .unwrap()
        .check()
        .unwrap();
    assert_game_pixels(capture.capture(&target, TIMEOUT).unwrap());
    producer
        .composite_unredirect_window(game, Redirect::AUTOMATIC)
        .unwrap()
        .check()
        .unwrap();

    producer.grab_server().unwrap().check().unwrap();
    let stalled = capture.capture(&target, Duration::from_millis(50));
    producer.ungrab_server().unwrap().check().unwrap();
    assert_eq!(stalled.unwrap_err(), CaptureError::Timeout);
    assert_game_pixels(capture.capture(&target, TIMEOUT).unwrap());

    producer
        .set_input_focus(InputFocus::NONE, cover, CURRENT_TIME)
        .unwrap()
        .check()
        .unwrap();
    assert_eq!(discovery.foreground().unwrap(), None);
    assert_eq!(discovery.find().unwrap(), Some(target.clone()));
    assert_eq!(
        capture.capture(&target, Duration::ZERO).unwrap_err(),
        CaptureError::Timeout
    );

    producer
        .configure_window(game, &ConfigureWindowAux::new().width(222))
        .unwrap()
        .check()
        .unwrap();
    assert_eq!(
        capture.capture(&target, TIMEOUT).unwrap_err(),
        CaptureError::Resized {
            buffer: BufferSize::new(222, 160)
        },
    );
    let resized = discovery.find().unwrap().unwrap();
    producer
        .change_property32(
            PropMode::REPLACE,
            game,
            wm_pid,
            AtomEnum::CARDINAL,
            &[pid + 1],
        )
        .unwrap()
        .check()
        .unwrap();
    assert_eq!(
        capture.capture(&resized, TIMEOUT).unwrap_err(),
        CaptureError::SourceLost
    );
    producer.destroy_window(game).unwrap().check().unwrap();
    assert_eq!(discovery.find().unwrap(), None);
}

#[test]
#[ignore = "requires Xvfb"]
fn capture_rejects_warframe_properties_on_a_foreign_process() {
    let xvfb = Xvfb::spawn();
    let (producer, screen) = x11rb::connect(Some(&xvfb.display)).unwrap();
    let root = producer.setup().roots[screen].root;
    let wm_pid = producer
        .intern_atom(false, b"_NET_WM_PID")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    let window = producer.generate_id().unwrap();
    producer
        .create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            320,
            240,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new().background_pixel(0x410020),
        )
        .unwrap()
        .check()
        .unwrap();
    producer
        .change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"steam_app_230410\0steam_app_230410\0",
        )
        .unwrap()
        .check()
        .unwrap();
    let pid = std::process::id();
    producer
        .change_property32(
            PropMode::REPLACE,
            window,
            wm_pid,
            AtomEnum::CARDINAL,
            &[pid],
        )
        .unwrap()
        .check()
        .unwrap();
    producer.map_window(window).unwrap().check().unwrap();
    producer
        .set_input_focus(InputFocus::NONE, window, CURRENT_TIME)
        .unwrap()
        .check()
        .unwrap();

    let mut discovery = X11Source::connect_display(&xvfb.display).unwrap();
    assert_eq!(discovery.foreground().unwrap(), None);
    assert_eq!(discovery.find().unwrap(), None);
    let guessed = capture::GameWindow {
        handle: capture::WindowHandle::X11 { window },
        app_id: "steam_app_230410".into(),
        title: "Warframe".into(),
        pid: Some(pid),
        logical_rect: LogicalRect::new(0, 0, 320, 240),
        output: capture::OutputInfo {
            name: "screen".into(),
            logical_rect: LogicalRect::new(0, 0, 800, 600),
            scale: Scale120::ONE,
        },
        fullscreen: false,
    };
    assert_eq!(
        discovery
            .capture_backend()
            .capture(&guessed, TIMEOUT)
            .unwrap_err(),
        CaptureError::SourceLost
    );
}

#[test]
#[ignore = "requires Xvfb"]
fn gamescope_display_selection_checks_server_and_session_identity() {
    let root = Xvfb::spawn();
    let game = Xvfb::spawn();
    let (root_conn, root_screen) = x11rb::connect(Some(&root.display)).unwrap();
    let (game_conn, game_screen) = x11rb::connect(Some(&game.display)).unwrap();
    fn set(conn: &impl Connection, screen: usize, name: &[u8], value: u32) {
        let atom = conn.intern_atom(false, name).unwrap().reply().unwrap().atom;
        conn.change_property32(
            PropMode::REPLACE,
            conn.setup().roots[screen].root,
            atom,
            AtomEnum::CARDINAL,
            &[value],
        )
        .unwrap()
        .check()
        .unwrap();
    }
    assert!(X11Source::connect_gamescope_displays(&root.display, None).is_err());
    set(&root_conn, root_screen, b"GAMESCOPE_XWAYLAND_SERVER_ID", 0);
    set(&game_conn, game_screen, b"GAMESCOPE_XWAYLAND_SERVER_ID", 1);
    set(&root_conn, root_screen, b"GAMESCOPE_PID", 10);
    set(&game_conn, game_screen, b"GAMESCOPE_PID", 11);
    assert!(X11Source::connect_gamescope_displays(&root.display, Some(&game.display)).is_err());
    set(&game_conn, game_screen, b"GAMESCOPE_PID", 10);
    assert!(X11Source::connect_gamescope_displays(&root.display, Some(&game.display)).is_ok());
    assert!(X11Source::connect_gamescope_displays(&game.display, Some(&root.display)).is_ok());
    set(&game_conn, game_screen, b"GAMESCOPE_XWAYLAND_SERVER_ID", 0);
    assert!(X11Source::connect_gamescope_displays(&root.display, Some(&game.display)).is_err());
}
