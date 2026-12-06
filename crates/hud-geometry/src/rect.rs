/// Largest accepted buffer or image dimension.
pub const MAX_DIMENSION: u32 = 16384;

/// A rectangle in frame buffer pixels, origin at the top-left of the buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rect<T> {
    pub x: T,
    pub y: T,
    pub width: T,
    pub height: T,
}

impl Rect<u32> {
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub const fn right(&self) -> u64 {
        self.x as u64 + self.width as u64
    }

    pub const fn bottom(&self) -> u64 {
        self.y as u64 + self.height as u64
    }

    /// The part of the rectangle inside a buffer of `size`, `None` when nothing remains.
    pub fn clip(&self, size: BufferSize) -> Option<Self> {
        let x1 = self.right().min(u64::from(size.width));
        let y1 = self.bottom().min(u64::from(size.height));
        if u64::from(self.x) >= x1 || u64::from(self.y) >= y1 {
            return None;
        }
        Some(Self {
            x: self.x,
            y: self.y,
            width: (x1 - u64::from(self.x)) as u32,
            height: (y1 - u64::from(self.y)) as u32,
        })
    }
}

/// Width of the frames the 2560-calibrated HUD constants were measured on.
const CALIBRATION_WIDTH: u64 = 2560;

/// A 2560-calibrated horizontal measure `n` scaled to a frame of `width` pixels, rounded down.
pub fn scale_2560(n: u32, width: u32) -> u32 {
    (u64::from(n) * u64::from(width) / CALIBRATION_WIDTH) as u32
}

/// A 2560-calibrated rectangle scaled to a frame of `width` pixels. Both edges are scaled and
/// rounded down, so the size is the difference of the scaled edges.
pub fn scaled_rect_2560(width: u32, x: u32, y: u32, w: u32, h: u32) -> Rect<u32> {
    let left = scale_2560(x, width);
    let top = scale_2560(y, width);
    Rect {
        x: left,
        y: top,
        width: scale_2560(x + w, width) - left,
        height: scale_2560(y + h, width) - top,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BufferSize {
    pub width: u32,
    pub height: u32,
}

impl BufferSize {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub const fn full_rect(&self) -> Rect<u32> {
        Rect::new(0, 0, self.width, self.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_uses_wide_edges_and_preserves_empty_size_semantics() {
        let wide = Rect::new(u32::MAX - 3, 7, 20, u32::MAX);
        assert_eq!(wide.right(), u64::from(u32::MAX) + 17);
        assert_eq!(wide.bottom(), u64::from(u32::MAX) + 7);
        assert_eq!(
            wide.clip(BufferSize::new(u32::MAX, 10)),
            Some(Rect::new(u32::MAX - 3, 7, 3, 3))
        );
        assert_eq!(wide.clip(BufferSize::new(0, 10)), None);
        assert!(BufferSize::new(0, 10).is_empty());
        assert_eq!(BufferSize::new(4, 5).full_rect(), Rect::new(0, 0, 4, 5));
    }

    #[test]
    fn calibration_scaling_rounds_each_edge_down() {
        assert_eq!(scale_2560(1000, 2560), 1000);
        assert_eq!(scale_2560(1000, 1920), 750);
        assert_eq!(scale_2560(7, 1280), 3);
        // Edges 3 and 10 scale to 1 and 5 at half width, so the size is 4, not floor(7 / 2) = 3.
        assert_eq!(scaled_rect_2560(1280, 3, 3, 7, 7), Rect::new(1, 1, 4, 4));
        assert_eq!(scaled_rect_2560(2560, 5, 6, 7, 8), Rect::new(5, 6, 7, 8));
    }
}
