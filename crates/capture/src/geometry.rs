//! Coordinate contract between captured frames and overlay placement.
//!
//! Three spaces meet here: frame buffer pixels, global compositor logical coordinates and
//! output-local logical coordinates. Overlay positions derive only from [`FrameGeometry`].

use thiserror::Error;

pub use hud_geometry::{BufferSize, MAX_DIMENSION};
/// A rectangle in frame buffer pixels.
pub type BufferRect = hud_geometry::Rect<u32>;

/// Scale in 1/120 units, the `wp_fractional_scale_v1` convention.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Scale120(u32);

impl Scale120 {
    pub const ONE: Self = Self(120);

    /// `None` for zero.
    pub const fn new(value: u32) -> Option<Self> {
        if value == 0 { None } else { Some(Self(value)) }
    }

    /// Rounds to the nearest 1/120; `None` for non-finite, non-positive or unrepresentable
    /// values.
    pub fn from_f64(scale: f64) -> Option<Self> {
        if !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        let units = (scale * 120.0).round();
        if units < 1.0 || units > f64::from(u32::MAX) {
            return None;
        }
        Some(Self(units as u32))
    }

    pub const fn get(self) -> u32 {
        self.0
    }

    pub fn as_f64(self) -> f64 {
        f64::from(self.0) / 120.0
    }

    /// `round(logical * scale / 120)`, halves up, saturating at `u32::MAX`.
    pub fn scale_round(self, logical: u32) -> u32 {
        let units = (u64::from(logical) * u64::from(self.0) + 60) / 120;
        u32::try_from(units).unwrap_or(u32::MAX)
    }
}

/// A rectangle in global compositor logical coordinates; the origin may be negative.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LogicalRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl LogicalRect {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(&self) -> i64 {
        self.x as i64 + self.width as i64
    }

    pub const fn bottom(&self) -> i64 {
        self.y as i64 + self.height as i64
    }

    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// The overlap of two rectangles, `None` when it is empty.
    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let x0 = i64::from(self.x.max(other.x));
        let y0 = i64::from(self.y.max(other.y));
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some(Self {
            x: x0 as i32,
            y: y0 as i32,
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        })
    }

    /// Moves the origin by (`dx`, `dy`), saturating at the `i32` range.
    pub const fn translate(&self, dx: i32, dy: i32) -> Self {
        Self {
            x: self.x.saturating_add(dx),
            y: self.y.saturating_add(dy),
            width: self.width,
            height: self.height,
        }
    }
}

/// `wl_output.transform` values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Transform {
    Normal,
    R90,
    R180,
    R270,
    Flipped,
    Flipped90,
    Flipped180,
    Flipped270,
}

