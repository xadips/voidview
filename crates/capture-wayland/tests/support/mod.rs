//! A mock compositor for the tests: a `wayland-server` display on its own thread that accepts any
//! number of in-process clients over socket pairs and speaks just enough of `wl_shm`,
//! `wl_compositor`, `wl_output`, `xdg-output`, `ext-foreign-toplevel-list`,
//! `hyprland-toplevel-mapping` and `ext-image-copy-capture` to drive the backend headlessly.
//!
//! Toplevel and output frames carry different test patterns. Frames are written into the client's
//! memfd with `pwrite`. Nothing here touches `$WAYLAND_DISPLAY`.

#![expect(
    dead_code,
    reason = "shared fixture is used by multiple integration test binaries"
)]

use std::collections::VecDeque;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use capture::fake::pattern_rgba;
use rustix::event::{PollFd, PollFlags, Timespec};
use wayland_client::Connection;
use wayland_protocols::ext::foreign_toplevel_list::v1::server::ext_foreign_toplevel_handle_v1::{
    self, ExtForeignToplevelHandleV1,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::server::ext_foreign_toplevel_list_v1::{
    self, ExtForeignToplevelListV1,
};
use wayland_protocols::ext::image_capture_source::v1::server::ext_foreign_toplevel_image_capture_source_manager_v1::{
    self, ExtForeignToplevelImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_capture_source::v1::server::ext_image_capture_source_v1::{
    self, ExtImageCaptureSourceV1,
};
use wayland_protocols::ext::image_capture_source::v1::server::ext_output_image_capture_source_manager_v1::{
    self, ExtOutputImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_frame_v1::{
    self, ExtImageCopyCaptureFrameV1,
};
use wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_manager_v1::{
    self, ExtImageCopyCaptureManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_session_v1::{
    self, ExtImageCopyCaptureSessionV1,
};
use wayland_protocols::xdg::xdg_output::zv1::server::zxdg_output_manager_v1::{
    self, ZxdgOutputManagerV1,
};
use wayland_protocols::xdg::xdg_output::zv1::server::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols::xdg::shell::server::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::server::xdg_toplevel::{self, XdgToplevel};
use wayland_protocols::xdg::shell::server::xdg_wm_base::{self, XdgWmBase};
use wayland_server::backend::ClientData;
use wayland_server::protocol::wl_buffer::{self, WlBuffer};
use wayland_server::protocol::wl_compositor::{self, WlCompositor};
use wayland_server::protocol::wl_output::{self, WlOutput};
use wayland_server::protocol::wl_region::{self, WlRegion};
use wayland_server::protocol::wl_shm::{self, WlShm};
use wayland_server::protocol::wl_shm_pool::{self, WlShmPool};
use wayland_server::protocol::wl_surface::{self, WlSurface};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};

mod hyprland_server {

    pub mod server {
        use wayland_protocols::ext::foreign_toplevel_list::v1::server::*;
        use wayland_protocols_wlr::foreign_toplevel::v1::server::*;
        use wayland_server;

        pub mod __interfaces {
            use wayland_protocols::ext::foreign_toplevel_list::v1::server::__interfaces::*;
            use wayland_protocols_wlr::foreign_toplevel::v1::server::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/hyprland-toplevel-mapping-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_server_code!("protocols/hyprland-toplevel-mapping-v1.xml");
    }
}

use hyprland_server::server::hyprland_toplevel_mapping_manager_v1::{
    self, HyprlandToplevelMappingManagerV1,
};
use hyprland_server::server::hyprland_toplevel_window_mapping_handle_v1::{
    self, HyprlandToplevelWindowMappingHandleV1,
};

pub const IDENTIFIER: &str = "1800000c";
pub const APP_ID: &str = "warframe.x64.exe";
pub const TITLE: &str = "Warframe";
pub const ADDRESS: u64 = 0x55d0_c2a3_b4c0;
pub const OTHER_IDENTIFIER: &str = "18000002";

/// Every `wl_shm` code the mock can encode.
pub const FORMATS_8BIT: [u32; 8] = [
    0, // ARGB8888
    1, // XRGB8888
    fourcc(b"AB24"),
    fourcc(b"XB24"),
    fourcc(b"RA24"),
    fourcc(b"RX24"),
    fourcc(b"BA24"),
    fourcc(b"BX24"),
];
pub const FORMATS_10BIT: [u32; 8] = [
    fourcc(b"AR30"),
    fourcc(b"XR30"),
    fourcc(b"AB30"),
    fourcc(b"XB30"),
    fourcc(b"RA30"),
    fourcc(b"RX30"),
    fourcc(b"BA30"),
    fourcc(b"BX30"),
];

pub const fn fourcc(code: &[u8; 4]) -> u32 {
    code[0] as u32 | (code[1] as u32) << 8 | (code[2] as u32) << 16 | (code[3] as u32) << 24
}

/// The channel order of a format, most significant first, and whether it is 10-bit.
fn channel_order(code: u32) -> Option<([char; 4], bool)> {
    Some(match code {
        0 => (['A', 'R', 'G', 'B'], false),
        1 => (['X', 'R', 'G', 'B'], false),
        c if c == fourcc(b"AB24") => (['A', 'B', 'G', 'R'], false),
        c if c == fourcc(b"XB24") => (['X', 'B', 'G', 'R'], false),
        c if c == fourcc(b"RA24") => (['R', 'G', 'B', 'A'], false),
        c if c == fourcc(b"RX24") => (['R', 'G', 'B', 'X'], false),
        c if c == fourcc(b"BA24") => (['B', 'G', 'R', 'A'], false),
        c if c == fourcc(b"BX24") => (['B', 'G', 'R', 'X'], false),
        c if c == fourcc(b"AR30") => (['A', 'R', 'G', 'B'], true),
        c if c == fourcc(b"XR30") => (['X', 'R', 'G', 'B'], true),
        c if c == fourcc(b"AB30") => (['A', 'B', 'G', 'R'], true),
        c if c == fourcc(b"XB30") => (['X', 'B', 'G', 'R'], true),
        c if c == fourcc(b"RA30") => (['R', 'G', 'B', 'A'], true),
        c if c == fourcc(b"RX30") => (['R', 'G', 'B', 'X'], true),
        c if c == fourcc(b"BA30") => (['B', 'G', 'R', 'A'], true),
        c if c == fourcc(b"BX30") => (['B', 'G', 'R', 'X'], true),
        _ => return None,
    })
}

/// One pixel as the format's four bytes (little-endian word). 8-bit channels are replicated into
/// 10 bits; an X byte holds garbage so that a reader which honours it would show.
pub fn encode(code: u32, rgba: [u8; 4]) -> [u8; 4] {
    let (order, ten) = channel_order(code).expect("format the mock can encode");
    let mut word: u32 = 0;
    for ch in order {
        let (width, value) = match (ch, ten) {
            ('R', false) => (8, u32::from(rgba[0])),
            ('G', false) => (8, u32::from(rgba[1])),
            ('B', false) => (8, u32::from(rgba[2])),
            ('A', false) => (8, u32::from(rgba[3])),
            ('X', false) => (8, 0x5a),
            ('R', true) => (10, u32::from(rgba[0]) << 2 | u32::from(rgba[0]) >> 6),
            ('G', true) => (10, u32::from(rgba[1]) << 2 | u32::from(rgba[1]) >> 6),
            ('B', true) => (10, u32::from(rgba[2]) << 2 | u32::from(rgba[2]) >> 6),
            ('A', true) => (2, u32::from(rgba[3] >> 6)),
            ('X', true) => (2, 2),
            _ => unreachable!(),
        };
        word = word << width | value;
    }
    word.to_le_bytes()
}

/// The game's picture.
pub fn toplevel_pixel(x: u32, y: u32) -> [u8; 4] {
    pattern_rgba(x, y)
}

/// The monitor's picture, different from the game's so a frame says what it captured.
pub fn output_pixel(x: u32, y: u32) -> [u8; 4] {
    let [r, g, b, a] = pattern_rgba(x, y);
    [!r, g, b, a]
}

#[derive(Clone, Debug)]
pub struct OutputSpec {
    pub name: &'static str,
    /// Position in global logical coordinates.
    pub position: (i32, i32),
    /// The current mode in pixels; the output capture buffer has this size.
    pub mode: (u32, u32),
    /// `wl_output.scale`.
    pub wl_scale: i32,
    /// The `xdg-output` logical size.
    pub logical: (u32, u32),
}

#[derive(Clone, Debug)]
pub struct ToplevelSpec {
    pub identifier: &'static str,
    pub app_id: &'static str,
    pub title: &'static str,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub shm: bool,
    pub toplevel_list: bool,
    pub toplevel_sources: bool,
    pub output_sources: bool,
    pub copy_capture: bool,
    pub mapping: bool,
    pub xdg_output: bool,
    pub desktop: bool,
    pub formats: Vec<u32>,
    pub dmabuf_formats: Vec<u32>,
    pub outputs: Vec<OutputSpec>,
    pub toplevels: Vec<ToplevelSpec>,
    /// The game's toplevel buffer size.
    pub toplevel_size: (u32, u32),
    /// The Warframe handle never sends `done`.
    pub stall_toplevel_done: bool,
    /// The mapping manager never answers.
    pub stall_mapping: bool,
    /// New sessions are stopped at once, as for a window that cannot be shared.
    pub stop_sessions: bool,
    /// Sessions never send their buffer constraints (a permission prompt nobody answers).
    pub stall_constraints: bool,
    /// Frame requests are never answered.
    pub stall_frames: bool,
    /// Every frame is black, as under a denied permission.
    pub black_frames: bool,
    /// `wl_output.transform` reported for toplevel frames.
    pub frame_transform: u32,
    /// Resizes announce their new constraints after failing a frame (Hyprland's behaviour).
    pub announce_on_fail: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            shm: true,
            toplevel_list: true,
            toplevel_sources: true,
            output_sources: true,
            copy_capture: true,
            mapping: true,
            xdg_output: true,
            desktop: true,
            formats: vec![0, 1],
            dmabuf_formats: vec![],
            outputs: vec![
                OutputSpec {
                    name: "DP-1",
                    position: (0, 0),
                    mode: (320, 200),
                    wl_scale: 1,
                    logical: (320, 200),
                },
                OutputSpec {
                    name: "DP-2",
                    position: (320, 0),
                    mode: (480, 300),
                    wl_scale: 2,
                    logical: (240, 150),
                },
            ],
            toplevels: vec![
                ToplevelSpec {
                    identifier: OTHER_IDENTIFIER,
                    app_id: "kitty",
                    title: "~",
                },
                ToplevelSpec {
                    identifier: IDENTIFIER,
                    app_id: APP_ID,
                    title: TITLE,
                },
            ],
            toplevel_size: (64, 48),
            stall_toplevel_done: false,
            stall_mapping: false,
            stop_sessions: false,
            stall_constraints: false,
            stall_frames: false,
            black_frames: false,
            frame_transform: 0,
            announce_on_fail: true,
        }
    }
}

/// What a toplevel frame request does, consumed in order; the default is a good frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameScript {
    Ok,
    FailStopped,
    FailUnknown,
    /// Stops the session instead of answering.
    StopSession,
    /// No answer.
    Stall,
}

enum Command {
    NewClient(UnixStream),
    /// A new toplevel buffer size; with `announce_on_fail` the constraints follow the first
    /// frame that fails for it.
    Resize(u32, u32),
    /// Sends the current constraints to every toplevel session now.
    Announce,
    StopSessions,
    Script(Vec<FrameScript>),
    CloseToplevel(&'static str),
    RemoveOutputs,
    /// Changes the configuration on the fly.
    Reconfigure(Box<dyn FnOnce(&mut Config) + Send>),
    /// Answered once everything before it ran and was flushed to the sockets.
    Barrier(Sender<()>),
}

#[derive(Default)]
pub struct Stats {
    pub sessions_created: AtomicU32,
    pub sessions_destroyed: AtomicU32,
    pub pools_created: AtomicU32,
    pub buffers_created: AtomicU32,
    pub capture_requests: AtomicU32,
    pub frames_ok: AtomicU32,
    pub toplevel_sessions: AtomicU32,
    pub output_sessions: AtomicU32,
    pub output_sources_created: AtomicU32,
    /// Buffers xdg toplevels committed after their configure.
    pub xdg_buffers: AtomicU32,
    /// Size of the last such buffer, `width << 32 | height`.
    pub xdg_buffer_size: std::sync::atomic::AtomicU64,
    /// RGBA of its pixel (7, 5), packed big-endian.
    pub xdg_sample: AtomicU32,
}

impl Stats {
    pub fn get(counter: &AtomicU32) -> u32 {
        counter.load(Ordering::SeqCst)
    }
}

pub struct MockCompositor {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    tx: Sender<Command>,
    pub stats: Arc<Stats>,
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
    /// A new client connection to the compositor.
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

    /// Sends `command` and returns once the compositor ran it and flushed its events, so a
    /// client that reads its socket next sees them.
    fn send(&self, command: Command) {
        let (ack, acked) = mpsc::channel();
        self.tx.send(command).expect("mock thread alive");
        self.tx
            .send(Command::Barrier(ack))
            .expect("mock thread alive");
        acked
            .recv_timeout(Duration::from_secs(60))
            .expect("the mock compositor answers");
    }

    /// Waits until the compositor flushed everything it owes its clients.
    pub fn sync(&self) {
        let (ack, acked) = mpsc::channel();
        self.tx
            .send(Command::Barrier(ack))
            .expect("mock thread alive");
        acked
            .recv_timeout(Duration::from_secs(60))
            .expect("the mock compositor answers");
    }

    pub fn resize_toplevel(&self, width: u32, height: u32) {
        self.send(Command::Resize(width, height));
    }

    pub fn announce(&self) {
        self.send(Command::Announce);
    }

    pub fn stop_sessions(&self) {
        self.send(Command::StopSessions);
    }

    pub fn script(&self, script: impl IntoIterator<Item = FrameScript>) {
        self.send(Command::Script(script.into_iter().collect()));
    }

    pub fn close_toplevel(&self, identifier: &'static str) {
        self.send(Command::CloseToplevel(identifier));
    }

    pub fn remove_outputs(&self) {
        self.send(Command::RemoveOutputs);
    }

    pub fn reconfigure(&self, change: impl FnOnce(&mut Config) + Send + 'static) {
        self.send(Command::Reconfigure(Box::new(change)));
    }

    /// Waits until `condition` holds on the counters, up to `timeout`.
    pub fn wait_for(&self, timeout: Duration, condition: impl Fn(&Stats) -> bool) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            if condition(&self.stats) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        condition(&self.stats)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceKind {
    Toplevel,
    Output,
}

#[derive(Clone, Debug)]
struct Source {
    kind: SourceKind,
    /// The toplevel's identifier or the output's index.
    identifier: String,
    output: usize,
}

struct BufferInfo {
    file: Arc<File>,
    offset: i32,
    width: i32,
    height: i32,
    stride: i32,
    format: u32,
}

impl BufferInfo {
    /// Decodes a surface buffer (XRGB8888 or ARGB8888) into RGBA.
    fn read_rgba(&self, x: u32, y: u32) -> [u8; 4] {
        let mut px = [0u8; 4];
        let at = self.offset as u64 + u64::from(y) * self.stride as u64 + u64::from(x) * 4;
        self.file.read_exact_at(&mut px, at).expect("read buffer");
        [px[2], px[1], px[0], 255]
    }
}

struct FrameData {
    source: Source,
    buffer: Option<WlBuffer>,
}

#[derive(Default)]
struct SurfaceData {
    pending: Option<Option<WlBuffer>>,
    xdg: Option<XdgSurface>,
}

struct XdgSurfaceData {
    toplevel: Option<XdgToplevel>,
    configured: bool,
    acked: bool,
}

struct Server {
    config: Config,
    toplevel_size: (u32, u32),
    announce_pending: bool,
    script: VecDeque<FrameScript>,
    sessions: Vec<(ExtImageCopyCaptureSessionV1, Source)>,
    handles: Vec<(ExtForeignToplevelHandleV1, String)>,
    output_globals: Vec<wayland_server::backend::GlobalId>,
    stats: Arc<Stats>,
}

struct NoData;
impl ClientData for NoData {}

/// Starts the mock compositor.
pub fn start(config: Config) -> MockCompositor {
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(Stats::default());
    let (stop2, stats2) = (stop.clone(), stats.clone());
    let thread = std::thread::Builder::new()
        .name("mock-compositor".into())
        .spawn(move || run(config, rx, stop2, stats2))
        .expect("spawn mock");
    MockCompositor {
        stop,
        thread: Some(thread),
        tx,
        stats,
    }
}

fn run(config: Config, rx: Receiver<Command>, stop: Arc<AtomicBool>, stats: Arc<Stats>) {
    let mut display = Display::<Server>::new().expect("display");
    let mut dh = display.handle();
    if config.shm {
        dh.create_global::<Server, WlShm, ()>(1, ());
    }
    if config.toplevel_list {
        dh.create_global::<Server, ExtForeignToplevelListV1, ()>(1, ());
    }
    if config.toplevel_sources {
        dh.create_global::<Server, ExtForeignToplevelImageCaptureSourceManagerV1, ()>(1, ());
    }
    if config.output_sources {
        dh.create_global::<Server, ExtOutputImageCaptureSourceManagerV1, ()>(1, ());
    }
    if config.copy_capture {
        dh.create_global::<Server, ExtImageCopyCaptureManagerV1, ()>(1, ());
    }
    if config.mapping {
        dh.create_global::<Server, HyprlandToplevelMappingManagerV1, ()>(1, ());
    }
    if config.xdg_output {
        dh.create_global::<Server, ZxdgOutputManagerV1, ()>(3, ());
    }
    if config.desktop {
        dh.create_global::<Server, WlCompositor, ()>(4, ());
        dh.create_global::<Server, XdgWmBase, ()>(2, ());
    }
    let mut output_globals = Vec::new();
    for index in 0..config.outputs.len() {
        output_globals.push(dh.create_global::<Server, WlOutput, usize>(4, index));
    }
    let mut state = Server {
        toplevel_size: config.toplevel_size,
        config,
        announce_pending: false,
        script: VecDeque::new(),
        sessions: Vec::new(),
        handles: Vec::new(),
        output_globals,
        stats,
    };
    while !stop.load(Ordering::SeqCst) {
        let mut acks = Vec::new();
        while let Ok(command) = rx.try_recv() {
            match command {
                Command::Barrier(ack) => acks.push(ack),
                other => state.command(&mut dh, other),
            }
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
            Command::Resize(w, h) => {
                self.toplevel_size = (w, h);
                self.announce_pending = self.config.announce_on_fail;
            }
            Command::Announce => self.announce(),
            Command::StopSessions => {
                for (session, _) in self.sessions.iter().filter(|(s, _)| s.is_alive()) {
                    session.stopped();
                }
            }
            Command::Script(script) => self.script.extend(script),
            Command::CloseToplevel(identifier) => {
                for (handle, id) in self.handles.iter().filter(|(h, _)| h.is_alive()) {
                    if id == identifier {
                        handle.closed();
                    }
                }
                for (session, source) in self.sessions.iter().filter(|(s, _)| s.is_alive()) {
                    if source.kind == SourceKind::Toplevel && source.identifier == identifier {
                        session.stopped();
                    }
                }
            }
            Command::RemoveOutputs => {
                for id in self.output_globals.drain(..) {
                    dh.remove_global::<Server>(id);
                }
            }
            Command::Reconfigure(change) => change(&mut self.config),
            Command::Barrier(_) => {}
        }
    }

    fn buffer_size(&self, source: &Source) -> (u32, u32) {
        match source.kind {
            SourceKind::Toplevel => self.toplevel_size,
            SourceKind::Output => self.config.outputs[source.output].mode,
        }
    }

    fn send_constraints(&self, session: &ExtImageCopyCaptureSessionV1, source: &Source) {
        for code in &self.config.formats {
            session.shm_format(wl_shm::Format::try_from(*code).expect("known wl_shm format"));
        }
        for code in &self.config.dmabuf_formats {
            session.dmabuf_format(*code, vec![]);
        }
        let (w, h) = self.buffer_size(source);
        session.buffer_size(w, h);
        session.done();
    }

    fn announce(&self) {
        for (session, source) in self.sessions.iter().filter(|(s, _)| s.is_alive()) {
            if source.kind == SourceKind::Toplevel {
                self.send_constraints(session, source);
            }
        }
    }

    fn pixel(&self, source: &Source, x: u32, y: u32) -> [u8; 4] {
        match source.kind {
            SourceKind::Toplevel => toplevel_pixel(x, y),
            SourceKind::Output => output_pixel(x, y),
        }
    }

    fn capture(
        &mut self,
        frame: &ExtImageCopyCaptureFrameV1,
        source: &Source,
        buffer: Option<WlBuffer>,
    ) {
        use ext_image_copy_capture_frame_v1::FailureReason;
        self.stats.capture_requests.fetch_add(1, Ordering::SeqCst);
        if self.config.stall_frames {
            return;
        }
        if source.kind == SourceKind::Toplevel {
            match self.script.pop_front().unwrap_or(FrameScript::Ok) {
                FrameScript::Ok => {}
                FrameScript::FailStopped => {
                    frame.failed(FailureReason::Stopped);
                    return;
                }
                FrameScript::FailUnknown => {
                    frame.failed(FailureReason::Unknown);
                    return;
                }
                FrameScript::StopSession => {
                    for (session, s) in self.sessions.iter().filter(|(s, _)| s.is_alive()) {
                        if s.kind == SourceKind::Toplevel && s.identifier == source.identifier {
                            session.stopped();
                        }
                    }
                    return;
                }
                FrameScript::Stall => return,
            }
        }
        let Some(info) = buffer.as_ref().and_then(|b| b.data::<BufferInfo>()) else {
            frame.failed(FailureReason::Unknown);
            return;
        };
        let size = self.buffer_size(source);
        let offered = self.config.formats.contains(&info.format);
        if (info.width as u32, info.height as u32) != size || !offered {
            frame.failed(FailureReason::BufferConstraints);
            if self.announce_pending && source.kind == SourceKind::Toplevel {
                self.announce_pending = false;
                self.announce();
            }
            return;
        }
        let black = self.config.black_frames;
        let mut bytes = vec![0u8; (info.stride * info.height) as usize];
        for y in 0..size.1 {
            let row = (y * info.stride as u32) as usize;
            for x in 0..size.0 {
                let rgba = if black {
                    [0, 0, 0, 255]
                } else {
                    self.pixel(source, x, y)
                };
                let at = row + x as usize * 4;
                bytes[at..at + 4].copy_from_slice(&encode(info.format, rgba));
            }
        }
        info.file
            .write_all_at(&bytes, info.offset as u64)
            .expect("write frame");
        let raw = if source.kind == SourceKind::Toplevel {
            self.config.frame_transform
        } else {
            0
        };
        frame.transform(wl_output::Transform::try_from(raw).expect("transform"));
        frame.damage(0, 0, info.width, info.height);
        frame.presentation_time(0, 1, 0);
        frame.ready();
        self.stats.frames_ok.fetch_add(1, Ordering::SeqCst);
    }
}

macro_rules! global_init {
    ($iface:ty) => {
        impl GlobalDispatch<$iface, ()> for Server {
            fn bind(
                _: &mut Self,
                _: &DisplayHandle,
                _: &Client,
                resource: New<$iface>,
                _: &(),
                init: &mut DataInit<'_, Self>,
            ) {
                init.init(resource, ());
            }
        }
    };
}

macro_rules! ignore_requests {
    ($iface:ty, $udata:ty, $request:ty) => {
        impl Dispatch<$iface, $udata> for Server {
            fn request(
                _: &mut Self,
                _: &Client,
                _: &$iface,
                _: $request,
                _: &$udata,
                _: &DisplayHandle,
                _: &mut DataInit<'_, Self>,
            ) {
            }
        }
    };
}

global_init!(WlCompositor);
global_init!(XdgWmBase);
global_init!(HyprlandToplevelMappingManagerV1);
global_init!(ExtForeignToplevelImageCaptureSourceManagerV1);
global_init!(ExtOutputImageCaptureSourceManagerV1);
global_init!(ExtImageCopyCaptureManagerV1);
global_init!(ZxdgOutputManagerV1);
ignore_requests!(WlBuffer, BufferInfo, wl_buffer::Request);
ignore_requests!(WlRegion, (), wl_region::Request);
ignore_requests!(XdgToplevel, (), xdg_toplevel::Request);
ignore_requests!(WlOutput, usize, wl_output::Request);
ignore_requests!(ZxdgOutputV1, usize, zxdg_output_v1::Request);
ignore_requests!(
    ExtForeignToplevelListV1,
    (),
    ext_foreign_toplevel_list_v1::Request
);
ignore_requests!(
    ExtForeignToplevelHandleV1,
    String,
    ext_foreign_toplevel_handle_v1::Request
);
ignore_requests!(
    HyprlandToplevelWindowMappingHandleV1,
    (),
    hyprland_toplevel_window_mapping_handle_v1::Request
);
ignore_requests!(
    ExtImageCaptureSourceV1,
    Source,
    ext_image_capture_source_v1::Request
);

impl GlobalDispatch<WlShm, ()> for Server {
    fn bind(
        state: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<WlShm>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let shm = init.init(resource, ());
        for code in &state.config.formats {
            shm.format(wl_shm::Format::try_from(*code).expect("known wl_shm format"));
        }
    }
}

impl Dispatch<WlShm, ()> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &WlShm,
        request: wl_shm::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm::Request::CreatePool { id, fd, .. } = request {
            state.stats.pools_created.fetch_add(1, Ordering::SeqCst);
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
            offset,
            width,
            height,
            stride,
            format,
        } = request
        {
            state.stats.buffers_created.fetch_add(1, Ordering::SeqCst);
            let format = match format {
                WEnum::Value(f) => f as u32,
                WEnum::Unknown(raw) => raw,
            };
            init.init(
                id,
                BufferInfo {
                    file: file.clone(),
                    offset,
                    width,
                    height,
                    stride,
                    format,
                },
            );
        }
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
        let spec = &state.config.outputs[*index];
        let output = init.init(resource, *index);
        output.geometry(
            spec.position.0,
            spec.position.1,
            0,
            0,
            wl_output::Subpixel::Unknown,
            "mock".into(),
            "mock".into(),
            wl_output::Transform::Normal,
        );
        output.mode(
            wl_output::Mode::Current | wl_output::Mode::Preferred,
            spec.mode.0 as i32,
            spec.mode.1 as i32,
            60_000,
        );
        output.scale(spec.wl_scale);
        if output.version() >= 4 {
            output.name(spec.name.into());
        }
        output.done();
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
            let spec = &state.config.outputs[index];
            let xdg = init.init(id, index);
            xdg.logical_position(spec.position.0, spec.position.1);
            xdg.logical_size(spec.logical.0 as i32, spec.logical.1 as i32);
            if xdg.version() >= 2 {
                xdg.name(spec.name.into());
            }
            if xdg.version() < 3 {
                xdg.done();
            }
            output.done();
        }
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
                init.init(id, Mutex::new(SurfaceData::default()));
            }
            wl_compositor::Request::CreateRegion { id } => {
                init.init(id, ());
            }
            _ => {}
        }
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
        _: &mut DataInit<'_, Self>,
    ) {
        let mut data = data.lock().expect("surface lock");
        match request {
            wl_surface::Request::Attach { buffer, .. } => data.pending = Some(buffer),
            wl_surface::Request::Commit if data.xdg.is_some() => {
                let xdg = data.xdg.clone().expect("checked");
                let xdg_data = xdg.data::<Mutex<XdgSurfaceData>>().expect("xdg data");
                let mut x = xdg_data.lock().expect("xdg lock");
                if let Some(buffer) = data.pending.take() {
                    if buffer.is_some() && !x.acked {
                        surface.post_error(0u32, "buffer committed before ack_configure");
                        return;
                    }
                    if let Some(info) = buffer.as_ref().and_then(|b| b.data::<BufferInfo>()) {
                        let [r, g, b, a] = info.read_rgba(7, 5);
                        state
                            .stats
                            .xdg_sample
                            .store(u32::from_be_bytes([r, g, b, a]), Ordering::SeqCst);
                        state.stats.xdg_buffer_size.store(
                            (info.width as u64) << 32 | info.height as u64,
                            Ordering::SeqCst,
                        );
                        state.stats.xdg_buffers.fetch_add(1, Ordering::SeqCst);
                    }
                }
                if !x.configured {
                    x.configured = true;
                    if let Some(toplevel) = &x.toplevel {
                        // Fullscreen on the first output: its logical size.
                        let (w, h) = state.config.outputs[0].logical;
                        toplevel.configure(w as i32, h as i32, 2u32.to_le_bytes().to_vec());
                    }
                    xdg.configure(9);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<XdgWmBase, ()> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &XdgWmBase,
        request: xdg_wm_base::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let xdg_wm_base::Request::GetXdgSurface { id, surface } = request {
            let xdg = init.init(
                id,
                Mutex::new(XdgSurfaceData {
                    toplevel: None,
                    configured: false,
                    acked: false,
                }),
            );
            if let Some(data) = surface.data::<Mutex<SurfaceData>>() {
                data.lock().expect("surface lock").xdg = Some(xdg);
            }
        }
    }
}

impl Dispatch<XdgSurface, Mutex<XdgSurfaceData>> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &XdgSurface,
        request: xdg_surface::Request,
        data: &Mutex<XdgSurfaceData>,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        match request {
            xdg_surface::Request::GetToplevel { id } => {
                let toplevel = init.init(id, ());
                data.lock().expect("xdg lock").toplevel = Some(toplevel);
            }
            xdg_surface::Request::AckConfigure { serial } => {
                data.lock().expect("xdg lock").acked = serial == 9;
            }
            _ => {}
        }
    }
}

