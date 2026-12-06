//! Where the overlay surface and the game sit, and the mappings between their spaces.
//!
//! Three spaces meet: global compositor logical coordinates, the overlay surface's buffer pixels
//! and (when a capture exists) the captured frame's buffer pixels. All conversions go through the
//! per-axis ratio `buffer size / logical size`, never through the scale factor directly, because
//! compositors round buffer sizes (a 1580x844 window at 1.6 has a 2528x1350 buffer, not
//! 2528x1350.4).

use capture::geometry::MAX_DIMENSION;
use capture::{BufferSize, FrameGeometry, LogicalRect, Scale120};
use thiserror::Error;

use crate::layout::HudFrame;
use crate::units::{PxPoint, PxRect, PxSize};

/// The buffer size of a surface covering `logical` at `scale`: each dimension is
/// `logical * scale / 120` rounded half up, in integer arithmetic (saturating at `u32::MAX`).
pub fn surface_buffer_size(logical: LogicalRect, scale: Scale120) -> BufferSize {
    let round = |v: u32| {
        let units = (u64::from(v) * u64::from(scale.get()) + 60) / 120;
        u32::try_from(units).unwrap_or(u32::MAX)
    };
    BufferSize::new(round(logical.width), round(logical.height))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum PlacementError {
    #[error("the overlay surface is empty")]
    EmptySurface,
    #[error("the overlay buffer would exceed {MAX_DIMENSION} pixels")]
    TooLarge,
    #[error("the game rectangle is empty")]
    EmptyGame,
    #[error("the game rectangle does not intersect the overlay surface")]
    GameOffSurface,
    #[error("the captured frame's output scale differs from the overlay surface's scale")]
    OutputScaleMismatch,
    #[error("the captured frame has no verified output placement")]
    UnplacedFrame,
}

/// The overlay surface and the game rectangle, validated together.
///
/// `surface` and `game` are in global logical coordinates; `buffer` is the surface's buffer size
/// ([`surface_buffer_size`]); `game_buffer` is the captured frame's buffer size when the game
/// rectangle came from a capture. Invariants: the surface and game are non-empty, the buffer is
/// at most 16384 per side, and the game rectangle overlaps the surface (it may stick out).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    surface: LogicalRect,
    scale: Scale120,
    buffer: BufferSize,
    game: LogicalRect,
    game_buffer: Option<BufferSize>,
}

impl Placement {
    /// A placement with the game rectangle from compositor IPC (no capture buffer).
    pub fn new(
        surface: LogicalRect,
        scale: Scale120,
        game: LogicalRect,
    ) -> Result<Self, PlacementError> {
        Self::build(surface, scale, game, None)
    }

    /// A placement with the game rectangle and buffer size taken from a captured frame. The
    /// frame's output scale must equal `scale`, otherwise [`PlacementError::OutputScaleMismatch`].
    pub fn from_frame(
        surface: LogicalRect,
        scale: Scale120,
        frame: &FrameGeometry,
    ) -> Result<Self, PlacementError> {
        if !frame.has_placement() {
            return Err(PlacementError::UnplacedFrame);
        }
        if frame.output().scale != scale {
            return Err(PlacementError::OutputScaleMismatch);
        }
        Self::build(
            surface,
            scale,
            frame.window_logical_rect(),
            Some(frame.buffer_px()),
        )
    }

    fn build(
        surface: LogicalRect,
        scale: Scale120,
        game: LogicalRect,
        game_buffer: Option<BufferSize>,
    ) -> Result<Self, PlacementError> {
        if surface.is_empty() {
            return Err(PlacementError::EmptySurface);
        }
        let buffer = surface_buffer_size(surface, scale);
        if buffer.width > MAX_DIMENSION || buffer.height > MAX_DIMENSION {
            return Err(PlacementError::TooLarge);
        }
        if buffer.is_empty() {
            return Err(PlacementError::EmptySurface);
        }
        if game.is_empty() {
            return Err(PlacementError::EmptyGame);
        }
        if surface.intersect(&game).is_none() {
            return Err(PlacementError::GameOffSurface);
        }
        Ok(Self {
            surface,
            scale,
            buffer,
            game,
            game_buffer,
        })
    }

