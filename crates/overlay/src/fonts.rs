//! Shapes and rasterizes text with the four bundled Liberation faces, never the system font
//! database, so layout is deterministic across machines. Sans serves UI and tabular figures;
//! Mono serves register labels. Shaped lines and glyphs are cached for reuse.

use std::collections::HashMap;
use std::sync::Arc;

use cosmic_text::{
    Attrs, Buffer, CacheKey, CacheKeyFlags, Family, FeatureTag, FontFeatures, FontSystem, Metrics,
    Shaping, SwashCache, SwashContent, Wrap, fontdb,
};

use crate::text::{FontRole, TextMeasure, TextMetrics, TextRun, TextStyle, Weight};

static SANS_REGULAR: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../ui/fonts/LiberationSans-Regular.ttf"
));
static SANS_BOLD: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../ui/fonts/LiberationSans-Bold.ttf"
));
static MONO_REGULAR: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../ui/fonts/LiberationMono-Regular.ttf"
));
static MONO_BOLD: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../ui/fonts/LiberationMono-Bold.ttf"
));

const SANS_FAMILY: &str = "Liberation Sans";
const MONO_FAMILY: &str = "Liberation Mono";
/// Total size of the bundled font files in bytes.
pub const BUNDLED_FONT_BYTES: usize =
    SANS_REGULAR.len() + SANS_BOLD.len() + MONO_REGULAR.len() + MONO_BOLD.len();

/// Shaped lines kept before the cache is emptied (it refills in a frame).
const SHAPED_LIMIT: usize = 4096;
/// Rasterised glyphs kept before the cache is emptied.
const GLYPH_LIMIT: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Face {
    Sans,
    Mono,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct StyleKey {
    face: Face,
    bold: bool,
    /// Kerning off, so digits line up (the `Figure` role).
    tabular: bool,
    size_bits: u32,
    spacing_bits: u32,
}

impl StyleKey {
    fn new(style: &TextStyle) -> Self {
        Self {
            face: face_of(style.role),
            bold: matches!(style.weight, Weight::Semibold | Weight::Bold),
            tabular: style.role == FontRole::Figure,
            size_bits: style.size_px.to_bits(),
            spacing_bits: style.letter_spacing_px.to_bits(),
        }
    }
}

fn face_of(role: FontRole) -> Face {
    match role {
        FontRole::Ui | FontRole::Figure => Face::Sans,
        FontRole::Caps => Face::Mono,
    }
}

/// One glyph of a shaped line, positioned relative to the baseline origin in whole pixels.
#[derive(Clone, Copy, Debug)]
struct PlacedGlyph {
    key: CacheKey,
    x: i32,
    y: i32,
}

#[derive(Debug)]
struct ShapedLine {
    metrics: TextMetrics,
    glyphs: Vec<PlacedGlyph>,
}

/// Vertical metrics of a face as fractions of the em.
#[derive(Clone, Copy, Debug)]
struct FaceMetrics {
    ascent_em: f32,
    descent_em: f32,
}

/// An 8-bit coverage mask of one glyph and where it sits relative to the baseline origin.
#[derive(Clone, Copy, Debug)]
pub struct GlyphMask<'a> {
    /// Left edge in pixels, relative to the run origin.
    pub x: i32,
    /// Top edge in pixels, relative to the run origin (the baseline), negative above it.
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// `width * height` coverage values, row by row.
    pub alpha: &'a [u8],
}

/// The shaping engine and glyph cache over the bundled fonts.
pub struct CosmicText {
    fonts: FontSystem,
    swash: SwashCache,
    buffer: Buffer,
    metrics: HashMap<(Face, bool), FaceMetrics>,
    shaped: HashMap<StyleKey, HashMap<String, Arc<ShapedLine>>>,
    shaped_count: usize,
}

impl Default for CosmicText {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for CosmicText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CosmicText")
            .field("shaped_lines", &self.shaped_count)
            .field("glyph_images", &self.swash.image_cache.len())
            .finish_non_exhaustive()
    }
}

impl CosmicText {
    /// Builds the font system from the bundled faces. Parsing takes a few milliseconds.
    pub fn new() -> Self {
        let mut db = fontdb::Database::new();
        for data in [SANS_REGULAR, SANS_BOLD, MONO_REGULAR, MONO_BOLD] {
            db.load_font_source(fontdb::Source::Binary(Arc::new(data)));
        }
        db.set_sans_serif_family(SANS_FAMILY);
        db.set_monospace_family(MONO_FAMILY);
        db.set_serif_family(SANS_FAMILY);
        db.set_cursive_family(SANS_FAMILY);
        db.set_fantasy_family(SANS_FAMILY);
        let mut fonts = FontSystem::new_with_locale_and_db("en-US".to_owned(), db);
        let mut metrics = HashMap::new();
        for face in [Face::Sans, Face::Mono] {
            for bold in [false, true] {
                let query = fontdb::Query {
                    families: &[Family::Name(family_name(face))],
                    weight: weight_of(bold),
                    ..fontdb::Query::default()
                };
                let found = fonts
                    .db()
                    .query(&query)
                    .and_then(|id| fonts.get_font(id, weight_of(bold)));
                let m = found.map_or(
                    FaceMetrics {
                        ascent_em: 0.905,
                        descent_em: 0.212,
                    },
                    |font| {
                        let m = font.metrics();
                        let em = f32::from(m.units_per_em.max(1));
                        FaceMetrics {
                            ascent_em: m.ascent / em,
                            descent_em: -m.descent / em,
                        }
                    },
                );
                metrics.insert((face, bold), m);
            }
        }
        let mut buffer = Buffer::new(&mut fonts, Metrics::new(16.0, 20.0));
        buffer.set_wrap(Wrap::None);
        buffer.set_size(None, None);
        Self {
            fonts,
            swash: SwashCache::new(),
            buffer,
            metrics,
            shaped: HashMap::new(),
            shaped_count: 0,
        }
    }

