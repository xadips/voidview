//! Layout: view models to draw lists.
//!
//! [`reward::reward_scene`] and [`kiosk::kiosk_scene`] render the reward strip and kiosk chips
//! onto the [`DrawList`]. Positions come from the
//! calibrated geometry in `recognize` (reward card block, kiosk tile anchors, basket rows, mapped
//! through the [`HudFrame`]); the frame may be fractional. Only text origins
//! ([`place_text`]) and plate and rule edges
//! ([`snap_rect`]) are snapped to whole pixels.

pub mod kiosk;
pub mod relic_picker;
pub mod reward;
pub mod riven;
pub mod theme;

use capture::BufferSize;

use crate::draw::{DrawList, DrawOp};
use crate::layout::{HAlign, HudFrame, VAlign, snap_rect};
use crate::text::{
    FontRole, TextMeasure, TextMetrics, TextRun, TextStyle, Weight, place_text, wrap_words,
};
use crate::units::{PxPoint, PxRect, Rgba8};

/// The list under construction with what every layout function needs.
pub(crate) struct Scene<'a, M: TextMeasure + ?Sized> {
    pub list: DrawList,
    pub hud: HudFrame,
    pub measure: &'a mut M,
}

impl<'a, M: TextMeasure + ?Sized> Scene<'a, M> {
    pub fn new(size: BufferSize, hud: HudFrame, measure: &'a mut M) -> Self {
        Self {
            list: DrawList::new(size),
            hud,
            measure,
        }
    }

    /// Design pixels to surface pixels.
    pub fn len(&self, design: f64) -> f32 {
        self.hud.len(design)
    }

    /// A one-design-pixel rule or frame: at least one whole pixel.
    pub fn hairline(&self, design: f64) -> f32 {
        self.len(design).round().max(1.0)
    }

    /// A text style with `size` in design pixels and `tracking` in em.
    pub fn style(
        &self,
        role: FontRole,
        weight: Weight,
        size: f64,
        color: Rgba8,
        tracking: f32,
    ) -> TextStyle {
        let size_px = self.len(size);
        TextStyle {
            role,
            weight,
            size_px,
            color,
            letter_spacing_px: size_px * tracking,
        }
    }

    pub fn measure(&mut self, text: &str, style: &TextStyle) -> TextMetrics {
        self.measure.measure(text, style)
    }

    /// Places and pushes one run; returns it so a caller can read its bounds.
    pub fn text(
        &mut self,
        text: &str,
        style: &TextStyle,
        anchor: PxPoint,
        h: HAlign,
        v: VAlign,
    ) -> TextRun {
        let run = place_text(&mut *self.measure, text, style, anchor, h, v);
        if !run.text.is_empty() {
            self.list.push(DrawOp::Text(run.clone()));
        }
        run
    }

    /// A plate with a snapped rectangle.
    pub fn plate(&mut self, rect: PxRect, radius: f32, fill: Rgba8) -> PxRect {
        let rect = snap_rect(rect);
        self.list.push(DrawOp::Rect {
            rect,
            radius,
            fill: Some(fill),
            stroke: None,
        });
        rect
    }

    /// A filled bar `design` thick spanning `x0..x1` at `y` (snapped, at least one pixel).
    pub fn bar(&mut self, x0: f32, x1: f32, y: f32, thickness: f32, fill: Rgba8) {
        let mut r = snap_rect(PxRect::new(x0, y, x1 - x0, thickness));
        if r.height < 1.0 {
            r.height = 1.0;
        }
        if r.width <= 0.0 {
            return;
        }
        self.list.push(DrawOp::Rect {
            rect: r,
            radius: 0.0,
            fill: Some(fill),
            stroke: None,
        });
    }
}

/// `body` shown at `opacity`: unchanged at 1 and above, a blank list at 0 and below (also for NaN),
/// otherwise the same ops inside one layer.
pub fn wrap_opacity(body: DrawList, opacity: f32) -> DrawList {
    if opacity.is_nan() || opacity <= 0.0 {
        return DrawList::new(body.size());
    }
    if opacity >= 1.0 {
        return body;
    }
    let mut out = DrawList::new(body.size());
    out.layer(None, opacity, |l| l.append(body));
    out
}

