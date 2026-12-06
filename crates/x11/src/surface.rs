//! An input-transparent ARGB overlay tied to a verified foreground X11 window.
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use capture::{BufferRect, GameWindow, Scale120};
use overlay::{
    Damage, DrawList, OverlaySurface, Renderer, SurfaceConfig, SurfaceError, SurfaceEvent,
    SurfaceKind, SurfaceTarget, Wake,
};
use x11rb::connection::{Connection as _, RequestConnection as _};
use x11rb::protocol::xproto::{
    self, AtomEnum, ClipOrdering, ColormapAlloc, ConnectionExt as _, CreateGCAux, CreateWindowAux,
    EventMask, ImageFormat, ImageOrder, PropMode, WindowClass,
};
use x11rb::protocol::{Event, render, shape};
use x11rb::wrapper::ConnectionExt as _;

use crate::{X11Source, identity};

fn backend(e: impl std::fmt::Display) -> SurfaceError {
    SurfaceError::Backend(e.to_string())
}

fn argb_visual(source: &X11Source) -> Result<u32, SurfaceError> {
    let c = &source.connection;
    let setup = c.setup();
    let formats = render::query_pict_formats(c)
        .map_err(backend)?
        .reply()
        .map_err(backend)?;
    let visual = formats
        .screens
        .get(source.screen)
        .and_then(|s| {
            s.depths
                .iter()
                .filter(|d| d.depth == 32)
                .flat_map(|d| &d.visuals)
                .find(|v| {
                    formats.formats.iter().any(|f| {
                        let d = f.direct;
                        f.id == v.format
                            && f.depth == 32
                            && f.type_ == render::PictType::DIRECT
                            && (d.red_shift, d.green_shift, d.blue_shift, d.alpha_shift)
                                == (16, 8, 0, 24)
                            && (d.red_mask, d.green_mask, d.blue_mask, d.alpha_mask)
                                == (255, 255, 255, 255)
                    })
                })
        })
        .map(|v| v.visual)
        .ok_or(SurfaceError::Unsupported(
            "no standard 32-bit ARGB X11 visual",
        ))?;
    if !setup
        .pixmap_formats
        .iter()
        .any(|f| f.depth == 32 && f.bits_per_pixel == 32 && f.scanline_pad == 32)
    {
        return Err(SurfaceError::Unsupported(
            "unsupported X11 ARGB pixel layout",
        ));
    }
    Ok(visual)
}

#[derive(Default)]
struct Signal {
    pending: Mutex<bool>,
    ready: Condvar,
}
impl Wake for Signal {
    fn wake(&self) {
        *self.pending.lock().unwrap() = true;
        self.ready.notify_one();
    }
}
impl Signal {
    fn wait(&self, duration: Duration) -> bool {
        let pending = self.pending.lock().unwrap();
        let (mut pending, _) = self
            .ready
            .wait_timeout_while(pending, duration, |p| !*p)
            .unwrap();
        let woke = *pending;
        *pending = false;
        woke
    }
}

/// The surface and foreground discovery share one connection, so checked requests are ordered.
pub struct X11Surface {
    source: X11Source,
    window: u32,
    colormap: u32,
    gc: u32,
    compositor_atom: u32,
    expected: Option<(u32, Option<u32>)>,
    target: Option<GameWindow>,
    config: Option<SurfaceConfig>,
    pending: Option<SurfaceEvent>,
    ready: bool,
    mapped: bool,
    pixels: Vec<u8>,
    region: Option<BufferRect>,
    renderer: Renderer,
    signal: Arc<Signal>,
    next_frame_at: Instant,
    commits: u64,
}

impl X11Surface {
    pub fn connect() -> Result<Self, SurfaceError> {
        Self::from_source(X11Source::connect().map_err(backend)?)
    }

    /// Connect to an explicitly selected display, useful for isolated X servers.
    pub fn connect_display(display: &str) -> Result<Self, SurfaceError> {
        Self::from_source(X11Source::connect_display(display).map_err(backend)?)
    }

