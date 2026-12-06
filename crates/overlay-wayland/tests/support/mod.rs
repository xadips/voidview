//! A mock layer-shell compositor on `wayland-server`, reached over a socket pair so tests never
//! touch `$WAYLAND_DISPLAY`.
//!
//! It enforces the protocol rules the overlay depends on (a buffer needs a configured and acked
//! layer surface) and records what the client did in a log the tests read: each commit with its
//! ack, damage, buffer scale, viewport and a copy of the buffer's pixels.

#![expect(
    dead_code,
    reason = "shared fixture is used by multiple integration test binaries"
)]

use std::collections::VecDeque;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use capture::{BufferSize, LogicalRect, Scale120};
use overlay::{
    Damage, DrawList, DrawOp, OverlaySurface, PxRect, Renderer, Rgba8, SurfaceConfig, SurfaceEvent,
    SurfaceTarget,
};
use overlay_wayland::LayerShellSurface;
use rustix::event::{PollFd, PollFlags, Timespec};
use wayland_client::Connection;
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
use wayland_server::backend::{ClientData, GlobalId};
use wayland_server::protocol::wl_buffer::{self, WlBuffer};
use wayland_server::protocol::wl_callback::{self, WlCallback};
use wayland_server::protocol::wl_compositor::{self, WlCompositor};
use wayland_server::protocol::wl_output::{self, WlOutput};
use wayland_server::protocol::wl_region::{self, WlRegion};
use wayland_server::protocol::wl_shm::{self, WlShm};
use wayland_server::protocol::wl_shm_pool::{self, WlShmPool};
use wayland_server::protocol::wl_surface::{self, WlSurface};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};

/// The bound on every wait in the tests.
pub const T: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct OutputSpec {
    pub name: &'static str,
    pub position: (i32, i32),
    /// The xdg-output logical size, which an anchored layer surface receives in `configure`.
    pub logical: (u32, u32),
    /// `wl_output.scale`.
    pub wl_scale: i32,
    /// The `wp_fractional_scale_v1.preferred_scale` for surfaces on this output.
    pub preferred: Option<u32>,
}

/// When a surface's `preferred_scale` is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScaleSend {
    /// Just before the configure that answers the first commit (Hyprland, wlroots).
    BeforeConfigure,
    /// Just after it, in the same flush.
    AfterConfigure,
    /// Only on a test's command.
    Manual,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub layer_shell: bool,
    pub viewporter: bool,
    pub fractional: bool,
    pub xdg_output: bool,
    pub outputs: Vec<OutputSpec>,
    pub scale_send: ScaleSend,
    /// The first bufferless commit is answered with a configure.
    pub auto_configure: bool,
    /// Frame callbacks are answered right after the commit that asked for them.
    pub auto_frames: bool,
    /// The previously attached buffer is released when the next commit replaces it.
    pub auto_release: bool,
    /// Copy every committed buffer's pixels into the log.
    pub snapshots: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            layer_shell: true,
            viewporter: true,
            fractional: true,
            xdg_output: true,
            outputs: vec![
                OutputSpec {
                    name: "DP-1",
                    position: (0, 0),
                    logical: (160, 90),
                    wl_scale: 1,
                    preferred: Some(120),
                },
                OutputSpec {
                    name: "DP-2",
                    position: (160, 0),
                    logical: (100, 60),
                    wl_scale: 2,
                    preferred: Some(192),
                },
            ],
            scale_send: ScaleSend::BeforeConfigure,
            auto_configure: true,
            auto_frames: false,
            auto_release: true,
            snapshots: true,
        }
    }
}