impl Transform {
    pub const fn from_wl(value: u32) -> Option<Self> {
        Some(match value {
            0 => Self::Normal,
            1 => Self::R90,
            2 => Self::R180,
            3 => Self::R270,
            4 => Self::Flipped,
            5 => Self::Flipped90,
            6 => Self::Flipped180,
            7 => Self::Flipped270,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceKind {
    Window,
    Output,
}

impl SourceKind {
    /// Frames of a monitor can show Voidview's own overlay; frames of the game's window never do.
    /// Consumers must account for overlay pixels. The kiosk poller rejects such frames because
    /// its chips cannot be reliably correlated with the captured presentation.
    pub const fn may_contain_overlay(self) -> bool {
        matches!(self, Self::Output)
    }
}

/// An output's position and logical size in global compositor coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputInfo {
    pub name: String,
    pub logical_rect: LogicalRect,
    pub scale: Scale120,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum GeometryError {
    #[error("buffer or window is empty")]
    Empty,
    #[error("buffer or window exceeds {MAX_DIMENSION} pixels")]
    TooLarge,
    #[error("unsupported output transform {0:?}")]
    UnsupportedTransform(Transform),
    #[error("an output source must cover exactly the output's logical rectangle")]
    OutputMismatch,
    #[error("buffer is {got:?} but the window size and scale give {expected:?}")]
    ScaleMismatch {
        expected: BufferSize,
        got: BufferSize,
    },
}

/// Where one captured frame sits in the compositor's coordinate space.
///
/// The whole buffer maps onto the whole `window_logical_rect`, per axis, with exact integer
/// arithmetic: the compositor rounds the buffer size, so `scale_120` is only validated against
/// it and never used to convert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameGeometry {
    buffer_px: BufferSize,
    window_logical_rect: LogicalRect,
    output: OutputInfo,
    scale_120: Scale120,
    transform: Transform,
    source: SourceKind,
    x11_window: Option<(u32, Option<u32>)>,
    win32_window: Option<(u64, u32)>,
    foreign_toplevel: Option<std::sync::Arc<str>>,
    portal_generation: Option<u64>,
    portal_placement_since: Option<std::time::Instant>,
}

impl FrameGeometry {
    /// Validates the combination: both rectangles non-empty and at most [`MAX_DIMENSION`], the
    /// transform `Normal`, an output source covering exactly the output, and each buffer
    /// dimension within one pixel of `round(logical * scale_120 / 120)`.
    pub fn new(
        buffer_px: BufferSize,
        window_logical_rect: LogicalRect,
        output: OutputInfo,
        scale_120: Scale120,
        transform: Transform,
        source: SourceKind,
    ) -> Result<Self, GeometryError> {
        if buffer_px.is_empty() || window_logical_rect.is_empty() {
            return Err(GeometryError::Empty);
        }
        let dims = [
            buffer_px.width,
            buffer_px.height,
            window_logical_rect.width,
            window_logical_rect.height,
        ];
        if dims.iter().any(|&d| d > MAX_DIMENSION) {
            return Err(GeometryError::TooLarge);
        }
        if transform != Transform::Normal {
            return Err(GeometryError::UnsupportedTransform(transform));
        }
        if source == SourceKind::Output && window_logical_rect != output.logical_rect {
            return Err(GeometryError::OutputMismatch);
        }
        let expected = BufferSize::new(
            scale_120.scale_round(window_logical_rect.width),
            scale_120.scale_round(window_logical_rect.height),
        );
        if buffer_px.width.abs_diff(expected.width) > 1
            || buffer_px.height.abs_diff(expected.height) > 1
        {
            return Err(GeometryError::ScaleMismatch {
                expected,
                got: buffer_px,
            });
        }
        Ok(Self {
            buffer_px,
            window_logical_rect,
            output,
            scale_120,
            transform,
            source,
            x11_window: None,
            win32_window: None,
            foreign_toplevel: None,
            portal_generation: None,
            portal_placement_since: None,
        })
    }

    /// Window pixels without a verified mapping into the compositor's coordinate space.
    /// Recognition can use the pixel bounds while placement remains unavailable.
    pub fn window_pixels(buffer_px: BufferSize) -> Result<Self, GeometryError> {
        let rect = LogicalRect::new(0, 0, buffer_px.width, buffer_px.height);
        Self::new(
            buffer_px,
            rect,
            OutputInfo {
                name: String::new(),
                logical_rect: rect,
                scale: Scale120::ONE,
            },
            Scale120::ONE,
            Transform::Normal,
            SourceKind::Window,
        )
    }

    /// A named compositor output is required for overlay placement.
    pub fn has_placement(&self) -> bool {
        !self.output.name.is_empty()
    }

    #[must_use]
    pub fn with_portal_generation(mut self, generation: u64) -> Self {
        self.portal_generation = Some(generation);
        self
    }

    pub fn portal_generation(&self) -> Option<u64> {
        self.portal_generation
    }

    #[must_use]
    pub fn with_portal_placement_since(mut self, since: std::time::Instant) -> Self {
        self.portal_placement_since = Some(since);
        self
    }

    pub fn portal_placement_since(&self) -> Option<std::time::Instant> {
        self.portal_placement_since
    }

    /// Associate the X11 window and its process ID, when advertised, with this frame.
    #[must_use]
    pub fn with_x11_window(mut self, xid: u32, pid: Option<u32>) -> Self {
        self.x11_window = Some((xid, pid));
        self
    }

    pub fn x11_window(&self) -> Option<(u32, Option<u32>)> {
        self.x11_window
    }

    /// Associate a verified Windows window and process with this frame.
    #[must_use]
    pub fn with_win32_window(mut self, hwnd: u64, pid: u32) -> Self {
        self.win32_window = Some((hwnd, pid));
        self
    }

    /// Windows window and process verified for this frame, if available.
    pub fn win32_window(&self) -> Option<(u64, u32)> {
        self.win32_window
    }

    #[must_use]
    pub fn with_foreign_toplevel(mut self, identifier: &str) -> Self {
        self.foreign_toplevel = Some(identifier.into());
        self
    }

    pub fn foreign_toplevel(&self) -> Option<&str> {
        self.foreign_toplevel.as_deref()
    }

    /// Whether both frames carry the same available capture-window identities.
    pub fn same_capture_window(&self, other: &Self) -> bool {
        self.x11_window == other.x11_window
            && self.win32_window == other.win32_window
            && self.portal_generation == other.portal_generation
            && self.foreign_toplevel == other.foreign_toplevel
    }

    pub fn buffer_px(&self) -> BufferSize {
        self.buffer_px
    }

    pub fn window_logical_rect(&self) -> LogicalRect {
        self.window_logical_rect
    }

    pub fn output(&self) -> &OutputInfo {
        &self.output
    }

    pub fn scale_120(&self) -> Scale120 {
        self.scale_120
    }

    pub fn transform(&self) -> Transform {
        self.transform
    }

    pub fn source(&self) -> SourceKind {
        self.source
    }

    /// The whole buffer.
    pub fn buffer_rect(&self) -> BufferRect {
        self.buffer_px.full_rect()
    }

    /// Global logical coordinates covering every buffer pixel of `r` (clipped to the buffer
    /// first): left and top round down, right and bottom round up. A rectangle with nothing
    /// left after clipping gives an empty rectangle at the window's origin. Coordinates
    /// saturate at the `i32` range.
    pub fn buffer_to_logical(&self, r: BufferRect) -> LogicalRect {
        let win = self.window_logical_rect;
        let Some(r) = r.clip(self.buffer_px) else {
            return LogicalRect::new(win.x, win.y, 0, 0);
        };
        let (bw, bh) = (
            i64::from(self.buffer_px.width),
            i64::from(self.buffer_px.height),
        );
        let (ww, wh) = (i64::from(win.width), i64::from(win.height));
        let (x0, x1) = (i64::from(r.x), r.right() as i64);
        let (y0, y1) = (i64::from(r.y), r.bottom() as i64);
        let (lx0, lx1) = (x0 * ww / bw, div_ceil(x1 * ww, bw));
        let (ly0, ly1) = (y0 * wh / bh, div_ceil(y1 * wh, bh));
        LogicalRect {
            x: saturate_i32(i64::from(win.x) + lx0),
            y: saturate_i32(i64::from(win.y) + ly0),
            width: (lx1 - lx0) as u32,
            height: (ly1 - ly0) as u32,
        }
    }

    /// The buffer pixels covering `r` after clipping it to the window, rounded outward; `None`
    /// when nothing remains.
    pub fn logical_to_buffer(&self, r: LogicalRect) -> Option<BufferRect> {
        let win = self.window_logical_rect;
        if r.is_empty() {
            return None;
        }
        let (bw, bh) = (
            i64::from(self.buffer_px.width),
            i64::from(self.buffer_px.height),
        );
        let (ww, wh) = (i64::from(win.width), i64::from(win.height));
        let lx0 = (i64::from(r.x) - i64::from(win.x)).max(0);
        let ly0 = (i64::from(r.y) - i64::from(win.y)).max(0);
        let lx1 = (r.right() - i64::from(win.x)).min(ww);
        let ly1 = (r.bottom() - i64::from(win.y)).min(wh);
        if lx0 >= lx1 || ly0 >= ly1 {
            return None;
        }
        let (x0, x1) = (lx0 * bw / ww, div_ceil(lx1 * bw, ww).min(bw));
        let (y0, y1) = (ly0 * bh / wh, div_ceil(ly1 * bh, wh).min(bh));
        Some(BufferRect {
            x: x0 as u32,
            y: y0 as u32,
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        })
    }

    /// `r` relative to the output's origin, for layer-shell surfaces, which are positioned per
    /// output.
    pub fn output_local(&self, r: LogicalRect) -> LogicalRect {
        let origin = self.output.logical_rect;
        r.translate(origin.x.saturating_neg(), origin.y.saturating_neg())
    }
}

/// `ceil(n / d)` for `n >= 0`, `d > 0`.
fn div_ceil(n: i64, d: i64) -> i64 {
    (n + d - 1) / d
}

fn saturate_i32(v: i64) -> i32 {
    v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(rect: LogicalRect, scale: Scale120) -> OutputInfo {
        OutputInfo {
            name: "DP-1".into(),
            logical_rect: rect,
            scale,
        }
    }

    fn window_geometry(
        buffer: (u32, u32),
        window: LogicalRect,
        out: LogicalRect,
        scale: Scale120,
    ) -> Result<FrameGeometry, GeometryError> {
        FrameGeometry::new(
            BufferSize::new(buffer.0, buffer.1),
            window,
            output(out, scale),
            scale,
            Transform::Normal,
            SourceKind::Window,
        )
    }

    #[test]
    fn scale_rounds_to_nearest_120th() {
        assert_eq!(Scale120::from_f64(1.5).unwrap().get(), 180);
        assert_eq!(Scale120::from_f64(1.6).unwrap().get(), 192);
        assert_eq!(Scale120::from_f64(1.25).unwrap().get(), 150);
        assert_eq!(Scale120::from_f64(1.0), Some(Scale120::ONE));
        assert_eq!(Scale120::from_f64(1.0 / 3.0).unwrap().get(), 40);
        assert_eq!(Scale120::from_f64(1.004).unwrap().get(), 120);
        assert_eq!(Scale120::from_f64(1.005).unwrap().get(), 121);
    }

    #[test]
    fn scale_rejects_invalid_values() {
        for v in [
            0.0,
            -1.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            0.001,
            1e12,
        ] {
            assert_eq!(Scale120::from_f64(v), None, "{v}");
        }
        assert_eq!(Scale120::new(0), None);
        assert_eq!(Scale120::new(180).unwrap().as_f64(), 1.5);
    }

    #[test]
    fn transform_from_wl_covers_zero_to_seven() {
        assert_eq!(Transform::from_wl(0), Some(Transform::Normal));
        assert_eq!(Transform::from_wl(3), Some(Transform::R270));
        assert_eq!(Transform::from_wl(7), Some(Transform::Flipped270));
        assert_eq!(Transform::from_wl(8), None);
    }

    #[test]
    fn only_output_sources_may_contain_the_overlay() {
        assert!(SourceKind::Output.may_contain_overlay());
        assert!(!SourceKind::Window.may_contain_overlay());
    }

    #[test]
    fn logical_rect_edges_intersection_and_translation() {
        let a = LogicalRect::new(-100, 10, 300, 50);
        assert_eq!((a.right(), a.bottom()), (200, 60));
        assert!(!a.is_empty());
        assert!(LogicalRect::new(0, 0, 0, 5).is_empty());
        let b = LogicalRect::new(100, 0, 500, 30);
        assert_eq!(a.intersect(&b), Some(LogicalRect::new(100, 10, 100, 20)));
        assert_eq!(a.intersect(&LogicalRect::new(200, 10, 5, 5)), None);
        assert_eq!(a.translate(100, -10), LogicalRect::new(0, 0, 300, 50));
        let edge = LogicalRect::new(i32::MAX, 0, 10, 10);
        assert_eq!(edge.right(), i64::from(i32::MAX) + 10);
        assert_eq!(edge.translate(5, 0).x, i32::MAX);
    }

    #[test]
    fn buffer_rect_clip() {
        let size = BufferSize::new(100, 50);
        assert_eq!(
            BufferRect::new(90, 40, 30, 30).clip(size),
            Some(BufferRect::new(90, 40, 10, 10))
        );
        assert_eq!(BufferRect::new(100, 0, 5, 5).clip(size), None);
        assert_eq!(BufferRect::new(0, 50, 5, 5).clip(size), None);
        assert_eq!(BufferRect::new(3, 3, 0, 5).clip(size), None);
        assert_eq!(BufferRect::new(u32::MAX, 0, u32::MAX, 1).clip(size), None);
    }

    #[test]
    fn rejects_empty_and_oversized() {
        let r = LogicalRect::new(0, 0, 100, 100);
        assert_eq!(
            window_geometry((0, 100), r, r, Scale120::ONE),
            Err(GeometryError::Empty)
        );
        assert_eq!(
            window_geometry((100, 100), LogicalRect::new(0, 0, 0, 100), r, Scale120::ONE),
            Err(GeometryError::Empty)
        );
        let big = LogicalRect::new(0, 0, 16385, 100);
        assert_eq!(
            window_geometry((16385, 100), big, big, Scale120::ONE),
            Err(GeometryError::TooLarge)
        );
        let max = LogicalRect::new(0, 0, 16384, 16384);
        assert!(window_geometry((16384, 16384), max, max, Scale120::ONE).is_ok());
    }

    #[test]
    fn rejects_non_normal_transform() {
        let r = LogicalRect::new(0, 0, 100, 100);
        let result = FrameGeometry::new(
            BufferSize::new(100, 100),
            r,
            output(r, Scale120::ONE),
            Scale120::ONE,
            Transform::R90,
            SourceKind::Window,
        );
        assert_eq!(
            result,
            Err(GeometryError::UnsupportedTransform(Transform::R90))
        );
    }

    #[test]
    fn output_source_needs_equal_rects() {
        let out = LogicalRect::new(0, 0, 1920, 1080);
        let build = |window: LogicalRect| {
            FrameGeometry::new(
                BufferSize::new(window.width, window.height),
                window,
                output(out, Scale120::ONE),
                Scale120::ONE,
                Transform::Normal,
                SourceKind::Output,
            )
        };
        assert!(build(out).is_ok());
        assert_eq!(
            build(LogicalRect::new(0, 0, 1280, 720)),
            Err(GeometryError::OutputMismatch)
        );
        assert_eq!(
            build(LogicalRect::new(1, 0, 1920, 1080)),
            Err(GeometryError::OutputMismatch)
        );
    }

    #[test]
    fn scale_mismatch_beyond_one_pixel_is_rejected() {
        let r = LogicalRect::new(0, 0, 1601, 901);
        let scale = Scale120::from_f64(1.25).unwrap();
        // 1601 * 1.25 = 2001.25 -> 2001; 901 * 1.25 = 1126.25 -> 1126.
        assert!(window_geometry((2001, 1126), r, r, scale).is_ok());
        assert!(window_geometry((2002, 1125), r, r, scale).is_ok());
        assert!(window_geometry((2000, 1127), r, r, scale).is_ok());
        assert_eq!(
            window_geometry((2003, 1126), r, r, scale),
            Err(GeometryError::ScaleMismatch {
                expected: BufferSize::new(2001, 1126),
                got: BufferSize::new(2003, 1126),
            })
        );
        assert!(matches!(
            window_geometry((2001, 1124), r, r, scale),
            Err(GeometryError::ScaleMismatch { .. })
        ));
        assert!(matches!(
            window_geometry((1601, 901), r, r, scale),
            Err(GeometryError::ScaleMismatch { .. })
        ));
    }

    #[test]
    fn hyprland_rounding_within_one_pixel_is_accepted() {
        // 1.6 on 2560x1440: logical 1600x900, exact.
        let scale = Scale120::from_f64(1.6).unwrap();
        let out = LogicalRect::new(0, 0, 1600, 900);
        assert!(window_geometry((2560, 1440), out, out, scale).is_ok());
        // A window of 1001x777 logical: 1601.6 -> 1602 and 1243.2 -> 1243; Hyprland may floor.
        let w = LogicalRect::new(10, 20, 1001, 777);
        assert!(window_geometry((1602, 1243), w, out, scale).is_ok());
        assert!(window_geometry((1601, 1243), w, out, scale).is_ok());
        assert!(window_geometry((1603, 1244), w, out, scale).is_ok());
    }

    #[test]
    fn unit_scale_is_identity_with_origin() {
        let win = LogicalRect::new(100, 50, 640, 480);
        let out = LogicalRect::new(0, 0, 1920, 1080);
        let g = window_geometry((640, 480), win, out, Scale120::ONE).unwrap();
        let r = g.buffer_to_logical(BufferRect::new(10, 20, 30, 40));
        assert_eq!(r, LogicalRect::new(110, 70, 30, 40));
        assert_eq!(
            g.logical_to_buffer(r),
            Some(BufferRect::new(10, 20, 30, 40))
        );
    }

    #[test]
    fn mapping_at_scale_1_6_on_1440p() {
        let out = LogicalRect::new(0, 0, 1600, 900);
        let scale = Scale120::from_f64(1.6).unwrap();
        let g = window_geometry((2560, 1440), out, out, scale).unwrap();
        // 1.6 buffer pixels per logical pixel: pixels 0..=1 sit in logical 0..1.25.
        assert_eq!(
            g.buffer_to_logical(BufferRect::new(0, 0, 2, 2)),
            LogicalRect::new(0, 0, 2, 2)
        );
        assert_eq!(
            g.buffer_to_logical(BufferRect::new(3, 3, 1, 1)),
            LogicalRect::new(1, 1, 2, 2)
        );
        assert_eq!(
            g.logical_to_buffer(LogicalRect::new(100, 50, 10, 10)),
            Some(BufferRect::new(160, 80, 16, 16))
        );
        assert_eq!(
            g.logical_to_buffer(LogicalRect::new(1, 1, 1, 1)),
            Some(BufferRect::new(1, 1, 3, 3))
        );
    }

    #[test]
    fn mapping_at_scale_1_25_with_odd_sizes() {
        let scale = Scale120::from_f64(1.25).unwrap();
        let win = LogicalRect::new(7, 3, 801, 601);
        let out = LogicalRect::new(0, 0, 1536, 864);
        // 801 * 1.25 = 1001.25, 601 * 1.25 = 751.25
        let g = window_geometry((1001, 751), win, out, scale).unwrap();
        assert_eq!(g.buffer_to_logical(g.buffer_rect()), win);
        // The last buffer column lies in the last logical column; the last logical column is
        // 1001/801 buffer pixels wide, so it also covers part of the one before.
        assert_eq!(
            g.buffer_to_logical(BufferRect::new(1000, 750, 1, 1)),
            LogicalRect::new(7 + 800, 3 + 600, 1, 1)
        );
        assert_eq!(
            g.logical_to_buffer(LogicalRect::new(7 + 800, 3 + 600, 1, 1)),
            Some(BufferRect::new(999, 749, 2, 2))
        );
    }

    #[test]
    fn mapping_at_scale_2() {
        let scale = Scale120::new(240).unwrap();
        let out = LogicalRect::new(0, 0, 1920, 1080);
        let g = window_geometry((3840, 2160), out, out, scale).unwrap();
        assert_eq!(
            g.buffer_to_logical(BufferRect::new(5, 7, 10, 10)),
            LogicalRect::new(2, 3, 6, 6)
        );
        assert_eq!(
            g.logical_to_buffer(LogicalRect::new(2, 3, 6, 6)),
            Some(BufferRect::new(4, 6, 12, 12))
        );
    }

    #[test]
    fn window_on_a_monitor_left_of_the_origin() {
        let out = LogicalRect::new(-1600, -100, 1600, 900);
        let win = LogicalRect::new(-1500, -50, 800, 450);
        let scale = Scale120::from_f64(1.6).unwrap();
        let g = window_geometry((1280, 720), win, out, scale).unwrap();
        let r = g.buffer_to_logical(BufferRect::new(160, 160, 160, 80));
        assert_eq!(r, LogicalRect::new(-1400, -50 + 100, 100, 50));
        assert_eq!(
            g.logical_to_buffer(r),
            Some(BufferRect::new(160, 160, 160, 80))
        );
        assert_eq!(g.output_local(r), LogicalRect::new(200, 150, 100, 50));
        assert_eq!(
            g.output_local(LogicalRect::new(-1600, -100, 5, 5)),
            LogicalRect::new(0, 0, 5, 5)
        );
    }

    #[test]
    fn full_buffer_maps_to_full_window_and_back() {
        let out = LogicalRect::new(0, 0, 1600, 900);
        let scale = Scale120::from_f64(1.6).unwrap();
        let g = window_geometry((2560, 1440), out, out, scale).unwrap();
        assert_eq!(g.buffer_to_logical(g.buffer_rect()), out);
        assert_eq!(g.logical_to_buffer(out), Some(g.buffer_rect()));
    }

    #[test]
    fn clipping_and_empty_results() {
        let win = LogicalRect::new(100, 100, 200, 100);
        let out = LogicalRect::new(0, 0, 1920, 1080);
        let g = window_geometry((200, 100), win, out, Scale120::ONE).unwrap();
        assert_eq!(
            g.buffer_to_logical(BufferRect::new(150, 50, 500, 500)),
            LogicalRect::new(250, 150, 50, 50)
        );
        assert_eq!(
            g.buffer_to_logical(BufferRect::new(200, 0, 5, 5)),
            LogicalRect::new(100, 100, 0, 0)
        );
        assert_eq!(
            g.logical_to_buffer(LogicalRect::new(0, 0, 150, 150)),
            Some(BufferRect::new(0, 0, 50, 50))
        );
        assert_eq!(g.logical_to_buffer(LogicalRect::new(0, 0, 100, 100)), None);
        assert_eq!(
            g.logical_to_buffer(LogicalRect::new(300, 100, 10, 10)),
            None
        );
        assert_eq!(g.logical_to_buffer(LogicalRect::new(150, 150, 0, 10)), None);
    }

    #[test]
    fn output_local_subtracts_the_output_origin() {
        let out = LogicalRect::new(1920, 0, 2560, 1440);
        let g = window_geometry(
            (100, 100),
            LogicalRect::new(2000, 10, 100, 100),
            out,
            Scale120::ONE,
        )
        .unwrap();
        assert_eq!(
            g.output_local(LogicalRect::new(2000, 10, 30, 30)),
            LogicalRect::new(80, 10, 30, 30)
        );
    }

    #[test]
    fn accessors_return_the_inputs() {
        let out = LogicalRect::new(0, 0, 1920, 1080);
        let g = window_geometry((1920, 1080), out, out, Scale120::ONE).unwrap();
        assert_eq!(g.buffer_px(), BufferSize::new(1920, 1080));
        assert_eq!(g.window_logical_rect(), out);
        assert_eq!(g.output().name, "DP-1");
        assert_eq!(g.scale_120(), Scale120::ONE);
        assert_eq!(g.transform(), Transform::Normal);
        assert_eq!(g.source(), SourceKind::Window);
        assert_eq!(g.win32_window(), None);
        assert_eq!(
            g.with_win32_window(123, 456).win32_window(),
            Some((123, 456))
        );
    }

    #[test]
    fn x11_frame_identity_distinguishes_window_and_process_changes() {
        let rect = LogicalRect::new(0, 0, 1920, 1080);
        let unbound = window_geometry((1920, 1080), rect, rect, Scale120::ONE).unwrap();
        let bound = unbound.clone().with_x11_window(123, Some(456));
        assert_eq!(bound.x11_window(), Some((123, Some(456))));
        assert!(bound.same_capture_window(&bound));
        assert!(!bound.same_capture_window(&unbound));
        assert!(!bound.same_capture_window(&unbound.clone().with_x11_window(124, Some(456))));
        assert!(!bound.same_capture_window(&unbound.with_x11_window(123, None)));
    }
}