impl GlobalDispatch<ExtForeignToplevelListV1, ()> for Server {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<ExtForeignToplevelListV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let list = init.init(resource, ());
        for spec in state.config.toplevels.clone() {
            let handle = client
                .create_resource::<ExtForeignToplevelHandleV1, String, Server>(
                    dh,
                    list.version(),
                    spec.identifier.to_string(),
                )
                .expect("handle");
            list.toplevel(&handle);
            handle.identifier(spec.identifier.into());
            handle.app_id(spec.app_id.into());
            handle.title(spec.title.into());
            if !(state.config.stall_toplevel_done && spec.identifier == IDENTIFIER) {
                handle.done();
            }
            state.handles.push((handle, spec.identifier.to_string()));
        }
    }
}

impl Dispatch<HyprlandToplevelMappingManagerV1, ()> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &HyprlandToplevelMappingManagerV1,
        request: hyprland_toplevel_mapping_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        match request {
            hyprland_toplevel_mapping_manager_v1::Request::GetWindowForToplevel {
                handle, ..
            } => {
                let handle = init.init(handle, ());
                if !state.config.stall_mapping {
                    handle.window_address((ADDRESS >> 32) as u32, ADDRESS as u32);
                }
            }
            hyprland_toplevel_mapping_manager_v1::Request::GetWindowForToplevelWlr {
                handle,
                ..
            } => {
                init.init(handle, ()).failed();
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ExtForeignToplevelImageCaptureSourceManagerV1,
        request: ext_foreign_toplevel_image_capture_source_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let ext_foreign_toplevel_image_capture_source_manager_v1::Request::CreateSource {
            source,
            toplevel_handle,
        } = request
        {
            let identifier = toplevel_handle
                .data::<String>()
                .cloned()
                .unwrap_or_default();
            init.init(
                source,
                Source {
                    kind: SourceKind::Toplevel,
                    identifier,
                    output: 0,
                },
            );
        }
    }
}