/// A copy of a committed buffer.
#[derive(Clone, Debug)]
pub struct Shot {
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    pub format: u32,
    /// `stride * height` bytes, `B, G, R, A` per pixel for ARGB8888.
    pub pixels: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Commit {
    /// `None` when no buffer was attached; `Some(None)`-style null attaches are `null_attach`.
    pub buffer: Option<Shot>,
    pub null_attach: bool,
    pub damage: Vec<(i32, i32, i32, i32)>,
    /// The serial acked since the previous commit.
    pub ack: Option<u32>,
    pub frame_requested: bool,
    /// The surface's buffer scale as of this commit.
    pub buffer_scale: i32,
    /// The viewport destination as of this commit.
    pub viewport: Option<(i32, i32)>,
    /// Which attached `wl_buffer` this was (creation order).
    pub buffer_index: Option<usize>,
}

#[derive(Clone, Debug)]
pub enum Entry {
    LayerCreated {
        output: usize,
        layer: u32,
        namespace: String,
    },
    Anchor(u32),
    Size(u32, u32),
    ExclusiveZone(i32),
    Keyboard(u32),
    /// Whether the input region set before the commit was empty.
    InputRegion {
        empty: bool,
    },
    ConfigureSent {
        serial: u32,
        width: u32,
        height: u32,
    },
    PreferredScaleSent(u32),
    Commit(Commit),
    BufferReleased(usize),
    FrameDone,
    LayerClosedSent,
    LayerDestroyed,
    SurfaceDestroyed,
    BufferCreated {
        width: i32,
        height: i32,
    },
}

#[derive(Default)]
pub struct Log(Mutex<Vec<Entry>>);

impl Log {
    fn push(&self, entry: Entry) {
        self.0.lock().expect("log").push(entry);
    }

    pub fn all(&self) -> Vec<Entry> {
        self.0.lock().expect("log").clone()
    }

    pub fn commits(&self) -> Vec<Commit> {
        self.all()
            .into_iter()
            .filter_map(|e| match e {
                Entry::Commit(c) => Some(c),
                _ => None,
            })
            .collect()
    }

    /// Commits that carry a buffer.
    pub fn buffer_commits(&self) -> Vec<Commit> {
        self.commits()
            .into_iter()
            .filter(|c| c.buffer.is_some())
            .collect()
    }

    pub fn count(&self, matches: impl Fn(&Entry) -> bool) -> usize {
        self.all().iter().filter(|e| matches(e)).count()
    }

    pub fn clear(&self) {
        self.0.lock().expect("log").clear();
    }
}

enum Command {
    NewClient(UnixStream),
    /// Sends a configure (a new serial) to every layer surface.
    Configure(Option<(u32, u32)>),
    PreferredScale(u32),
    FireFrames,
    FireOneFrame,
    ReleaseAll,
    CloseLayers,
    RemoveOutput(usize),
    AddOutput(OutputSpec),
    OutputScale(usize, i32),
    Pause(Sender<()>),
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
    pub fn stream(&self) -> UnixStream {
        let (server_end, client_end) = UnixStream::pair().expect("socket pair");
        self.tx
            .send(Command::NewClient(server_end))
            .expect("mock thread alive");
        client_end
    }

    pub fn connection(&self) -> Connection {
        Connection::from_socket(self.stream()).expect("connection")
    }

    /// A surface on a new connection.
    pub fn surface(&self) -> LayerShellSurface {
        LayerShellSurface::from_connection(self.connection()).expect("surface connects")
    }

    /// Returns once the compositor ran `command` and flushed its events.
    fn send(&self, command: Command) {
        let (ack, acked) = mpsc::channel();
        self.tx.send(command).expect("mock thread alive");
        self.tx
            .send(Command::Barrier(ack))
            .expect("mock thread alive");
        acked.recv_timeout(T).expect("the mock compositor answers");
    }

    pub fn configure(&self, size: Option<(u32, u32)>) {
        self.send(Command::Configure(size));
    }

    pub fn preferred_scale(&self, scale: u32) {
        self.send(Command::PreferredScale(scale));
    }

    pub fn fire_frames(&self) {
        self.send(Command::FireFrames);
    }

    pub fn fire_one_frame(&self) {
        self.send(Command::FireOneFrame);
    }

    pub fn release_all(&self) {
        self.send(Command::ReleaseAll);
    }