    fn from_source(source: X11Source) -> Result<Self, SurfaceError> {
        let c = &source.connection;
        let setup = c.setup();
        let screen = &setup.roots[source.screen];
        let visual = argb_visual(&source)?;
        let shape_version = shape::query_version(c)
            .map_err(backend)?
            .reply()
            .map_err(backend)?;
        if (shape_version.major_version, shape_version.minor_version) < (1, 1) {
            return Err(SurfaceError::Unsupported(
                "XShape input regions require version 1.1",
            ));
        }
        let atom = |name: &str| -> Result<u32, SurfaceError> {
            Ok(c.intern_atom(false, name.as_bytes())
                .map_err(backend)?
                .reply()
                .map_err(backend)?
                .atom)
        };
        let compositor_atom = atom(&format!("_NET_WM_CM_S{}", source.screen))?;
        if c.get_selection_owner(compositor_atom)
            .map_err(backend)?
            .reply()
            .map_err(backend)?
            .owner
            == 0
        {
            return Err(SurfaceError::Unsupported(
                "X11 compositing manager is required",
            ));
        }
        let window = c.generate_id().map_err(backend)?;
        let colormap = c.generate_id().map_err(backend)?;
        let gc = c.generate_id().map_err(backend)?;
        c.create_colormap(ColormapAlloc::NONE, colormap, screen.root, visual)
            .map_err(backend)?
            .check()
            .map_err(backend)?;
        c.create_window(
            32,
            window,
            screen.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &CreateWindowAux::new()
                .colormap(colormap)
                .background_pixel(0)
                .border_pixel(0)
                .override_redirect(1)
                .event_mask(EventMask::EXPOSURE),
        )
        .map_err(backend)?
        .check()
        .map_err(backend)?;
        c.create_gc(gc, window, &CreateGCAux::new())
            .map_err(backend)?
            .check()
            .map_err(backend)?;
        let ty = atom("_NET_WM_WINDOW_TYPE")?;
        let notification = atom("_NET_WM_WINDOW_TYPE_NOTIFICATION")?;
        c.change_property32(
            PropMode::REPLACE,
            window,
            ty,
            AtomEnum::ATOM,
            &[notification],
        )
        .map_err(backend)?
        .check()
        .map_err(backend)?;
        // ICCCM WM_HINTS: InputHint is set and input is false.
        c.change_property32(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_HINTS,
            AtomEnum::WM_HINTS,
            &[1, 0, 0, 0, 0, 0, 0, 0, 0],
        )
        .map_err(backend)?
        .check()
        .map_err(backend)?;
        shape::rectangles(
            c,
            shape::SO::SET,
            shape::SK::INPUT,
            ClipOrdering::UNSORTED,
            window,
            0,
            0,
            &[],
        )
        .map_err(backend)?
        .check()
        .map_err(backend)?;
        c.flush().map_err(backend)?;
        Ok(Self {
            source,
            window,
            colormap,
            gc,
            compositor_atom,
            expected: None,
            target: None,
            config: None,
            pending: None,
            ready: false,
            mapped: false,
            pixels: Vec::new(),
            region: None,
            renderer: Renderer::new(),
            signal: Arc::default(),
            next_frame_at: Instant::now(),
            commits: 0,
        })
    }

    pub fn expect_window(&mut self, identity: Option<(u32, Option<u32>)>) {
        if self.expected != identity {
            self.unmap();
            self.expected = identity;
        }
    }
    pub fn buffer_count(&self) -> usize {
        usize::from(!self.pixels.is_empty())
    }
    pub fn commits(&self) -> u64 {
        self.commits
    }

    fn validate(&mut self) -> Result<bool, SurfaceError> {
        crate::connection::set_timeout(&self.source.connection, Duration::from_millis(250))
            .map_err(backend)?;
        let c = &self.source.connection;
        let compositor = c
            .get_selection_owner(self.compositor_atom)
            .map_err(backend)?
            .reply()
            .map_err(backend)?
            .owner
            != 0;
        let current = self.source.foreground().map_err(backend)?;
        let valid = compositor
            && self.expected.is_some()
            && self.target.as_ref().is_some_and(|target| {
                current.as_ref().is_some_and(|game| {
                    identity(game) == self.expected
                        && game.logical_rect == target.logical_rect
                        && game.output == target.output
                })
            });
        if !valid {
            self.unmap();
            self.pending = Some(SurfaceEvent::OutputGone);
        }
        Ok(valid)
    }

