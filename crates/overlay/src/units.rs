//! Surface-pixel geometry and colour. Coordinates use a top-left origin; fractional values are
//! snapped by the text and layout layers where needed.

use capture::{BufferRect, BufferSize};

/// A point in surface buffer pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PxPoint {
    pub x: f32,
    pub y: f32,
}

impl PxPoint {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// Both coordinates are finite.
    pub fn is_finite(&self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// A size in surface buffer pixels. A size with a width or height of zero or less is empty.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PxSize {
    pub width: f32,
    pub height: f32,
}

impl PxSize {
    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }
}

/// A rectangle in surface buffer pixels: left/top inclusive, right/bottom exclusive. It is empty
/// when `width <= 0` or `height <= 0`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PxRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl PxRect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// The rectangle at the origin covering a whole buffer.
    pub fn from_buffer_size(size: BufferSize) -> Self {
        Self::new(0.0, 0.0, size.width as f32, size.height as f32)
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Width or height is zero or negative (a NaN extent also counts as empty).
    pub fn is_empty(&self) -> bool {
        !(self.width > 0.0 && self.height > 0.0)
    }

    /// Every field is finite.
    pub fn is_finite(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
    }

    pub fn origin(&self) -> PxPoint {
        PxPoint::new(self.x, self.y)
    }

    pub fn size(&self) -> PxSize {
        PxSize::new(self.width, self.height)
    }

    /// The smallest rectangle covering both. An empty operand is ignored; two empty operands
    /// give `self`.
    pub fn union(&self, other: &Self) -> Self {
        if other.is_empty() {
            return *self;
        }
        if self.is_empty() {
            return *other;
        }
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.right().max(other.right());
        let y1 = self.bottom().max(other.bottom());
        Self::new(x0, y0, x1 - x0, y1 - y0)
    }

    /// The overlap, `None` when it is empty (rectangles that only touch do not overlap).
    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 > x0 && y1 > y0 {
            Some(Self::new(x0, y0, x1 - x0, y1 - y0))
        } else {
            None
        }
    }

    /// Half-open: the left and top edges are inside, the right and bottom edges are not.
    pub fn contains(&self, p: PxPoint) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    pub fn translate(&self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.width, self.height)
    }

    /// Grows every edge outward by `d` (inward when negative); the size changes by `2 * d`.
    pub fn inflate(&self, d: f32) -> Self {
        Self::new(
            self.x - d,
            self.y - d,
            self.width + 2.0 * d,
            self.height + 2.0 * d,
        )
    }

    /// The buffer pixels this rectangle touches: left and top round down, right and bottom round
    /// up, then the result is clipped to `size`. `None` when the rectangle is empty, not finite
    /// or nothing is left after clipping.
    pub fn to_buffer_rect(&self, size: BufferSize) -> Option<BufferRect> {
        if self.is_empty() || !self.is_finite() {
            return None;
        }
        let x0 = f64::from(self.x).floor().max(0.0);
        let y0 = f64::from(self.y).floor().max(0.0);
        let x1 = f64::from(self.right()).ceil().min(f64::from(size.width));
        let y1 = f64::from(self.bottom()).ceil().min(f64::from(size.height));
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some(BufferRect::new(
            x0 as u32,
            y0 as u32,
            (x1 - x0) as u32,
            (y1 - y0) as u32,
        ))
    }
}

/// An 8-bit colour with straight (non-premultiplied) alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgba8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba8 {
    pub const TRANSPARENT: Self = Self::new(0, 0, 0, 0);
    pub const BLACK: Self = Self::new(0, 0, 0, 255);
    pub const WHITE: Self = Self::new(255, 255, 255, 255);

    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// The same colour with a different alpha.
    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// Parses `#rrggbb` (opaque) or `#rrggbbaa`; the `#` is required, digits are case
    /// insensitive. `None` for anything else.
    pub fn from_hex(s: &str) -> Option<Self> {
        let digits = s.strip_prefix('#')?;
        if !digits.is_ascii() || !matches!(digits.len(), 6 | 8) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).ok();
        let a = if digits.len() == 8 { byte(6)? } else { 255 };
        Some(Self::new(byte(0)?, byte(2)?, byte(4)?, a))
    }
}
