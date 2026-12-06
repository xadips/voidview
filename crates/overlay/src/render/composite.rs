//! Scratch pixmap pool, damage helpers, path construction, glyph-mask blitting, and compositing.

use capture::BufferRect;
use tiny_skia::{Paint, Path, PathBuilder, Pixmap, Rect};

use crate::draw::Icon;
use crate::fonts::GlyphMask;
use crate::icon::{self, Seg};
use crate::units::{PxRect, Rgba8};

/// Pixel bounds, half-open, in absolute surface pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct IRect {
    pub(super) x0: i32,
    pub(super) y0: i32,
    pub(super) x1: i32,
    pub(super) y1: i32,
}

impl IRect {
    pub(super) fn from_buffer(r: BufferRect) -> Self {
        Self {
            x0: r.x as i32,
            y0: r.y as i32,
            x1: r.x as i32 + r.width as i32,
            y1: r.y as i32 + r.height as i32,
        }
    }

    pub(super) fn width(&self) -> i32 {
        self.x1 - self.x0
    }

    pub(super) fn height(&self) -> i32 {
        self.y1 - self.y0
    }

    pub(super) fn intersect(&self, o: &Self) -> Option<Self> {
        let r = Self {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        };
        (r.x1 > r.x0 && r.y1 > r.y0).then_some(r)
    }

    /// The pixels `r` touches, rounded outward.
    pub(super) fn outward(r: &PxRect) -> Self {
        Self {
            x0: r.x.floor() as i32,
            y0: r.y.floor() as i32,
            x1: r.right().ceil() as i32,
            y1: r.bottom().ceil() as i32,
        }
    }

    pub(super) fn overlaps_px(&self, r: &PxRect) -> bool {
        r.right() > self.x0 as f32
            && r.x < self.x1 as f32
            && r.bottom() > self.y0 as f32
            && r.y < self.y1 as f32
    }
}

/// A layer being painted: its pixels and where its top-left sits on the surface.
pub(super) struct Frame {
    pub(super) pixmap: Pixmap,
    pub(super) bounds: IRect,
    pub(super) opacity: f32,
}

#[derive(Default)]
pub(super) struct PixmapPool {
    buffers: Vec<Vec<u8>>,
}

impl PixmapPool {
    pub(super) fn len(&self) -> usize {
        self.buffers.len()
    }

    fn take_buffer(&mut self, len: usize) -> Vec<u8> {
        let mut v = self.buffers.pop().unwrap_or_default();
        v.clear();
        v.resize(len, 0);
        v
    }

    pub(super) fn make_pixmap(&mut self, bounds: IRect) -> Option<Pixmap> {
        let (w, h) = (bounds.width() as u32, bounds.height() as u32);
        let size = tiny_skia::IntSize::from_wh(w, h)?;
        let buf = self.take_buffer(w as usize * h as usize * 4);
        Pixmap::from_vec(buf, size)
    }

    pub(super) fn recycle(&mut self, pixmap: Pixmap) {
        if self.buffers.len() < 8 {
            self.buffers.push(pixmap.take());
        }
    }
}

pub(super) fn grow(r: BufferRect, by: u32) -> BufferRect {
    let x = r.x.saturating_sub(by);
    let y = r.y.saturating_sub(by);
    BufferRect::new(
        x,
        y,
        (r.x - x).saturating_add(r.width).saturating_add(by),
        (r.y - y).saturating_add(r.height).saturating_add(by),
    )
}

/// Copies the rows of `part` (whose top-left is `region`'s) into `surface`, replacing pixels.
pub(super) fn copy_rows(part: &Pixmap, surface: &mut Pixmap, region: IRect) {
    let sw = surface.width() as usize * 4;
    let pw = part.width() as usize * 4;
    let src = part.data();
    let dst = surface.data_mut();
    for row in 0..region.height() as usize {
        let d = (region.y0 as usize + row) * sw + region.x0 as usize * 4;
        dst[d..d + pw].copy_from_slice(&src[row * pw..(row + 1) * pw]);
    }
}

pub(super) fn paint_of(c: Rgba8) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.r, c.g, c.b, c.a);
    p.anti_alias = true;
    p
}

pub(super) fn rounded_rect(pb: &mut PathBuilder, r: &PxRect, radius: f32) {
    let (x0, y0, x1, y1) = (r.x, r.y, r.right(), r.bottom());
    if radius <= 0.0 {
        if let Some(rect) = Rect::from_ltrb(x0, y0, x1, y1) {
            pb.push_rect(rect);
        }
        return;
    }
    const K: f32 = 0.552_284_8;
    let c = radius * (1.0 - K);
    pb.move_to(x0 + radius, y0);
    pb.line_to(x1 - radius, y0);
    pb.cubic_to(x1 - c, y0, x1, y0 + c, x1, y0 + radius);
    pb.line_to(x1, y1 - radius);
    pb.cubic_to(x1, y1 - c, x1 - c, y1, x1 - radius, y1);
    pb.line_to(x0 + radius, y1);
    pb.cubic_to(x0 + c, y1, x0, y1 - c, x0, y1 - radius);
    pb.line_to(x0, y0 + radius);
    pb.cubic_to(x0, y0 + c, x0 + c, y0, x0 + radius, y0);
    pb.close();
}