    fn upload(&self) -> Result<(), SurfaceError> {
        let c = &self.source.connection;
        let region = self.region.ok_or(SurfaceError::NotMapped)?;
        let stride = region.width as usize * 4;
        let max_rows =
            (c.maximum_request_bytes().saturating_sub(64) / stride).min(i16::MAX as usize);
        if max_rows == 0 {
            return Err(SurfaceError::Unsupported(
                "X11 request limit is too small for one scanline",
            ));
        }
        for (row, chunk) in self.pixels.chunks(stride * max_rows).enumerate() {
            let y = row * max_rows;
            let height = chunk.len() / stride;
            c.put_image(
                ImageFormat::Z_PIXMAP,
                self.window,
                self.gc,
                region.width as u16,
                height as u16,
                0,
                y as i16,
                0,
                32,
                chunk,
            )
            .map_err(backend)?
            .check()
            .map_err(backend)?;
        }
        Ok(())
    }
}

impl OverlaySurface for X11Surface {
    fn kind(&self) -> SurfaceKind {
        SurfaceKind::X11
    }
    fn map(&mut self, target: &SurfaceTarget) -> Result<(), SurfaceError> {
        self.unmap();
        let game = self.source.foreground().map_err(backend)?;
        let Some(game) = game.filter(|g| {
            self.expected.is_some()
                && identity(g) == self.expected
                && g.output.name == target.output
                && g.output.scale == Scale120::ONE
                && g.logical_rect == target.logical
        }) else {
            self.pending = Some(SurfaceEvent::OutputGone);
            return Ok(());
        };
        let r = target.logical;
        if r.width == 0
            || r.height == 0
            || r.width > i16::MAX as u32
            || r.height > i16::MAX as u32
            || i16::try_from(r.x).is_err()
            || i16::try_from(r.y).is_err()
        {
            return Err(SurfaceError::Unsupported(
                "X11 overlay geometry is outside protocol limits",
            ));
        }
        let config = SurfaceConfig {
            output: target.output.clone(),
            logical: r,
            scale: Scale120::ONE,
        };
        self.target = Some(game);
        self.config = Some(config.clone());
        self.pending = Some(SurfaceEvent::Configured(config));
        Ok(())
    }
    fn unmap(&mut self) {
        if self.mapped {
            let _ =
                crate::connection::set_timeout(&self.source.connection, Duration::from_millis(250));
            if let Ok(cookie) = self.source.connection.unmap_window(self.window) {
                let _ = cookie.check();
            }
            let _ = self.source.connection.flush();
        }
        self.mapped = false;
        self.target = None;
        self.config = None;
        self.pending = None;
        self.ready = false;
        self.pixels.clear();
        self.region = None;
    }
    fn config(&self) -> Option<&SurfaceConfig> {
        self.config.as_ref()
    }
    fn waker(&self) -> Arc<dyn Wake> {
        self.signal.clone()
    }
    fn wait(&mut self, timeout: Duration) -> Result<Vec<SurfaceEvent>, SurfaceError> {
        let result = (|| {
            let deadline = Instant::now() + timeout;
            loop {
                crate::connection::set_timeout(&self.source.connection, Duration::from_millis(250))
                    .map_err(backend)?;
                // A hostile or busy client can flood Expose. Process a bounded batch and
                // repaint once; never let the event queue postpone the caller's deadline.
                let mut exposed = false;
                for _ in 0..64 {
                    let Some(event) = self.source.connection.poll_for_event().map_err(backend)?
                    else {
                        break;
                    };
                    exposed |= matches!(event, Event::Expose(ref e) if e.window == self.window);
                    if Instant::now() >= deadline {
                        break;
                    }
                }
                if exposed && self.mapped && self.validate()? {
                    self.upload()?;
                    self.source.connection.flush().map_err(backend)?;
                }
                if self.config.is_some() && !self.validate()? {
                    continue;
                }
                let now = Instant::now();
                if self.pending.is_some()
                    && (self.pending != Some(SurfaceEvent::FrameReady) || now >= self.next_frame_at)
                {
                    self.ready |= matches!(
                        self.pending,
                        Some(SurfaceEvent::Configured(_) | SurfaceEvent::FrameReady)
                    );
                    return Ok(self.pending.take().into_iter().collect());
                }
                if now >= deadline {
                    return Ok(Vec::new());
                }
                let delay = deadline
                    .saturating_duration_since(now)
                    .min(Duration::from_millis(25))
                    .min(if self.pending == Some(SurfaceEvent::FrameReady) {
                        self.next_frame_at.saturating_duration_since(now)
                    } else {
                        Duration::MAX
                    });
                // Periodic polling also bounds X11 event latency.
                if self.signal.wait(delay) {
                    return Ok(Vec::new());
                }
            }
        })();
        if result.is_err() {
            self.unmap();
        }
        result
    }

