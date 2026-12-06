//! Text styling, measuring and whole-pixel placement.
//!
//! The layout asks a [`TextMeasure`] (implemented by the renderer with its shaping engine) how
//! big a string is, then places it with [`place_text`]. A [`TextRun`] origin is always a whole
//! pixel, because glyphs drawn at half-pixel offsets smear on some renderers.

use crate::layout::{HAlign, VAlign};
use crate::units::{PxPoint, PxRect, Rgba8};

/// Which font a run uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontRole {
    /// Proportional interface text.
    Ui,
    /// Tabular digits, for prices and other figures that must align.
    Figure,
    /// Label text the layout has already uppercased (the font may use caps-specific spacing).
    Caps,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
    Bold,
}

/// How a run is drawn. Sizes and spacing are in surface pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub role: FontRole,
    pub weight: Weight,
    /// The font size (em) in surface pixels.
    pub size_px: f32,
    pub color: Rgba8,
    /// Extra advance added after every character, in surface pixels.
    pub letter_spacing_px: f32,
}

/// The measured extent of one line of text, in surface pixels. `ascent` and `descent` are
/// distances above and below the baseline and are non-negative.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMetrics {
    pub advance: f32,
    pub ascent: f32,
    pub descent: f32,
}

impl TextMetrics {
    /// `ascent + descent`.
    pub fn height(&self) -> f32 {
        self.ascent + self.descent
    }
}

/// Measures single lines of text. It takes `&mut self` because shaping engines cache.
pub trait TextMeasure {
    fn measure(&mut self, text: &str, style: &TextStyle) -> TextMetrics;
}

/// A deterministic measurer for tests: every character advances by
/// `size * advance_em + letter_spacing`; ascent and descent are fractions of the size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FixedMeasure {
    pub advance_em: f32,
    pub ascent_em: f32,
    pub descent_em: f32,
}

impl Default for FixedMeasure {
    fn default() -> Self {
        Self {
            advance_em: 0.5,
            ascent_em: 0.8,
            descent_em: 0.2,
        }
    }
}

impl TextMeasure for FixedMeasure {
    fn measure(&mut self, text: &str, style: &TextStyle) -> TextMetrics {
        let chars = text.chars().count() as f32;
        TextMetrics {
            advance: chars * (style.size_px * self.advance_em + style.letter_spacing_px),
            ascent: style.size_px * self.ascent_em,
            descent: style.size_px * self.descent_em,
        }
    }
}

/// One line of text ready to draw. `origin` is the left end of the baseline in surface pixels and
/// is always a whole pixel; `metrics` is what the measurer returned for `text` and `style`.
#[derive(Clone, Debug, PartialEq)]
pub struct TextRun {
    pub text: String,
    pub origin: PxPoint,
    pub style: TextStyle,
    pub metrics: TextMetrics,
}

impl TextRun {
    /// The box from the top of the ascent to the bottom of the descent, `advance` wide.
    pub fn bounds(&self) -> PxRect {
        PxRect::new(
            self.origin.x,
            self.origin.y - self.metrics.ascent,
            self.metrics.advance,
            self.metrics.height(),
        )
    }
}

/// Measures `text` and places it so `anchor` is the point named by `h` and `v`:
/// `Top` is the top of the ascent, `Centre` the middle of ascent plus descent, `Baseline` the
/// baseline and `Bottom` the bottom of the descent. The baseline origin is rounded to whole
/// pixels after alignment.
pub fn place_text<M: TextMeasure + ?Sized>(
    measure: &mut M,
    text: &str,
    style: &TextStyle,
    anchor: PxPoint,
    h: HAlign,
    v: VAlign,
) -> TextRun {
    let metrics = measure.measure(text, style);
    let x = match h {
        HAlign::Start => anchor.x,
        HAlign::Centre => anchor.x - metrics.advance / 2.0,
        HAlign::End => anchor.x - metrics.advance,
    };
    let baseline = match v {
        VAlign::Top => anchor.y + metrics.ascent,
        VAlign::Centre => anchor.y - metrics.height() / 2.0 + metrics.ascent,
        VAlign::Baseline => anchor.y,
        VAlign::Bottom => anchor.y - metrics.descent,
    };
    TextRun {
        text: text.to_owned(),
        origin: PxPoint::new(x.round(), baseline.round()),
        style: *style,
        metrics,
    }
}

/// Greedy word wrap. Words are separated by ASCII spaces (runs of spaces collapse to one);
/// U+00A0 and every other character never breaks. A line takes the next word while its measured
/// advance stays within `max_width`; a word wider than `max_width` gets a line of its own,
/// unbroken. When `max_width` is non-finite (`NaN`, infinite) or `<= 0`, every word goes on its
/// own line. Empty or all-space text gives no lines.
pub fn wrap_words<M: TextMeasure + ?Sized>(
    measure: &mut M,
    text: &str,
    style: &TextStyle,
    max_width: f32,
) -> Vec<String> {
    let words = text.split(' ').filter(|w| !w.is_empty());
    if !max_width.is_finite() || max_width <= 0.0 {
        return words.map(str::to_owned).collect();
    }
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in words {
        if line.is_empty() {
            line.push_str(word);
            continue;
        }
        let candidate = format!("{line} {word}");
        if measure.measure(&candidate, style).advance <= max_width {
            line = candidate;
        } else {
            lines.push(std::mem::replace(&mut line, word.to_owned()));
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}
