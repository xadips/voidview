//! Test support: a mock Wayland layer-shell compositor. Tests never touch the live Hyprland socket or `$WAYLAND_DISPLAY`.

#![expect(
    dead_code,
    reason = "each integration test uses a subset of shared fixtures"
)]

use std::fs::File;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use capture::LogicalRect;
use overlay::{OverlaySurface, SurfaceConfig, SurfaceEvent, SurfaceTarget};
use overlay_wayland::LayerShellSurface;
use wayland_protocols::wp::fractional_scale::v1::server::wp_fractional_scale_manager_v1::{
    self, WpFractionalScaleManagerV1,
};
use wayland_protocols::wp::fractional_scale::v1::server::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::viewporter::server::wp_viewport::{self, WpViewport};
use wayland_protocols::wp::viewporter::server::wp_viewporter::{self, WpViewporter};
use wayland_protocols::xdg::xdg_output::zv1::server::zxdg_output_manager_v1::{
    self, ZxdgOutputManagerV1,
};
use wayland_protocols::xdg::xdg_output::zv1::server::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols_wlr::layer_shell::v1::server::zwlr_layer_shell_v1::{self, ZwlrLayerShellV1};
use wayland_protocols_wlr::layer_shell::v1::server::zwlr_layer_surface_v1::{
    self, ZwlrLayerSurfaceV1,
};
use wayland_server::backend::ClientData;
use wayland_server::protocol::wl_buffer::{self, WlBuffer};
use wayland_server::protocol::wl_callback::{self, WlCallback};
use wayland_server::protocol::wl_compositor::{self, WlCompositor};
use wayland_server::protocol::wl_output::{self, WlOutput};
use wayland_server::protocol::wl_region::{self, WlRegion};
use wayland_server::protocol::wl_shm::{self, WlShm};
use wayland_server::protocol::wl_shm_pool::{self, WlShmPool};
use wayland_server::protocol::wl_surface::{self, WlSurface};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource,
};

pub const T: Duration = Duration::from_secs(30);

pub use wayland_test_support::ipc::TempDir;

#[derive(Clone, Debug)]
pub struct OutputSpec {
    pub name: &'static str,
    pub position: (i32, i32),
    pub logical: (u32, u32),
    pub wl_scale: i32,
    pub preferred: Option<u32>,
}

#[derive(Clone, Debug)]
pub enum LogEntry {
    LayerCreated { output_name: String },
    LayerDestroyed,
    SurfaceDestroyed,
}

#[derive(Default)]
pub struct Log(Mutex<Vec<LogEntry>>);

impl Log {
    fn push(&self, entry: LogEntry) {
        self.0.lock().expect("log").push(entry);
    }

    pub fn all(&self) -> Vec<LogEntry> {
        self.0.lock().expect("log").clone()
    }
}

enum Command {
    NewClient(UnixStream),
    Barrier(Sender<()>),
}

pub struct MockCompositor {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    tx: Sender<Command>,
    pub log: Arc<Log>,
}

impl Drop for MockCompositor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl MockCompositor {
    pub fn start(outputs: Vec<OutputSpec>) -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let log = Arc::new(Log::default());
        let (stop2, log2) = (stop.clone(), log.clone());
        let thread = std::thread::Builder::new()
            .name("place-mock-compositor".into())
            .spawn(move || run_mock(outputs, rx, stop2, log2))
            .expect("spawn mock");
        Self {
            stop,
            thread: Some(thread),
            tx,
            log,
        }
    }

    pub fn surface(&self) -> LayerShellSurface {
        let (server_end, client_end) = UnixStream::pair().expect("socket pair");
        self.tx
            .send(Command::NewClient(server_end))
            .expect("mock alive");
        let conn = wayland_client::Connection::from_socket(client_end).expect("conn");
        LayerShellSurface::from_connection(conn).expect("surface")
    }

    pub fn sync(&self) {
        let (ack, acked) = mpsc::channel();
        self.tx.send(Command::Barrier(ack)).expect("mock alive");
        acked.recv_timeout(T).expect("mock answers");
    }
}

struct Server {
    outputs: Vec<OutputSpec>,
    log: Arc<Log>,
    next_serial: u32,
    fractionals: Vec<(WlSurface, WpFractionalScaleV1)>,
}

