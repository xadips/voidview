//! Maps 1920x1080 HUD design coordinates to the game's surface rectangle. Warframe scales the
//! interface with window height and centres it horizontally; Legacy and the size slider shrink it
//! about the window's centre.

use hud_geometry::Interface;

use crate::units::{PxPoint, PxRect, PxSize};

/// Design-coordinate calibration height.
pub const CALIBRATION_HEIGHT: f64 = 1080.0;
/// Horizontal centre of the 1920-wide calibration.
pub const CALIBRATION_CENTRE_X: f64 = 960.0;

/// Game rectangle in surface pixels. `origin` and `size` may be fractional or extend past the
/// surface. Interface scaling shrinks coordinates about the window centre; scale 1.0 is the
/// unmodified calibration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HudFrame {
    pub origin: PxPoint,
    pub size: PxSize,
    /// The interface's scale against Full ([`Interface::ui_scale`]); 1.0 is Full.
    scale: f64,
    /// Surface pixels the HUD sits right of the window's centre line beyond what the scale
    /// explains ([`Interface::block_shift`]).
    shift_x: f64,
}

impl HudFrame {
    pub const fn new(origin: PxPoint, size: PxSize) -> Self {
        Self {
            origin,
            size,
            scale: 1.0,
            shift_x: 0.0,
        }
    }

    /// The frame for a game window drawn in `interface`: its scale on this window's height, and
    /// Legacy's measured offset from the centre line.
    pub fn with_interface(mut self, interface: Interface) -> Self {
        // The window's height in game pixels is what the fixed-pixel Legacy scale divides by,
        // and a surface pixel is a game pixel (the frame is the game's own rectangle).
        let height = self.size.height.round().max(1.0) as u32;
        self.scale = f64::from(interface.ui_scale(height));
        self.shift_x = f64::from(interface.block_shift());
        self
    }

    pub const fn interface_scale(&self) -> f64 {
        self.scale
    }

    const fn is_calibration(&self) -> bool {
        self.scale == 1.0 && self.shift_x == 0.0
    }

    /// Surface pixels per design pixel: `size.height / 1080` at Full, times the interface scale.
    pub fn unit(&self) -> f64 {
        f64::from(self.size.height) / CALIBRATION_HEIGHT * self.scale
    }

    /// Maps a design `x` measured on the 1920-wide calibration from its centre line: the HUD
    /// stays centred, so extra width on ultrawide screens falls equally on both sides.
    pub fn x_from_centre(&self, design_x: f64) -> f32 {
        (f64::from(self.origin.x)
            + f64::from(self.size.width) / 2.0
            + self.shift_x
            + (design_x - CALIBRATION_CENTRE_X) * self.unit()) as f32
    }

    /// Maps a design `x` measured from the left edge of the window.
    pub fn x_from_left(&self, design_x: f64) -> f32 {
        if self.is_calibration() {
            return (f64::from(self.origin.x) + design_x * self.unit()) as f32;
        }
        let full = f64::from(self.size.height) / CALIBRATION_HEIGHT;
        let half = f64::from(self.size.width) / 2.0;
        (f64::from(self.origin.x) + half + self.shift_x + (design_x * full - half) * self.scale)
            as f32
    }

    /// Maps a design `y` measured from the top of the window.
    pub fn y(&self, design_y: f64) -> f32 {
        if self.is_calibration() {
            return (f64::from(self.origin.y) + design_y * self.unit()) as f32;
        }
        let full = f64::from(self.size.height) / CALIBRATION_HEIGHT;
        let half = f64::from(self.size.height) / 2.0;
        (f64::from(self.origin.y) + half + (design_y * full - half) * self.scale) as f32
    }

    pub fn len(&self, design: f64) -> f32 {
        (design * self.unit()) as f32
    }

    pub fn point(&self, p: DesignPoint) -> PxPoint {
        let x = match p.x {
            DesignX::FromCentre(x) => self.x_from_centre(x),
            DesignX::FromLeft(x) => self.x_from_left(x),
        };
        PxPoint::new(x, self.y(p.y))
    }
}

/// Horizontal reference used by a design coordinate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DesignX {
    /// Design pixels on the 1920 calibration, mapped relative to the horizontal centre.
    FromCentre(f64),
    FromLeft(f64),
}

/// Position in design pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DesignPoint {
    pub x: DesignX,
    pub y: f64,
}

/// Horizontal alignment of a box or text relative to an anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HAlign {
    /// The anchor is the left edge.
    Start,
    /// The anchor is the horizontal centre.
    Centre,
    /// The anchor is the right edge.
    End,
}

/// Vertical alignment of a box or text relative to an anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VAlign {
    /// The anchor is the top edge.
    Top,
    /// The anchor is the vertical centre.
    Centre,
    /// The anchor is the text baseline; for boxes it is treated as `Bottom`.
    Baseline,
    /// The anchor is the bottom edge.
    Bottom,
}

/// The rectangle of `size` placed so that `at` is the point named by `h` and `v` (a kiosk chip
/// anchors by its right edge, a basket pair by its bottom-right corner).
pub fn anchor_rect(size: PxSize, at: PxPoint, h: HAlign, v: VAlign) -> PxRect {
    let x = match h {
        HAlign::Start => at.x,
        HAlign::Centre => at.x - size.width / 2.0,
        HAlign::End => at.x - size.width,
    };
    let y = match v {
        VAlign::Top => at.y,
        VAlign::Centre => at.y - size.height / 2.0,
        VAlign::Baseline | VAlign::Bottom => at.y - size.height,
    };
    PxRect::new(x, y, size.width, size.height)
}

/// Rounds the left, top, right and bottom edges each to a whole pixel, so edges are crisp
/// (halves round away from zero). The width and height follow from the rounded edges.
pub fn snap_rect(r: PxRect) -> PxRect {
    let x0 = r.x.round();
    let y0 = r.y.round();
    let x1 = r.right().round();
    let y1 = r.bottom().round();
    PxRect::new(x0, y0, x1 - x0, y1 - y0)
}
