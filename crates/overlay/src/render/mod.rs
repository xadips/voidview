//! Tiny-skia paints draw lists into premultiplied pixmaps and copies damaged regions using the
//! caller's stride and byte order. Nested layers clip and composite with opacity; unclipped,
//! opaque layers draw directly into their parent. Text uses bundled-font coverage masks at whole-
//! pixel origins, and icons use even-odd vector paths except optional currency artwork.

mod composite;
mod currency;

use std::collections::HashMap;

use capture::{BufferRect, BufferSize};
use thiserror::Error;
use tiny_skia::{FillRule, Path, PathBuilder, Pixmap, Rect, Stroke as SkStroke, Transform};

use self::composite::{
    Frame, IRect, IconPath, PixmapPool, blit_mask, build_icon_path, composite, copy_rows, grow,
    paint_of, rounded_rect,
};
use self::currency::CurrencyCacheKey;
use self::currency::{CurrencyArt, currency_art};
use crate::damage::footprints;
use crate::draw::{Damage, DrawList, DrawListError, DrawOp, Icon, op_extent};
use crate::fonts::CosmicText;
use crate::units::PxRect;

/// The byte order of the pixels [`Renderer::copy_to`] writes. Both are premultiplied alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PixelOrder {
    /// `R, G, B, A` bytes (the renderer's own order).
    Rgba,
    /// `B, G, R, A` bytes: `wl_shm` `ARGB8888` on a little-endian machine.
    Bgra,
}

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("invalid draw list: {0}")]
    Invalid(#[from] DrawListError),
    #[error("the buffer size {width}x{height} cannot be rendered")]
    BadSize { width: u32, height: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum CopyError {
    #[error("nothing has been rendered yet")]
    NothingRendered,
    #[error("the stride {stride} is less than {needed} bytes for a {width}-pixel row")]
    StrideTooSmall {
        stride: usize,
        needed: usize,
        width: u32,
    },
    #[error("the destination holds {len} bytes but the copy needs {needed}")]
    BufferTooSmall { len: usize, needed: usize },
}

/// The renderer. See the [module documentation](self).
pub struct Renderer {
    text: CosmicText,
    surface: Option<Pixmap>,
    pool: PixmapPool,
    icons: HashMap<Icon, IconPath>,
    currency_art: &'static CurrencyArt,
    currency_cache: HashMap<CurrencyCacheKey, Pixmap>,
    scratch: Option<PathBuilder>,
}

impl Default for Renderer {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renderer")
            .field("size", &self.size())
            .field("pooled_buffers", &self.pool.len())
            .finish_non_exhaustive()
    }
}

impl Renderer {
    pub fn new() -> Self {
        let mut icons = HashMap::new();
        for ic in [
            Icon::Platinum,
            Icon::Ducat,
            Icon::Blueprint,
            Icon::Lozenge,
            Icon::Cartouche,
        ] {
            if let Some(path) = build_icon_path(&ic) {
                icons.insert(ic, path);
            }
        }
        Self {
            text: CosmicText::new(),
            surface: None,
            pool: PixmapPool::default(),
            icons,
            currency_art: currency_art(),
            currency_cache: HashMap::new(),
            scratch: None,
        }
    }

    /// The text engine, which layout uses to measure with the same fonts the renderer draws.
    pub fn text(&mut self) -> &mut CosmicText {
        &mut self.text
    }

    /// The size of the pixmap, `None` before the first render.
    pub fn size(&self) -> Option<BufferSize> {
        self.surface
            .as_ref()
            .map(|p| BufferSize::new(p.width(), p.height()))
    }

    /// The pixmap's premultiplied RGBA bytes, rows of `width * 4` bytes.
    pub fn rgba(&self) -> Option<&[u8]> {
        self.surface.as_ref().map(Pixmap::data)
    }

    /// Paints `list` according to `damage` and returns the rectangle that was repainted
    /// (`None` for [`Damage::None`] or a damage rectangle outside the buffer).
    ///
    /// The damage must be what [`DrawList::damage`] (or [`crate::damage::damage`]) returned
    /// against the list this renderer painted last; a buffer-size change or the first render
    /// repaints everything regardless. A damage rectangle is grown by one pixel, and the returned
    /// rectangle (what a surface should present as damaged) includes that margin.
    pub fn render(
        &mut self,
        list: &DrawList,
        damage: Damage,
    ) -> Result<Option<BufferRect>, RenderError> {
        list.validate()?;
        let size = list.size();
        let fresh = self.size() != Some(size);
        if fresh {
            let bad = RenderError::BadSize {
                width: size.width,
                height: size.height,
            };
            self.surface = Some(Pixmap::new(size.width, size.height).ok_or(bad)?);
        }
        let region = match (fresh, damage) {
            (true, _) | (_, Damage::Full) => size.full_rect(),
            (false, Damage::None) => return Ok(None),
            // One pixel more: antialiasing can leave a faint fringe just outside the bounds
            // the list reports for a shape.
            (false, Damage::Rect(r)) => match grow(r, 1).clip(size) {
                Some(r) => r,
                None => return Ok(None),
            },
        };
        let mut surface = self.surface.take().expect("surface allocated above");
        self.paint(list, region, &mut surface);
        self.surface = Some(surface);
        Ok(Some(region))
    }

    /// Paints the whole list (a convenience for [`render`](Self::render) with [`Damage::Full`]).
    pub fn render_full(&mut self, list: &DrawList) -> Result<(), RenderError> {
        self.render(list, Damage::Full).map(|_| ())
    }

    /// Copies `region` of the pixmap into `dst`, whose rows are `stride` bytes apart and whose
    /// `(0, 0)` is the surface's top-left, converting to `order`. The region is clipped to the
    /// pixmap; bytes outside it are untouched.
    pub fn copy_to(
        &self,
        dst: &mut [u8],
        stride: usize,
        order: PixelOrder,
        region: BufferRect,
    ) -> Result<(), CopyError> {
        let Some(surface) = self.surface.as_ref() else {
            return Err(CopyError::NothingRendered);
        };
        let size = BufferSize::new(surface.width(), surface.height());
        let needed_stride = size.width as usize * 4;
        if stride < needed_stride {
            return Err(CopyError::StrideTooSmall {
                stride,
                needed: needed_stride,
                width: size.width,
            });
        }
        let Some(region) = region.clip(size) else {
            return Ok(());
        };
        let (x, y) = (region.x as usize, region.y as usize);
        let (w, h) = (region.width as usize, region.height as usize);
        let needed = (y + h - 1) * stride + (x + w) * 4;
        if dst.len() < needed {
            return Err(CopyError::BufferTooSmall {
                len: dst.len(),
                needed,
            });
        }
        let src = surface.data();
        for row in y..y + h {
            let s = &src[row * needed_stride + x * 4..row * needed_stride + (x + w) * 4];
            let d = &mut dst[row * stride + x * 4..row * stride + (x + w) * 4];
            match order {
                PixelOrder::Rgba => d.copy_from_slice(s),
                PixelOrder::Bgra => {
                    let (dst_px, _) = d.as_chunks_mut::<4>();
                    let (src_px, _) = s.as_chunks::<4>();
                    for (dp, sp) in dst_px.iter_mut().zip(src_px) {
                        dp[0] = sp[2];
                        dp[1] = sp[1];
                        dp[2] = sp[0];
                        dp[3] = sp[3];
                    }
                }
            }
        }
        Ok(())
    }

    /// [`copy_to`](Self::copy_to) for a [`Damage`] value (nothing for [`Damage::None`]). A damage
    /// rectangle is grown by one pixel, as [`render`](Self::render) grows it.
    pub fn copy_damage(
        &self,
        dst: &mut [u8],
        stride: usize,
        order: PixelOrder,
        damage: Damage,
    ) -> Result<(), CopyError> {
        let Some(size) = self.size() else {
            return Err(CopyError::NothingRendered);
        };
        match damage {
            Damage::None => Ok(()),
            Damage::Full => self.copy_to(dst, stride, order, size.full_rect()),
            Damage::Rect(r) => self.copy_to(dst, stride, order, grow(r, 1)),
        }
    }

    fn paint(&mut self, list: &DrawList, region: BufferRect, surface: &mut Pixmap) {
        let region = IRect::from_buffer(region);
        let whole = region.x0 == 0
            && region.y0 == 0
            && region.x1 == surface.width() as i32
            && region.y1 == surface.height() as i32;
        let layer_content = footprints(list);
        if whole {
            surface.fill(tiny_skia::Color::TRANSPARENT);
            self.run(list, &layer_content, region, surface, region);
        } else {
            let Some(mut part) = self.pool.make_pixmap(region) else {
                return;
            };
            self.run(list, &layer_content, region, &mut part, region);
            copy_rows(&part, surface, region);
            self.pool.recycle(part);
        }
    }

    /// Walks the ops, painting into `root` (whose top-left is `root_bounds`'s) and the layers.
    fn run(
        &mut self,
        list: &DrawList,
        layer_content: &[Option<PxRect>],
        region: IRect,
        root: &mut Pixmap,
        root_bounds: IRect,
    ) {
        let mut stack: Vec<Frame> = Vec::new();
        let mut real: Vec<bool> = Vec::new();
        let mut skipping = 0usize;
        for (index, op) in list.ops().iter().enumerate() {
            match op {
                DrawOp::PushLayer { clip, opacity } => {
                    if skipping > 0 {
                        skipping += 1;
                        continue;
                    }
                    let parent = stack.last().map_or(root_bounds, |f| f.bounds);
                    let pass_through = clip.is_none() && *opacity >= 1.0;
                    if pass_through {
                        real.push(false);
                        continue;
                    }
                    let bounds = layer_content[index]
                        .map(|c| IRect::outward(&c))
                        .and_then(|b| b.intersect(&parent))
                        .and_then(|b| b.intersect(&region));
                    let pixmap = bounds.and_then(|b| self.pool.make_pixmap(b).map(|p| (b, p)));
                    match pixmap {
                        Some((bounds, pixmap)) => {
                            stack.push(Frame {
                                pixmap,
                                bounds,
                                opacity: *opacity,
                            });
                            real.push(true);
                        }
                        None => skipping = 1,
                    }
                }
                DrawOp::PopLayer => {
                    if skipping > 0 {
                        skipping -= 1;
                        continue;
                    }
                    if real.pop() == Some(true)
                        && let Some(frame) = stack.pop()
                    {
                        let (target, bounds) = match stack.last_mut() {
                            Some(f) => (&mut f.pixmap, f.bounds),
                            None => (&mut *root, root_bounds),
                        };
                        composite(target, bounds, &frame.pixmap, frame.bounds, frame.opacity);
                        self.pool.recycle(frame.pixmap);
                    }
                }
                _ => {
                    if skipping > 0 {
                        continue;
                    }
                    let (target, bounds) = match stack.last_mut() {
                        Some(f) => (&mut f.pixmap, f.bounds),
                        None => (&mut *root, root_bounds),
                    };
                    let Some(extent) = op_extent(op) else {
                        continue;
                    };
                    if !bounds.overlaps_px(&extent) || !region.overlaps_px(&extent) {
                        continue;
                    }
                    self.draw_leaf(op, target, bounds);
                }
            }
        }
    }

    fn draw_leaf(&mut self, op: &DrawOp, target: &mut Pixmap, bounds: IRect) {
        let (ox, oy) = (bounds.x0, bounds.y0);
        let shift = Transform::from_translate(-(ox as f32), -(oy as f32));
        match op {
            DrawOp::Rect {
                rect,
                radius,
                fill,
                stroke,
            } => {
                let radius = radius.min(rect.width / 2.0).min(rect.height / 2.0);
                if let Some(color) = fill.filter(|c| c.a > 0) {
                    let paint = paint_of(color);
                    if radius <= 0.0 {
                        if let Some(r) = Rect::from_xywh(rect.x, rect.y, rect.width, rect.height) {
                            target.fill_rect(r, &paint, shift, None);
                        }
                    } else if let Some(path) = self.build(|pb| rounded_rect(pb, rect, radius)) {
                        target.fill_path(&path, &paint, FillRule::Winding, shift, None);
                        self.keep(path);
                    }
                }
                if let Some(s) = stroke.filter(|s| s.color.a > 0)
                    && let Some(path) = self.build(|pb| rounded_rect(pb, rect, radius))
                {
                    let sk = SkStroke {
                        width: s.width,
                        ..SkStroke::default()
                    };
                    target.stroke_path(&path, &paint_of(s.color), &sk, shift, None);
                    self.keep(path);
                }
            }
            DrawOp::Line { from, to, stroke } => {
                if stroke.color.a == 0 {
                    return;
                }
                let path = self.build(|pb| {
                    pb.move_to(from.x, from.y);
                    pb.line_to(to.x, to.y);
                });
                if let Some(path) = path {
                    let sk = SkStroke {
                        width: stroke.width,
                        ..SkStroke::default()
                    };
                    target.stroke_path(&path, &paint_of(stroke.color), &sk, shift, None);
                    self.keep(path);
                }
            }
            DrawOp::Text(run) => {
                if run.style.color.a == 0 {
                    return;
                }
                let origin_x = run.origin.x.round() as i32 - ox;
                let origin_y = run.origin.y.round() as i32 - oy;
                let color = run.style.color;
                self.text.with_glyphs(run, |mask| {
                    blit_mask(target, origin_x, origin_y, &mask, color);
                });
            }
            DrawOp::Icon { icon, rect, color } => {
                if color.a == 0 || rect.is_empty() {
                    return;
                }
                if self.draw_currency(icon, *rect, *color, target, bounds) {
                    return;
                }
                let key = match icon {
                    Icon::Part(_) => &Icon::Lozenge,
                    other => other,
                };
                let Some(icon_path) = self.icons.get(key) else {
                    return;
                };
                let transform = Transform::from_row(
                    rect.width / icon_path.view_width,
                    0.0,
                    0.0,
                    rect.height / icon_path.view_height,
                    rect.x - ox as f32,
                    rect.y - oy as f32,
                );
                target.fill_path(
                    &icon_path.path,
                    &paint_of(*color),
                    FillRule::EvenOdd,
                    transform,
                    None,
                );
            }
            DrawOp::PushLayer { .. } | DrawOp::PopLayer => {}
        }
    }

    /// Builds a path with the reusable builder; `None` when the path is degenerate.
    fn build(&mut self, f: impl FnOnce(&mut PathBuilder)) -> Option<Path> {
        let mut pb = self.scratch.take().unwrap_or_default();
        f(&mut pb);
        pb.finish()
    }

    /// Hands a path's storage back for the next [`build`](Self::build).
    fn keep(&mut self, path: Path) {
        self.scratch = Some(path.clear());
    }
}
