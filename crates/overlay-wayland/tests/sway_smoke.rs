//! Smoke test against a headless Sway (1.12+, wlroots 0.20, pixman renderer): map and unmap the
//! overlay many times over a fullscreen client and check keyboard focus never moves.
//!
//! `#[ignore]` and also skipped unless `VOIDVIEW_SWAY_SMOKE=1`: it starts its own `sway` in a
//! private `XDG_RUNTIME_DIR` and never touches `$WAYLAND_DISPLAY`. CI runs it in an
//! `archlinux` container:
//!
//! ```text
//! VOIDVIEW_SWAY_SMOKE=1 cargo nextest run -p overlay-wayland --run-ignored only
//! ```

#![cfg(target_os = "linux")]

mod support;

use std::time::{Duration, Instant};

use overlay::{Damage, OverlaySurface, SurfaceEvent, SurfaceTarget};
use overlay_wayland::LayerShellSurface;
use support::{RED, list};
use wayland_client::Connection;
use wayland_test_support::sway::{GET_SEATS, GET_TREE, Sway};
use wayland_test_support::xdg_client::SmokeClient;

const APP_ID: &str = "voidview.smoke";
const TITLE: &str = "Voidview Smoke";
const START_TIMEOUT: Duration = Duration::from_secs(15);
const CYCLES: usize = 60;

/// One i3-ipc request and its parsed JSON reply.
fn query(sway: &Sway, kind: u32, payload: &str) -> serde_json::Value {
    serde_json::from_slice(&sway.ipc_request(kind, payload)).expect("ipc json")
}

/// The focused node's app id (or name) and the seat's focused container id.
fn focus(sway: &Sway) -> (Option<String>, Option<u64>) {
    let tree = query(sway, GET_TREE, "");
    let app = focused_app(&tree);
    let seat = query(sway, GET_SEATS, "")
        .as_array()
        .and_then(|seats| seats.first().cloned())
        .and_then(|seat| seat["focus"].as_u64());
    (app, seat)
}

/// The `app_id` (or `name`) of the node marked focused, if any.
fn focused_app(node: &serde_json::Value) -> Option<String> {
    if node["focused"].as_bool() == Some(true) {
        let id = node["app_id"].as_str().filter(|s| !s.is_empty());
        return Some(id.or_else(|| node["name"].as_str())?.to_owned());
    }
    ["nodes", "floating_nodes"]
        .iter()
        .filter_map(|key| node[key].as_array())
        .flatten()
        .find_map(focused_app)
}

fn pump_until(surface: &mut LayerShellSurface, mut want: impl FnMut(&SurfaceEvent) -> bool) {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        let events = surface.wait(Duration::from_millis(100)).expect("wait");
        if events.iter().any(&mut want) {
            return;
        }
        assert!(Instant::now() < deadline, "no surface event in time");
    }
}

#[test]
#[ignore = "starts a headless sway; set VOIDVIEW_SWAY_SMOKE=1 and run with --run-ignored only"]
fn headless_sway_maps_and_unmaps_the_overlay_without_moving_focus() {
    if std::env::var("VOIDVIEW_SWAY_SMOKE").as_deref() != Ok("1") {
        eprintln!("skipped: set VOIDVIEW_SWAY_SMOKE=1 to start a headless sway");
        return;
    }
    let sway = Sway::start();
    let client = SmokeClient::start(sway.stream(), APP_ID, TITLE);
    assert!(
        client.wait_mapped(START_TIMEOUT),
        "the smoke client never committed a buffer:\n{}",
        sway.log()
    );
    // Focus lands on the new window a moment after it maps.
    let deadline = Instant::now() + START_TIMEOUT;
    let baseline = loop {
        let focus = focus(&sway);
        if focus.0.as_deref() == Some(APP_ID) && focus.1.is_some() {
            break focus;
        }
        assert!(
            Instant::now() < deadline,
            "the client never got focus: {focus:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };

    let conn = Connection::from_socket(sway.stream()).expect("connection");
    let mut surface = LayerShellSurface::from_connection(conn).expect("surface");
    let output = surface.outputs().into_iter().next().expect("an output");
    let target = SurfaceTarget {
        output: output.name.clone(),
        logical: output.logical.expect("xdg-output geometry"),
    };

    for scale in [None, Some("1.5")] {
        if let Some(scale) = scale {
            sway.run_command(&format!("output {} scale {scale}", output.name));
            std::thread::sleep(Duration::from_millis(200));
        }
        for cycle in 0..CYCLES {
            surface.map(&target).expect("map");
            let mut config = None;
            pump_until(&mut surface, |e| {
                if let SurfaceEvent::Configured(c) = e {
                    config = Some(c.clone());
                }
                matches!(e, SurfaceEvent::Configured(_))
            });
            // A preferred scale that trails the configure re-announces the surface.
            for event in surface.wait(Duration::from_millis(100)).expect("wait") {
                if let SurfaceEvent::Configured(c) = event {
                    config = Some(c);
                }
            }
            let config = config.expect("configured");
            if scale.is_some() {
                assert_eq!(config.scale.get(), 180, "cycle {cycle}: {config:?}");
            }
            let mut previous: Option<overlay::DrawList> = None;
            for step in 0..3u32 {
                let frame = list(
                    config.buffer_size(),
                    &[(8.0 + step as f32 * 6.0, 8.0, 40.0, 24.0, RED)],
                );
                let damage = match &previous {
                    None => Damage::Full,
                    Some(p) => overlay::damage::damage(Some(p), &frame),
                };
                surface.present(&frame, damage).expect("present");
                pump_until(&mut surface, |e| matches!(e, SurfaceEvent::FrameReady));
                previous = Some(frame);
            }
            assert_eq!(
                focus(&sway),
                baseline,
                "focus moved while mapped (cycle {cycle})"
            );
            surface.unmap();
            assert_eq!(
                focus(&sway),
                baseline,
                "focus moved after unmap (cycle {cycle})"
            );
        }
    }
    drop(client);
}