    /// The surface in global logical coordinates.
    pub fn surface(&self) -> LogicalRect {
        self.surface
    }

    pub fn scale(&self) -> Scale120 {
        self.scale
    }

    /// The surface's buffer size in pixels.
    pub fn buffer(&self) -> BufferSize {
        self.buffer
    }

    /// The game rectangle in global logical coordinates.
    pub fn game(&self) -> LogicalRect {
        self.game
    }

    /// The captured frame's buffer size, when the placement came from a capture.
    pub fn game_buffer(&self) -> Option<BufferSize> {
        self.game_buffer
    }

    fn ratio(&self) -> (f64, f64) {
        (
            f64::from(self.buffer.width) / f64::from(self.surface.width),
            f64::from(self.buffer.height) / f64::from(self.surface.height),
        )
    }

    /// A point in global logical coordinates to surface pixels (may fall outside the surface).
    pub fn logical_to_px(&self, x: f64, y: f64) -> PxPoint {
        let (rx, ry) = self.ratio();
        PxPoint::new(
            ((x - f64::from(self.surface.x)) * rx) as f32,
            ((y - f64::from(self.surface.y)) * ry) as f32,
        )
    }

    /// The game rectangle in surface pixels; it can be fractional and can extend past the
    /// surface.
    pub fn game_rect_px(&self) -> PxRect {
        let (rx, ry) = self.ratio();
        let origin = self.logical_to_px(f64::from(self.game.x), f64::from(self.game.y));
        PxRect::new(
            origin.x,
            origin.y,
            (f64::from(self.game.width) * rx) as f32,
            (f64::from(self.game.height) * ry) as f32,
        )
    }

    /// A position in the captured frame's buffer pixels to surface pixels, through the game's
    /// logical rectangle: buffer `(0, 0)` and `(w, h)` land on the corners of
    /// [`game_rect_px`](Self::game_rect_px). `None` when the placement has no capture frame.
    pub fn game_buffer_to_px(&self, x: f64, y: f64) -> Option<PxPoint> {
        let gb = self.game_buffer?;
        let lx = f64::from(self.game.x) + x * f64::from(self.game.width) / f64::from(gb.width);
        let ly = f64::from(self.game.y) + y * f64::from(self.game.height) / f64::from(gb.height);
        Some(self.logical_to_px(lx, ly))
    }