struct NoData;
impl ClientData for NoData {}

#[derive(Default)]
struct SurfaceData {
    layer: Option<ZwlrLayerSurfaceV1>,
}

struct LayerData {
    surface: WlSurface,
    output: usize,
    configured: bool,
}

fn run_mock(outputs: Vec<OutputSpec>, rx: Receiver<Command>, stop: Arc<AtomicBool>, log: Arc<Log>) {
    let mut display = Display::<Server>::new().expect("display");
    let mut dh = display.handle();
    dh.create_global::<Server, WlCompositor, ()>(4, ());
    dh.create_global::<Server, WlShm, ()>(1, ());
    dh.create_global::<Server, ZwlrLayerShellV1, ()>(4, ());
    dh.create_global::<Server, WpViewporter, ()>(1, ());
    dh.create_global::<Server, WpFractionalScaleManagerV1, ()>(1, ());
    dh.create_global::<Server, ZxdgOutputManagerV1, ()>(3, ());
    for i in 0..outputs.len() {
        dh.create_global::<Server, WlOutput, usize>(4, i);
    }
    let mut state = Server {
        outputs,
        log,
        next_serial: 100,
        fractionals: Vec::new(),
    };
    while !stop.load(Ordering::SeqCst) {
        let mut acks = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Command::NewClient(s) => {
                    dh.insert_client(s, Arc::new(NoData)).expect("client");
                }
                Command::Barrier(ack) => acks.push(ack),
            }
        }
        if display.dispatch_clients(&mut state).is_err() {
            break;
        }
        let _ = display.flush_clients();
        for ack in acks {
            let _ = ack.send(());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

impl GlobalDispatch<WlCompositor, ()> for Server {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        r: New<WlCompositor>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(r, ());
    }
}

impl Dispatch<WlCompositor, ()> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlCompositor,
        req: wl_compositor::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        match req {
            wl_compositor::Request::CreateSurface { id } => {
                init.init(id, Mutex::new(SurfaceData::default()));
            }
            wl_compositor::Request::CreateRegion { id } => {
                init.init(id, ());
            }
            _ => {}
        }
    }
}

wayland_test_support::noop_dispatch!(Server {
    WlRegion, (), wl_region::Request;
    WlBuffer, Arc<File>, wl_buffer::Request;
    WlOutput, usize, wl_output::Request;
    ZxdgOutputV1, (), zxdg_output_v1::Request;
    WlCallback, (), wl_callback::Request;
    WpViewport, (), wp_viewport::Request;
    WpFractionalScaleV1, (), wp_fractional_scale_v1::Request;
});

impl GlobalDispatch<WlShm, ()> for Server {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        r: New<WlShm>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let shm = init.init(r, ());
        shm.format(wl_shm::Format::Argb8888);
    }
}

impl Dispatch<WlShm, ()> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlShm,
        req: wl_shm::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm::Request::CreatePool { id, fd, .. } = req {
            init.init(id, Arc::new(File::from(fd)));
        }
    }
}

impl Dispatch<WlShmPool, Arc<File>> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlShmPool,
        req: wl_shm_pool::Request,
        file: &Arc<File>,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm_pool::Request::CreateBuffer { id, .. } = req {
            init.init(id, file.clone());
        }
    }
}

impl GlobalDispatch<WlOutput, usize> for Server {
    fn bind(
        state: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        r: New<WlOutput>,
        index: &usize,
        init: &mut DataInit<'_, Self>,
    ) {
        let spec = state.outputs[*index].clone();
        let out = init.init(r, *index);
        out.geometry(
            0,
            0,
            0,
            0,
            wl_output::Subpixel::Unknown,
            "mock".into(),
            "mock".into(),
            wl_output::Transform::Normal,
        );
        out.mode(
            wl_output::Mode::Current,
            spec.logical.0 as i32,
            spec.logical.1 as i32,
            60_000,
        );
        out.scale(spec.wl_scale);
        out.name(spec.name.into());
        out.done();
    }
}

impl GlobalDispatch<ZxdgOutputManagerV1, ()> for Server {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        r: New<ZxdgOutputManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(r, ());
    }
}