    pub fn close_layers(&self) {
        self.send(Command::CloseLayers);
    }

    pub fn remove_output(&self, index: usize) {
        self.send(Command::RemoveOutput(index));
    }

    pub fn add_output(&self, spec: OutputSpec) {
        self.send(Command::AddOutput(spec));
    }

    pub fn set_output_scale(&self, index: usize, scale: i32) {
        self.send(Command::OutputScale(index, scale));
    }

    /// Waits until everything sent so far was handled.
    pub fn sync(&self) {
        let (ack, acked) = mpsc::channel();
        self.tx
            .send(Command::Barrier(ack))
            .expect("mock thread alive");
        acked.recv_timeout(T).expect("the mock compositor answers");
    }

    /// Stop processing the private socket after acknowledging all earlier commands.
    pub fn pause(&self) {
        let (ack, acked) = mpsc::channel();
        self.tx
            .send(Command::Pause(ack))
            .expect("mock thread alive");
        acked.recv_timeout(T).expect("mock paused");
    }

    /// Polls `condition` on the log until it holds or [`T`] passes.
    pub fn wait_for(&self, condition: impl Fn(&Log) -> bool) -> bool {
        let deadline = Instant::now() + T;
        while Instant::now() < deadline {
            if condition(&self.log) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        condition(&self.log)
    }
}

struct BufferInfo {
    file: Arc<File>,
    index: usize,
    width: i32,
    height: i32,
    stride: i32,
    format: u32,
}

#[derive(Default)]
struct SurfaceData {
    pending_buffer: Option<Option<WlBuffer>>,
    pending_damage: Vec<(i32, i32, i32, i32)>,
    pending_frames: Vec<WlCallback>,
    pending_scale: Option<i32>,
    pending_viewport: Option<Option<(i32, i32)>>,
    input_empty: Option<bool>,
    scale: i32,
    viewport: Option<(i32, i32)>,
    current: Option<WlBuffer>,
    layer: Option<ZwlrLayerSurfaceV1>,
}

struct LayerData {
    surface: WlSurface,
    output: usize,
    size: (u32, u32),
    configured: bool,
    /// The serial acked since the last commit.
    acked_now: Option<u32>,
    ever_acked: bool,
}

struct Server {
    cfg: Config,
    removed: Vec<bool>,
    globals: Vec<Option<GlobalId>>,
    log: Arc<Log>,
    next_serial: u32,
    next_buffer: usize,
    layers: Vec<ZwlrLayerSurfaceV1>,
    held: VecDeque<WlBuffer>,
    frames: Vec<WlCallback>,
    /// Every `wl_output` resource handed out, so a scale change can reach them.
    outputs: Vec<(WlOutput, usize)>,
    fractionals: Vec<(WlSurface, WpFractionalScaleV1)>,
}

struct NoData;
impl ClientData for NoData {}

pub fn start(config: Config) -> MockCompositor {
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let log = Arc::new(Log::default());
    let (stop2, log2) = (stop.clone(), log.clone());
    let thread = std::thread::Builder::new()
        .name("mock-compositor".into())
        .spawn(move || run(config, rx, stop2, log2))
        .expect("spawn mock");
    MockCompositor {
        stop,
        thread: Some(thread),
        tx,
        log,
    }
}

fn run(config: Config, rx: Receiver<Command>, stop: Arc<AtomicBool>, log: Arc<Log>) {
    let mut display = Display::<Server>::new().expect("display");
    let mut dh = display.handle();
    dh.create_global::<Server, WlCompositor, ()>(4, ());
    dh.create_global::<Server, WlShm, ()>(1, ());
    if config.layer_shell {
        dh.create_global::<Server, ZwlrLayerShellV1, ()>(4, ());
    }
    if config.viewporter {
        dh.create_global::<Server, WpViewporter, ()>(1, ());
    }
    if config.fractional {
        dh.create_global::<Server, WpFractionalScaleManagerV1, ()>(1, ());
    }
    if config.xdg_output {
        dh.create_global::<Server, ZxdgOutputManagerV1, ()>(3, ());
    }
    let globals = (0..config.outputs.len())
        .map(|i| Some(dh.create_global::<Server, WlOutput, usize>(4, i)))
        .collect();
    let mut state = Server {
        removed: vec![false; config.outputs.len()],
        cfg: config,
        globals,
        log,
        next_serial: 100,
        next_buffer: 0,
        layers: Vec::new(),
        held: VecDeque::new(),
        frames: Vec::new(),
        outputs: Vec::new(),
        fractionals: Vec::new(),
    };
    let mut paused = false;
    while !stop.load(Ordering::SeqCst) {
        let mut acks = Vec::new();
        while let Ok(command) = rx.try_recv() {
            match command {
                Command::Barrier(ack) => acks.push(ack),
                Command::Pause(ack) => {
                    paused = true;
                    let _ = ack.send(());
                }
                other => state.command(&mut dh, other),
            }
        }
        if paused {
            for ack in acks {
                let _ = ack.send(());
            }
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        if display.dispatch_clients(&mut state).is_err() {
            break;
        }
        let _ = display.flush_clients();
        for ack in acks {
            let _ = ack.send(());
        }
        let mut fds = [PollFd::new(&display, PollFlags::IN)];
        let _ = rustix::event::poll(
            &mut fds,
            Some(&Timespec {
                tv_sec: 0,
                tv_nsec: 1_000_000,
            }),
        );
    }
}

impl Server {
    fn command(&mut self, dh: &mut DisplayHandle, command: Command) {
        match command {
            Command::NewClient(stream) => {
                dh.insert_client(stream, Arc::new(NoData))
                    .expect("insert client");
            }
            Command::Configure(size) => {
                for layer in self
                    .layers
                    .iter()
                    .filter(|l| l.is_alive())
                    .cloned()
                    .collect::<Vec<_>>()
                {
                    self.send_configure(&layer, size);
                }
            }
            Command::PreferredScale(scale) => {
                for layer in self.layers.iter().filter(|l| l.is_alive()) {
                    self.send_preferred(layer, scale);
                }
            }
            Command::FireFrames => self.fire_frames(),
            Command::FireOneFrame => {
                if !self.frames.is_empty() {
                    let callback = self.frames.remove(0);
                    if callback.is_alive() {
                        callback.done(0);
                        self.log.push(Entry::FrameDone);
                    }
                }
            }
            Command::ReleaseAll => {
                while let Some(buffer) = self.held.pop_front() {
                    self.release(&buffer);
                }
            }
            Command::CloseLayers => {
                for layer in self.layers.iter().filter(|l| l.is_alive()) {
                    layer.closed();
                    self.log.push(Entry::LayerClosedSent);
                }
            }
            Command::RemoveOutput(index) => {
                self.removed[index] = true;
                if let Some(id) = self.globals[index].take() {
                    dh.remove_global::<Server>(id);
                }
            }
            Command::AddOutput(spec) => {
                self.cfg.outputs.push(spec);
                self.removed.push(false);
                let index = self.cfg.outputs.len() - 1;
                self.globals
                    .push(Some(dh.create_global::<Server, WlOutput, usize>(4, index)));
            }
            Command::OutputScale(index, scale) => {
                self.cfg.outputs[index].wl_scale = scale;
                for (output, i) in &self.outputs {
                    if *i == index && output.is_alive() {
                        output.scale(scale);
                        output.done();
                    }
                }
            }
            Command::Barrier(_) | Command::Pause(_) => {}
        }
    }

    fn send_configure(&mut self, layer: &ZwlrLayerSurfaceV1, size: Option<(u32, u32)>) {
        let data = layer.data::<Mutex<LayerData>>().expect("layer data");
        let mut l = data.lock().expect("layer lock");
        let output = l.output;
        let (w, h) = size.unwrap_or_else(|| {
            if l.size.0 > 0 && l.size.1 > 0 {
                l.size
            } else {
                self.cfg.outputs[output].logical
            }
        });
        l.configured = true;
        drop(l);
        self.next_serial += 1;
        let serial = self.next_serial;
        let preferred = self.cfg.outputs[output].preferred;
        if let (ScaleSend::BeforeConfigure, Some(scale)) = (self.cfg.scale_send, preferred) {
            self.send_preferred(layer, scale);
        }
        layer.configure(serial, w, h);
        self.log.push(Entry::ConfigureSent {
            serial,
            width: w,
            height: h,
        });
        if let (ScaleSend::AfterConfigure, Some(scale)) = (self.cfg.scale_send, preferred) {
            self.send_preferred(layer, scale);
        }
    }

    fn send_preferred(&self, layer: &ZwlrLayerSurfaceV1, scale: u32) {
        let surface = layer
            .data::<Mutex<LayerData>>()
            .expect("layer data")
            .lock()
            .expect("layer lock")
            .surface
            .clone();
        for (owner, fractional) in &self.fractionals {
            if owner.id() == surface.id() && fractional.is_alive() {
                fractional.preferred_scale(scale);
                self.log.push(Entry::PreferredScaleSent(scale));
            }
        }
    }

    fn fire_frames(&mut self) {
        for callback in self.frames.drain(..) {
            if callback.is_alive() {
                callback.done(0);
                self.log.push(Entry::FrameDone);
            }
        }
    }

    fn release(&self, buffer: &WlBuffer) {
        if buffer.is_alive() {
            buffer.release();
            if let Some(info) = buffer.data::<BufferInfo>() {
                self.log.push(Entry::BufferReleased(info.index));
            }
        }
    }
}

impl GlobalDispatch<WlCompositor, ()> for Server {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<WlCompositor>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<WlCompositor, ()> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlCompositor,
        request: wl_compositor::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wl_compositor::Request::CreateSurface { id } => {
                init.init(
                    id,
                    Mutex::new(SurfaceData {
                        scale: 1,
                        ..SurfaceData::default()
                    }),
                );
            }
            wl_compositor::Request::CreateRegion { id } => {
                init.init(id, Mutex::new(true));
            }
            _ => {}
        }
    }
}

/// A region's data: whether it is still empty.
impl Dispatch<WlRegion, Mutex<bool>> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlRegion,
        request: wl_region::Request,
        empty: &Mutex<bool>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let wl_region::Request::Add { .. } = request {
            *empty.lock().expect("region") = false;
        }
    }
}