    pub fn face_count(&self) -> usize {
        self.fonts.db().len()
    }

    pub fn cached_lines(&self) -> usize {
        self.shaped_count
    }

    /// Rasterised glyph images currently cached.
    pub fn cached_glyphs(&self) -> usize {
        self.swash.image_cache.len()
    }

    /// Calls `f` for every glyph of `run` with its coverage mask placed relative to the run's
    /// origin; the caller adds the origin, which is a whole pixel. Glyphs without ink (spaces)
    /// are skipped.
    pub fn with_glyphs(&mut self, run: &TextRun, mut f: impl FnMut(GlyphMask<'_>)) {
        if run.text.is_empty() {
            return;
        }
        let line = self.shape(&run.text, &run.style);
        if self.swash.image_cache.len() > GLYPH_LIMIT {
            self.swash.image_cache.clear();
        }
        for glyph in &line.glyphs {
            let Some(image) = self.swash.get_image(&mut self.fonts, glyph.key).as_ref() else {
                continue;
            };
            if image.content != SwashContent::Mask {
                continue;
            }
            let (width, height) = (image.placement.width, image.placement.height);
            if width == 0 || height == 0 {
                continue;
            }
            f(GlyphMask {
                x: glyph.x + image.placement.left,
                y: glyph.y - image.placement.top,
                width,
                height,
                alpha: &image.data,
            });
        }
    }

    fn shape(&mut self, text: &str, style: &TextStyle) -> Arc<ShapedLine> {
        let key = StyleKey::new(style);
        if let Some(line) = self.shaped.get(&key).and_then(|m| m.get(text)) {
            return Arc::clone(line);
        }
        let line = Arc::new(self.shape_uncached(text, style, key));
        if self.shaped_count >= SHAPED_LIMIT {
            self.shaped.clear();
            self.shaped_count = 0;
        }
        self.shaped
            .entry(key)
            .or_default()
            .insert(text.to_owned(), Arc::clone(&line));
        self.shaped_count += 1;
        line
    }

    fn shape_uncached(&mut self, text: &str, style: &TextStyle, key: StyleKey) -> ShapedLine {
        let size = style.size_px.max(0.0);
        let face = self
            .metrics
            .get(&(key.face, key.bold))
            .copied()
            .unwrap_or(FaceMetrics {
                ascent_em: 0.905,
                descent_em: 0.212,
            });
        let mut metrics = TextMetrics {
            advance: 0.0,
            ascent: face.ascent_em * size,
            descent: face.descent_em * size,
        };
        if text.is_empty() || size <= 0.0 || !size.is_finite() {
            return ShapedLine {
                metrics,
                glyphs: Vec::new(),
            };
        }
        let spacing_em = if size > 0.0 {
            style.letter_spacing_px / size
        } else {
            0.0
        };
        let mut features = FontFeatures::new();
        if key.tabular {
            // Liberation Sans kerns "11" tight; figures that must line up cannot.
            features.disable(FeatureTag::KERNING);
            features.enable(FeatureTag::new(b"tnum"));
        }
        let attrs = Attrs::new()
            .family(Family::Name(family_name(key.face)))
            .weight(weight_of(key.bold))
            .letter_spacing(spacing_em)
            .cache_key_flags(CacheKeyFlags::DISABLE_HINTING)
            .font_features(features);
        let single_line = text.replace(['\n', '\r'], " ");
        self.buffer
            .set_metrics(Metrics::new(size, (size * 1.25).max(1.0)));
        self.buffer
            .set_text(&single_line, &attrs, Shaping::Advanced, None);
        self.buffer.shape_until_scroll(&mut self.fonts, false);
        let mut glyphs = Vec::new();
        for run in self.buffer.layout_runs() {
            metrics.advance += run.line_w;
            for glyph in run.glyphs {
                let physical = glyph.physical((0.0, 0.0), 1.0);
                glyphs.push(PlacedGlyph {
                    key: physical.cache_key,
                    x: physical.x,
                    y: physical.y,
                });
            }
        }
        ShapedLine { metrics, glyphs }
    }
}

fn family_name(face: Face) -> &'static str {
    match face {
        Face::Sans => SANS_FAMILY,
        Face::Mono => MONO_FAMILY,
    }
}

fn weight_of(bold: bool) -> fontdb::Weight {
    if bold {
        fontdb::Weight::BOLD
    } else {
        fontdb::Weight::NORMAL
    }
}

impl TextMeasure for CosmicText {
    fn measure(&mut self, text: &str, style: &TextStyle) -> TextMetrics {
        self.shape(text, style).metrics
    }
}
