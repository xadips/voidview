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

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use overlay::{Damage, OverlaySurface, SurfaceEvent, SurfaceTarget};
use overlay_wayland::LayerShellSurface;
use support::{RED, list};
use wayland_client::Connection;
use wayland_test_support::xdg_client::SmokeClient;

const APP_ID: &str = "voidview.smoke";
const TITLE: &str = "Voidview Smoke";
const START_TIMEOUT: Duration = Duration::from_secs(15);
const CYCLES: usize = 60;

/// i3-ipc message types.
const RUN_COMMAND: u32 = 0;
const GET_TREE: u32 = 4;
const GET_SEATS: u32 = 101;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "voidview-{label}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A headless sway that is killed on drop.
struct Sway {
    child: Child,
    runtime: TempDir,
    wayland: PathBuf,
    ipc: PathBuf,
}

impl Sway {
    fn start() -> Self {
        let runtime = TempDir::new("sway-overlay");
        std::fs::set_permissions(&runtime.0, std::fs::Permissions::from_mode(0o700))
            .expect("private runtime dir");
        let config = runtime.0.join("sway.conf");
        std::fs::write(&config, "xwayland disable\n").expect("config");
        let log = std::fs::File::create(runtime.0.join("sway.log")).expect("log");
        let child = Command::new("sway")
            .arg("-c")
            .arg(&config)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &runtime.0)
            .env("XDG_RUNTIME_DIR", &runtime.0)
            .env("LIBSEAT_BACKEND", "noop")
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("WLR_HEADLESS_OUTPUTS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone().expect("log handle")))
            .stderr(Stdio::from(log))
            .spawn()
            .expect("cannot start sway: is it installed (1.12 or newer)?");
        let mut sway = Self {
            child,
            runtime,
            wayland: PathBuf::new(),
            ipc: PathBuf::new(),
        };
        // Sway ignores a preset WAYLAND_DISPLAY and picks the first free wayland-N.
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            if let Some(status) = sway.child.try_wait().expect("poll sway") {
                panic!("sway exited early ({status}):\n{}", sway.log());
            }
            let wayland = find_socket(&sway.runtime.0, |n| {
                n.starts_with("wayland-") && !n.ends_with(".lock")
            });
            let ipc = find_socket(&sway.runtime.0, |n| n.starts_with("sway-ipc."));
            if let (Some(wayland), Some(ipc)) = (wayland, ipc) {
                sway.wayland = wayland;
                sway.ipc = ipc;
                return sway;
            }
            assert!(
                Instant::now() < deadline,
                "sway made no sockets in {START_TIMEOUT:?}:\n{}",
                sway.log()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.runtime.0.join("sway.log")).unwrap_or_default()
    }

    fn stream(&self) -> UnixStream {
        UnixStream::connect(&self.wayland).expect("connect to sway")
    }

    /// One i3-ipc request and its JSON reply.
    fn query(&self, kind: u32, payload: &str) -> serde_json::Value {
        let mut stream = UnixStream::connect(&self.ipc).expect("connect to the sway ipc");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        let mut request = b"i3-ipc".to_vec();
        request.extend_from_slice(&(payload.len() as u32).to_ne_bytes());
        request.extend_from_slice(&kind.to_ne_bytes());
        request.extend_from_slice(payload.as_bytes());
        stream.write_all(&request).expect("send");
        let mut header = [0u8; 14];
        stream.read_exact(&mut header).expect("ipc header");
        let len = u32::from_ne_bytes(header[6..10].try_into().expect("length")) as usize;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).expect("ipc body");
        serde_json::from_slice(&body).expect("ipc json")
    }

    /// The focused node's app id (or name) and the seat's focused container id.
    fn focus(&self) -> (Option<String>, Option<u64>) {
        let tree = self.query(GET_TREE, "");
        let app = focused_app(&tree);
        let seat = self
            .query(GET_SEATS, "")
            .as_array()
            .and_then(|seats| seats.first().cloned())
            .and_then(|seat| seat["focus"].as_u64());
        (app, seat)
    }
}

impl Drop for Sway {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn find_socket(dir: &Path, wanted: impl Fn(&str) -> bool) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        wanted(&name).then(|| entry.path())
    })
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
        let focus = sway.focus();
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
            sway.query(
                RUN_COMMAND,
                &format!("output {} scale {scale}", output.name),
            );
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
                sway.focus(),
                baseline,
                "focus moved while mapped (cycle {cycle})"
            );
            surface.unmap();
            assert_eq!(
                sway.focus(),
                baseline,
                "focus moved after unmap (cycle {cycle})"
            );
        }
    }
    drop(client);
}
