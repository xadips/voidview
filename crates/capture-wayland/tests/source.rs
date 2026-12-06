//! The window source against the mock compositor and a canned Hyprland IPC.

#![cfg(target_os = "linux")]

mod support;

use std::time::{Duration, Instant};

use capture::matching::Criteria;
use capture::{
    CaptureBackend, CaptureError, GameWindowSource, LogicalRect, Scale120, SourceKind, WindowHandle,
};
use capture_wayland::{
    HyprlandIpc, HyprlandPlacement, Placement, ToplevelRef, WaylandWindowSource, WindowPlacement,
};
use support::{
    ADDRESS, APP_ID, Config, IDENTIFIER, OTHER_IDENTIFIER, OutputSpec, Stats, T, ToplevelSpec,
    assert_pixels, backend, source, start, toplevel_pixel,
};
use wayland_test_support::ipc::{
    ClientSpec, FakeHyprland, MonitorSpec, Reply, clients_json, monitors_json,
};

fn monitors(scale: f64) -> String {
    monitors_json(&[
        MonitorSpec {
            id: 0,
            name: "DP-1",
            size: (2560, 1440),
            position: (0, 0),
            scale,
        },
        MonitorSpec {
            id: 1,
            name: "DP-2",
            size: (1920, 1080),
            position: (1600, 0),
            scale: 1.0,
        },
    ])
}

fn hyprland(clients: &[ClientSpec], scale: f64) -> FakeHyprland {
    FakeHyprland::start([
        ("j/clients", clients_json(clients)),
        ("j/monitors", monitors(scale)),
    ])
}

fn with_hyprland(source: WaylandWindowSource, hypr: &FakeHyprland) -> WaylandWindowSource {
    source
        .with_placement(Box::new(HyprlandPlacement::new(hypr.ipc())))
        .with_find_budget(Duration::from_secs(2))
}

fn game(stable_id: &'static str) -> ClientSpec {
    let mut client = ClientSpec::warframe(stable_id, ADDRESS);
    client.at = [20, 30];
    client.size = [1580, 844];
    client.fullscreen = 0;
    client
}

#[test]
fn finds_the_game_through_the_toplevel_mapping() {
    let mock = start(Config::default());
    // The stable id differs from the toplevel identifier: only the mapping address joins.
    let hypr = hyprland(&[game("0badc0de")], 1.6);
    let mut source = with_hyprland(source(&mock), &hypr);
    let window = source.find().expect("find").expect("a window");

    assert_eq!(
        window.handle,
        WindowHandle::ForeignToplevel {
            identifier: IDENTIFIER.into(),
            hyprland_address: Some(ADDRESS),
        }
    );
    assert_eq!(window.app_id, APP_ID);
    assert_eq!(window.title, "Warframe");
    assert_eq!(window.pid, Some(4242));
    assert!(!window.fullscreen);
    assert_eq!(window.logical_rect, LogicalRect::new(20, 30, 1580, 844));
    assert_eq!(window.output.name, "DP-1");
    assert_eq!(
        window.output.logical_rect,
        LogicalRect::new(0, 0, 1600, 900)
    );
    assert_eq!(window.output.scale, Scale120::from_f64(1.6).unwrap());
    assert_eq!(window.output.scale.get(), 192);
}

#[test]
fn finds_the_game_on_a_large_numbered_workspace() {
    let mock = start(Config::default());
    let clients = r#"[{"address":"0x55d0c2a3b4c0","stableId":"1800000c",
        "class":"warframe.x64.exe","title":"Warframe","pid":4242,"monitor":0,
        "mapped":true,"at":[20,30],"size":[1580,844],
        "workspace":{"id":4294967295,"name":"4294967295"}}]"#;
    let monitors = r#"[{"id":0,"name":"DP-1","width":2560,"height":1440,
        "scale":1.6,"activeWorkspace":{"id":4294967295,"name":"4294967295"}}]"#;
    let hypr = FakeHyprland::start([
        ("j/clients", clients.to_string()),
        ("j/monitors", monitors.to_string()),
    ]);
    let mut source = with_hyprland(source(&mock), &hypr);
    let window = source.find().expect("find").expect("a window");
    assert_eq!(window.logical_rect, LogicalRect::new(20, 30, 1580, 844));
    assert_eq!(window.output.name, "DP-1");
}

