//! Integration tests for `HyprlandTracker` and `OverlayCoordinator` against a fake Hyprland
//! IPC + event socket and the mock layer-shell compositor.

#![cfg(target_os = "linux")]

mod support;

use std::time::{Duration, Instant};

use capture::{
    BufferSize, FrameGeometry, LogicalRect, OutputInfo, Scale120, SourceKind, Transform,
};
use overlay::OverlaySurface;
use placement::{HyprlandTracker, OverlayCoordinator, TrackTarget, TrackerEvent, TrackerOptions};
use support::{LogEntry, MockCompositor, OutputSpec, T, await_configured};
use wayland_test_support::ipc::FakeHyprland;

fn clients_json(
    monitor: i64,
    ws_id: i32,
    at: [i32; 2],
    size: [i32; 2],
    fullscreen: u8,
    mapped: bool,
) -> String {
    format!(
        r#"[{{"address":"0x55d0c2a3b4c0","mapped":{mapped},"hidden":false,"at":[{},{}],"size":[{},{}],"floating":false,"monitor":{monitor},"class":"warframe.x64.exe","title":"Warframe","pid":4242,"fullscreen":{fullscreen},"stableId":"1800000c","workspace":{{"id":{ws_id},"name":"{ws_id}"}}}}]"#,
        at[0], at[1], size[0], size[1]
    )
}

fn monitors_json(ws0: i32, ws1: i32, scale1: f64) -> String {
    format!(
        r#"[
            {{"id":0,"name":"DP-1","width":2560,"height":1440,"x":0,"y":0,"scale":1.0,"transform":0,"disabled":false,"focused":true,"activeWorkspace":{{"id":{ws0},"name":"{ws0}"}},"specialWorkspace":{{"id":0,"name":""}}}},
            {{"id":1,"name":"DP-2","width":2560,"height":1440,"x":2560,"y":0,"scale":{scale1},"transform":0,"disabled":false,"focused":false,"activeWorkspace":{{"id":{ws1},"name":"{ws1}"}},"specialWorkspace":{{"id":0,"name":""}}}}
        ]"#
    )
}

fn wait_event(tracker: &HyprlandTracker, pred: impl Fn(&TrackerEvent) -> bool) -> TrackerEvent {
    let deadline = Instant::now() + T;
    while Instant::now() < deadline {
        if let Ok(ev) = tracker.receiver().recv_timeout(Duration::from_millis(20))
            && pred(&ev)
        {
            return ev;
        }
    }
    panic!("timed out waiting for tracker event");
}

fn fast_opts() -> TrackerOptions {
    TrackerOptions {
        poll_interval: Duration::from_millis(40),
        reconnect_initial: Duration::from_millis(20),
        reconnect_max: Duration::from_millis(80),
        ipc_timeout: Duration::from_millis(500),
        read_timeout: Duration::from_millis(25),
    }
}

