//! The backend-neutral draw list.
//!
//! A [`DrawList`] is what the layout produces and a renderer paints, over a transparent clear, into
//! a buffer of [`DrawList::size`] pixels. Lists compare with `PartialEq`, so an unchanged scene
//! costs no frame ([`DrawList::damage`] returns [`Damage::None`]). All coordinates are in surface
//! buffer pixels ([`crate::units`]).

use std::sync::Arc;

use capture::{BufferRect, BufferSize};
use thiserror::Error;

use crate::text::TextRun;
use crate::units::{PxPoint, PxRect, Rgba8};

/// The deepest allowed nesting of layers.
pub const MAX_LAYER_DEPTH: usize = 16;

/// A glyph-like image. Currency icons may use bundled full-colour art; other icons are tinted masks.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Platinum,
    Ducat,
    Blueprint,
    /// A diamond for parts whose art is not bundled.
    Lozenge,
    /// The house-shaped hallmark plate (a rectangle whose bottom edge
    /// comes to a point). It stretches to fill its rectangle, unlike the other icons, which have a
    /// fixed aspect ([`crate::icon::aspect`]).
    Cartouche,
    /// A set part's art; the string is the image stem from `SetPart.image` (the file name without
    /// its extension) and the renderer looks it up in its bundled art.
    Part(Arc<str>),
}

/// An outline. `width` is in surface pixels and the stroke is centred on the edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub color: Rgba8,
    pub width: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DrawOp {
    /// A rectangle with rounded corners (`radius >= 0`, clamped by the renderer to half the
    /// shorter side), optionally filled and/or stroked. With neither it draws nothing.
    Rect {
        rect: PxRect,
        radius: f32,
        fill: Option<Rgba8>,
        stroke: Option<Stroke>,
    },
    Line {
        from: PxPoint,
        to: PxPoint,
        stroke: Stroke,
    },
    Text(TextRun),
    /// An icon in `rect`. Mask icons use `color`; currency artwork uses its alpha only.
    Icon {
        icon: Icon,
        rect: PxRect,
        color: Rgba8,
    },
    /// Starts a group: its children are clipped to `clip` (when given) and composited as one with
    /// `opacity` (0..=1). Must be matched by a [`DrawOp::PopLayer`].
    PushLayer {
        clip: Option<PxRect>,
        opacity: f32,
    },
    PopLayer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum DrawListError {
    #[error("the draw list has an empty size")]
    EmptySize,
    #[error("PopLayer without a matching PushLayer at op {index}")]
    UnmatchedPop { index: usize },
    #[error("{open} layer(s) are never popped")]
    UnclosedLayers { open: usize },
    #[error("layers nest deeper than {MAX_LAYER_DEPTH} at op {index}")]
    LayersTooDeep { index: usize },
    #[error("op {index} has a non-finite number")]
    NonFinite { index: usize },
    #[error("op {index} has a layer opacity outside 0..=1")]
    OpacityOutOfRange { index: usize },
    #[error("op {index} has a negative corner radius")]
    NegativeRadius { index: usize },
    #[error("op {index} has a stroke width that is not positive")]
    BadStrokeWidth { index: usize },
}

/// What the surface needs to repaint after a new list replaces the previous one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Damage {
    /// The lists are identical (or both blank): present nothing.
    None,
    /// The whole buffer.
    Full,
    /// One rectangle, in buffer pixels, clipped to the buffer.
    Rect(BufferRect),
}

/// A scene: the buffer size it is drawn for and the ops in painting order.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawList {
    size: BufferSize,
    ops: Vec<DrawOp>,
}

impl DrawList {
    /// An empty list for a buffer of `size` pixels (see [`validate`](Self::validate) for the
    /// non-empty requirement).
    pub fn new(size: BufferSize) -> Self {
        Self {
            size,
            ops: Vec::new(),
        }
    }

    pub fn size(&self) -> BufferSize {
        self.size
    }

    pub fn ops(&self) -> &[DrawOp] {
        &self.ops
    }

    pub fn push(&mut self, op: DrawOp) {
        self.ops.push(op);
    }

    /// Moves another scene's operations into this scene in painting order.
    pub fn append(&mut self, mut other: DrawList) {
        assert_eq!(
            self.size, other.size,
            "draw lists must use the same buffer size"
        );
        if self.ops.is_empty() {
            self.ops = other.ops;
        } else {
            self.ops.append(&mut other.ops);
        }
    }

