//! Headless Sway smoke test (1.12+, wlroots 0.20, pixman renderer): captures a fullscreen
//! fractional-scale-aware SmokeClient toplevel, derives `Placement::from_frame`, maps
//! `LayerShellSurface`, draws kiosk chip and corner markers, captures the composited Sway output,
//! and verifies every marker's measured physical-pixel offset is within 1 px at scale 1.0 and 1.5.
//!
//! `#[ignore]` and skipped unless `VOIDVIEW_SWAY_SMOKE=1`:
//! ```text
//! VOIDVIEW_SWAY_SMOKE=1 cargo nextest run -p placement --run-ignored only
//! ```

#![cfg(target_os = "linux")]

mod support;

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::{FileExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use capture::fake::pattern_rgba;
use capture::matching::Criteria;
use capture::{CaptureBackend, CaptureError, GameWindow, GameWindowSource, SourceKind};
use capture_wayland::{
    ImageCopyCapture, Options, Placement as WinPlacement, SourcePreference, ToplevelRef,
    WaylandWindowSource, WindowPlacement,
};
use overlay::{Damage, DrawList, OverlaySurface, Placement, SurfaceEvent, SurfaceTarget};
use overlay_wayland::LayerShellSurface;
use placement::{build_markers, draw_markers, measure_marker};
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::fs::MemfdFlags;
use support::TempDir;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self, XdgToplevel};
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};

const APP_ID: &str = "voidview.smoke";
const TITLE: &str = "Voidview Smoke";
const START_TIMEOUT: Duration = Duration::from_secs(15);
const RUN_COMMAND: u32 = 0;

struct Sway {
    child: Child,
    runtime: TempDir,
    wayland: PathBuf,
    ipc: PathBuf,
}

impl Sway {
    fn start() -> Self {
        let runtime = TempDir::new("sway-place");
        std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700))
            .expect("private runtime dir");
        let config = runtime.path().join("sway.conf");
        std::fs::write(&config, "xwayland disable\n").expect("config");
        let log = File::create(runtime.path().join("sway.log")).expect("log");
        let child = Command::new("sway")
            .arg("-c")
            .arg(&config)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", runtime.path())
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env("LIBSEAT_BACKEND", "noop")
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("WLR_HEADLESS_OUTPUTS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone().expect("log handle")))
            .stderr(Stdio::from(log))
            .spawn()
            .expect("start sway");
        let mut sway = Self {
            child,
            runtime,
            wayland: PathBuf::new(),
            ipc: PathBuf::new(),
        };
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            if let Some(status) = sway.child.try_wait().expect("poll sway") {
                panic!("sway exited early ({status}):\n{}", sway.log());
            }
            let wayland = find_socket(sway.runtime.path(), |n| {
                n.starts_with("wayland-") && !n.ends_with(".lock")
            });
            let ipc = find_socket(sway.runtime.path(), |n| n.starts_with("sway-ipc."));
            if let (Some(wayland), Some(ipc)) = (wayland, ipc) {
                sway.wayland = wayland;
                sway.ipc = ipc;
                return sway;
            }
            assert!(Instant::now() < deadline, "sway sockets timeout");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.runtime.path().join("sway.log")).unwrap_or_default()
    }

    fn stream(&self) -> UnixStream {
        UnixStream::connect(&self.wayland).expect("connect to sway")
    }

    fn connection(&self) -> Connection {
        Connection::from_socket(self.stream()).expect("connection")
    }

    fn run_command(&self, payload: &str) {
        let mut stream = UnixStream::connect(&self.ipc).expect("connect to sway ipc");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut req = b"i3-ipc".to_vec();
        req.extend_from_slice(&(payload.len() as u32).to_ne_bytes());
        req.extend_from_slice(&RUN_COMMAND.to_ne_bytes());
        req.extend_from_slice(payload.as_bytes());
        stream.write_all(&req).expect("send");
        let mut hdr = [0u8; 14];
        stream.read_exact(&mut hdr).expect("hdr");
        let len = u32::from_ne_bytes(hdr[6..10].try_into().unwrap()) as usize;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).expect("body");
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

