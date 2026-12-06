//! A tiny fullscreen xdg-toplevel client painting `pattern_rgba` into a `wl_shm` buffer, for the
//! headless Sway smoke test (and checked against the mock compositor so the protocol order is
//! known good before it ever meets sway).

use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use capture::fake::pattern_rgba;
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::fs::MemfdFlags;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self, XdgToplevel};
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};

/// Used when the compositor leaves the size to the client.
const FALLBACK_SIZE: (i32, i32) = (640, 360);

#[derive(Default)]
struct App {
    pending_serial: Option<u32>,
    size: (i32, i32),
    closed: bool,
}

pub struct SmokeClient {
    stop: Arc<AtomicBool>,
    mapped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SmokeClient {
    pub fn start(stream: UnixStream, app_id: &'static str, title: &'static str) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let mapped = Arc::new(AtomicBool::new(false));
        let (stop2, mapped2) = (stop.clone(), mapped.clone());
        let thread = std::thread::Builder::new()
            .name("smoke-client".into())
            .spawn(move || {
                if let Err(e) = run(stream, app_id, title, &stop2, &mapped2) {
                    eprintln!("smoke client: {e}");
                }
            })
            .expect("spawn client");
        Self {
            stop,
            mapped,
            thread: Some(thread),
        }
    }

    /// Waits until the client committed a buffer.
    pub fn wait_mapped(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.mapped.load(Ordering::SeqCst) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.mapped.load(Ordering::SeqCst)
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

fn paint(
    shm: &WlShm,
    qh: &QueueHandle<App>,
    w: i32,
    h: i32,
) -> Result<(WlBuffer, WlShmPool), String> {
    let stride = w * 4;
    let size = (stride * h) as usize;
    let mut bytes = vec![0u8; size];
    for y in 0..h as u32 {
        for x in 0..w as u32 {
            let [r, g, b, _] = pattern_rgba(x, y);
            let at = (y as usize * stride as usize) + x as usize * 4;
            bytes[at..at + 4].copy_from_slice(&[b, g, r, 0]);
        }
    }
    let fd = rustix::fs::memfd_create("voidview-smoke", MemfdFlags::CLOEXEC)
        .map_err(|e| format!("memfd_create: {e}"))?;
    rustix::fs::ftruncate(&fd, size as u64).map_err(|e| format!("ftruncate: {e}"))?;
    let file = File::from(fd);
    file.write_all_at(&bytes, 0)
        .map_err(|e| format!("writing pixels: {e}"))?;
    let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
    let buffer = pool.create_buffer(0, w, h, stride, wl_shm::Format::Xrgb8888, qh, ());
    Ok((buffer, pool))
}

fn run(
    stream: UnixStream,
    app_id: &str,
    title: &str,
    stop: &AtomicBool,
    mapped: &AtomicBool,
) -> Result<(), String> {
    let conn = Connection::from_socket(stream).map_err(|e| e.to_string())?;
    let (globals, mut queue) =
        registry_queue_init::<App>(&conn).map_err(|e| format!("registry: {e}"))?;
    let qh = queue.handle();
    let compositor: WlCompositor = globals
        .bind(&qh, 1..=4, ())
        .map_err(|e| format!("wl_compositor: {e}"))?;
    let shm: WlShm = globals
        .bind(&qh, 1..=1, ())
        .map_err(|e| format!("wl_shm: {e}"))?;
    let wm_base: XdgWmBase = globals
        .bind(&qh, 1..=2, ())
        .map_err(|e| format!("xdg_wm_base: {e}"))?;

    let surface = compositor.create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_app_id(app_id.into());
    toplevel.set_title(title.into());
    toplevel.set_fullscreen(None);
    surface.commit();

    let mut app = App::default();
    let mut held: Option<(WlBuffer, WlShmPool)> = None;
    while !stop.load(Ordering::SeqCst) && !app.closed {
        queue
            .dispatch_pending(&mut app)
            .map_err(|e| format!("dispatch: {e}"))?;
        if let Some(serial) = app.pending_serial.take() {
            xdg.ack_configure(serial);
            let (w, h) = if app.size.0 > 0 && app.size.1 > 0 {
                app.size
            } else {
                FALLBACK_SIZE
            };
            let (buffer, pool) = paint(&shm, &qh, w, h)?;
            surface.attach(Some(&buffer), 0, 0);
            surface.damage_buffer(0, 0, w, h);
            surface.commit();
            if let Some((old, old_pool)) = held.replace((buffer, pool)) {
                old.destroy();
                old_pool.destroy();
            }
            mapped.store(true, Ordering::SeqCst);
        }
        queue.flush().map_err(|e| format!("flush: {e}"))?;
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let readable = {
            let fd = guard.connection_fd();
            let mut fds = [PollFd::new(&fd, PollFlags::IN)];
            rustix::event::poll(
                &mut fds,
                Some(&Timespec {
                    tv_sec: 0,
                    tv_nsec: 20_000_000,
                }),
            )
            .map(|n| n > 0)
            .unwrap_or(false)
        };
        if readable {
            let _ = guard.read();
        }
    }
    toplevel.destroy();
    xdg.destroy();
    surface.destroy();
    let _ = queue.flush();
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
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for App {
    fn event(
        app: &mut Self,
        _: &XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            app.pending_serial = Some(serial);
        }
    }
}

impl Dispatch<XdgToplevel, ()> for App {
    fn event(
        app: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => app.size = (width, height),
            xdg_toplevel::Event::Close => app.closed = true,
            _ => {}
        }
    }
}

delegate_noop!(App: WlCompositor);
delegate_noop!(App: WlShmPool);
delegate_noop!(App: ignore WlShm);
delegate_noop!(App: ignore WlBuffer);
delegate_noop!(App: ignore WlSurface);