    /// Pushes a layer, runs `f` to fill it and pops it, so layers are always balanced.
    pub fn layer(&mut self, clip: Option<PxRect>, opacity: f32, f: impl FnOnce(&mut DrawList)) {
        self.ops.push(DrawOp::PushLayer { clip, opacity });
        f(self);
        self.ops.push(DrawOp::PopLayer);
    }

    /// Checks the invariants a renderer relies on: a non-empty size; balanced layers nested at
    /// most [`MAX_LAYER_DEPTH`] deep; every float finite; layer opacity within 0..=1; corner
    /// radius `>= 0`; stroke width `> 0`. Reports the first problem found.
    pub fn validate(&self) -> Result<(), DrawListError> {
        if self.size.is_empty() {
            return Err(DrawListError::EmptySize);
        }
        let mut depth = 0usize;
        for (index, op) in self.ops.iter().enumerate() {
            match op {
                DrawOp::Rect {
                    rect,
                    radius,
                    stroke,
                    ..
                } => {
                    if !rect.is_finite() || !radius.is_finite() {
                        return Err(DrawListError::NonFinite { index });
                    }
                    if *radius < 0.0 {
                        return Err(DrawListError::NegativeRadius { index });
                    }
                    if let Some(s) = stroke {
                        check_stroke(s, index)?;
                    }
                }
                DrawOp::Line { from, to, stroke } => {
                    if !from.is_finite() || !to.is_finite() {
                        return Err(DrawListError::NonFinite { index });
                    }
                    check_stroke(stroke, index)?;
                }
                DrawOp::Text(run) => {
                    let m = &run.metrics;
                    let finite = run.origin.is_finite()
                        && run.style.size_px.is_finite()
                        && run.style.letter_spacing_px.is_finite()
                        && m.advance.is_finite()
                        && m.ascent.is_finite()
                        && m.descent.is_finite();
                    if !finite {
                        return Err(DrawListError::NonFinite { index });
                    }
                }
                DrawOp::Icon { rect, .. } => {
                    if !rect.is_finite() {
                        return Err(DrawListError::NonFinite { index });
                    }
                }
                DrawOp::PushLayer { clip, opacity } => {
                    if clip.is_some_and(|c| !c.is_finite()) || !opacity.is_finite() {
                        return Err(DrawListError::NonFinite { index });
                    }
                    if !(0.0..=1.0).contains(opacity) {
                        return Err(DrawListError::OpacityOutOfRange { index });
                    }
                    depth += 1;
                    if depth > MAX_LAYER_DEPTH {
                        return Err(DrawListError::LayersTooDeep { index });
                    }
                }
                DrawOp::PopLayer => {
                    if depth == 0 {
                        return Err(DrawListError::UnmatchedPop { index });
                    }
                    depth -= 1;
                }
            }
        }
        if depth != 0 {
            return Err(DrawListError::UnclosedLayers { open: depth });
        }
        Ok(())
    }

    /// The union of everything that can be visible, in surface pixels and clipped to the buffer;
    /// `None` when nothing is. Strokes grow the bounds by half their width; text uses
    /// [`TextRun::bounds`] inflated by 1 px on every side to cover antialiasing and glyph overhang;
    /// a layer's children are clipped to its clip (and to every enclosing one); a layer with
    /// opacity 0, empty rectangles, empty text, fully transparent fills, strokes, text and icons,
    /// and ops entirely outside their clip contribute nothing. Ops with non-finite numbers are
    /// ignored (call [`validate`](Self::validate) first).
    pub fn bounds(&self) -> Option<PxRect> {
        let surface = PxRect::from_buffer_size(self.size);
        // The visible region for the current nesting; `None` once nothing can show.
        let mut clips: Vec<Option<PxRect>> = vec![Some(surface)];
        let mut total: Option<PxRect> = None;
        for op in &self.ops {
            let current = *clips.last().unwrap_or(&None);
            match op {
                DrawOp::PushLayer { clip, opacity } => {
                    let hidden = *opacity <= 0.0 || opacity.is_nan();
                    let next = match (current, clip) {
                        (None, _) => None,
                        _ if hidden => None,
                        (Some(c), None) => Some(c),
                        (Some(c), Some(k)) => c.intersect(k),
                    };
                    clips.push(next);
                }
                DrawOp::PopLayer => {
                    if clips.len() > 1 {
                        clips.pop();
                    }
                }
                _ => {
                    let (Some(clip), Some(extent)) = (current, op_extent(op)) else {
                        continue;
                    };
                    if let Some(visible) = extent.intersect(&clip) {
                        total = Some(total.map_or(visible, |t| t.union(&visible)));
                    }
                }
            }
        }
        total
    }