#[test]
fn falls_back_to_the_identifier_without_a_mapping_manager() {
    let mock = start(Config {
        mapping: false,
        ..Config::default()
    });
    let hypr = hyprland(&[game(IDENTIFIER)], 1.0);
    let mut source = with_hyprland(source(&mock), &hypr);
    let window = source.find().expect("find").expect("a window");
    // The address is the one Hyprland's client list gives for the joined client.
    assert_eq!(
        window.handle,
        WindowHandle::ForeignToplevel {
            identifier: IDENTIFIER.into(),
            hyprland_address: Some(ADDRESS),
        }
    );
}

#[test]
fn a_mapping_that_never_answers_falls_back_to_the_identifier() {
    let mock = start(Config {
        stall_mapping: true,
        ..Config::default()
    });
    let hypr = hyprland(&[game(IDENTIFIER)], 1.0);
    let mut source = with_hyprland(source(&mock), &hypr);
    let started = Instant::now();
    let window = source.find().expect("find").expect("a window");
    assert_eq!(window.logical_rect.width, 1580);
    assert!(started.elapsed() < Duration::from_millis(1800));
    // The abandoned answer is not waited for again.
    let again = Instant::now();
    assert!(source.find().expect("find").is_some());
    assert!(again.elapsed() < Duration::from_millis(400));
}

#[test]
fn fullscreen_and_second_monitor_are_reported() {
    let mock = start(Config::default());
    let mut client = game(IDENTIFIER);
    client.at = [1600, 0];
    client.size = [1920, 1080];
    client.monitor = 1;
    client.fullscreen = 2;
    let hypr = hyprland(&[client], 1.0);
    let mut source = with_hyprland(source(&mock), &hypr);
    let window = source.find().unwrap().unwrap();
    assert!(window.fullscreen);
    assert_eq!(window.output.name, "DP-2");
    assert_eq!(
        window.output.logical_rect,
        LogicalRect::new(1600, 0, 1920, 1080)
    );
    assert_eq!(window.output.scale, Scale120::ONE);
}

#[test]
fn no_matching_toplevel_is_not_an_error() {
    let mock = start(Config {
        toplevels: vec![ToplevelSpec {
            identifier: OTHER_IDENTIFIER,
            app_id: "kitty",
            title: "~",
        }],
        ..Config::default()
    });
    let hypr = hyprland(&[game(IDENTIFIER)], 1.0);
    let mut source = with_hyprland(source(&mock), &hypr);
    assert_eq!(source.find(), Ok(None));
}

#[test]
fn a_toplevel_the_ipc_does_not_list_is_not_found() {
    let mock = start(Config::default());
    let hypr = hyprland(&[], 1.0);
    let mut source = with_hyprland(source(&mock), &hypr);
    assert_eq!(source.find(), Ok(None));

    let mut unmapped = game(IDENTIFIER);
    unmapped.mapped = false;
    hypr.set("j/clients", Reply::Text(clients_json(&[unmapped])));
    assert_eq!(source.find(), Ok(None));
}

#[test]
fn a_closed_toplevel_is_no_longer_found() {
    let mock = start(Config::default());
    let hypr = hyprland(&[game(IDENTIFIER)], 1.0);
    let mut source = with_hyprland(source(&mock), &hypr);
    assert!(source.find().unwrap().is_some());
    mock.close_toplevel(IDENTIFIER);
    assert_eq!(source.find(), Ok(None));
}

#[test]
fn without_a_placement_provider_find_is_unsupported() {
    let mock = start(Config::default());
    let mut source = source(&mock);
    assert_eq!(
        source.find(),
        Err(CaptureError::Unsupported("window placement"))
    );
}

#[test]
fn without_a_toplevel_list_find_is_unsupported() {
    let mock = start(Config {
        toplevel_list: false,
        ..Config::default()
    });
    let hypr = hyprland(&[game(IDENTIFIER)], 1.0);
    let mut source = with_hyprland(source(&mock), &hypr);
    assert_eq!(
        source.find(),
        Err(CaptureError::Unsupported("ext_foreign_toplevel_list_v1"))
    );
}