#[test]
fn monitor_change_remaps_overlay_and_gone_unmaps() {
    let hypr = FakeHyprland::start_with_events([
        (
            "j/clients",
            clients_json(0, 1, [0, 0], [2560, 1440], 2, true),
        ),
        ("j/monitors", monitors_json(1, 2, 1.6)),
    ]);
    let mock = MockCompositor::start(vec![
        OutputSpec {
            name: "DP-1",
            position: (0, 0),
            logical: (2560, 1440),
            wl_scale: 1,
            preferred: Some(120),
        },
        OutputSpec {
            name: "DP-2",
            position: (2560, 0),
            logical: (1600, 900),
            wl_scale: 2,
            preferred: Some(192),
        },
    ]);

    let mut surface = mock.surface();
    let target = TrackTarget::Toplevel {
        identifier: "1800000c".into(),
        hyprland_address: Some(0x55d0_c2a3_b4c0),
    };
    let mut tracker = HyprlandTracker::start(
        hypr.ipc(),
        target,
        TrackerOptions {
            // Long poll interval so this test proves events drive the change immediately.
            poll_interval: Duration::from_secs(30),
            ..fast_opts()
        },
        Some(surface.waker()),
    )
    .unwrap();

    let first = wait_event(&tracker, |e| matches!(e, TrackerEvent::Tracked(_)));
    let mut coord = OverlayCoordinator::new();
    coord.apply_tracker(first, &mut surface).unwrap();
    coord.set_idle(false, &mut surface).unwrap();

    let cfg1 = await_configured(&mut surface);
    coord.handle_surface_events(
        &[overlay::SurfaceEvent::Configured(cfg1.clone())],
        &mut surface,
    );
    assert_eq!(cfg1.output, "DP-1");
    assert_eq!(cfg1.scale, Scale120::ONE);

    let fg1 = FrameGeometry::new(
        BufferSize::new(2560, 1440),
        LogicalRect::new(0, 0, 2560, 1440),
        OutputInfo {
            name: "DP-1".into(),
            logical_rect: LogicalRect::new(0, 0, 2560, 1440),
            scale: Scale120::ONE,
        },
        Scale120::ONE,
        Transform::Normal,
        SourceKind::Window,
    )
    .unwrap();
    coord.set_frame_geometry(fg1);
    assert_eq!(
        coord.placement().unwrap().unwrap().buffer(),
        BufferSize::new(2560, 1440)
    );

    // Wait until the tracker connects to .socket2.sock.
    let deadline = Instant::now() + T;
    while !tracker.event_socket_connected() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(tracker.event_socket_connected());

    // Move Warframe to monitor 1 (DP-2, scale 1.6) and emit movewindowv2.
    hypr.set_clients(clients_json(1, 2, [2560, 0], [1600, 900], 2, true));
    hypr.emit_event("movewindowv2>>55d0c2a3b4c0,2");

    let moved = wait_event(
        &tracker,
        |e| matches!(e, TrackerEvent::Tracked(w) if w.output.name == "DP-2"),
    );
    coord.apply_tracker(moved, &mut surface).unwrap();
    let cfg2 = await_configured(&mut surface);
    coord.handle_surface_events(
        &[overlay::SurfaceEvent::Configured(cfg2.clone())],
        &mut surface,
    );
    assert_eq!(cfg2.output, "DP-2");
    assert_eq!(cfg2.scale, Scale120::new(192).unwrap());

    mock.sync();
    let created: Vec<String> = mock
        .log
        .all()
        .into_iter()
        .filter_map(|e| match e {
            LogEntry::LayerCreated { output_name } => Some(output_name),
            _ => None,
        })
        .collect();
    assert_eq!(created, vec!["DP-1", "DP-2"]);

    // Switching workspace away on DP-2 yields Gone and unmaps the overlay.
    hypr.set_monitors(monitors_json(1, 9, 1.6));
    hypr.emit_event("workspacev2>>9,9");
    wait_event(&tracker, |e| matches!(e, TrackerEvent::Gone));
    coord
        .apply_tracker(TrackerEvent::Gone, &mut surface)
        .unwrap();
    assert!(!coord.is_mapped());
    assert!(surface.config().is_none());

    mock.sync();
    let destroyed = mock
        .log
        .all()
        .iter()
        .filter(|e| matches!(e, LogEntry::LayerDestroyed))
        .count();
    assert_eq!(destroyed, 2);

    // Returning to workspace 2 remaps on DP-2.
    hypr.set_monitors(monitors_json(1, 2, 1.6));
    hypr.emit_event("workspacev2>>2,2");
    let back = wait_event(&tracker, |e| matches!(e, TrackerEvent::Tracked(_)));
    coord.apply_tracker(back, &mut surface).unwrap();
    let cfg3 = await_configured(&mut surface);
    assert_eq!(cfg3.output, "DP-2");

    // Closing the window emits Gone and unmaps.
    hypr.set_clients("[]".into());
    hypr.emit_event("closewindow>>55d0c2a3b4c0");
    wait_event(&tracker, |e| matches!(e, TrackerEvent::Gone));
    coord
        .apply_tracker(TrackerEvent::Gone, &mut surface)
        .unwrap();
    assert!(!coord.is_mapped());

    tracker.stop();
}

