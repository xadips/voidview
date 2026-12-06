//! Wayland globals, outputs and mapped layer-surface state. Mapping generations reject events from
//! torn-down surfaces.

use std::collections::{BTreeMap, HashSet, VecDeque};

use capture::{LogicalRect, Scale120};
use overlay::{SurfaceConfig, SurfaceEvent};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, ZwlrLayerSurfaceV1,
};

use crate::shm::Pool;

/// The newest `wl_output` version used (`name` arrived in 4).
const OUTPUT_VERSION: u32 = 4;
const MAX_REGISTRY_WORK: usize = 4096;
const MAX_OUTPUTS: usize = 256;

pub(crate) struct Globals {
    pub compositor: WlCompositor,
    pub shm: WlShm,
    pub layer_shell: ZwlrLayerShellV1,
    pub viewporter: Option<WpViewporter>,
    pub fractional: Option<WpFractionalScaleManagerV1>,
    pub xdg_output: Option<ZxdgOutputManagerV1>,
}

use capture_wayland::wl_util::Output;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CallbackKind {
    /// A `wl_surface.frame` of this mapping.
    Frame(u64, u64),
    /// The round trip after a configure, so a `preferred_scale` sent with it is known before the
    /// surface reports itself configured.
    Settle(u64),
    Sync(u64),
}

/// What the last commit sent: double-buffered state that changes only with a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Committed {
    pub logical: (u32, u32),
    pub scale: Scale120,
}

pub(crate) struct Mapping {
    pub generation: u64,
    pub output_global: u32,
    pub output_name: String,
    pub target: LogicalRect,
    pub surface: WlSurface,
    pub layer: ZwlrLayerSurfaceV1,
    pub viewport: Option<WpViewport>,
    pub fractional: Option<WpFractionalScaleV1>,
    /// The size of the latest configure, in logical pixels (0 where the compositor left it to us).
    configured: Option<(u32, u32)>,
    /// The serial of the newest configure.
    latest_serial: Option<u32>,
    /// The serial to acknowledge in the commit of the next buffer: the newest configure that was
    /// reported through `Configured`, so a buffer is never acked for a size the host has not seen.
    pub pending_ack: Option<u32>,
    settling: bool,
    announced: Option<SurfaceConfig>,
    preferred_scale: Option<u32>,
    closed: bool,
    pub pool: Option<Pool>,
    pub committed: Option<Committed>,
}

pub(crate) struct State {
    pub globals: Option<Globals>,
    pub registry_globals: BTreeMap<u32, (String, u32, usize)>,
    pub registry_limit: bool,
    registry_work: usize,
    pub outputs: Vec<Output>,
    pub map: Option<Mapping>,
    pub events: VecDeque<SurfaceEvent>,
    pub next_generation: u64,
    pub next_buffer: u64,
    next_sync: u64,
    pub syncs_done: HashSet<u64>,
    pub watched_frame: Option<u64>,
    pub watched_frame_done: Option<std::time::Instant>,
}

impl State {
    pub(crate) fn new() -> Self {
        Self {
            globals: None,
            registry_globals: BTreeMap::new(),
            registry_limit: false,
            registry_work: 0,
            outputs: Vec::new(),
            map: None,
            events: VecDeque::new(),
            next_generation: 1,
            next_buffer: 1,
            next_sync: 1,
            syncs_done: HashSet::new(),
            watched_frame: None,
            watched_frame_done: None,
        }
    }

    pub(crate) fn next_sync(&mut self) -> u64 {
        let token = self.next_sync;
        self.next_sync += 1;
        token
    }

    pub(crate) fn add_output(
        &mut self,
        registry: &WlRegistry,
        qh: &QueueHandle<Self>,
        global: u32,
        version: u32,
    ) {
        if self.outputs.iter().any(|output| output.global == global) {
            return;
        }
        if self.outputs.len() >= MAX_OUTPUTS {
            self.registry_limit = true;
            return;
        }
        let proxy =
            registry.bind::<WlOutput, _, _>(global, version.min(OUTPUT_VERSION), qh, global);
        let xdg = self
            .globals
            .as_ref()
            .and_then(|globals| globals.xdg_output.as_ref())
            .map(|manager| manager.get_xdg_output(&proxy, qh, global));
        self.outputs.push(Output::new(global, proxy, xdg));
    }

