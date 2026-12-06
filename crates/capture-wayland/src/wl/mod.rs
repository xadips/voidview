//! Shared Wayland connection, registry, output, toplevel and capture-session state.
//! Dispatch and socket waits are deadline-bounded.

mod session;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

use capture::{CaptureError, OutputInfo};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_display::WlDisplay;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop,
    event_created_child,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::{
    self, ExtForeignToplevelHandleV1,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::{
    self, ExtForeignToplevelListV1,
};
use wayland_protocols::ext::image_capture_source::v1::client::ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_frame_v1::{
    self, ExtImageCopyCaptureFrameV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_session_v1::{
    self, ExtImageCopyCaptureSessionV1,
};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};

use crate::hyprland_protocol::toplevel_mapping::client::hyprland_toplevel_mapping_manager_v1::HyprlandToplevelMappingManagerV1;
use crate::hyprland_protocol::toplevel_mapping::client::hyprland_toplevel_window_mapping_handle_v1::{
    self, HyprlandToplevelWindowMappingHandleV1,
};
use crate::wl_util::Output as OutputState;
pub(crate) use session::{FrameOutcome, Session, ShmBuffer};

pub(crate) const TOPLEVEL_LIST: &str = "ext_foreign_toplevel_list_v1";
pub(crate) const TOPLEVEL_SOURCES: &str = "ext_foreign_toplevel_image_capture_source_manager_v1";
pub(crate) const OUTPUT_SOURCES: &str = "ext_output_image_capture_source_manager_v1";
pub(crate) const COPY_CAPTURE: &str = "ext_image_copy_capture_manager_v1";
pub(crate) const SHM: &str = "wl_shm";

/// How long waiting for the initial registry enumeration may take.
pub(crate) const REGISTRY_BUDGET: Duration = Duration::from_secs(2);
/// How long connecting may take (the two roundtrips that fill the output table).
pub(crate) const SETUP_BUDGET: Duration = Duration::from_secs(2);
/// Maximum `shm_format` and `dmabuf_format` entries accepted per session (each).
pub(crate) const MAX_SESSION_FORMATS: usize = 64;

pub(crate) fn backend_error(what: impl std::fmt::Display) -> CaptureError {
    CaptureError::Backend(what.to_string())
}

fn dispatch_error(e: DispatchError) -> CaptureError {
    backend_error(crate::wl_util::dispatch_error(e))
}

fn wayland_error(e: WaylandError) -> CaptureError {
    backend_error(crate::wl_util::dispatch_error(e))
}

fn wenum<T: Into<u32>>(value: WEnum<T>) -> u32 {
    match value {
        WEnum::Value(v) => v.into(),
        WEnum::Unknown(raw) => raw,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mapping {
    Unrequested,
    Pending,
    Address(u64),
    Failed,
}

pub(crate) struct Toplevel {
    pub id: u64,
    pub handle: ExtForeignToplevelHandleV1,
    pub identifier: String,
    pub app_id: String,
    pub title: String,
    pub done: bool,
    pub mapping: Mapping,
    mapping_handle: Option<HyprlandToplevelWindowMappingHandleV1>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Constraints {
    pub shm_formats: Vec<u32>,
    pub dmabuf_formats: Vec<u32>,
    pub buffer_size: Option<(u32, u32)>,
}

impl Constraints {
    pub(crate) fn push_shm_format(&mut self, format: u32) -> Result<(), CaptureError> {
        if self.shm_formats.len() >= MAX_SESSION_FORMATS {
            return Err(backend_error("the compositor sent too many shm formats"));
        }
        self.shm_formats.push(format);
        Ok(())
    }

    pub(crate) fn push_dmabuf_format(&mut self, format: u32) -> Result<(), CaptureError> {
        if self.dmabuf_formats.len() >= MAX_SESSION_FORMATS {
            return Err(backend_error("the compositor sent too many dmabuf formats"));
        }
        self.dmabuf_formats.push(format);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FailReason {
    Unknown,
    BufferConstraints,
    Stopped,
    Other(u32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum FrameState {
    #[default]
    Idle,
    Waiting {
        serial: u64,
        transform: u32,
    },
    Ready {
        serial: u64,
        transform: u32,
        at: Instant,
    },
    Failed {
        serial: u64,
        reason: FailReason,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct RegistryGlobal {
    pub name: u32,
    pub interface: String,
    pub version: u32,
}

#[derive(Debug, Default)]
struct SessionState {
    pending: Constraints,
    constraints: Option<Constraints>,
    generation: u32,
    stopped: bool,
    error: Option<CaptureError>,
    frame: FrameState,
}

#[derive(Default)]
pub(crate) struct State {
    pub outputs: Vec<OutputState>,
    pub toplevels: Vec<Toplevel>,
    pub list_finished: bool,
    pub(crate) globals: Vec<RegistryGlobal>,
    pub(crate) registry_ready: bool,
    sessions: HashMap<u32, SessionState>,
    next_key: u32,
    next_toplevel: u64,
    next_frame: u64,
    syncs_done: HashSet<u32>,
    xdg_manager: Option<ZxdgOutputManagerV1>,
}

pub(crate) struct Globals {
    pub shm: Option<WlShm>,
    pub toplevel_list: Option<ExtForeignToplevelListV1>,
    pub toplevel_sources: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    pub output_sources: Option<ExtOutputImageCaptureSourceManagerV1>,
    pub copy_capture: Option<ExtImageCopyCaptureManagerV1>,
    pub mapping: Option<HyprlandToplevelMappingManagerV1>,
}

pub(crate) struct Wl {
    _conn: Connection,
    _registry: WlRegistry,
    display: WlDisplay,
    queue: EventQueue<State>,
    qh: QueueHandle<State>,
    pub state: State,
    pub globals: Globals,
    /// Bound version of each global asked for, `None` when absent.
    pub versions: BTreeMap<String, Option<u32>>,
    next_sync: u32,
    /// The first connection error; everything after it fails with the same message.
    broken: Option<CaptureError>,
}

pub(crate) fn bind_global<I, S, U>(
    registry: &WlRegistry,
    globals: &[RegistryGlobal],
    qh: &QueueHandle<S>,
    versions: RangeInclusive<u32>,
    udata: U,
) -> Option<I>
where
    I: Proxy + 'static,
    S: Dispatch<I, U> + 'static,
    U: Send + Sync + 'static,
{
    let interface = I::interface().name;
    let global = globals.iter().find(|g| g.interface == interface)?;
    if global.version < *versions.start() {
        return None;
    }
    let version = global.version.min(*versions.end());
    Some(registry.bind(global.name, version, qh, udata))
}

fn bind<I>(
    registry: &WlRegistry,
    globals: &[RegistryGlobal],
    qh: &QueueHandle<State>,
    versions: RangeInclusive<u32>,
    bound: &mut BTreeMap<String, Option<u32>>,
) -> Option<I>
where
    I: Proxy + 'static,
    State: Dispatch<I, ()>,
{
    let proxy = bind_global::<I, State, ()>(registry, globals, qh, versions, ());
    bound.insert(
        I::interface().name.to_string(),
        proxy.as_ref().map(Proxy::version),
    );
    proxy
}

/// Dispatches `queue` until `done` holds or `deadline` passes (dispatch pending, flush, then
/// poll the socket); `Ok(false)` on timeout. Reads the socket at least once even when the
/// deadline has already passed.
pub(crate) fn dispatch_until<S>(
    queue: &mut EventQueue<S>,
    state: &mut S,
    deadline: Instant,
    mut done: impl FnMut(&S) -> bool,
) -> Result<bool, CaptureError> {
    let mut last_chance = false;
    loop {
        queue.dispatch_pending(state).map_err(dispatch_error)?;
        if done(state) {
            return Ok(true);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            if last_chance {
                return Ok(false);
            }
            last_chance = true;
        }
        queue.flush().map_err(wayland_error)?;
        crate::wl_util::poll_input(queue, left, None).map_err(backend_error)?;
    }
}

impl Wl {
    pub fn connect() -> Result<Self, CaptureError> {
        let conn = Connection::connect_to_env().map_err(|e| {
            backend_error(format_args!("cannot connect to the Wayland display: {e}"))
        })?;
        Self::from_connection(conn)
    }

    pub fn from_connection(conn: Connection) -> Result<Self, CaptureError> {
        let mut queue = conn.new_event_queue::<State>();
        let qh = queue.handle();
        let display = conn.display();
        let registry = display.get_registry(&qh, ());
        let mut state = State::default();
        let init_token = 1;
        let _callback = display.sync(&qh, init_token);
        if !dispatch_until(
            &mut queue,
            &mut state,
            Instant::now() + REGISTRY_BUDGET,
            |s| s.syncs_done.contains(&init_token),
        )? {
            return Err(CaptureError::Timeout);
        }
        let globals = std::mem::take(&mut state.globals);
        let mut versions = BTreeMap::new();
        let bound = Globals {
            shm: bind(&registry, &globals, &qh, 1..=1, &mut versions),
            toplevel_list: bind(&registry, &globals, &qh, 1..=1, &mut versions),
            toplevel_sources: bind(&registry, &globals, &qh, 1..=1, &mut versions),
            output_sources: bind(&registry, &globals, &qh, 1..=1, &mut versions),
            copy_capture: bind(&registry, &globals, &qh, 1..=1, &mut versions),
            mapping: bind(&registry, &globals, &qh, 1..=1, &mut versions),
        };
        state.xdg_manager = bind(&registry, &globals, &qh, 1..=3, &mut versions);
        state.registry_ready = true;
        for g in &globals {
            if g.interface == "wl_output" {
                state.add_output(&registry, &qh, g.name, g.version);
            }
        }
        let mut wl = Self {
            display,
            _conn: conn,
            _registry: registry,
            queue,
            qh,
            state,
            globals: bound,
            versions,
            next_sync: init_token,
            broken: None,
        };
        let deadline = Instant::now() + SETUP_BUDGET;
        // The first roundtrip delivers the `wl_output` events, which is when `xdg-output`
        // objects are known to exist; the second delivers theirs.
        for _ in 0..2 {
            if !wl.roundtrip(deadline)? {
                return Err(CaptureError::Timeout);
            }
        }
        Ok(wl)
    }

    /// The first connection error, if the connection died.
    pub fn broken(&self) -> Option<&CaptureError> {
        self.broken.as_ref()
    }

    pub fn has_outputs(&self) -> bool {
        !self.state.outputs.is_empty()
    }

    fn fail(&mut self, e: CaptureError) -> CaptureError {
        self.broken.get_or_insert(e).clone()
    }

    /// Dispatches until `done` holds or `deadline` passes; `Ok(false)` on timeout. Reads the
    /// socket at least once even when the deadline has already passed.
    pub fn wait_until(
        &mut self,
        deadline: Instant,
        done: impl FnMut(&State) -> bool,
    ) -> Result<bool, CaptureError> {
        if let Some(e) = &self.broken {
            return Err(e.clone());
        }
        dispatch_until(&mut self.queue, &mut self.state, deadline, done).map_err(|e| self.fail(e))
    }

    /// Processes whatever the compositor already sent (one non-blocking read), without waiting.
    pub fn pump(&mut self) -> Result<(), CaptureError> {
        self.wait_until(Instant::now(), |_| false).map(|_| ())
    }

    /// A roundtrip; `Ok(false)` when `deadline` passed first.
    pub fn roundtrip(&mut self, deadline: Instant) -> Result<bool, CaptureError> {
        self.next_sync += 1;
        let token = self.next_sync;
        let _callback = self.display.sync(&self.qh, token);
        self.wait_until(deadline, |s| s.syncs_done.contains(&token))
    }

    /// Every output the compositor described completely enough to use.
    pub fn outputs_info(&self) -> Vec<OutputInfo> {
        self.state
            .outputs
            .iter()
            .filter_map(OutputState::info)
            .collect()
    }

    pub fn output_proxy(&self, name: &str) -> Option<WlOutput> {
        self.state
            .outputs
            .iter()
            .find(|o| o.capture_name() == name)
            .map(|o| o.proxy.clone())
    }

    /// Two roundtrips and every known handle's first `done`, so the list is complete and
    /// consistent. `Ok(false)` when `deadline` passed first.
    pub fn sync_toplevels(&mut self, deadline: Instant) -> Result<bool, CaptureError> {
        for _ in 0..2 {
            if !self.roundtrip(deadline)? {
                return Ok(false);
            }
        }
        self.wait_until(deadline, |s| s.toplevels.iter().all(|t| t.done))
    }

    /// Asks Hyprland for the window address of toplevel `id` unless it is already known.
    /// `Ok(false)` when no answer arrived before `deadline`; the answer then stays pending.
    pub fn map_toplevel(&mut self, id: u64, deadline: Instant) -> Result<bool, CaptureError> {
        let Some(manager) = self.globals.mapping.clone() else {
            return Ok(true);
        };
        if let Some(t) = self.state.toplevels.iter_mut().find(|t| t.id == id)
            && t.mapping == Mapping::Unrequested
        {
            t.mapping = Mapping::Pending;
            t.mapping_handle = Some(manager.get_window_for_toplevel(&t.handle, &self.qh, id));
        }
        let answered = self.wait_until(deadline, |s| {
            s.toplevels
                .iter()
                .find(|t| t.id == id)
                .is_none_or(|t| t.mapping != Mapping::Pending)
        })?;
        if !answered && let Some(t) = self.state.toplevels.iter_mut().find(|t| t.id == id) {
            // Give up on this toplevel's answer so later lookups do not wait for it again.
            t.mapping = Mapping::Failed;
            if let Some(handle) = t.mapping_handle.take() {
                handle.destroy();
            }
        }
        Ok(answered)
    }
}

impl State {
    fn add_output(
        &mut self,
        registry: &WlRegistry,
        qh: &QueueHandle<State>,
        global: u32,
        version: u32,
    ) {
        let proxy = registry.bind::<WlOutput, _, _>(global, version.clamp(1, 4), qh, global);
        let xdg = self
            .xdg_manager
            .as_ref()
            .map(|m| m.get_xdg_output(&proxy, qh, global));
        self.outputs.push(OutputState::new(global, proxy, xdg));
    }

    fn output_mut(&mut self, global: u32) -> Option<&mut OutputState> {
        self.outputs.iter_mut().find(|o| o.global == global)
    }
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => {
                if !state.registry_ready {
                    state.globals.push(RegistryGlobal {
                        name,
                        interface,
                        version,
                    });
                } else if interface == "wl_output" {
                    state.add_output(registry, qh, name, version);
                }
            }
            wl_registry::Event::GlobalRemove { name } => {
                state.globals.retain(|g| g.name != name);
                if let Some(at) = state.outputs.iter().position(|o| o.global == name) {
                    let gone = state.outputs.remove(at);
                    if let Some(xdg) = gone.xdg {
                        xdg.destroy();
                    }
                    if gone.proxy.version() >= 3 {
                        gone.proxy.release();
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlCallback, u32> for State {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        token: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.syncs_done.insert(*token);
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        global: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.output_mut(*global) else {
            return;
        };
        output.wl_event(event);
    }
}

impl Dispatch<ZxdgOutputV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        global: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.output_mut(*global) else {
            return;
        };
        output.xdg_event(event);
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } => {
                state.next_toplevel += 1;
                state.toplevels.push(Toplevel {
                    id: state.next_toplevel,
                    handle: toplevel,
                    identifier: String::new(),
                    app_id: String::new(),
                    title: String::new(),
                    done: false,
                    mapping: Mapping::Unrequested,
                    mapping_handle: None,
                });
            }
            ext_foreign_toplevel_list_v1::Event::Finished => state.list_finished = true,
            _ => {}
        }
    }

    event_created_child!(State, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_handle_v1::Event::Closed = event {
            if let Some(at) = state.toplevels.iter().position(|t| &t.handle == handle) {
                let gone = state.toplevels.remove(at);
                if let Some(mapping) = gone.mapping_handle {
                    mapping.destroy();
                }
            }
            handle.destroy();
            return;
        }
        let Some(t) = state.toplevels.iter_mut().find(|t| &t.handle == handle) else {
            return;
        };
        match event {
            ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => {
                t.identifier = identifier;
            }
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => t.app_id = app_id,
            ext_foreign_toplevel_handle_v1::Event::Title { title } => t.title = title,
            ext_foreign_toplevel_handle_v1::Event::Done => t.done = true,
            _ => {}
        }
    }
}

impl Dispatch<HyprlandToplevelWindowMappingHandleV1, u64> for State {
    fn event(
        state: &mut Self,
        handle: &HyprlandToplevelWindowMappingHandleV1,
        event: hyprland_toplevel_window_mapping_handle_v1::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some(t) = state.toplevels.iter_mut().find(|t| t.id == *id) {
            t.mapping = match event {
                hyprland_toplevel_window_mapping_handle_v1::Event::WindowAddress {
                    address_hi,
                    address,
                } => Mapping::Address(u64::from(address_hi) << 32 | u64::from(address)),
                hyprland_toplevel_window_mapping_handle_v1::Event::Failed => Mapping::Failed,
            };
            t.mapping_handle = None;
        }
        // One answer per handle; the object is done.
        handle.destroy();
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        key: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(s) = state.sessions.get_mut(key) else {
            return;
        };
        if s.error.is_some() {
            return;
        }
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                s.pending.buffer_size = Some((width, height));
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat { format } => {
                if let Err(e) = s.pending.push_shm_format(wenum(format)) {
                    s.error = Some(e);
                    s.stopped = true;
                }
            }
            ext_image_copy_capture_session_v1::Event::DmabufFormat { format, .. } => {
                if let Err(e) = s.pending.push_dmabuf_format(format) {
                    s.error = Some(e);
                    s.stopped = true;
                }
            }
            ext_image_copy_capture_session_v1::Event::Done => {
                s.constraints = Some(std::mem::take(&mut s.pending));
                s.generation += 1;
            }
            ext_image_copy_capture_session_v1::Event::Stopped => s.stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, (u32, u64)> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        (key, serial): &(u32, u64),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(s) = state.sessions.get_mut(key) else {
            return;
        };
        // Events of a frame that was already given up on (timeout) must not touch the next one.
        let FrameState::Waiting {
            serial: current,
            transform,
        } = s.frame
        else {
            return;
        };
        if current != *serial {
            return;
        }
        match event {
            ext_image_copy_capture_frame_v1::Event::Transform { transform } => {
                s.frame = FrameState::Waiting {
                    serial: current,
                    transform: wenum(transform),
                };
            }
            ext_image_copy_capture_frame_v1::Event::Ready => {
                s.frame = FrameState::Ready {
                    serial: current,
                    transform,
                    at: Instant::now(),
                };
            }
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                use ext_image_copy_capture_frame_v1::FailureReason;
                s.frame = FrameState::Failed {
                    serial: current,
                    reason: match reason {
                        WEnum::Value(FailureReason::Unknown) => FailReason::Unknown,
                        WEnum::Value(FailureReason::BufferConstraints) => {
                            FailReason::BufferConstraints
                        }
                        WEnum::Value(FailureReason::Stopped) => FailReason::Stopped,
                        other => FailReason::Other(wenum(other)),
                    },
                };
            }
            _ => {}
        }
    }
}

delegate_noop!(State: WlShmPool);
delegate_noop!(State: ZxdgOutputManagerV1);
delegate_noop!(State: ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(State: ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ExtImageCaptureSourceV1);
delegate_noop!(State: ExtImageCopyCaptureManagerV1);
delegate_noop!(State: HyprlandToplevelMappingManagerV1);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlBuffer);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_formats_are_capped_at_64_each() {
        let mut c = Constraints::default();
        for i in 0..MAX_SESSION_FORMATS as u32 {
            c.push_shm_format(i).unwrap();
            c.push_dmabuf_format(i).unwrap();
        }
        assert!(matches!(
            c.push_shm_format(999),
            Err(CaptureError::Backend(_))
        ));
        assert!(matches!(
            c.push_dmabuf_format(999),
            Err(CaptureError::Backend(_))
        ));
        assert_eq!(c.shm_formats.len(), MAX_SESSION_FORMATS);
        assert_eq!(c.dmabuf_formats.len(), MAX_SESSION_FORMATS);
    }
}