#[test]
fn a_weak_match_must_be_confirmed_by_the_process_name() {
    let toplevels = vec![ToplevelSpec {
        identifier: IDENTIFIER,
        app_id: "wine",
        title: "Warframe",
    }];
    let mock = start(Config {
        toplevels,
        ..Config::default()
    });
    let hypr = hyprland(&[game(IDENTIFIER)], 1.0);

    // The comm of pid 4242 names the game: accepted.
    let mut confirmed = with_hyprland(source(&mock), &hypr)
        .with_comm_reader(|pid| (pid == 4242).then(|| "Warframe.x64.e\n".to_string()));
    assert!(confirmed.find().unwrap().is_some());

    // Some other process, or an unreadable one: refused.
    let mut other =
        with_hyprland(source(&mock), &hypr).with_comm_reader(|_| Some("firefox".into()));
    assert_eq!(other.find(), Ok(None));
    let mut unknown = with_hyprland(source(&mock), &hypr).with_comm_reader(|_| None);
    assert_eq!(unknown.find(), Ok(None));
}

#[test]
fn a_known_app_id_needs_no_confirmation_and_overrides_replace_the_defaults() {
    let mock = start(Config::default());
    let hypr = hyprland(&[game(IDENTIFIER)], 1.0);
    let mut trusted = with_hyprland(source(&mock), &hypr).with_comm_reader(|_| None);
    assert!(trusted.find().unwrap().is_some());

    // An override that names something else finds nothing here.
    let mut other = with_hyprland(source(&mock), &hypr).with_criteria(Criteria {
        app_id: Some("my.game".into()),
        title: Some("My Game".into()),
    });
    assert_eq!(other.find(), Ok(None));

    // An override naming the kitty toplevel is trusted (the user chose it).
    let mut kitty = ClientSpec::warframe(OTHER_IDENTIFIER, 0x1000);
    kitty.class = "kitty";
    let hypr = hyprland(&[kitty], 1.0);
    let mut by_override = with_hyprland(source(&mock), &hypr)
        .with_comm_reader(|_| None)
        .with_criteria(Criteria {
            app_id: Some("kitty".into()),
            title: None,
        });
    let window = by_override.find().unwrap().unwrap();
    assert_eq!(window.app_id, "kitty");
}

#[test]
fn ipc_failures_are_backend_errors_and_stalls_are_bounded() {
    let mock = start(Config::default());
    let hypr = hyprland(&[game(IDENTIFIER)], 1.0);
    hypr.set("j/clients", Reply::Text("unknown request".into()));
    let mut source = with_hyprland(source(&mock), &hypr);
    let err = source.find().unwrap_err();
    assert!(
        matches!(&err, CaptureError::Backend(m) if m.contains("j/clients")),
        "{err}"
    );

    hypr.set("j/clients", Reply::Stall);
    let mut impatient =
        with_hyprland(self::source(&mock), &hypr).with_find_budget(Duration::from_millis(400));
    let started = Instant::now();
    let err = impatient.find().unwrap_err();
    assert_eq!(err, CaptureError::Timeout);
    assert!(started.elapsed() < Duration::from_millis(1500));

    // No socket at all.
    let gone = HyprlandIpc::at("/nonexistent/voidview-test.sock");
    let mut nowhere = self::source(&mock).with_placement(Box::new(HyprlandPlacement::new(gone)));
    assert!(matches!(
        nowhere.find().unwrap_err(),
        CaptureError::Backend(_)
    ));
}