impl GlobalDispatch<WlShm, ()> for Server {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<WlShm>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let shm = init.init(resource, ());
        shm.format(wl_shm::Format::Argb8888);
        shm.format(wl_shm::Format::Xrgb8888);
    }
}

impl Dispatch<WlShm, ()> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlShm,
        request: wl_shm::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm::Request::CreatePool { id, fd, .. } = request {
            init.init(id, Arc::new(File::from(fd)));
        }
    }
}

impl Dispatch<WlShmPool, Arc<File>> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &WlShmPool,
        request: wl_shm_pool::Request,
        file: &Arc<File>,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm_pool::Request::CreateBuffer {
            id,
            width,
            height,
            stride,
            format,
            ..
        } = request
        {
            let index = state.next_buffer;
            state.next_buffer += 1;
            state.log.push(Entry::BufferCreated { width, height });
            let format = match format {
                WEnum::Value(f) => f as u32,
                WEnum::Unknown(raw) => raw,
            };
            init.init(
                id,
                BufferInfo {
                    file: file.clone(),
                    index,
                    width,
                    height,
                    stride,
                    format,
                },
            );
        }
    }
}

impl Dispatch<WlBuffer, BufferInfo> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WlBuffer,
        _: wl_buffer::Request,
        _: &BufferInfo,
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
        resource: New<WlOutput>,
        index: &usize,
        init: &mut DataInit<'_, Self>,
    ) {
        let spec = state.cfg.outputs[*index].clone();
        let output = init.init(resource, *index);
        // wlroots reports the geometry at 0,0 and leaves the real position to xdg-output.
        output.geometry(
            0,
            0,
            0,
            0,
            wl_output::Subpixel::Unknown,
            "mock".into(),
            "mock".into(),
            wl_output::Transform::Normal,
        );
        output.mode(
            wl_output::Mode::Current,
            spec.logical.0 as i32,
            spec.logical.1 as i32,
            60_000,
        );
        output.scale(spec.wl_scale);
        output.name(spec.name.into());
        output.done();
        state.outputs.push((output, *index));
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
        resource: New<ZxdgOutputManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<ZxdgOutputManagerV1, ()> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZxdgOutputManagerV1,
        request: zxdg_output_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let zxdg_output_manager_v1::Request::GetXdgOutput { id, output } = request {
            let index = *output.data::<usize>().expect("output index");
            let spec = &state.cfg.outputs[index];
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
        surface: &WlSurface,
        request: wl_surface::Request,
        data: &Mutex<SurfaceData>,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        let mut data = data.lock().expect("surface lock");
        match request {
            wl_surface::Request::Attach { buffer, .. } => data.pending_buffer = Some(buffer),
            wl_surface::Request::Damage { .. } => {
                surface.post_error(0u32, "damage in surface coordinates");
            }
            wl_surface::Request::DamageBuffer {
                x,
                y,
                width,
                height,
            } => data.pending_damage.push((x, y, width, height)),
            wl_surface::Request::Frame { callback } => {
                let callback = init.init(callback, ());
                data.pending_frames.push(callback);
            }
            wl_surface::Request::SetBufferScale { scale } => data.pending_scale = Some(scale),
            wl_surface::Request::SetInputRegion { region } => {
                data.input_empty = Some(match region {
                    Some(r) => *r
                        .data::<Mutex<bool>>()
                        .expect("region")
                        .lock()
                        .expect("region"),
                    None => false,
                });
            }
            wl_surface::Request::Commit => state.commit(surface, &mut data),
            wl_surface::Request::Destroy => state.log.push(Entry::SurfaceDestroyed),
            _ => {}
        }
    }
}