    /// The game rectangle as the HUD frame layout works in.
    pub fn hud(&self) -> HudFrame {
        let r = self.game_rect_px();
        HudFrame::new(r.origin(), PxSize::new(r.width, r.height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture::{OutputInfo, SourceKind, Transform};

    fn lr(x: i32, y: i32, w: u32, h: u32) -> LogicalRect {
        LogicalRect::new(x, y, w, h)
    }

    fn near(a: f32, b: f32) {
        assert!((a - b).abs() < 0.01, "{a} != {b}");
    }

    fn frame(
        buffer: (u32, u32),
        window: LogicalRect,
        output: LogicalRect,
        scale: Scale120,
    ) -> FrameGeometry {
        FrameGeometry::new(
            BufferSize::new(buffer.0, buffer.1),
            window,
            OutputInfo {
                name: "DP-1".into(),
                logical_rect: output,
                scale,
            },
            scale,
            Transform::Normal,
            SourceKind::Window,
        )
        .unwrap()
    }

    #[test]
    fn buffer_size_rounds_half_up() {
        assert_eq!(
            surface_buffer_size(lr(0, 0, 2560, 1440), Scale120::ONE),
            BufferSize::new(2560, 1440)
        );
        assert_eq!(
            surface_buffer_size(lr(0, 0, 1600, 900), Scale120::new(192).unwrap()),
            BufferSize::new(2560, 1440)
        );
        // 5 * 1.5 = 7.5 -> 8; 3 * 1.5 = 4.5 -> 5
        assert_eq!(
            surface_buffer_size(lr(0, 0, 5, 3), Scale120::new(180).unwrap()),
            BufferSize::new(8, 5)
        );
        // 1 * 0.5 = 0.5 -> 1, and a tiny scale rounds down to 0
        assert_eq!(
            surface_buffer_size(lr(0, 0, 1, 1), Scale120::new(60).unwrap()),
            BufferSize::new(1, 1)
        );
        assert_eq!(
            surface_buffer_size(lr(0, 0, 1, 1), Scale120::new(1).unwrap()),
            BufferSize::new(0, 0)
        );
    }

    #[test]
    fn fullscreen_at_scale_one() {
        let p = Placement::new(lr(0, 0, 2560, 1440), Scale120::ONE, lr(0, 0, 2560, 1440)).unwrap();
        assert_eq!(p.buffer(), BufferSize::new(2560, 1440));
        assert_eq!(p.game_rect_px(), PxRect::new(0.0, 0.0, 2560.0, 1440.0));
        assert_eq!(p.logical_to_px(100.0, 50.0), PxPoint::new(100.0, 50.0));
        assert_eq!(p.game_buffer_to_px(1.0, 1.0), None);
        let hud = p.hud();
        assert_eq!(hud.origin, PxPoint::new(0.0, 0.0));
        assert_eq!(hud.size, PxSize::new(2560.0, 1440.0));
        assert_eq!(p.surface(), lr(0, 0, 2560, 1440));
        assert_eq!(p.scale(), Scale120::ONE);
        assert_eq!(p.game(), lr(0, 0, 2560, 1440));
        assert_eq!(p.game_buffer(), None);
    }

    #[test]
    fn fractional_scale_1_6() {
        let scale = Scale120::new(192).unwrap();
        let p = Placement::new(lr(0, 0, 1600, 900), scale, lr(0, 0, 1600, 900)).unwrap();
        assert_eq!(p.buffer(), BufferSize::new(2560, 1440));
        assert_eq!(p.game_rect_px(), PxRect::new(0.0, 0.0, 2560.0, 1440.0));
        assert_eq!(p.logical_to_px(800.0, 450.0), PxPoint::new(1280.0, 720.0));
        assert_eq!(p.hud().size, PxSize::new(2560.0, 1440.0));
    }

    #[test]
    fn scale_1_5_on_a_1080p_output() {
        let scale = Scale120::new(180).unwrap();
        let p = Placement::new(lr(0, 0, 1280, 720), scale, lr(0, 0, 1280, 720)).unwrap();
        assert_eq!(p.buffer(), BufferSize::new(1920, 1080));
        assert_eq!(p.game_rect_px(), PxRect::new(0.0, 0.0, 1920.0, 1080.0));
        assert_eq!(p.hud().unit(), 1.0);
    }

    #[test]
    fn game_on_the_second_monitor() {
        // Surface covers the second output at x=2560.
        let surface = lr(2560, 0, 1920, 1080);
        let p = Placement::new(surface, Scale120::ONE, surface).unwrap();
        assert_eq!(p.game_rect_px(), PxRect::new(0.0, 0.0, 1920.0, 1080.0));
        assert_eq!(p.logical_to_px(2560.0, 0.0), PxPoint::new(0.0, 0.0));
        assert_eq!(p.logical_to_px(3000.0, 100.0), PxPoint::new(440.0, 100.0));
        // A windowed game on that output.
        let p = Placement::new(surface, Scale120::ONE, lr(2660, 40, 1280, 720)).unwrap();
        assert_eq!(p.game_rect_px(), PxRect::new(100.0, 40.0, 1280.0, 720.0));
    }

    #[test]
    fn negative_origin_surfaces() {
        let surface = lr(-1920, 0, 1920, 1080);
        let p = Placement::new(surface, Scale120::ONE, lr(-1500, 100, 800, 600)).unwrap();
        assert_eq!(p.game_rect_px(), PxRect::new(420.0, 100.0, 800.0, 600.0));
    }

    #[test]
    fn window_with_a_rounded_capture_buffer() {
        let scale = Scale120::new(192).unwrap();
        let surface = lr(0, 0, 1600, 900);
        let game = lr(10, 20, 1580, 844);
        let f = frame((2528, 1350), game, surface, scale);
        let p = Placement::from_frame(surface, scale, &f).unwrap();
        assert_eq!(p.buffer(), BufferSize::new(2560, 1440));
        assert_eq!(p.game_buffer(), Some(BufferSize::new(2528, 1350)));
        let r = p.game_rect_px();
        near(r.x, 16.0);
        near(r.y, 32.0);
        near(r.width, 2528.0);
        near(r.height, 1350.4);
        let tl = p.game_buffer_to_px(0.0, 0.0).unwrap();
        let br = p.game_buffer_to_px(2528.0, 1350.0).unwrap();
        near(tl.x, r.x);
        near(tl.y, r.y);
        near(br.x, r.right());
        near(br.y, r.bottom());
        let tr = p.game_buffer_to_px(2528.0, 0.0).unwrap();
        let bl = p.game_buffer_to_px(0.0, 1350.0).unwrap();
        near(tr.x, r.right());
        near(tr.y, r.y);
        near(bl.x, r.x);
        near(bl.y, r.bottom());
        let hud = p.hud();
        near(hud.size.height, 1350.4);
    }

    #[test]
    fn partial_overlap_is_accepted() {
        let surface = lr(0, 0, 1920, 1080);
        let p = Placement::new(surface, Scale120::ONE, lr(1500, 800, 800, 600)).unwrap();
        assert_eq!(p.game_rect_px(), PxRect::new(1500.0, 800.0, 800.0, 600.0));
    }

    #[test]
    fn disjoint_game_is_rejected() {
        let surface = lr(0, 0, 1920, 1080);
        assert_eq!(
            Placement::new(surface, Scale120::ONE, lr(1920, 0, 100, 100)),
            Err(PlacementError::GameOffSurface)
        );
        assert_eq!(
            Placement::new(surface, Scale120::ONE, lr(-500, 0, 500, 100)),
            Err(PlacementError::GameOffSurface)
        );
    }

    #[test]
    fn empty_and_oversized_rectangles_are_rejected() {
        let ok = lr(0, 0, 100, 100);
        assert_eq!(
            Placement::new(lr(0, 0, 0, 100), Scale120::ONE, ok),
            Err(PlacementError::EmptySurface)
        );
        assert_eq!(
            Placement::new(ok, Scale120::ONE, lr(0, 0, 100, 0)),
            Err(PlacementError::EmptyGame)
        );
        assert_eq!(
            Placement::new(lr(0, 0, 10000, 100), Scale120::new(240).unwrap(), ok),
            Err(PlacementError::TooLarge)
        );
        assert_eq!(
            Placement::new(lr(0, 0, 16384, 100), Scale120::ONE, ok)
                .unwrap()
                .buffer(),
            BufferSize::new(16384, 100)
        );
    }

    #[test]
    fn scale_mismatch_is_rejected() {
        let output = lr(0, 0, 1600, 900);
        let f = frame(
            (2560, 1440),
            lr(0, 0, 1600, 900),
            output,
            Scale120::new(192).unwrap(),
        );
        assert_eq!(
            Placement::from_frame(output, Scale120::ONE, &f),
            Err(PlacementError::OutputScaleMismatch)
        );
        assert!(Placement::from_frame(output, Scale120::new(192).unwrap(), &f).is_ok());
    }
}
