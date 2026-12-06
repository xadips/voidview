//! [`LayerShellSurface`]: the overlay on a wlr-layer-shell surface, on its own connection.
//!
//! Map sequence (every map builds fresh objects, which is the remap sequence Hyprland and the
//! wlr compositors agree on): the layer surface is configured while no buffer is attached,
//! `commit` with no buffer, wait for `configure`, then `ack_configure` goes in the same commit as
//! the first buffer. Acking earlier flushes a configure without a buffer, and a buffer before the
//! ack is a protocol error. Buffer scale and the viewport are double-buffered state and are sent
//! with the buffer drawn at that density.
//!
//! Animation is paced by `wl_surface.frame`: each commit asks for a callback and the callback is
//! the only thing that allows the next [`present`](OverlaySurface::present).

mod watchdog;

use std::sync::Arc;
use std::time::{Duration, Instant};

use capture::LogicalRect;
use overlay::{
    Damage, DrawList, OverlaySurface, Renderer, SurfaceConfig, SurfaceError, SurfaceEvent,
    SurfaceKind, SurfaceTarget, Wake,
};
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::{Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{
    Layer, ZwlrLayerShellV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    Anchor, KeyboardInteractivity,
};

use self::watchdog::ReadWatchdog;
use crate::shm::Pool;
use crate::state::{CallbackKind, Committed, Globals, Mapping, Objects, State};
use crate::waker::EventWaker;

/// The layer-shell namespace compositors list the surface under (`hyprctl layers`).
pub const NAMESPACE: &str = "voidview-overlay";

/// How long one round trip to the compositor may take.
const ROUNDTRIP_BUDGET: Duration = Duration::from_secs(2);

/// An output the compositor offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputInfo {
    pub name: String,
    /// The output's area in global logical coordinates, once xdg-output reported it.
    pub logical: Option<LogicalRect>,
    /// The integer `wl_output.scale`.
    pub scale: i32,
    pub transform: Option<capture::Transform>,
}

/// Which optional protocols the compositor offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// `wp_fractional_scale_v1` together with `wp_viewporter`: scales between whole numbers.
    pub fractional_scale: bool,
    pub viewporter: bool,
    pub xdg_output: bool,
}

fn backend(what: impl std::fmt::Display) -> SurfaceError {
    SurfaceError::Backend(what.to_string())
}

fn dispatch_error(e: &DispatchError) -> SurfaceError {
    backend(capture_wayland::wl_util::dispatch_error(e))
}

fn bind<I>(
    registry: &WlRegistry,
    globals: &std::collections::BTreeMap<u32, (String, u32, usize)>,
    qh: &QueueHandle<State>,
    min: u32,
    max: u32,
) -> Option<I>
where
    I: Proxy + 'static,
    State: Dispatch<I, ()>,
{
    let (name, (_, version, _)) = globals
        .iter()
        .filter(|(_, (interface, version, _))| interface == I::interface().name && *version >= min)
        .min_by_key(|(_, (_, _, order))| *order)?;
    Some(registry.bind(*name, (*version).min(max), qh, ()))
}

pub struct LayerShellSurface {
    conn: Connection,
    queue: EventQueue<State>,
    qh: QueueHandle<State>,
    _registry: WlRegistry,
    state: State,
    waker: Arc<EventWaker>,
    renderer: Renderer,
    config: Option<SurfaceConfig>,
    ready: bool,
    closed: bool,
    /// The first connection failure; everything after it fails the same way.
    broken: Option<SurfaceError>,
    commits: u64,
    capabilities: Capabilities,
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    watchdog: ReadWatchdog,
}

impl LayerShellSurface {
    /// Connects to `$WAYLAND_DISPLAY` (or `$WAYLAND_SOCKET`).
    pub fn connect() -> Result<Self, SurfaceError> {
        Self::connect_cancellable(|| false)
    }