    fn remove_output(&mut self, global: u32) {
        let Some(index) = self.outputs.iter().position(|o| o.global == global) else {
            return;
        };
        let output = self.outputs.remove(index);
        if let Some(xdg) = output.xdg {
            xdg.destroy();
        }
        if output.proxy.version() >= 3 {
            output.proxy.release();
        }
        if self.map.as_ref().is_some_and(|m| m.output_global == global) {
            self.events.push_back(SurfaceEvent::OutputGone);
        }
    }

    /// The live mapping with this generation.
    fn mapping(&mut self, generation: u64) -> Option<&mut Mapping> {
        self.map
            .as_mut()
            .filter(|m| m.generation == generation && !m.closed)
    }

    pub(crate) fn output_named(&self, name: &str) -> Option<&Output> {
        self.outputs.iter().find(|o| o.name() == Some(name))
    }

    /// The configuration the surface would report now, `None` before the first configure.
    fn current_config(&self) -> Option<SurfaceConfig> {
        let map = self.map.as_ref()?;
        let (w, h) = map.configured?;
        let output = self
            .outputs
            .iter()
            .find(|o| o.global == map.output_global)?;
        let (width, height) = if w > 0 && h > 0 {
            (w, h)
        } else if let Some(r) = output.logical() {
            (r.width, r.height)
        } else {
            (map.target.width, map.target.height)
        };
        let (x, y) = output.xdg_position.unwrap_or((map.target.x, map.target.y));
        // The fractional scale applies only while the viewport can map it back to the logical
        // size; without a `preferred_scale` yet the output's integer scale stands in.
        let scale = map
            .fractional
            .as_ref()
            .and(map.preferred_scale)
            .and_then(Scale120::new)
            .or_else(|| {
                Scale120::new(u32::try_from(output.scale.max(1)).ok()?.checked_mul(120)?)
            })?;
        Some(SurfaceConfig {
            output: map.output_name.clone(),
            logical: LogicalRect::new(x, y, width, height),
            scale,
        })
    }

    fn announce(&mut self) {
        let Some(config) = self.current_config() else {
            return;
        };
        if let Some(map) = self.map.as_mut() {
            map.announced = Some(config.clone());
            map.pending_ack = map.latest_serial;
        }
        self.events.push_back(SurfaceEvent::Configured(config));
    }

    /// Reports a changed scale or position after the surface was announced.
    fn reannounce_if_changed(&mut self) {
        let Some(map) = self.map.as_ref() else {
            return;
        };
        if map.closed || map.settling || map.announced.is_none() {
            return;
        }
        if self.current_config() != map.announced {
            self.announce();
        }
    }

    fn release(&mut self, id: u64) {
        if let Some(slot) = self
            .map
            .as_mut()
            .and_then(|m| m.pool.as_mut())
            .and_then(|p| p.find(id))
        {
            slot.busy = false;
        }
    }
}

/// The protocol objects of a mapping.
pub(crate) struct Objects {
    pub surface: WlSurface,
    pub layer: ZwlrLayerSurfaceV1,
    pub viewport: Option<WpViewport>,
    pub fractional: Option<WpFractionalScaleV1>,
}

impl Mapping {
    pub(crate) fn new(
        generation: u64,
        output: (u32, String),
        target: LogicalRect,
        objects: Objects,
    ) -> Self {
        Self {
            generation,
            output_global: output.0,
            output_name: output.1,
            target,
            surface: objects.surface,
            layer: objects.layer,
            viewport: objects.viewport,
            fractional: objects.fractional,
            configured: None,
            latest_serial: None,
            pending_ack: None,
            settling: false,
            announced: None,
            preferred_scale: None,
            closed: false,
            pool: None,
            committed: None,
        }
    }

