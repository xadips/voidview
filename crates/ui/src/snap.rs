//! Whole-physical-pixel placement, the Rust mirror of `Label`'s placement in
//! `ui/components.slint`.
//!
//! FemtoVG draws glyphs from an atlas with no pixel snapping, so text whose origin falls on a
//! half physical pixel smears (seen on a centred badge in the toolkit gate). Slint computes
//! positions in logical pixels, so a position that is whole at scale 1.0 is not at 1.6. The
//! shell rounds every text origin through the scale factor; these functions are the same
//! arithmetic for code that places things itself, and the headless tests compare them with the
//! values Slint computes.
//!
//! All lengths are logical pixels; `scale` is the window's scale factor (physical per logical).

/// Rounds `logical` to a whole number of physical pixels, returning logical pixels again.
///
/// Halves round away from zero, as Slint's `round()` does.
pub fn snap(logical: f32, scale: f32) -> f32 {
    (logical * scale).round() / scale
}

/// The offset that centres content of `content` length in a container of `container` length,
/// on a whole physical pixel.
pub fn centred(container: f32, content: f32, scale: f32) -> f32 {
    snap((container - content) / 2.0, scale)
}

/// The offset, relative to `origin` (a window-absolute position in logical pixels), at which
/// `origin + offset` falls on a whole physical pixel. This is what a text element needs: its own
/// `x` is relative to a parent that may itself sit at a fractional position.
pub fn relative_to(origin: f32, offset: f32, scale: f32) -> f32 {
    snap(origin + offset, scale) - origin
}

/// A hairline: whole physical pixels thick and never thinner than one.
pub fn hairline(scale: f32) -> f32 {
    scale.floor().max(1.0) / scale
}

/// Whether `logical` is a whole number of physical pixels, within float noise.
pub fn is_whole_physical(logical: f32, scale: f32) -> bool {
    let physical = logical * scale;
    (physical - physical.round()).abs() < 1e-3
}