    /// Opens a surface and stops registry setup when cancellation is requested.
    pub fn connect_cancellable(
        cancelled: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<Self, SurfaceError> {
        let conn = if std::env::var_os("WAYLAND_SOCKET").is_some() {
            // The library owns and consumes an inherited socket; it performs no pathname connect.
            Connection::connect_to_env().map_err(|e| {
                backend(format_args!("cannot use the inherited Wayland socket: {e}"))
            })?
        } else {
            let display = std::env::var_os("WAYLAND_DISPLAY")
                .ok_or_else(|| backend("WAYLAND_DISPLAY is unset"))?;
            let display = std::path::PathBuf::from(display);
            let path = if display.is_absolute() {
                display
            } else {
                let runtime = std::env::var_os("XDG_RUNTIME_DIR")
                    .map(std::path::PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .ok_or_else(|| backend("XDG_RUNTIME_DIR is unset or not absolute"))?;
                runtime.join(display)
            };
            let stream = capture_wayland::wl_util::connect_unix_until(
                &path,
                Instant::now() + ROUNDTRIP_BUDGET,
                &cancelled,
            )
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::Interrupted && cancelled() {
                    SurfaceError::Cancelled
                } else {
                    backend(format_args!("cannot connect to the Wayland display: {e}"))
                }
            })?;
            Connection::from_socket(stream)
                .map_err(|e| backend(format_args!("cannot use the Wayland display: {e}")))?
        };
        Self::from_connection_cancellable(conn, cancelled)
    }

    /// Uses `conn`, which this surface then owns for good.
    pub fn from_connection(conn: Connection) -> Result<Self, SurfaceError> {
        Self::from_connection_cancellable(conn, || false)
    }