/// The text broken into at most `max_lines` lines of at most `width` pixels (a single word wider
/// than the line keeps its own line). Two-line results are balanced (the split that makes the
/// longer line shortest), like `text-wrap: balance`. A last line that still overflows is cut and
/// ends in an ellipsis.
pub(crate) fn wrap_balanced<M: TextMeasure + ?Sized>(
    measure: &mut M,
    text: &str,
    style: &TextStyle,
    width: f32,
    max_lines: usize,
) -> Vec<String> {
    let mut lines = wrap_words(measure, text, style, width);
    if lines.len() == 2 {
        let words: Vec<&str> = text.split(' ').filter(|w| !w.is_empty()).collect();
        let mut best: Option<(f32, usize)> = None;
        for split in 1..words.len() {
            let a = words[..split].join(" ");
            let b = words[split..].join(" ");
            let (wa, wb) = (
                measure.measure(&a, style).advance,
                measure.measure(&b, style).advance,
            );
            if wa > width || wb > width {
                continue;
            }
            let longest = wa.max(wb);
            if best.is_none_or(|(l, _)| longest < l) {
                best = Some((longest, split));
            }
        }
        if let Some((_, split)) = best {
            lines = vec![words[..split].join(" "), words[split..].join(" ")];
        }
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        if let Some(last) = lines.last_mut() {
            let mut words: Vec<&str> = last.split(' ').collect();
            loop {
                let candidate = format!("{}…", words.join(" "));
                if measure.measure(&candidate, style).advance <= width || words.len() <= 1 {
                    *last = candidate;
                    break;
                }
                words.pop();
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::FixedMeasure;

    fn style() -> TextStyle {
        TextStyle {
            role: FontRole::Ui,
            weight: Weight::Bold,
            size_px: 10.0,
            color: Rgba8::WHITE,
            letter_spacing_px: 0.0,
        }
    }

    #[test]
    fn balanced_two_lines() {
        let mut m = FixedMeasure::default();
        // 5 px per character; a 100 px line fits 20 characters.
        let lines = wrap_balanced(&mut m, "AA BBBBBBBBBB CCCCCCCC DD", &style(), 100.0, 2);
        assert_eq!(lines.len(), 2);
        let mut w = |s: &str| m.measure(s, &style()).advance;
        assert!(w(&lines[0]) <= 100.0 && w(&lines[1]) <= 100.0);
        assert!((w(&lines[0]) - w(&lines[1])).abs() <= 40.0, "{lines:?}");
    }

    #[test]
    fn long_text_is_cut_with_an_ellipsis() {
        let mut m = FixedMeasure::default();
        let lines = wrap_balanced(
            &mut m,
            "ONE TWO THREE FOUR FIVE SIX SEVEN EIGHT NINE",
            &style(),
            60.0,
            2,
        );
        assert_eq!(lines.len(), 2);
        assert!(lines[1].ends_with('…'), "{lines:?}");
        assert!(m.measure(&lines[1], &style()).advance <= 60.0);
    }

    #[test]
    fn opacity_wrapping() {
        let size = BufferSize::new(10, 10);
        let mut body = DrawList::new(size);
        body.push(DrawOp::Rect {
            rect: PxRect::new(0.0, 0.0, 5.0, 5.0),
            radius: 0.0,
            fill: Some(Rgba8::WHITE),
            stroke: None,
        });
        assert_eq!(wrap_opacity(body.clone(), 1.0), body);
        assert!(wrap_opacity(body.clone(), 0.0).is_blank());
        assert!(wrap_opacity(body.clone(), f32::NAN).is_blank());
        let faded = wrap_opacity(body, 0.5);
        assert_eq!(faded.validate(), Ok(()));
        assert_eq!(faded.ops().len(), 3);
    }
}