impl Server {
    fn commit(&mut self, surface: &WlSurface, data: &mut SurfaceData) {
        let Some(layer) = data.layer.clone() else {
            return;
        };
        let layer_data = layer.data::<Mutex<LayerData>>().expect("layer data");
        let mut l = layer_data.lock().expect("layer lock");
        let attach = data.pending_buffer.take();
        if let Some(scale) = data.pending_scale.take() {
            data.scale = scale;
        }
        if let Some(dst) = data.pending_viewport.take() {
            data.viewport = dst;
        }
        let buffer = attach.clone().flatten();
        if buffer.is_some() && (!l.configured || !l.ever_acked) {
            surface.post_error(0u32, "buffer committed before ack_configure");
            return;
        }
        let ack = l.acked_now.take();
        let (shot, index) = match buffer.as_ref().and_then(|b| b.data::<BufferInfo>()) {
            Some(info) => {
                let mut pixels = Vec::new();
                if self.cfg.snapshots {
                    pixels = vec![0u8; (info.stride * info.height) as usize];
                    info.file
                        .read_exact_at(&mut pixels, 0)
                        .expect("read the buffer");
                }
                (
                    Some(Shot {
                        width: info.width,
                        height: info.height,
                        stride: info.stride,
                        format: info.format,
                        pixels,
                    }),
                    Some(info.index),
                )
            }
            None => (None, None),
        };
        let frames = std::mem::take(&mut data.pending_frames);
        self.log.push(Entry::Commit(Commit {
            buffer: shot,
            null_attach: matches!(attach, Some(None)),
            damage: std::mem::take(&mut data.pending_damage),
            ack,
            frame_requested: !frames.is_empty(),
            buffer_scale: data.scale,
            viewport: data.viewport,
            buffer_index: index,
        }));
        if let Some(empty) = data.input_empty.take() {
            self.log.push(Entry::InputRegion { empty });
        }
        if let Some(new) = buffer {
            if self.cfg.auto_release
                && let Some(old) = data.current.take()
            {
                self.held.retain(|b| b.id() != old.id());
                self.release(&old);
            }
            self.held.retain(|b| b.id() != new.id());
            self.held.push_back(new.clone());
            data.current = Some(new);
        }
        if self.cfg.auto_frames {
            for frame in frames {
                frame.done(0);
                self.log.push(Entry::FrameDone);
            }
        } else {
            self.frames.extend(frames);
        }
        if !l.configured && self.cfg.auto_configure {
            drop(l);
            self.send_configure(&layer, None);
        }
    }
}