impl Dispatch<ZxdgOutputManagerV1, ()> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZxdgOutputManagerV1,
        req: zxdg_output_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let zxdg_output_manager_v1::Request::GetXdgOutput { id, output } = req {
            let idx = *output.data::<usize>().expect("idx");
            let spec = &state.outputs[idx];
            let xdg = init.init(id, ());
            xdg.logical_position(spec.position.0, spec.position.1);
            xdg.logical_size(spec.logical.0 as i32, spec.logical.1 as i32);
            xdg.name(spec.name.into());
            output.done();
        }
    }
}

impl Dispatch<WlSurface, Mutex<SurfaceData>> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        _surface: &WlSurface,
        req: wl_surface::Request,
        data: &Mutex<SurfaceData>,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        match req {
            wl_surface::Request::Frame { callback } => {
                let cb = init.init(callback, ());
                cb.done(0);
            }
            wl_surface::Request::Commit => {
                let layer = data.lock().expect("s").layer.clone();
                if let Some(layer) = layer {
                    let ld = layer.data::<Mutex<LayerData>>().expect("ld");
                    let mut l = ld.lock().expect("l");
                    if !l.configured {
                        l.configured = true;
                        let out = l.output;
                        let surf = l.surface.clone();
                        drop(l);
                        state.next_serial += 1;
                        let serial = state.next_serial;
                        if let Some(scale) = state.outputs[out].preferred {
                            for (owner, frac) in &state.fractionals {
                                if owner.id() == surf.id() && frac.is_alive() {
                                    frac.preferred_scale(scale);
                                }
                            }
                        }
                        let (w, h) = state.outputs[out].logical;
                        layer.configure(serial, w, h);
                    }
                }
            }
            wl_surface::Request::Destroy => state.log.push(LogEntry::SurfaceDestroyed),
            _ => {}
        }
    }
}

impl GlobalDispatch<ZwlrLayerShellV1, ()> for Server {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        r: New<ZwlrLayerShellV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(r, ());
    }
}

impl Dispatch<ZwlrLayerShellV1, ()> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwlrLayerShellV1,
        req: zwlr_layer_shell_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_layer_shell_v1::Request::GetLayerSurface {
            id,
            surface,
            output,
            ..
        } = req
        {
            let output = output.and_then(|o| o.data::<usize>().copied()).unwrap_or(0);
            let lr = init.init(
                id,
                Mutex::new(LayerData {
                    surface: surface.clone(),
                    output,
                    configured: false,
                }),
            );
            if let Some(sd) = surface.data::<Mutex<SurfaceData>>() {
                sd.lock().expect("sd").layer = Some(lr);
            }
            state.log.push(LogEntry::LayerCreated {
                output_name: state.outputs[output].name.to_string(),
            });
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, Mutex<LayerData>> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwlrLayerSurfaceV1,
        req: zwlr_layer_surface_v1::Request,
        _: &Mutex<LayerData>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_layer_surface_v1::Request::Destroy = req {
            state.log.push(LogEntry::LayerDestroyed);
        }
    }
}

impl GlobalDispatch<WpViewporter, ()> for Server {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        r: New<WpViewporter>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(r, ());
    }
}

impl Dispatch<WpViewporter, ()> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WpViewporter,
        req: wp_viewporter::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wp_viewporter::Request::GetViewport { id, .. } = req {
            init.init(id, ());
        }
    }
}

impl GlobalDispatch<WpFractionalScaleManagerV1, ()> for Server {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        r: New<WpFractionalScaleManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(r, ());
    }
}

impl Dispatch<WpFractionalScaleManagerV1, ()> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &WpFractionalScaleManagerV1,
        req: wp_fractional_scale_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wp_fractional_scale_manager_v1::Request::GetFractionalScale { id, surface } = req {
            let frac = init.init(id, ());
            state.fractionals.push((surface, frac));
        }
    }
}

pub fn await_configured(surface: &mut LayerShellSurface) -> SurfaceConfig {
    let deadline = Instant::now() + T;
    while Instant::now() < deadline {
        for ev in surface.wait(Duration::from_millis(20)).expect("wait") {
            if let SurfaceEvent::Configured(cfg) = ev {
                return cfg;
            }
        }
    }
    panic!("timed out waiting for Configured");
}

pub fn make_target(output: &str, logical: LogicalRect) -> SurfaceTarget {
    SurfaceTarget {
        output: output.into(),
        logical,
    }
}