pub(super) struct IconPath {
    pub(super) path: Path,
    pub(super) view_width: f32,
    pub(super) view_height: f32,
}

pub(super) fn build_icon_path(icon: &Icon) -> Option<IconPath> {
    let shape = icon::shape(icon);
    let mut pb = PathBuilder::new();
    for seg in &shape.segs {
        match *seg {
            Seg::Move(x, y) => pb.move_to(x, y),
            Seg::Line(x, y) => pb.line_to(x, y),
            Seg::Cubic(a, b, c, d, e, f) => pb.cubic_to(a, b, c, d, e, f),
            Seg::Close => pb.close(),
        }
    }
    Some(IconPath {
        path: pb.finish()?,
        view_width: shape.view_width,
        view_height: shape.view_height,
    })
}

/// Source-over of a coverage mask tinted with `color` onto premultiplied RGBA pixels. `(x, y)` is
/// the run origin in `target`'s own coordinates.
pub(super) fn blit_mask(target: &mut Pixmap, x: i32, y: i32, mask: &GlyphMask<'_>, color: Rgba8) {
    let (tw, th) = (target.width() as i32, target.height() as i32);
    let left = x + mask.x;
    let top = y + mask.y;
    let x0 = left.max(0);
    let y0 = top.max(0);
    let x1 = (left + mask.width as i32).min(tw);
    let y1 = (top + mask.height as i32).min(th);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let (cr, cg, cb, ca) = (
        u32::from(color.r),
        u32::from(color.g),
        u32::from(color.b),
        u32::from(color.a),
    );
    let data = target.data_mut();
    for py in y0..y1 {
        let src_row = ((py - top) as usize) * mask.width as usize;
        let dst_row = (py as usize) * tw as usize * 4;
        for px in x0..x1 {
            let m = u32::from(mask.alpha[src_row + (px - left) as usize]);
            if m == 0 {
                continue;
            }
            let a = (m * ca + 127) / 255;
            if a == 0 {
                continue;
            }
            let inv = 255 - a;
            let d = &mut data[dst_row + px as usize * 4..dst_row + px as usize * 4 + 4];
            d[0] = ((cr * a + 127) / 255 + (u32::from(d[0]) * inv + 127) / 255).min(255) as u8;
            d[1] = ((cg * a + 127) / 255 + (u32::from(d[1]) * inv + 127) / 255).min(255) as u8;
            d[2] = ((cb * a + 127) / 255 + (u32::from(d[2]) * inv + 127) / 255).min(255) as u8;
            d[3] = (a + (u32::from(d[3]) * inv + 127) / 255).min(255) as u8;
        }
    }
}

/// Source-over of a layer onto `dst` with a constant opacity, all premultiplied RGBA8. `src` sits
/// at `src_bounds` and `dst` at `dst_bounds` (surface pixels); the layer lies inside `dst`. Most of
/// a layer is transparent, so empty source pixels are skipped.
pub(super) fn composite(
    dst: &mut Pixmap,
    dst_bounds: IRect,
    src: &Pixmap,
    src_bounds: IRect,
    opacity: f32,
) {
    let scale = (opacity.clamp(0.0, 1.0) * 256.0 + 0.5) as u32;
    if scale == 0 {
        return;
    }
    let dw = dst.width() as usize * 4;
    let sw = src.width() as usize * 4;
    let x_off = (src_bounds.x0 - dst_bounds.x0) as usize * 4;
    let y_off = (src_bounds.y0 - dst_bounds.y0) as usize;
    let src_data = src.data();
    let dst_data = dst.data_mut();
    for row in 0..src.height() as usize {
        let s_row = &src_data[row * sw..(row + 1) * sw];
        let d_start = (y_off + row) * dw + x_off;
        let d_row = &mut dst_data[d_start..d_start + sw];
        let (src_px, _) = s_row.as_chunks::<4>();
        let (dst_px, _) = d_row.as_chunks_mut::<4>();
        for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
            if s[3] == 0 {
                continue;
            }
            let sc = |c: u8| ((u32::from(c) * scale + 128) >> 8).min(255);
            let (r, g, b, a) = (sc(s[0]), sc(s[1]), sc(s[2]), sc(s[3]));
            if a == 0 {
                continue;
            }
            if d[3] == 0 {
                *d = [r as u8, g as u8, b as u8, a as u8];
                continue;
            }
            let inv = 255 - a;
            let mix = |s: u32, d: u8| (s + (u32::from(d) * inv + 127) / 255).min(255) as u8;
            d[0] = mix(r, d[0]);
            d[1] = mix(g, d[1]);
            d[2] = mix(b, d[2]);
            d[3] = mix(a, d[3]);
        }
    }
}