impl GlobalDispatch<ZwlrLayerShellV1, ()> for Server {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZwlrLayerShellV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<ZwlrLayerShellV1, ()> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwlrLayerShellV1,
        request: zwlr_layer_shell_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_layer_shell_v1::Request::GetLayerSurface {
            id,
            surface,
            output,
            layer,
            namespace,
        } = request
        {
            let output = output.and_then(|o| o.data::<usize>().copied()).unwrap_or(0);
            let layer_resource = init.init(
                id,
                Mutex::new(LayerData {
                    surface: surface.clone(),
                    output,
                    size: (0, 0),
                    configured: false,
                    acked_now: None,
                    ever_acked: false,
                }),
            );
            if let Some(data) = surface.data::<Mutex<SurfaceData>>() {
                data.lock().expect("surface lock").layer = Some(layer_resource.clone());
            }
            state.log.push(Entry::LayerCreated {
                output,
                layer: match layer {
                    WEnum::Value(l) => l as u32,
                    WEnum::Unknown(raw) => raw,
                },
                namespace,
            });
            state.layers.push(layer_resource);
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, Mutex<LayerData>> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ZwlrLayerSurfaceV1,
        request: zwlr_layer_surface_v1::Request,
        data: &Mutex<LayerData>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let mut l = data.lock().expect("layer lock");
        match request {
            zwlr_layer_surface_v1::Request::SetSize { width, height } => {
                l.size = (width, height);
                state.log.push(Entry::Size(width, height));
            }
            zwlr_layer_surface_v1::Request::SetAnchor { anchor } => {
                state.log.push(Entry::Anchor(match anchor {
                    WEnum::Value(a) => a.bits(),
                    WEnum::Unknown(raw) => raw,
                }));
            }
            zwlr_layer_surface_v1::Request::SetExclusiveZone { zone } => {
                state.log.push(Entry::ExclusiveZone(zone));
            }
            zwlr_layer_surface_v1::Request::SetKeyboardInteractivity {
                keyboard_interactivity,
            } => state
                .log
                .push(Entry::Keyboard(match keyboard_interactivity {
                    WEnum::Value(k) => k as u32,
                    WEnum::Unknown(raw) => raw,
                })),
            zwlr_layer_surface_v1::Request::AckConfigure { serial } => {
                l.acked_now = Some(serial);
                l.ever_acked = true;
            }
            zwlr_layer_surface_v1::Request::Destroy => state.log.push(Entry::LayerDestroyed),
            _ => {}
        }
    }
}