#[test]
fn a_toplevel_that_never_finishes_its_description_times_out() {
    let mock = start(Config {
        stall_toplevel_done: true,
        ..Config::default()
    });
    let hypr = hyprland(&[game(IDENTIFIER)], 1.0);
    let mut source =
        with_hyprland(source(&mock), &hypr).with_find_budget(Duration::from_millis(300));
    let started = Instant::now();
    assert_eq!(source.find(), Err(CaptureError::Timeout));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn a_monitor_the_ipc_does_not_know_is_a_backend_error() {
    let mock = start(Config::default());
    let mut client = game(IDENTIFIER);
    client.monitor = 9;
    let hypr = hyprland(&[client], 1.0);
    let mut source = with_hyprland(source(&mock), &hypr);
    assert!(matches!(
        source.find().unwrap_err(),
        CaptureError::Backend(_)
    ));
}

#[test]
fn the_placement_trait_can_be_replaced() {
    struct Fullscreen;
    impl WindowPlacement for Fullscreen {
        fn place(
            &mut self,
            toplevel: &ToplevelRef<'_>,
            _: Instant,
        ) -> Result<Option<Placement>, CaptureError> {
            assert_eq!(toplevel.identifier, IDENTIFIER);
            let output = toplevel.outputs.first().cloned().expect("an output");
            Ok(Some(Placement {
                hyprland_address: None,
                logical_rect: output.logical_rect,
                output,
                pid: None,
                fullscreen: true,
            }))
        }
    }
    let mock = start(Config::default());
    let mut source = source(&mock).with_placement(Box::new(Fullscreen));
    let window = source.find().unwrap().unwrap();
    assert!(window.fullscreen);
    assert_eq!(window.output.name, "DP-1");
    assert_eq!(window.logical_rect, window.output.logical_rect);
}

#[test]
fn outputs_come_from_wl_output_and_xdg_output() {
    let mock = start(Config {
        outputs: vec![
            // 2560x1440 at 1.6: the logical size is where the fractional scale shows.
            OutputSpec {
                name: "DP-1",
                position: (0, 0),
                mode: (2560, 1440),
                wl_scale: 2,
                logical: (1600, 900),
            },
            OutputSpec {
                name: "DP-2",
                position: (1600, -200),
                mode: (1920, 1080),
                wl_scale: 1,
                logical: (1920, 1080),
            },
        ],
        ..Config::default()
    });
    let mut source = source(&mock);
    let mut outputs = source.outputs().expect("outputs");
    outputs.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(outputs.len(), 2);
    assert_eq!(outputs[0].name, "DP-1");
    assert_eq!(outputs[0].logical_rect, LogicalRect::new(0, 0, 1600, 900));
    assert_eq!(outputs[0].scale.get(), 192, "1.6");
    assert_eq!(outputs[1].name, "DP-2");
    assert_eq!(
        outputs[1].logical_rect,
        LogicalRect::new(1600, -200, 1920, 1080)
    );
    assert_eq!(outputs[1].scale, Scale120::ONE);
}

#[test]
fn outputs_without_xdg_output_use_the_mode_and_the_integer_scale() {
    let mock = start(Config {
        xdg_output: false,
        ..Config::default()
    });
    let mut source = source(&mock);
    let mut outputs = source.outputs().expect("outputs");
    outputs.sort_by(|a, b| a.name.cmp(&b.name));
    // DP-1: 320x200 at 1. DP-2: a 480x300 mode at wl_output scale 2, placed at x = 320.
    assert_eq!(outputs[0].logical_rect, LogicalRect::new(0, 0, 320, 200));
    assert_eq!(outputs[0].scale, Scale120::ONE);
    assert_eq!(outputs[1].logical_rect, LogicalRect::new(320, 0, 240, 150));
    assert_eq!(outputs[1].scale.get(), 240);
}

#[test]
fn source_and_backend_agree_end_to_end() {
    // A 1580x844 window on a 1.6-scale monitor, found through IPC and captured as a toplevel.
    let mock = start(Config {
        toplevel_size: (2528, 1350),
        ..Config::default()
    });
    let hypr = hyprland(&[game(IDENTIFIER)], 1.6);
    let mut source = with_hyprland(source(&mock), &hypr);
    let mut backend = backend(&mock);
    let window = source.find().unwrap().unwrap();
    let frame = backend.capture(&window, T).expect("frame");
    let g = frame.geometry();
    assert_eq!(g.source(), SourceKind::Window);
    assert_eq!(g.window_logical_rect(), window.logical_rect);
    assert_eq!(g.scale_120(), window.output.scale);
    assert_eq!((g.buffer_px().width, g.buffer_px().height), (2528, 1350));
    assert_pixels(&frame, capture::BufferRect::new(0, 0, 8, 8), toplevel_pixel);
    backend.release();
    assert_eq!(Stats::get(&mock.stats.sessions_destroyed), 1);
}

#[test]
fn ipc_replies_over_16_mib_are_rejected() {
    let cap = capture_wayland::hypr::MAX_REPLY_BYTES;
    let mut exact = " ".repeat(cap - 2);
    exact.push_str("[]");
    let oversized = " ".repeat(cap + 1);
    let hypr = FakeHyprland::start([("j/clients", exact), ("j/monitors", oversized)]);
    assert_eq!(hypr.ipc().clients().unwrap(), vec![]);
    let err = hypr.ipc().monitors().unwrap_err();
    assert_eq!(
        err,
        CaptureError::Backend("hyprland: reply too large".into())
    );
}