#[test]
fn event_socket_loss_falls_back_to_polling_and_reconnects() {
    let hypr = FakeHyprland::start_with_events([
        (
            "j/clients",
            clients_json(0, 1, [0, 0], [1920, 1080], 0, true),
        ),
        ("j/monitors", monitors_json(1, 2, 1.0)),
    ]);
    let target = TrackTarget::Toplevel {
        identifier: "1800000c".into(),
        hyprland_address: Some(0x55d0_c2a3_b4c0),
    };
    let mut tracker = HyprlandTracker::start(hypr.ipc(), target, fast_opts(), None).unwrap();

    wait_event(&tracker, |e| matches!(e, TrackerEvent::Tracked(_)));
    let deadline = Instant::now() + T;
    while !tracker.event_socket_connected() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(tracker.event_socket_connected());

    // Drop the event socket completely.
    hypr.drop_event_socket();
    let deadline = Instant::now() + T;
    while tracker.event_socket_connected() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!tracker.event_socket_connected());

    // Update window geometry with NO event socket: polling must still catch it.
    hypr.set_clients(clients_json(0, 1, [100, 80], [1280, 720], 0, true));
    wait_event(
        &tracker,
        |e| matches!(e, TrackerEvent::Tracked(w) if w.logical_rect == LogicalRect::new(100, 80, 1280, 720)),
    );

    // Restore the event socket and verify the tracker reconnects and processes new events.
    hypr.restore_event_socket();
    let deadline = Instant::now() + T;
    while !tracker.event_socket_connected() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(tracker.event_socket_connected());

    // Oversized malformed line must not break subsequent valid events.
    let huge = vec![b'A'; placement::MAX_EVENT_LINE_BYTES + 2048];
    hypr.emit_raw_bytes(&huge);
    hypr.emit_raw_bytes(b"\n");
    hypr.set_clients(clients_json(1, 2, [2560, 0], [2560, 1440], 2, true));
    hypr.emit_event("configreloaded>>");
    wait_event(
        &tracker,
        |e| matches!(e, TrackerEvent::Tracked(w) if w.output.name == "DP-2" && w.fullscreen),
    );

    tracker.stop();
}

#[test]
fn consecutive_ipc_failures_emit_gone_and_recovery_re_emits_tracked() {
    let hypr = FakeHyprland::start_with_events([
        (
            "j/clients",
            clients_json(0, 1, [0, 0], [1920, 1080], 2, true),
        ),
        ("j/monitors", monitors_json(1, 2, 1.0)),
    ]);
    let target = TrackTarget::Toplevel {
        identifier: "1800000c".into(),
        hyprland_address: Some(0x55d0_c2a3_b4c0),
    };
    let mut tracker = HyprlandTracker::start(hypr.ipc(), target, fast_opts(), None).unwrap();
    wait_event(&tracker, |e| matches!(e, TrackerEvent::Tracked(_)));
    assert!(tracker.current().is_some());

    // Break IPC replies; after 3 consecutive failures, tracker must emit Gone and clear current.
    hypr.set_clients("not-json".into());
    wait_event(&tracker, |e| matches!(e, TrackerEvent::Gone));
    assert!(tracker.current().is_none());

    // Restore valid IPC replies; tracker must re-emit Tracked.
    hypr.set_clients(clients_json(0, 1, [0, 0], [1920, 1080], 2, true));
    wait_event(&tracker, |e| matches!(e, TrackerEvent::Tracked(_)));
    assert!(tracker.current().is_some());

    tracker.stop();
}

#[test]
fn query_state_gives_clients_and_monitors_separate_deadlines() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let dir = support::TempDir::new("split-deadline");
    let sock = dir.path().join(".socket.sock");
    let listener = UnixListener::bind(&sock).expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let cjson = clients_json(0, 1, [0, 0], [1920, 1080], 2, true);
    let mjson = monitors_json(1, 2, 1.0);
    let server = std::thread::spawn(move || {
        while !stop2.load(Ordering::SeqCst) {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 64];
                if let Ok(n) = stream.read(&mut buf) {
                    let cmd = String::from_utf8_lossy(&buf[..n]);
                    // Each reply sleeps 70 ms: 140 ms total > 110 ms ipc_timeout, but each < 110 ms.
                    std::thread::sleep(Duration::from_millis(70));
                    let reply = if cmd.contains("clients") {
                        cjson.as_str()
                    } else {
                        mjson.as_str()
                    };
                    let _ = stream.write_all(reply.as_bytes());
                }
            } else {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    });

    let mut tracker = HyprlandTracker::start(
        capture_wayland::HyprlandIpc::at(&sock),
        TrackTarget::Toplevel {
            identifier: "1800000c".into(),
            hyprland_address: Some(0x55d0_c2a3_b4c0),
        },
        TrackerOptions {
            ipc_timeout: Duration::from_millis(110),
            ..fast_opts()
        },
        None,
    )
    .unwrap();
    wait_event(&tracker, |e| matches!(e, TrackerEvent::Tracked(_)));
    tracker.stop();
    stop.store(true, Ordering::SeqCst);
    let _ = server.join();
}