impl GlobalDispatch<WpViewporter, ()> for Server {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<WpViewporter>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<WpViewporter, ()> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WpViewporter,
        request: wp_viewporter::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wp_viewporter::Request::GetViewport { id, surface } = request {
            init.init(id, surface);
        }
    }
}

impl Dispatch<WpViewport, WlSurface> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &WpViewport,
        request: wp_viewport::Request,
        surface: &WlSurface,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let wp_viewport::Request::SetDestination { width, height } = request
            && let Some(data) = surface.data::<Mutex<SurfaceData>>()
        {
            data.lock().expect("surface lock").pending_viewport =
                Some((width > 0 && height > 0).then_some((width, height)));
        }
    }
}

impl GlobalDispatch<WpFractionalScaleManagerV1, ()> for Server {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<WpFractionalScaleManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<WpFractionalScaleManagerV1, ()> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &WpFractionalScaleManagerV1,
        request: wp_fractional_scale_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wp_fractional_scale_manager_v1::Request::GetFractionalScale { id, surface } = request
        {
            let fractional = init.init(id, ());
            state.fractionals.push((surface, fractional));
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

/// A target on `output`, with the logical rectangle the mock's output has.
pub fn target(output: &str, logical: LogicalRect) -> SurfaceTarget {
    SurfaceTarget {
        output: output.into(),
        logical,
    }
}

/// DP-1 of the default mock: 160x90 at the origin.
pub fn dp1() -> SurfaceTarget {
    target("DP-1", LogicalRect::new(0, 0, 160, 90))
}

/// DP-2 of the default mock: 100x60 at (160, 0), integer scale 2, fractional 1.6.
pub fn dp2() -> SurfaceTarget {
    target("DP-2", LogicalRect::new(160, 0, 100, 60))
}

/// Waits for events from `surface` until `want` returns true for the batch so far, panicking
/// after [`T`]. Returns every event seen.
pub fn wait_events(
    surface: &mut LayerShellSurface,
    want: impl Fn(&[SurfaceEvent]) -> bool,
) -> Vec<SurfaceEvent> {
    let deadline = Instant::now() + T;
    let mut seen = Vec::new();
    while !want(&seen) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for surface events; saw {seen:?}"
        );
        seen.extend(surface.wait(Duration::from_millis(50)).expect("wait"));
    }
    seen
}