impl Dispatch<ExtOutputImageCaptureSourceManagerV1, ()> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ExtOutputImageCaptureSourceManagerV1,
        request: ext_output_image_capture_source_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let ext_output_image_capture_source_manager_v1::Request::CreateSource {
            source,
            output,
        } = request
        {
            state
                .stats
                .output_sources_created
                .fetch_add(1, Ordering::SeqCst);
            let index = output.data::<usize>().copied().unwrap_or(0);
            init.init(
                source,
                Source {
                    kind: SourceKind::Output,
                    identifier: String::new(),
                    output: index,
                },
            );
        }
    }
}

impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ExtImageCopyCaptureManagerV1,
        request: ext_image_copy_capture_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let ext_image_copy_capture_manager_v1::Request::CreateSession {
            session, source, ..
        } = request
        {
            let source = source.data::<Source>().expect("source data").clone();
            let session = init.init(session, source.clone());
            state.stats.sessions_created.fetch_add(1, Ordering::SeqCst);
            match source.kind {
                SourceKind::Toplevel => &state.stats.toplevel_sessions,
                SourceKind::Output => &state.stats.output_sessions,
            }
            .fetch_add(1, Ordering::SeqCst);
            state.sessions.push((session.clone(), source.clone()));
            if state.config.stop_sessions {
                session.stopped();
                return;
            }
            if !state.config.stall_constraints {
                state.send_constraints(&session, &source);
            }
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, Source> for Server {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ExtImageCopyCaptureSessionV1,
        request: ext_image_copy_capture_session_v1::Request,
        source: &Source,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let ext_image_copy_capture_session_v1::Request::CreateFrame { frame } = request {
            init.init(
                frame,
                Mutex::new(FrameData {
                    source: source.clone(),
                    buffer: None,
                }),
            );
        }
    }

    fn destroyed(
        state: &mut Self,
        _: wayland_server::backend::ClientId,
        _: &ExtImageCopyCaptureSessionV1,
        _: &Source,
    ) {
        state
            .stats
            .sessions_destroyed
            .fetch_add(1, Ordering::SeqCst);
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, Mutex<FrameData>> for Server {
    fn request(
        state: &mut Self,
        _: &Client,
        frame: &ExtImageCopyCaptureFrameV1,
        request: ext_image_copy_capture_frame_v1::Request,
        data: &Mutex<FrameData>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match request {
            ext_image_copy_capture_frame_v1::Request::AttachBuffer { buffer } => {
                data.lock().expect("frame data").buffer = Some(buffer);
            }
            ext_image_copy_capture_frame_v1::Request::Capture => {
                let (source, buffer) = {
                    let d = data.lock().expect("frame data");
                    (d.source.clone(), d.buffer.clone())
                };
                state.capture(frame, &source, buffer);
            }
            _ => {}
        }
    }
}

use capture::{
    BufferRect, Frame, GameWindow, LogicalRect, OutputInfo, Scale120, WindowHandle as Handle,
};
use capture_wayland::{ImageCopyCapture, WaylandWindowSource};

/// The bound on every wait in the tests.
pub const T: Duration = Duration::from_secs(60);

pub fn output_info(name: &str, rect: LogicalRect, scale: Scale120) -> OutputInfo {
    OutputInfo {
        name: name.into(),
        logical_rect: rect,
        scale,
    }
}

/// The default mock's first output.
pub fn dp1() -> OutputInfo {
    output_info("DP-1", LogicalRect::new(0, 0, 320, 200), Scale120::ONE)
}

/// The default mock's second output: 2x, 240x150 logical.
pub fn dp2() -> OutputInfo {
    output_info(
        "DP-2",
        LogicalRect::new(320, 0, 240, 150),
        Scale120::new(240).expect("scale"),
    )
}

/// The game's window with `rect` on `output`.
pub fn window(identifier: &str, rect: LogicalRect, output: OutputInfo) -> GameWindow {
    GameWindow {
        handle: Handle::ForeignToplevel {
            identifier: identifier.into(),
            hyprland_address: Some(ADDRESS),
        },
        app_id: APP_ID.into(),
        title: TITLE.into(),
        pid: Some(4242),
        logical_rect: rect,
        output,
        fullscreen: false,
    }
}

/// A 64x48 window on DP-1, the size of the default mock's toplevel buffer.
pub fn default_window() -> GameWindow {
    window(IDENTIFIER, LogicalRect::new(10, 10, 64, 48), dp1())
}

pub fn backend(mock: &MockCompositor) -> ImageCopyCapture {
    ImageCopyCapture::from_connection(mock.connection()).expect("backend connects")
}

pub fn source(mock: &MockCompositor) -> WaylandWindowSource {
    WaylandWindowSource::from_connection(mock.connection()).expect("source connects")
}

/// Checks every pixel of `rect` in `frame` through `Frame::rgba8` against `expect`.
pub fn assert_pixels(frame: &Frame, rect: BufferRect, expect: fn(u32, u32) -> [u8; 4]) {
    let mut out = Vec::new();
    let size = frame.rgba8(rect, &mut out).expect("rgba8");
    assert_eq!((size.width, size.height), (rect.width, rect.height));
    for y in 0..rect.height {
        for x in 0..rect.width {
            let at = ((y * rect.width + x) * 4) as usize;
            let got = [out[at], out[at + 1], out[at + 2], out[at + 3]];
            let want = expect(rect.x + x, rect.y + y);
            assert_eq!(
                got,
                want,
                "pixel ({}, {}) of a {:?} frame",
                rect.x + x,
                rect.y + y,
                frame.layout()
            );
        }
    }
}