    /// Uses `conn`, with bounded and cancellable registry setup.
    pub fn from_connection_cancellable(
        conn: Connection,
        cancelled: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<Self, SurfaceError> {
        let cancelled: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(cancelled);
        let watchdog = ReadWatchdog::new(&conn, Arc::clone(&cancelled))?;
        let mut queue = conn.new_event_queue::<State>();
        let qh = queue.handle();
        let registry = conn.display().get_registry(&qh, ());
        let mut state = State::new();
        let token = state.next_sync();
        conn.display().sync(&qh, CallbackKind::Sync(token));
        let deadline = Instant::now() + ROUNDTRIP_BUDGET;
        loop {
            if cancelled() {
                return Err(SurfaceError::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(backend("the compositor did not answer the registry"));
            }
            queue.dispatch_pending(&mut state).map_err(|e| {
                watchdog
                    .interruption()
                    .unwrap_or_else(|| dispatch_error(&e))
            })?;
            if cancelled() {
                return Err(SurfaceError::Cancelled);
            }
            if state.registry_limit {
                return Err(SurfaceError::RegistryLimit);
            }
            if Instant::now() >= deadline {
                return Err(backend("the compositor did not answer the registry"));
            }
            if state.syncs_done.remove(&token) {
                break;
            }
            if cancelled() {
                return Err(SurfaceError::Cancelled);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(backend("the compositor did not answer the registry"));
            }
            queue.flush().map_err(|e| {
                watchdog
                    .interruption()
                    .unwrap_or_else(|| backend(format_args!("wayland: {e}")))
            })?;
            watchdog.poll(
                &mut queue,
                left.min(Duration::from_millis(50)),
                None,
                deadline,
            )?;
        }

        let compositor = bind::<WlCompositor>(&registry, &state.registry_globals, &qh, 4, 6)
            .ok_or(SurfaceError::Unsupported(
                "the compositor has no wl_compositor 4",
            ))?;
        let shm = bind::<WlShm>(&registry, &state.registry_globals, &qh, 1, 1)
            .ok_or(SurfaceError::Unsupported("the compositor has no wl_shm"))?;
        let layer_shell = bind::<ZwlrLayerShellV1>(&registry, &state.registry_globals, &qh, 1, 4)
            .ok_or(SurfaceError::Unsupported(
            "the compositor has no wlr-layer-shell (GNOME does not implement it)",
        ))?;
        let viewporter = bind::<WpViewporter>(&registry, &state.registry_globals, &qh, 1, 1);
        let fractional = viewporter.as_ref().and_then(|_| {
            bind::<WpFractionalScaleManagerV1>(&registry, &state.registry_globals, &qh, 1, 1)
        });
        let xdg_output = bind::<ZxdgOutputManagerV1>(&registry, &state.registry_globals, &qh, 1, 3);
        let capabilities = Capabilities {
            fractional_scale: fractional.is_some(),
            viewporter: viewporter.is_some(),
            xdg_output: xdg_output.is_some(),
        };
        let mut outputs: Vec<_> = std::mem::take(&mut state.registry_globals)
            .into_iter()
            .collect();
        outputs.sort_by_key(|(_, (_, _, order))| *order);
        state.globals = Some(Globals {
            compositor,
            shm,
            layer_shell,
            viewporter,
            fractional,
            xdg_output,
        });
        for (name, (interface, version, _)) in outputs {
            if interface == "wl_output" {
                state.add_output(&registry, &qh, name, version);
            }
        }
        if state.registry_limit {
            return Err(SurfaceError::RegistryLimit);
        }
        let waker = EventWaker::new()
            .map_err(|e| backend(format_args!("cannot create the wake-up eventfd: {e}")))?;
        let mut surface = Self {
            conn,
            queue,
            qh,
            _registry: registry,
            state,
            waker: Arc::new(waker),
            renderer: Renderer::new(),
            config: None,
            ready: false,
            closed: false,
            broken: None,
            commits: 0,
            capabilities,
            cancelled,
            watchdog,
        };
        surface.refresh_outputs()?;
        Ok(surface)
    }

    pub fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    /// The outputs known right now (the list is refreshed by [`map`](OverlaySurface::map)).
    pub fn outputs(&self) -> Vec<OutputInfo> {
        self.state
            .outputs
            .iter()
            .filter_map(|o| {
                Some(OutputInfo {
                    name: o.name()?.to_owned(),
                    logical: o.logical(),
                    scale: o.scale,
                    transform: o.transform(),
                })
            })
            .collect()
    }

    /// The renderer, for hosts that lay out with the same fonts the surface paints with.
    pub fn renderer(&mut self) -> &mut Renderer {
        &mut self.renderer
    }

    /// Buffers committed since the connection opened.
    pub fn commits(&self) -> u64 {
        self.commits
    }

    /// Watches the callback for one submitted commit. Call immediately after present, before
    /// dispatching again. Replaces any earlier watch; no unbounded callback history is retained.
    pub fn watch_frame_callback(&mut self, commit: u64) {
        self.state.watched_frame = Some(commit);
        self.state.watched_frame_done = None;
    }

    /// Takes the receipt time of the watched callback, if it has arrived.
    pub fn take_watched_frame_callback(&mut self) -> Option<Instant> {
        self.state.watched_frame_done.take()
    }

    /// `wl_buffer`s currently allocated for the mapped surface.
    pub fn buffer_count(&self) -> usize {
        self.state
            .map
            .as_ref()
            .and_then(|m| m.pool.as_ref())
            .map_or(0, Pool::len)
    }

    fn mapped(&self) -> bool {
        self.state.map.is_some()
    }

    fn fail(&mut self, e: SurfaceError) -> SurfaceError {
        let error = self.watchdog.interruption().unwrap_or(e);
        self.broken.get_or_insert(error).clone()
    }

    fn check_connection(&self) -> Result<(), SurfaceError> {
        self.broken.clone().map_or(Ok(()), Err)
    }

    fn dispatch(&mut self) -> Result<(), SurfaceError> {
        self.queue
            .dispatch_pending(&mut self.state)
            .map(|_| ())
            .map_err(|e| self.fail(dispatch_error(&e)))?;
        if self.state.registry_limit {
            return Err(self.fail(SurfaceError::RegistryLimit));
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), SurfaceError> {
        match self.queue.flush() {
            Ok(()) => Ok(()),
            Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
            Err(e) => Err(self.fail(backend(capture_wayland::wl_util::dispatch_error(e)))),
        }
    }

    /// Flushes, then waits up to `left` for the socket (and the waker when `watch_wake`) and reads
    /// what arrived. `Ok(true)` when the waker fired. Returns at once when events are already
    /// queued locally: the caller dispatches them.
    fn wait_for_input(
        &mut self,
        left: Duration,
        watch_wake: bool,
        read_deadline: Instant,
    ) -> Result<bool, SurfaceError> {
        self.flush()?;
        let waker = Arc::clone(&self.waker);
        let wake = watch_wake.then(|| waker.fd());
        self.watchdog
            .poll(&mut self.queue, left, wake, read_deadline)
            .map_err(|e| self.fail(e))
    }

    /// One round trip, which delivers everything the compositor sent before it answered.
    fn roundtrip(&mut self) -> Result<(), SurfaceError> {
        let token = self.state.next_sync();
        self.conn
            .display()
            .sync(&self.qh, CallbackKind::Sync(token));
        let deadline = Instant::now() + ROUNDTRIP_BUDGET;
        loop {
            if (self.cancelled)() {
                return Err(self.fail(SurfaceError::Cancelled));
            }
            if Instant::now() >= deadline {
                return Err(self.fail(backend("the compositor did not answer a round trip")));
            }
            self.dispatch()?;
            if (self.cancelled)() {
                return Err(self.fail(SurfaceError::Cancelled));
            }
            if Instant::now() >= deadline {
                return Err(self.fail(backend("the compositor did not answer a round trip")));
            }
            if self.state.syncs_done.remove(&token) {
                return Ok(());
            }
            if (self.cancelled)() {
                return Err(self.fail(SurfaceError::Cancelled));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(self.fail(backend("the compositor did not answer a round trip")));
            }
            self.wait_for_input(left.min(Duration::from_millis(50)), false, deadline)?;
        }
    }

    /// Brings the output table up to date: one round trip for the registry, then more until
    /// every output has told its name.
    fn refresh_outputs(&mut self) -> Result<(), SurfaceError> {
        self.roundtrip()?;
        for _ in 0..2 {
            if self.state.outputs.iter().all(|o| o.name().is_some()) {
                break;
            }
            self.roundtrip()?;
        }
        Ok(())
    }

    /// Destroys the mapped surface's objects and forgets its events.
    fn teardown(&mut self) {
        self.state.events.clear();
        self.state.watched_frame = None;
        if let Some(map) = self.state.map.take() {
            map.destroy();
            let _ = self.flush();
        }
        // Keep the glyph caches but not a 15 MiB pixmap while nothing is shown.
        if self
            .renderer
            .size()
            .is_some_and(|s| s.width > 1 || s.height > 1)
        {
            let _ = self
                .renderer
                .render_full(&DrawList::new(capture::BufferSize::new(1, 1)));
        }
        self.config = None;
        self.ready = false;
    }

    fn apply(&mut self, event: &SurfaceEvent) {
        if self.closed {
            return;
        }
        match event {
            SurfaceEvent::Configured(config) => {
                self.config = Some(config.clone());
                self.ready = true;
            }
            SurfaceEvent::FrameReady => self.ready = true,
            SurfaceEvent::Closed => {
                self.closed = true;
                self.teardown();
            }
            SurfaceEvent::OutputGone => {}
        }
    }
}

impl OverlaySurface for LayerShellSurface {
    fn kind(&self) -> SurfaceKind {
        SurfaceKind::LayerShell
    }

    fn map(&mut self, target: &SurfaceTarget) -> Result<(), SurfaceError> {
        self.check_connection()?;
        self.teardown();
        self.closed = false;
        if target.output.is_empty() {
            return Err(SurfaceError::Unsupported(
                "the overlay is pinned to an output: the target needs its name",
            ));
        }
        self.refresh_outputs()?;
        let Some(output) = self.state.output_named(&target.output) else {
            let known: Vec<_> = self.state.outputs.iter().filter_map(|o| o.name()).collect();
            return Err(backend(format_args!(
                "no output named {:?} (the compositor offers {known:?})",
                target.output
            )));
        };
        let (global, proxy) = (output.global, output.proxy.clone());
        let generation = self.state.next_generation;
        self.state.next_generation += 1;
        let g = self
            .state
            .globals
            .as_ref()
            .ok_or_else(|| backend("missing Wayland globals"))?;
        let surface = g.compositor.create_surface(&self.qh, ());
        // An empty input region: the surface never receives clicks or focus. Surface state, set
        // before the first commit.
        let region = g.compositor.create_region(&self.qh, ());
        surface.set_input_region(Some(&region));
        region.destroy();
        // The viewport only maps a fractional buffer back to the logical size; whole scales use
        // the integer buffer scale.
        let (viewport, fractional) = match (&g.viewporter, &g.fractional) {
            (Some(viewporter), Some(manager)) => (
                Some(viewporter.get_viewport(&surface, &self.qh, ())),
                Some(manager.get_fractional_scale(&surface, &self.qh, generation)),
            ),
            _ => (None, None),
        };
        let layer = g.layer_shell.get_layer_surface(
            &surface,
            Some(&proxy),
            Layer::Overlay,
            NAMESPACE.to_owned(),
            &self.qh,
            generation,
        );
        layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer.set_size(0, 0);
        // -1: extend under other surfaces' exclusive zones instead of being pushed by them.
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        surface.commit();
        self.state.map = Some(Mapping::new(
            generation,
            (global, target.output.clone()),
            target.logical,
            Objects {
                surface,
                layer,
                viewport,
                fractional,
            },
        ));
        self.flush()
    }

    fn unmap(&mut self) {
        self.teardown();
    }

    fn config(&self) -> Option<&SurfaceConfig> {
        self.config.as_ref()
    }

    fn waker(&self) -> Arc<dyn Wake> {
        Arc::clone(&self.waker) as Arc<dyn Wake>
    }

    fn wait(&mut self, timeout: Duration) -> Result<Vec<SurfaceEvent>, SurfaceError> {
        self.check_connection()?;
        let deadline = Instant::now() + timeout;
        let mut woken = false;
        loop {
            self.dispatch()?;
            if !self.state.events.is_empty() {
                break;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            // Keep the ordinary idle wait separate from the bounded backend read. A quiet
            // compositor may legitimately wait longer than ROUNDTRIP_BUDGET.
            woken = self.wait_for_input(
                left.min(Duration::from_millis(50)),
                true,
                Instant::now() + ROUNDTRIP_BUDGET,
            )?;
            if woken || left.is_zero() {
                break;
            }
        }
        // What the last read brought in.
        self.dispatch()?;
        // A wake that arrived after the poll stays set, so the next wait returns at once.
        if woken {
            self.waker.clear();
        }
        let events: Vec<_> = self.state.events.drain(..).collect();
        for event in &events {
            self.apply(event);
        }
        Ok(events)
    }

    fn present(&mut self, list: &DrawList, damage: Damage) -> Result<(), SurfaceError> {
        self.check_connection()?;
        if self.closed {
            return Err(SurfaceError::Closed);
        }
        if !self.mapped() {
            return Err(SurfaceError::NotMapped);
        }
        let (true, Some(config)) = (self.ready, self.config.as_ref()) else {
            return Err(SurfaceError::NotReady);
        };
        let expected = config.buffer_size();
        if list.size() != expected {
            return Err(SurfaceError::SizeMismatch {
                expected,
                got: list.size(),
            });
        }
        let geometry = Committed {
            logical: (config.logical.width, config.logical.height),
            scale: config.scale,
        };
        let map = self.state.map.as_mut().expect("mapped");
        // The ack must ride on a buffer, and a new geometry needs the whole picture.
        let forced = map.pending_ack.is_some() || map.committed != Some(geometry);
        let damage = if forced { Damage::Full } else { damage };
        let Some(region) = self.renderer.render(list, damage).map_err(backend)? else {
            // Nothing changed: no commit, and the next present is still allowed.
            return Ok(());
        };

        if map.pool.as_ref().is_none_or(|p| p.size() != expected) {
            if let Some(old) = map.pool.take() {
                old.destroy();
            }
            map.pool = Some(Pool::new(expected));
        }
        let pool = map.pool.as_mut().expect("pool made above");
        pool.mark_stale(region);
        let index = pool.acquire(
            &self
                .state
                .globals
                .as_ref()
                .ok_or_else(|| backend("missing Wayland globals"))?
                .shm,
            &self.qh,
            &mut self.state.next_buffer,
        )?;
        pool.write(index, &self.renderer)?;
        let slot = pool.slot_mut(index);
        slot.busy = true;

        let surface = &map.surface;
        surface.attach(Some(&slot.buffer), 0, 0);
        let d = if forced { expected.full_rect() } else { region };
        surface.damage_buffer(d.x as i32, d.y as i32, d.width as i32, d.height as i32);
        if map.committed != Some(geometry) {
            match &map.viewport {
                Some(viewport) => {
                    viewport.set_destination(geometry.logical.0 as i32, geometry.logical.1 as i32)
                }
                None => surface.set_buffer_scale((geometry.scale.get() / 120).max(1) as i32),
            }
            map.committed = Some(geometry);
        }
        if let Some(serial) = map.pending_ack.take() {
            map.layer.ack_configure(serial);
        }
        surface.frame(
            &self.qh,
            CallbackKind::Frame(map.generation, self.commits + 1),
        );
        surface.commit();
        self.ready = false;
        self.commits += 1;
        self.flush()
    }
}

impl Drop for LayerShellSurface {
    fn drop(&mut self) {
        self.teardown();
    }
}