/// Maps `target` and waits for `Configured`; returns its config.
pub fn map_and_configure(surface: &mut LayerShellSurface, target: &SurfaceTarget) -> SurfaceConfig {
    surface.map(target).expect("map");
    let events = wait_events(surface, |e| {
        e.iter().any(|e| matches!(e, SurfaceEvent::Configured(_)))
    });
    events
        .into_iter()
        .rev()
        .find_map(|e| match e {
            SurfaceEvent::Configured(c) => Some(c),
            _ => None,
        })
        .expect("a configure")
}

/// A list of `size` with one filled rectangle per entry of `rects` (buffer pixels).
pub fn list(size: BufferSize, rects: &[(f32, f32, f32, f32, Rgba8)]) -> DrawList {
    let mut list = DrawList::new(size);
    for &(x, y, w, h, color) in rects {
        list.push(DrawOp::Rect {
            rect: PxRect::new(x, y, w, h),
            radius: 0.0,
            fill: Some(color),
            stroke: None,
        });
    }
    list
}

pub const RED: Rgba8 = Rgba8::new(255, 0, 0, 255);
pub const BLUE: Rgba8 = Rgba8::new(0, 0, 255, 255);
pub const GREEN: Rgba8 = Rgba8::new(0, 255, 0, 255);

/// What a correct surface shows for `list`: the renderer's full repaint in `B, G, R, A` order.
pub fn expected_pixels(list: &DrawList) -> Vec<u8> {
    let mut renderer = Renderer::new();
    renderer.render_full(list).expect("render");
    let size = list.size();
    let stride = size.width as usize * 4;
    let mut out = vec![0u8; stride * size.height as usize];
    renderer
        .copy_to(
            &mut out,
            stride,
            overlay::PixelOrder::Bgra,
            size.full_rect(),
        )
        .expect("copy");
    out
}

/// Presents `list` with its damage against `previous`, as a host would.
pub fn present(
    surface: &mut LayerShellSurface,
    list: &DrawList,
    previous: Option<&DrawList>,
) -> Damage {
    let damage = list.damage(previous);
    surface.present(list, damage).expect("present");
    damage
}

pub fn scale(units: u32) -> Scale120 {
    Scale120::new(units).expect("scale")
}