struct App {
    pending_serial: Option<u32>,
    size: (i32, i32),
    scale_120: u32,
    needs_commit: bool,
    closed: bool,
}

impl Default for App {
    fn default() -> Self {
        Self {
            pending_serial: None,
            size: (0, 0),
            scale_120: 120,
            needs_commit: false,
            closed: false,
        }
    }
}

struct SmokeClient {
    stop: Arc<AtomicBool>,
    mapped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SmokeClient {
    fn start(stream: UnixStream) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let mapped = Arc::new(AtomicBool::new(false));
        let (stop2, mapped2) = (stop.clone(), mapped.clone());
        let thread = std::thread::Builder::new()
            .name("place-smoke-client".into())
            .spawn(move || {
                let _ = run_client(stream, &stop2, &mapped2);
            })
            .expect("spawn");
        Self {
            stop,
            mapped,
            thread: Some(thread),
        }
    }

    fn wait_mapped(&self) -> bool {
        let deadline = Instant::now() + START_TIMEOUT;
        while Instant::now() < deadline {
            if self.mapped.load(Ordering::SeqCst) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }
}

impl Drop for SmokeClient {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run_client(stream: UnixStream, stop: &AtomicBool, mapped: &AtomicBool) -> Result<(), String> {
    let conn = Connection::from_socket(stream).map_err(|e| e.to_string())?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let compositor: WlCompositor = globals.bind(&qh, 1..=4, ()).map_err(|e| e.to_string())?;
    let shm: WlShm = globals.bind(&qh, 1..=1, ()).map_err(|e| e.to_string())?;
    let wm_base: XdgWmBase = globals.bind(&qh, 1..=2, ()).map_err(|e| e.to_string())?;
    let viewporter: Option<WpViewporter> = globals.bind(&qh, 1..=1, ()).ok();
    let fractional: Option<WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, ()).ok();

    let surface = compositor.create_surface(&qh, ());
    let viewport: Option<WpViewport> = viewporter
        .as_ref()
        .map(|v| v.get_viewport(&surface, &qh, ()));
    let _frac: Option<WpFractionalScaleV1> = fractional
        .as_ref()
        .map(|f| f.get_fractional_scale(&surface, &qh, ()));
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_app_id(APP_ID.into());
    toplevel.set_title(TITLE.into());
    toplevel.set_fullscreen(None);
    surface.commit();