    fn present(&mut self, list: &DrawList, damage: Damage) -> Result<(), SurfaceError> {
        let result = (|| {
            let config = self.config.as_ref().ok_or(SurfaceError::NotMapped)?;
            if !self.ready {
                return Err(SurfaceError::NotReady);
            }
            let size = config.buffer_size();
            if list.size() != size {
                return Err(SurfaceError::SizeMismatch {
                    expected: size,
                    got: list.size(),
                });
            }
            if damage == Damage::None {
                return Ok(());
            }
            self.renderer
                .render(
                    list,
                    if self.pixels.is_empty() {
                        Damage::Full
                    } else {
                        damage
                    },
                )
                .map_err(backend)?;
            let rgba = self.renderer.rgba().ok_or(SurfaceError::NotReady)?;
            // Use actual painted alpha so clipping and antialiasing cannot escape the native
            // window. The renderer retains the full client-sized buffer for damage tracking.
            let mut bounds: Option<(u32, u32, u32, u32)> = None;
            for (index, px) in rgba.as_chunks::<4>().0.iter().enumerate() {
                if px[3] == 0 {
                    continue;
                }
                let x = index as u32 % size.width;
                let y = index as u32 / size.width;
                bounds = Some(match bounds {
                    None => (x, y, x + 1, y + 1),
                    Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1)),
                });
            }
            self.region = bounds.map(|(x0, y0, x1, y1)| BufferRect::new(x0, y0, x1 - x0, y1 - y0));
            self.pixels.clear();
            let little = self.source.connection.setup().image_byte_order == ImageOrder::LSB_FIRST;
            if let Some(region) = self.region {
                self.pixels
                    .reserve(region.width as usize * region.height as usize * 4);
                for y in region.y..region.y + region.height {
                    let start = (y as usize * size.width as usize + region.x as usize) * 4;
                    for px in rgba[start..start + region.width as usize * 4]
                        .as_chunks::<4>()
                        .0
                    {
                        if little {
                            self.pixels.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                        } else {
                            self.pixels.extend_from_slice(&[px[3], px[0], px[1], px[2]]);
                        }
                    }
                }
            }
            if !self.validate()? {
                return Ok(());
            }
            let c = &self.source.connection;
            if let Some(region) = self.region {
                let r = self.config.as_ref().unwrap().logical;
                let x = i64::from(r.x) + i64::from(region.x);
                let y = i64::from(r.y) + i64::from(region.y);
                if i16::try_from(x).is_err() || i16::try_from(y).is_err() {
                    return Err(SurfaceError::Unsupported(
                        "X11 overlay content is outside protocol limits",
                    ));
                }
                c.configure_window(
                    self.window,
                    &xproto::ConfigureWindowAux::new()
                        .x(x as i32)
                        .y(y as i32)
                        .width(region.width)
                        .height(region.height)
                        .stack_mode(xproto::StackMode::ABOVE),
                )
                .map_err(backend)?
                .check()
                .map_err(backend)?;
                if !self.mapped {
                    c.map_window(self.window)
                        .map_err(backend)?
                        .check()
                        .map_err(backend)?;
                    self.mapped = true;
                }
                self.upload()?;
            } else if self.mapped {
                c.unmap_window(self.window)
                    .map_err(backend)?
                    .check()
                    .map_err(backend)?;
                self.mapped = false;
            }
            c.flush().map_err(backend)?;
            self.commits += 1;
            self.ready = false;
            self.pending = Some(SurfaceEvent::FrameReady);
            self.next_frame_at = Instant::now() + Duration::from_millis(16);
            Ok(())
        })();
        if result.is_err() {
            self.unmap();
        }
        result
    }
}
impl Drop for X11Surface {
    fn drop(&mut self) {
        let c = &self.source.connection;
        let _ = c.free_gc(self.gc);
        let _ = c.destroy_window(self.window);
        let _ = c.free_colormap(self.colormap);
        let _ = c.flush();
    }
}