    /// The list draws nothing: the surface should be unmapped.
    pub fn is_blank(&self) -> bool {
        self.bounds().is_none()
    }

    /// What to repaint when this list replaces `previous` on the surface: [`Damage::Full`]
    /// without a previous list, when the buffer sizes differ, or when either list fails
    /// [`validate`](Self::validate) (a malformed layer stack makes [`bounds`](Self::bounds)
    /// unreliable); [`Damage::None`] when the lists are equal, otherwise the union of both lists'
    /// [`bounds`](Self::bounds) rounded outward to whole pixels ([`Damage::None`] when both are
    /// blank).
    pub fn damage(&self, previous: Option<&DrawList>) -> Damage {
        let Some(previous) = previous else {
            return Damage::Full;
        };
        if self.size != previous.size || self.validate().is_err() || previous.validate().is_err() {
            return Damage::Full;
        }
        if self == previous {
            return Damage::None;
        }
        let union = match (self.bounds(), previous.bounds()) {
            (None, None) => return Damage::None,
            (Some(a), None) | (None, Some(a)) => a,
            (Some(a), Some(b)) => a.union(&b),
        };
        union
            .to_buffer_rect(self.size)
            .map_or(Damage::None, Damage::Rect)
    }
}

fn check_stroke(stroke: &Stroke, index: usize) -> Result<(), DrawListError> {
    if !stroke.width.is_finite() {
        return Err(DrawListError::NonFinite { index });
    }
    if stroke.width <= 0.0 {
        return Err(DrawListError::BadStrokeWidth { index });
    }
    Ok(())
}

/// The unclipped extent of a leaf op, `None` when it draws nothing. Text extents inflate
/// [`TextRun::bounds`] by 1 px on every side to cover antialiasing and glyph ink past the advance
/// (side bearings, overhang).
pub(crate) fn op_extent(op: &DrawOp) -> Option<PxRect> {
    let extent = match op {
        DrawOp::Rect {
            rect, fill, stroke, ..
        } => {
            if rect.is_empty() {
                return None;
            }
            let fill_visible = fill.is_some_and(|c| c.a > 0);
            let stroke_visible = stroke.filter(|s| s.color.a > 0 && s.width > 0.0);
            match (fill_visible, stroke_visible) {
                (false, None) => return None,
                (_, Some(s)) => rect.inflate(s.width / 2.0),
                (true, None) => *rect,
            }
        }
        DrawOp::Line { from, to, stroke } => {
            if stroke.color.a == 0 || stroke.width <= 0.0 || stroke.width.is_nan() {
                return None;
            }
            let x0 = from.x.min(to.x);
            let y0 = from.y.min(to.y);
            let bbox = PxRect::new(x0, y0, from.x.max(to.x) - x0, from.y.max(to.y) - y0);
            bbox.inflate(stroke.width / 2.0)
        }
        DrawOp::Text(run) => {
            if run.text.is_empty() || run.style.color.a == 0 {
                return None;
            }
            run.bounds().inflate(1.0)
        }
        DrawOp::Icon { rect, color, .. } => {
            if color.a == 0 {
                return None;
            }
            *rect
        }
        DrawOp::PushLayer { .. } | DrawOp::PopLayer => return None,
    };
    (extent.is_finite() && !extent.is_empty()).then_some(extent)
}

#[cfg(test)]
mod append_tests {
    use super::*;

    #[test]
    fn append_preserves_order_and_reuses_empty_destination() {
        let size = BufferSize::new(100, 100);
        let mut first = DrawList::new(size);
        let mut second = DrawList::new(size);
        second.layer(None, 0.5, |_| {});
        let operations = second.ops().to_vec();
        let allocation = second.ops().as_ptr();
        first.append(second);
        assert_eq!(first.ops(), operations);
        assert_eq!(first.ops().as_ptr(), allocation);

        let mut third = DrawList::new(size);
        third.layer(None, 0.75, |_| {});
        let mut expected = operations;
        expected.extend_from_slice(third.ops());
        first.append(third);
        assert_eq!(first.ops(), expected);
        assert!(first.validate().is_ok());
    }
}
