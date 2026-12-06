//! Test support: a fake Hyprland IPC + event socket server and a mock Wayland layer-shell
//! compositor. Tests never touch the live Hyprland socket or `$WAYLAND_DISPLAY`.

#![expect(
    dead_code,
    reason = "each integration test uses a subset of shared fixtures"
)]

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use capture::LogicalRect;
use capture_wayland::HyprlandIpc;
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

pub const T: Duration = Duration::from_secs(5);

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(label: &str) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "voidview-{label}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Fake Hyprland serving both `.socket.sock` (requests) and `.socket2.sock` (events).
pub struct FakeHyprland {
    dir: TempDir,
    ipc_socket: PathBuf,
    event_socket: PathBuf,
    stop: Arc<AtomicBool>,
    event_enabled: Arc<AtomicBool>,
    ipc_thread: Option<JoinHandle<()>>,
    event_thread: Option<JoinHandle<()>>,
    replies: Arc<Mutex<HashMap<String, String>>>,
    requests: Arc<Mutex<Vec<String>>>,
    event_clients: Arc<Mutex<Vec<UnixStream>>>,
}

impl FakeHyprland {
    pub fn start(clients_json: String, monitors_json: String) -> Self {
        let dir = TempDir::new("place-hypr");
        let ipc_socket = dir.path().join(".socket.sock");
        let event_socket = dir.path().join(".socket2.sock");
        let ipc_listener = UnixListener::bind(&ipc_socket).expect("bind .socket.sock");
        ipc_listener.set_nonblocking(true).expect("nonblocking");

        let mut map = HashMap::new();
        map.insert("j/clients".to_string(), clients_json);
        map.insert("j/monitors".to_string(), monitors_json);
        let replies = Arc::new(Mutex::new(map));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let event_clients: Arc<Mutex<Vec<UnixStream>>> = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let event_enabled = Arc::new(AtomicBool::new(true));

        let ipc_thread = {
            let (replies, requests, stop) = (replies.clone(), requests.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match ipc_listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                            let mut buf = [0u8; 512];
                            if let Ok(n) = stream.read(&mut buf) {
                                let cmd = String::from_utf8_lossy(&buf[..n]).to_string();
                                requests.lock().expect("req").push(cmd.clone());
                                let reply = replies
                                    .lock()
                                    .expect("rep")
                                    .get(&cmd)
                                    .cloned()
                                    .unwrap_or_else(|| "unknown request".into());
                                let _ = stream.write_all(reply.as_bytes());
                            }
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(2)),
                    }
                }
            })
        };

        let event_thread = {
            let (event_socket, event_enabled, stop, event_clients) = (
                event_socket.clone(),
                event_enabled.clone(),
                stop.clone(),
                event_clients.clone(),
            );
            std::thread::spawn(move || {
                let mut listener: Option<UnixListener> = None;
                while !stop.load(Ordering::SeqCst) {
                    if event_enabled.load(Ordering::SeqCst) {
                        if listener.is_none() {
                            let _ = std::fs::remove_file(&event_socket);
                            let l = UnixListener::bind(&event_socket).expect("bind .socket2.sock");
                            l.set_nonblocking(true).expect("nonblocking");
                            listener = Some(l);
                        }
                        if let Some(l) = &listener {
                            match l.accept() {
                                Ok((stream, _)) => {
                                    let _ = stream.set_nonblocking(false);
                                    event_clients.lock().expect("clients").push(stream);
                                }
                                Err(_) => std::thread::sleep(Duration::from_millis(2)),
                            }
                        }
                    } else {
                        if listener.take().is_some() {
                            let _ = std::fs::remove_file(&event_socket);
                        }
                        event_clients.lock().expect("clients").clear();
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                let _ = std::fs::remove_file(&event_socket);
            })
        };

        Self {
            dir,
            ipc_socket,
            event_socket,
            stop,
            event_enabled,
            ipc_thread: Some(ipc_thread),
            event_thread: Some(event_thread),
            replies,
            requests,
            event_clients,
        }
    }

    pub fn ipc(&self) -> HyprlandIpc {
        HyprlandIpc::at(&self.ipc_socket)
    }

    pub fn event_socket(&self) -> &Path {
        &self.event_socket
    }

    pub fn set_clients(&self, json: String) {
        self.replies
            .lock()
            .expect("rep")
            .insert("j/clients".into(), json);
    }

    pub fn set_monitors(&self, json: String) {
        self.replies
            .lock()
            .expect("rep")
            .insert("j/monitors".into(), json);
    }

    pub fn emit_event(&self, line: &str) {
        let payload = format!("{line}\n");
        let mut clients = self.event_clients.lock().expect("clients");
        clients.retain_mut(|stream| stream.write_all(payload.as_bytes()).is_ok());
    }

    pub fn emit_raw_bytes(&self, bytes: &[u8]) {
        let mut clients = self.event_clients.lock().expect("clients");
        clients.retain_mut(|stream| stream.write_all(bytes).is_ok());
    }

    pub fn event_client_count(&self) -> usize {
        self.event_clients.lock().expect("clients").len()
    }

    pub fn drop_event_socket(&self) {
        self.event_enabled.store(false, Ordering::SeqCst);
        self.event_clients.lock().expect("clients").clear();
    }

    pub fn restore_event_socket(&self) {
        self.event_enabled.store(true, Ordering::SeqCst);
    }

    pub fn request_count(&self) -> usize {
        self.requests.lock().expect("req").len()
    }
}

impl Drop for FakeHyprland {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.event_clients.lock().expect("clients").clear();
        if let Some(t) = self.ipc_thread.take() {
            let _ = t.join();
        }
        if let Some(t) = self.event_thread.take() {
            let _ = t.join();
        }
    }
}

// --- Minimal mock layer-shell compositor ---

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

impl Dispatch<WlRegion, ()> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlRegion,
        _: wl_region::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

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

impl Dispatch<WlBuffer, Arc<File>> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlBuffer,
        _: wl_buffer::Request,
        _: &Arc<File>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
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

impl Dispatch<WlOutput, usize> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlOutput,
        _: wl_output::Request,
        _: &usize,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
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

impl Dispatch<ZxdgOutputV1, ()> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZxdgOutputV1,
        _: zxdg_output_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<WlCallback, ()> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlCallback,
        _: wl_callback::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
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

impl Dispatch<WpViewport, ()> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WpViewport,
        _: wp_viewport::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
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

impl Dispatch<WpFractionalScaleV1, ()> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WpFractionalScaleV1,
        _: wp_fractional_scale_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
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