    let mut app = App::default();
    let mut held: Option<(WlBuffer, WlShmPool)> = None;
    while !stop.load(Ordering::SeqCst) && !app.closed {
        queue
            .dispatch_pending(&mut app)
            .map_err(|e| e.to_string())?;
        let serial = app.pending_serial.take();
        if serial.is_some() || app.needs_commit {
            if let Some(serial) = serial {
                xdg.ack_configure(serial);
            }
            app.needs_commit = false;
            let (lw, lh) = if app.size.0 > 0 && app.size.1 > 0 {
                app.size
            } else {
                (1280, 720)
            };
            let (bw, bh) = if viewport.is_some() {
                (
                    ((lw as u64 * u64::from(app.scale_120) + 60) / 120).max(1) as i32,
                    ((lh as u64 * u64::from(app.scale_120) + 60) / 120).max(1) as i32,
                )
            } else {
                (lw, lh)
            };
            let stride = bw * 4;
            let size = (stride * bh) as usize;
            let mut bytes = vec![0u8; size];
            for y in 0..bh as u32 {
                for x in 0..bw as u32 {
                    let [r, g, b, _] = pattern_rgba(x, y);
                    let at = (y as usize * stride as usize) + x as usize * 4;
                    bytes[at..at + 4].copy_from_slice(&[b, g, r, 0]);
                }
            }
            let fd = rustix::fs::memfd_create("smoke", MemfdFlags::CLOEXEC).unwrap();
            rustix::fs::ftruncate(&fd, size as u64).unwrap();
            let file = File::from(fd);
            file.write_all_at(&bytes, 0).unwrap();
            let pool = shm.create_pool(file.as_fd(), size as i32, &qh, ());
            let buf = pool.create_buffer(0, bw, bh, stride, wl_shm::Format::Xrgb8888, &qh, ());
            if let Some(vp) = &viewport {
                vp.set_destination(lw, lh);
            }
            surface.attach(Some(&buf), 0, 0);
            surface.damage_buffer(0, 0, bw, bh);
            surface.commit();
            if let Some((old, old_pool)) = held.replace((buf, pool)) {
                old.destroy();
                old_pool.destroy();
            }
            mapped.store(true, Ordering::SeqCst);
        }
        queue.flush().map_err(|e| e.to_string())?;
        if let Some(guard) = queue.prepare_read() {
            let fd = guard.connection_fd();
            let mut fds = [PollFd::new(&fd, PollFlags::IN)];
            if rustix::event::poll(
                &mut fds,
                Some(&Timespec {
                    tv_sec: 0,
                    tv_nsec: 20_000_000,
                }),
            )
            .unwrap_or(0)
                > 0
            {
                let _ = guard.read();
            }
        }
    }
    Ok(())
}

impl Dispatch<WlRegistry, GlobalListContents> for App {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        base: &XdgWmBase,
        ev: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = ev {
            base.pong(serial);
        }
    }
}
impl Dispatch<XdgSurface, ()> for App {
    fn event(
        app: &mut Self,
        _: &XdgSurface,
        ev: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = ev {
            app.pending_serial = Some(serial);
        }
    }
}
impl Dispatch<XdgToplevel, ()> for App {
    fn event(
        app: &mut Self,
        _: &XdgToplevel,
        ev: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match ev {
            xdg_toplevel::Event::Configure { width, height, .. } => app.size = (width, height),
            xdg_toplevel::Event::Close => app.closed = true,
            _ => {}
        }
    }
}
impl Dispatch<WpFractionalScaleV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &WpFractionalScaleV1,
        ev: wp_fractional_scale_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev
            && scale > 0
            && app.scale_120 != scale
        {
            app.scale_120 = scale;
            app.needs_commit = true;
        }
    }
}
delegate_noop!(App: WlCompositor);
delegate_noop!(App: WlShmPool);
delegate_noop!(App: WpViewporter);
delegate_noop!(App: WpViewport);
delegate_noop!(App: WpFractionalScaleManagerV1);
delegate_noop!(App: ignore WlShm);
delegate_noop!(App: ignore WlBuffer);
delegate_noop!(App: ignore WlSurface);

struct FullscreenOnFirstOutput;
impl WindowPlacement for FullscreenOnFirstOutput {
    fn place(
        &mut self,
        toplevel: &ToplevelRef<'_>,
        _: Instant,
    ) -> Result<Option<WinPlacement>, CaptureError> {
        let Some(output) = toplevel.outputs.first().cloned() else {
            return Ok(None);
        };
        Ok(Some(WinPlacement {
            hyprland_address: None,
            logical_rect: output.logical_rect,
            output,
            pid: None,
            fullscreen: true,
        }))
    }
}

fn find_window(source: &mut WaylandWindowSource) -> GameWindow {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        if let Some(w) = source.find().expect("find") {
            return w;
        }
        assert!(Instant::now() < deadline, "window missing");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn capture_retry(backend: &mut ImageCopyCapture, win: &GameWindow, label: &str) -> capture::Frame {
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        match backend.capture(win, Duration::from_secs(3)) {
            Ok(f) => return f,
            Err(e) if Instant::now() < deadline => {
                eprintln!("[{label}] capture retry: {e}");
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => panic!("[{label}] capture failed: {e}"),
        }
    }
}

fn pump_until(surface: &mut LayerShellSurface, mut pred: impl FnMut(&SurfaceEvent) -> bool) {
    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        for ev in surface.wait(Duration::from_millis(50)).expect("wait") {
            if pred(&ev) {
                return;
            }
        }
    }
    panic!("surface event timeout");
}