    /// Destroys the protocol objects (not the buffers' compositor-side contents: those go with the
    /// surface).
    pub(crate) fn destroy(self) {
        if let Some(pool) = self.pool {
            pool.destroy();
        }
        self.layer.destroy();
        if let Some(fractional) = self.fractional {
            fractional.destroy();
        }
        if let Some(viewport) = self.viewport {
            viewport.destroy();
        }
        self.surface.destroy();
    }
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: WlRegion);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ZwlrLayerShellV1);
delegate_noop!(State: WpViewporter);
delegate_noop!(State: WpViewport);
delegate_noop!(State: WpFractionalScaleManagerV1);
delegate_noop!(State: ZxdgOutputManagerV1);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlSurface);

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if state.registry_limit {
            return;
        }
        if state.globals.is_none()
            && matches!(
                event,
                wl_registry::Event::Global { .. } | wl_registry::Event::GlobalRemove { .. }
            )
        {
            if state.registry_work >= MAX_REGISTRY_WORK {
                state.registry_limit = true;
                return;
            }
            state.registry_work += 1;
        }
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => {
                if state.globals.is_none() {
                    if [
                        WlCompositor::interface().name,
                        WlShm::interface().name,
                        ZwlrLayerShellV1::interface().name,
                        WpViewporter::interface().name,
                        WpFractionalScaleManagerV1::interface().name,
                        ZxdgOutputManagerV1::interface().name,
                        WlOutput::interface().name,
                    ]
                    .contains(&interface.as_str())
                    {
                        state
                            .registry_globals
                            .insert(name, (interface, version, state.registry_work));
                    }
                } else if interface == WlOutput::interface().name {
                    state.add_output(registry, qh, name, version);
                }
            }
            wl_registry::Event::GlobalRemove { name } => {
                state.registry_globals.remove(&name);
                state.remove_output(name);
            }
            _ => {}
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
        let Some(output) = state.outputs.iter_mut().find(|o| o.global == *global) else {
            return;
        };
        if !output.wl_event(event) {
            return;
        }
        state.reannounce_if_changed();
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
        let Some(output) = state.outputs.iter_mut().find(|o| o.global == *global) else {
            return;
        };
        if !output.xdg_event(event) {
            return;
        }
        state.reannounce_if_changed();
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, u64> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        generation: &u64,
        conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let Some(map) = state.mapping(*generation) else {
            return;
        };
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                map.configured = Some((width, height));
                map.latest_serial = Some(serial);
                if !map.settling {
                    map.settling = true;
                    conn.display().sync(qh, CallbackKind::Settle(*generation));
                }
            }
            zwlr_layer_surface_v1::Event::Closed => {
                map.closed = true;
                state.events.push_back(SurfaceEvent::Closed);
            }
            _ => {}
        }
    }
}

impl Dispatch<WpFractionalScaleV1, u64> for State {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        generation: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wp_fractional_scale_v1::Event::PreferredScale { scale } = event else {
            return;
        };
        let Some(map) = state.mapping(*generation) else {
            return;
        };
        map.preferred_scale = Some(scale);
        state.reannounce_if_changed();
    }
}

impl Dispatch<WlCallback, CallbackKind> for State {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        kind: &CallbackKind,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wl_callback::Event::Done { .. } = event else {
            return;
        };
        match *kind {
            CallbackKind::Sync(token) => {
                state.syncs_done.insert(token);
            }
            CallbackKind::Frame(generation, commit) => {
                if state.mapping(generation).is_some() {
                    if state.watched_frame == Some(commit) {
                        state.watched_frame = None;
                        state.watched_frame_done = Some(std::time::Instant::now());
                    }
                    state.events.push_back(SurfaceEvent::FrameReady);
                }
            }
            CallbackKind::Settle(generation) => {
                let Some(map) = state.mapping(generation) else {
                    return;
                };
                map.settling = false;
                state.announce();
            }
        }
    }
}

impl Dispatch<WlBuffer, u64> for State {
    fn event(
        state: &mut Self,
        _: &WlBuffer,
        event: wl_buffer::Event,
        id: &u64,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            state.release(*id);
        }
    }
}
