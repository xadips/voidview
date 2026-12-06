//! Colours and measures of the overlay.
//!
//! Lengths are design pixels: pixels of the 1920x1080 calibration, scaled by
//! [`HudFrame::len`](crate::layout::HudFrame::len). One `rem` is 16 design pixels.

use crate::draw::Icon;
use crate::units::Rgba8;

const fn rgb(r: u8, g: u8, b: u8) -> Rgba8 {
    Rgba8::new(r, g, b, 255)
}

/// Base background color from the overlay stylesheet.
pub const TOUCHSTONE: Rgba8 = rgb(0x0b, 0x0c, 0x0e);
pub const PLATE: Rgba8 = rgb(0x13, 0x14, 0x17);
pub const RAISED: Rgba8 = rgb(0x1a, 0x1c, 0x20);
pub const RULE: Rgba8 = rgb(0x2a, 0x2d, 0x33);
pub const PLATINUM: Rgba8 = rgb(0xe8, 0xeb, 0xef);
pub const PLATINUM_DIM: Rgba8 = rgb(0x9a, 0xa1, 0xab);
pub const PLATINUM_DEEP: Rgba8 = rgb(0x86, 0x8d, 0x97);
pub const GOLD: Rgba8 = rgb(0xd8, 0xb0, 0x4a);
pub const GOLD_DIM: Rgba8 = rgb(0xa8, 0x86, 0x3a);
pub const OXBLOOD: Rgba8 = rgb(0xdd, 0x6f, 0x60);
/// `rgb(221 111 96 / 18%)`: the doubt mark's ground.
pub const OXBLOOD_WASH: Rgba8 = Rgba8::new(0xdd, 0x6f, 0x60, 46);
/// `rgb(232 235 239 / 16%)`: the overlay slip's faint frame.
pub const SLIP_FRAME: Rgba8 = Rgba8::new(0xe8, 0xeb, 0xef, 41);

/// `rgb(8 16 26 / 84%)`: the kiosk chip plate.
pub const CHIP_PLATE: Rgba8 = Rgba8::new(8, 16, 26, 214);
/// `rgb(120 180 220 / 35%)`: the kiosk chip's inset frame.
pub const CHIP_FRAME: Rgba8 = Rgba8::new(120, 180, 220, 89);
/// `#deecfc`: the kiosk chip ink.
pub const CHIP_INK: Rgba8 = rgb(0xde, 0xec, 0xfc);
/// The chip text's drop shadow (`rgb(0 0 0 / 60%)` at a 1px blur, drawn as a hard 1 px offset).
pub const CHIP_SHADOW: Rgba8 = Rgba8::new(0, 0, 0, 120);

/// The part art bundled with the overlay, as image stems (the file name without `.png`). None is
/// bundled yet, so every part but the blueprint draws as a lozenge.
pub const BUNDLED_PART_ART: &[&str] = &[];

/// The icon of a set part: `blueprint.png` is the blueprint, bundled art is [`Icon::Part`], and
/// everything else (no image, art that is not bundled) is the lozenge.
pub fn part_icon(image: Option<&str>) -> Icon {
    match image {
        Some("blueprint.png") => Icon::Blueprint,
        Some(name) => {
            let stem = name.strip_suffix(".png").unwrap_or(name);
            if BUNDLED_PART_ART.contains(&stem) {
                Icon::Part(stem.into())
            } else {
                Icon::Lozenge
            }
        }
        None => Icon::Lozenge,
    }
}