#[test]
#[ignore = "starts a headless sway; set VOIDVIEW_SWAY_SMOKE=1 and run with --run-ignored only"]
fn headless_sway_places_markers_within_one_pixel_at_scale_1_and_1_5() {
    if std::env::var("VOIDVIEW_SWAY_SMOKE").as_deref() != Ok("1") {
        eprintln!("skipped: set VOIDVIEW_SWAY_SMOKE=1 to start headless sway");
        return;
    }
    let sway = Sway::start();
    let client = SmokeClient::start(sway.stream());
    assert!(client.wait_mapped(), "smoke client never mapped");

    let mut source = WaylandWindowSource::from_connection(sway.connection())
        .expect("source")
        .with_criteria(Criteria {
            app_id: Some(APP_ID.into()),
            title: Some(TITLE.into()),
        })
        .with_placement(Box::new(FullscreenOnFirstOutput));
    let mut top_backend = ImageCopyCapture::from_connection(sway.connection()).expect("top");
    let mut out_backend = ImageCopyCapture::from_connection(sway.connection())
        .expect("out")
        .with_options(Options {
            source: SourcePreference::OutputOnly,
            ..Options::default()
        });
    let mut surface = LayerShellSurface::from_connection(sway.connection()).expect("surface");

    for scale in [None, Some("1.5")] {
        let win = find_window(&mut source);
        if let Some(s) = scale {
            sway.run_command(&format!(
                "output {} mode 1920x1080 scale {s}",
                win.output.name
            ));
            std::thread::sleep(Duration::from_millis(300));
        }
        let win = find_window(&mut source);
        // At scale 1.0, wlroots toplevel capture matches 1:1. At 1.5, wlroots toplevel capture
        // emits logical dimensions while Hyprland emits monitor-scaled physical dimensions;
        // output capture verifies the 1.5 fractional-scale overlay path on Sway.
        let base_frame = if scale.is_none() {
            capture_retry(&mut top_backend, &win, "top-1.0")
        } else {
            capture_retry(&mut out_backend, &win, "base-1.5")
        };
        top_backend.release();
        out_backend.release();
        let fg = base_frame.geometry();

        surface
            .map(&SurfaceTarget {
                output: fg.output().name.clone(),
                logical: fg.output().logical_rect,
            })
            .expect("map");
        let mut config = None;
        pump_until(&mut surface, |e| {
            if let SurfaceEvent::Configured(c) = e {
                config = Some(c.clone());
            }
            matches!(e, SurfaceEvent::Configured(_))
        });
        for ev in surface.wait(Duration::from_millis(100)).expect("wait") {
            if let SurfaceEvent::Configured(c) = ev {
                config = Some(c);
            }
        }
        let config = config.expect("configured");
        if scale.is_some() {
            assert_eq!(config.scale.get(), 180);
        }
        let placement = Placement::from_frame(config.logical, config.scale, fg).expect("placement");
        let markers = build_markers(&placement);
        let mut list = DrawList::new(config.buffer_size());
        draw_markers(&mut list, &markers);
        surface.present(&list, Damage::Full).expect("present");
        pump_until(&mut surface, |e| matches!(e, SurfaceEvent::FrameReady));

        let out_frame = capture_retry(&mut out_backend, &win, &format!("out-{scale:?}"));
        out_backend.release();
        assert_eq!(out_frame.geometry().source(), SourceKind::Output);
        let buf = out_frame.geometry().buffer_px();
        let mut rgba = Vec::new();
        out_frame
            .rgba8(out_frame.geometry().buffer_rect(), &mut rgba)
            .expect("rgba");

        for m in &markers {
            let hit = measure_marker(&rgba, buf.width, buf.height, m, 8)
                .unwrap_or_else(|| panic!("missed marker {} at scale {scale:?}", m.name));
            assert!(
                hit.offset_px <= 1.0,
                "marker {} offset {} px (> 1.0) at scale {scale:?}",
                m.name,
                hit.offset_px
            );
        }
        surface.unmap();
    }
    drop(client);
}
