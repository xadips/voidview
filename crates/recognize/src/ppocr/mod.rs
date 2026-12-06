//! PP-OCR recognition with PaddleOCR's v6 tiny model on rten.
//!
//! There is no detection stage. The text rows come from ink projection over the crop
//! ([`preprocess::rows`], or [`preprocess::projection_rows`]), the model reads each
//! row, and a CTC decoder turns the output into text, word boxes, per-symbol alternatives and,
//! for a closed vocabulary, the likelihood of each candidate name ([`ScoreTable`]).

// Without a backend feature the engine core has no caller.
#![cfg_attr(
    not(feature = "rten"),
    expect(
        dead_code,
        reason = "the engine core is used when an OCR backend is enabled"
    )
)]

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use crate::candidates::{CandidateId, CandidateScore, CandidateSet, ScoreSource};
use crate::engine::{
    Capabilities, Charset, Choice, EngineInfo, OcrEngine, OcrError, OcrLine, OcrOutput, OcrRequest,
    OcrWord, Symbol,
};
use crate::image::{ImageView, PixelRect};
use crate::models::{self, PPOCR_DICT_FILE, PPOCR_ONNX_FILE, PPOCR_V6_TINY};

pub mod ctc;
pub mod dict;
pub mod preprocess;
#[cfg(feature = "rten")]
pub mod rten;

use ctc::{Allowed, DecodedChar, Posteriors, ScoreTable};
use dict::Dictionary;
pub use preprocess::{ChannelOrder, RowFinder};
use preprocess::{MODEL_HEIGHT, ModelInput};

/// Largest `frames x classes` output accepted from a model, about 30 MB of `f32`.
const MAX_OUTPUT_VALUES: usize = 7_500_000;

/// A verified PP-OCR model: the ONNX graph and its character dictionary, both hashed against
/// their pins when loaded. Cheap to clone; every engine built from it shares the bytes.
#[derive(Debug, Clone)]
pub struct PpOcrModel {
    onnx: Arc<[u8]>,
    dict: Arc<Dictionary>,
}

impl PpOcrModel {
    /// Load the product PP-OCRv6 tiny model from its cache directory. Its ONNX and dictionary
    /// files must match the product pins. Rejects a directory or file that is writable by group
    /// or others, a wrong size, a wrong hash, and an unreadable dictionary.
    pub fn verified(dir: &Path) -> Result<Self, OcrError> {
        let onnx_pin = PPOCR_V6_TINY
            .file(PPOCR_ONNX_FILE)
            .ok_or(OcrError::Unavailable("invalid PP-OCR model pin"))?;
        let dict_pin = PPOCR_V6_TINY
            .file(PPOCR_DICT_FILE)
            .ok_or(OcrError::Unavailable("invalid PP-OCR model pin"))?;
        let onnx = models::read_verified(dir, onnx_pin)?;
        let yaml = models::read_verified(dir, dict_pin)?;
        let yaml = String::from_utf8(yaml).map_err(|_| OcrError::ModelRejected)?;
        let dict = Dictionary::from_yaml(&yaml)?;
        Ok(Self {
            onnx: onnx.into(),
            dict: Arc::new(dict),
        })
    }

    pub(crate) fn onnx(&self) -> &[u8] {
        &self.onnx
    }

    pub(crate) fn dictionary(&self) -> Arc<Dictionary> {
        Arc::clone(&self.dict)
    }
}

/// Row segmentation and channel options passed to an OCR engine.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PpOcrOptions {
    pub rows: RowFinder,
    pub channels: ChannelOrder,
    /// Rows whose decoded characters average below this confidence are dropped, from the text and
    /// from candidate scoring. `0.0` keeps every row.
    pub min_row_confidence: f32,
}

impl PpOcrOptions {
    /// Reward strip recipe: projection rows, RGB, rows under 0.55 dropped.
    pub const REWARD_STRIP: Self = Self {
        rows: RowFinder::Projection,
        channels: ChannelOrder::Rgb,
        min_row_confidence: 0.55,
    };

    /// A short label for reports: `tophat-rgb`, `projection-rgb-c55`.
    pub fn label(&self) -> String {
        let mut label = format!("{}-{}", self.rows.name(), self.channels.name());
        if self.min_row_confidence > 0.0 {
            label.push_str(&format!("-c{:.0}", self.min_row_confidence * 100.0));
        }
        label
    }
}

/// An ONNX runtime running the recognition network on one row.
pub(crate) trait Backend {
    /// Run `[1, 3, 48, width]` (channel first) and return `(frames, classes, values)`, the
    /// network's `[1, frames, classes]` output flattened.
    fn infer(&mut self, input: &ModelInput) -> Result<(usize, usize, Vec<f32>), OcrError>;

    /// The width inputs are padded to before [`Backend::infer`], so a backend that compiles a
    /// plan per shape sees few shapes.
    fn padded_width(&self, width: usize) -> usize {
        width
    }
}

/// A row after the model: where it lies and what the model said about it.
struct RowRead {
    rect: PixelRect,
    posteriors: Posteriors,
    unrestricted: Option<Vec<DecodedChar>>,
}

/// The rows of the last request, kept so that scoring candidates right after reading the same
/// crop does not run the model again. Keyed by the request's exact pixels and layout (the
/// charset only restricts decoding).
struct LastRead {
    width: u32,
    height: u32,
    format: crate::image::PixelFormat,
    layout: crate::engine::Layout,
    pixels: Vec<u8>,
    rows: Vec<RowRead>,
}

impl LastRead {
    fn matches(&self, request: &OcrRequest<'_>) -> bool {
        let image = &request.image;
        self.width == image.width()
            && self.height == image.height()
            && self.format == image.format()
            && self.layout == request.layout
            && {
                let row_bytes = image.width() as usize * image.format().bytes_per_pixel();
                (0..image.height()).all(|y| {
                    let at = y as usize * row_bytes;
                    self.pixels[at..at + row_bytes] == image.row(y)[..row_bytes]
                })
            }
    }
}

fn packed_pixels(image: &ImageView<'_>) -> Vec<u8> {
    let row_bytes = image.width() as usize * image.format().bytes_per_pixel();
    let mut out = Vec::with_capacity(row_bytes * image.height() as usize);
    for y in 0..image.height() {
        out.extend_from_slice(&image.row(y)[..row_bytes]);
    }
    out
}

pub(crate) struct PpOcrEngine<B: Backend> {
    backend: B,
    dict: Arc<Dictionary>,
    options: PpOcrOptions,
    info: EngineInfo,
    last: Option<LastRead>,
}

impl<B: Backend> PpOcrEngine<B> {
    /// Builds the engine and runs one blank row through it, so the first real read is not the
    /// one that pays for allocation, plan building and thread start-up.
    pub(crate) fn new(
        backend: B,
        dict: Arc<Dictionary>,
        name: &'static str,
        version: &str,
        model: String,
        options: PpOcrOptions,
    ) -> Result<Self, OcrError> {
        let mut engine = Self {
            backend,
            dict,
            options,
            info: EngineInfo {
                name,
                version: version.to_owned(),
                model,
                capabilities: Capabilities {
                    layout: true,
                    charset: true,
                    word_boxes: true,
                    choices: true,
                    candidate_scoring: true,
                },
            },
            last: None,
        };
        let blank = ModelInput {
            width: 192,
            data: vec![0.0; 3 * MODEL_HEIGHT * 192],
        };
        engine.run_model(&blank)?;
        Ok(engine)
    }

    fn run_model(&mut self, input: &ModelInput) -> Result<Posteriors, OcrError> {
        let padded_width = self.backend.padded_width(input.width).max(input.width);
        let padded;
        let sent = if padded_width == input.width {
            input
        } else {
            padded = pad(input, padded_width);
            &padded
        };
        let (frames, classes, values) = self.backend.infer(sent)?;
        if classes != self.dict.classes() {
            return Err(OcrError::Engine(
                "model output does not match its dictionary",
            ));
        }
        if frames.saturating_mul(classes) > MAX_OUTPUT_VALUES {
            return Err(OcrError::Engine("model output is too large"));
        }
        let posteriors = Posteriors::from_output(frames, classes, values)?;
        if padded_width == input.width {
            return Ok(posteriors);
        }
        // Keep the frames that cover the row; the rest is padding.
        let keep = (frames * input.width)
            .div_ceil(padded_width)
            .clamp(1, frames);
        Ok(posteriors.truncate(keep))
    }

    fn infer_rows(&mut self, request: &OcrRequest<'_>) -> Result<Vec<RowRead>, OcrError> {
        let found = preprocess::rows_with(&request.image, request.layout, self.options.rows);
        let everything = (self.options.min_row_confidence > 0.0)
            .then(|| Allowed::new(&self.dict, &Charset::Any));
        let mut rows = Vec::with_capacity(found.len());
        for row in found {
            let input =
                preprocess::model_input_with(&request.image, row.rect, self.options.channels)?;
            let posteriors = self.run_model(&input)?;
            let unrestricted = everything
                .as_ref()
                .map(|allowed| ctc::decode(&posteriors, &self.dict, allowed, 0));
            if let Some(chars) = &unrestricted {
                let visible: Vec<f32> = chars
                    .iter()
                    .filter(|c| c.ch != ' ')
                    .map(|c| c.confidence)
                    .collect();
                if !(!visible.is_empty() && mean(&visible) >= self.options.min_row_confidence) {
                    continue;
                }
            }
            rows.push(RowRead {
                rect: row.rect,
                posteriors,
                unrestricted,
            });
        }
        Ok(rows)
    }

    /// The rows of `request` after the model, from the last request when it was the same crop.
    fn read_rows(&mut self, request: &OcrRequest<'_>) -> Result<&[RowRead], OcrError> {
        if !self.last.as_ref().is_some_and(|last| last.matches(request)) {
            self.last = None;
            let rows = self.infer_rows(request)?;
            self.last = Some(LastRead {
                width: request.image.width(),
                height: request.image.height(),
                format: request.image.format(),
                layout: request.layout,
                pixels: packed_pixels(&request.image),
                rows,
            });
        }
        Ok(&self.last.as_ref().expect("filled above").rows)
    }

    fn output(&mut self, request: &OcrRequest<'_>, cache: bool) -> Result<OcrOutput, OcrError> {
        let started = Instant::now();
        let dict = Arc::clone(&self.dict);
        let allowed = Allowed::new(&dict, &request.charset);
        let max_choices = usize::from(request.max_choices);
        let temporary;
        let rows = if cache {
            self.read_rows(request)?
        } else {
            self.last = None;
            temporary = self.infer_rows(request)?;
            &temporary
        };
        let mut lines = Vec::new();
        for row in rows {
            let decoded;
            let chars = if request.charset == Charset::Any
                && max_choices == 0
                && let Some(unrestricted) = &row.unrestricted
            {
                unrestricted
            } else {
                decoded = ctc::decode(&row.posteriors, &dict, &allowed, max_choices);
                &decoded
            };
            if let Some(line) = build_line(chars, row.rect, row.posteriors.frames()) {
                lines.push(line);
            }
        }
        Ok(OcrOutput {
            lines,
            elapsed: started.elapsed(),
        })
    }
}

impl<B: Backend> OcrEngine for PpOcrEngine<B> {
    fn info(&self) -> &EngineInfo {
        &self.info
    }

    fn recognize(&mut self, request: &OcrRequest<'_>) -> Result<OcrOutput, OcrError> {
        self.output(request, true)
    }

    fn recognize_text(&mut self, request: &OcrRequest<'_>) -> Result<OcrOutput, OcrError> {
        self.output(request, false)
    }

    fn score_candidates(
        &mut self,
        request: &OcrRequest<'_>,
        candidates: &CandidateSet,
        subset: &[CandidateId],
    ) -> Result<Option<Vec<CandidateScore>>, OcrError> {
        let dict = Arc::clone(&self.dict);
        let parts: Vec<&Posteriors> = self
            .read_rows(request)?
            .iter()
            .map(|row| &row.posteriors)
            .collect();
        // A blank crop has no rows: nothing to spell any candidate with.
        let Some(joined) = Posteriors::concat_refs(&parts) else {
            return Ok(Some(
                subset
                    .iter()
                    .map(|&id| CandidateScore {
                        id,
                        score: ctc::IMPOSSIBLE_SCORE,
                        source: ScoreSource::EngineLikelihood,
                    })
                    .collect(),
            ));
        };
        let table = ScoreTable::new(&joined, &dict);
        Ok(Some(
            subset
                .iter()
                .map(|&id| CandidateScore {
                    id,
                    score: table.score(candidates.name(id)),
                    source: ScoreSource::EngineLikelihood,
                })
                .collect(),
        ))
    }
}

/// Zero padding on the right of every channel row; zero is the normalised mid gray PaddleOCR pads
/// with.
fn pad(input: &ModelInput, width: usize) -> ModelInput {
    let mut data = vec![0.0_f32; 3 * MODEL_HEIGHT * width];
    for row in 0..3 * MODEL_HEIGHT {
        data[row * width..row * width + input.width]
            .copy_from_slice(&input.data[row * input.width..(row + 1) * input.width]);
    }
    ModelInput { width, data }
}

/// Words are the runs between spaces; a word's box spans the frames of its characters, mapped
/// onto the row's pixels. A row that decoded to no visible character is no line.
fn build_line(chars: &[DecodedChar], rect: PixelRect, frames: usize) -> Option<OcrLine> {
    let mut words: Vec<OcrWord> = Vec::new();
    let mut current: Vec<&DecodedChar> = Vec::new();
    let mut flush = |current: &mut Vec<&DecodedChar>| {
        if let Some(word) = build_word(current, rect, frames) {
            words.push(word);
        }
        current.clear();
    };
    for decoded in chars {
        if decoded.ch == ' ' {
            flush(&mut current);
        } else {
            current.push(decoded);
        }
    }
    flush(&mut current);
    if words.is_empty() {
        return None;
    }
    let visible: Vec<f32> = chars
        .iter()
        .filter(|c| c.ch != ' ')
        .map(|c| c.confidence)
        .collect();
    Some(OcrLine {
        words,
        bbox: rect,
        confidence: mean(&visible),
    })
}

fn build_word(chars: &[&DecodedChar], rect: PixelRect, frames: usize) -> Option<OcrWord> {
    let first = chars.first()?;
    let last = chars.last()?;
    let frames = frames.max(1) as u64;
    let to_x = |frame: usize| -> u32 {
        let x = (frame as u64 * u64::from(rect.width)) / frames;
        u32::try_from(x).unwrap_or(rect.width).min(rect.width)
    };
    let left = to_x(first.first_frame).min(rect.width.saturating_sub(1));
    let right = to_x(last.end_frame).max(left + 1).min(rect.width);
    let confidences: Vec<f32> = chars.iter().map(|c| c.confidence).collect();
    let symbols = chars
        .iter()
        .filter(|c| !c.choices.is_empty())
        .map(|c| Symbol {
            choices: c
                .choices
                .iter()
                .map(|&(ch, confidence)| Choice {
                    text: ch.to_string(),
                    confidence: confidence.clamp(0.0, 1.0),
                })
                .collect(),
        })
        .collect();
    Some(OcrWord {
        text: chars.iter().map(|c| c.ch).collect(),
        confidence: mean(&confidences),
        bbox: PixelRect {
            x: rect.x + left,
            y: rect.y,
            width: (right - left).max(1),
            height: rect.height,
        },
        symbols,
    })
}

fn mean(values: &[f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    (values.iter().sum::<f32>() / values.len() as f32).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(ch: char, first: usize, end: usize, confidence: f32) -> DecodedChar {
        DecodedChar {
            ch,
            first_frame: first,
            end_frame: end,
            confidence,
            choices: vec![(ch, confidence)],
        }
    }

    fn rect() -> PixelRect {
        PixelRect {
            x: 10,
            y: 5,
            width: 100,
            height: 20,
        }
    }

    #[test]
    fn words_split_on_spaces_with_boxes_from_frames() {
        let chars = [
            decoded('H', 0, 2, 0.9),
            decoded('i', 2, 4, 0.7),
            decoded(' ', 5, 6, 0.5),
            decoded('y', 10, 12, 0.8),
        ];
        let line = build_line(&chars, rect(), 20).unwrap();
        assert_eq!(line.words.len(), 2);
        assert_eq!(line.words[0].text, "Hi");
        assert_eq!(line.words[1].text, "y");
        // 100 px over 20 frames: 5 px per frame, offset by the row's x.
        assert_eq!(
            line.words[0].bbox,
            PixelRect {
                x: 10,
                y: 5,
                width: 20,
                height: 20
            }
        );
        assert_eq!(line.words[1].bbox.x, 60);
        assert_eq!(line.words[1].bbox.width, 10);
        assert!((line.words[0].confidence - 0.8).abs() < 1e-6);
        // The space is not counted in the line's confidence.
        assert!((line.confidence - 0.8).abs() < 1e-6);
        assert_eq!(line.words[0].symbols.len(), 2);
        assert_eq!(line.bbox, rect());
    }

    #[test]
    fn spaces_alone_are_no_line() {
        assert!(build_line(&[decoded(' ', 0, 1, 0.9)], rect(), 10).is_none());
        assert!(build_line(&[], rect(), 10).is_none());
    }

    #[test]
    fn word_boxes_stay_inside_the_row() {
        let chars = [decoded('a', 19, 20, 1.0)];
        let line = build_line(&chars, rect(), 20).unwrap();
        let b = line.words[0].bbox;
        assert!(b.x >= 10 && b.x + b.width <= 110 && b.width >= 1);
        // More frames than pixels still gives a visible box.
        let tiny = PixelRect {
            x: 0,
            y: 0,
            width: 3,
            height: 3,
        };
        let line = build_line(&[decoded('a', 40, 41, 1.0)], tiny, 50).unwrap();
        assert!(line.words[0].bbox.width >= 1);
        assert!(line.words[0].bbox.x < 3);
    }

    #[test]
    fn padding_appends_zero_columns_to_every_channel_row() {
        let input = ModelInput {
            width: 2,
            data: (0..3 * MODEL_HEIGHT * 2).map(|v| v as f32 + 1.0).collect(),
        };
        let padded = pad(&input, 5);
        assert_eq!(padded.width, 5);
        assert_eq!(padded.data.len(), 3 * MODEL_HEIGHT * 5);
        assert_eq!(&padded.data[..5], &[1.0, 2.0, 0.0, 0.0, 0.0]);
        assert_eq!(&padded.data[5..10], &[3.0, 4.0, 0.0, 0.0, 0.0]);
    }

    /// A backend that answers every row with the same two-class-per-frame script.
    struct Scripted {
        frames: usize,
        pad_to: usize,
        classes: usize,
        seen_widths: Vec<usize>,
    }

    impl Backend for Scripted {
        fn infer(&mut self, input: &ModelInput) -> Result<(usize, usize, Vec<f32>), OcrError> {
            self.seen_widths.push(input.width);
            let mut values = vec![0.0; self.frames * self.classes];
            for frame in 0..self.frames {
                // Class 1 ('a') on even frames, blank on odd ones.
                values[frame * self.classes + usize::from(frame % 2 == 0)] = 1.0;
            }
            Ok((self.frames, self.classes, values))
        }

        fn padded_width(&self, width: usize) -> usize {
            width.div_ceil(self.pad_to) * self.pad_to
        }
    }

    fn engine(frames: usize, classes: usize, pad_to: usize) -> PpOcrEngine<Scripted> {
        PpOcrEngine::new(
            Scripted {
                frames,
                pad_to,
                classes,
                seen_widths: Vec::new(),
            },
            Arc::new(Dictionary::from_chars(&['a', 'b'])),
            "scripted",
            "0",
            String::from("scripted"),
            PpOcrOptions::default(),
        )
        .unwrap()
    }

    #[test]
    fn a_model_that_disagrees_with_its_dictionary_is_refused() {
        let result = PpOcrEngine::new(
            Scripted {
                frames: 4,
                pad_to: 1,
                classes: 7,
                seen_widths: Vec::new(),
            },
            Arc::new(Dictionary::from_chars(&['a', 'b'])),
            "scripted",
            "0",
            String::from("scripted"),
            PpOcrOptions::default(),
        );
        assert!(matches!(result, Err(OcrError::Engine(_))));
    }

    #[test]
    fn construction_warms_up_with_one_blank_row() {
        let engine = engine(8, 4, 64);
        assert_eq!(engine.backend.seen_widths, vec![192]);
        assert_eq!(engine.info().name, "scripted");
        assert!(engine.info().capabilities.candidate_scoring);
    }

    #[test]
    fn restricted_output_keeps_unrestricted_admission_and_normalizes_confidence() {
        struct Ambiguous;
        impl Backend for Ambiguous {
            fn infer(&mut self, _: &ModelInput) -> Result<(usize, usize, Vec<f32>), OcrError> {
                Ok((1, 4, vec![0.1, 0.6, 0.3, 0.0]))
            }
        }
        let mut engine = PpOcrEngine::new(
            Ambiguous,
            Arc::new(Dictionary::from_chars(&['a', 'b'])),
            "ambiguous",
            "0",
            String::new(),
            PpOcrOptions::default(),
        )
        .unwrap();
        let mut data = vec![255_u8; 64 * 24];
        for y in 6..18 {
            for x in (8..56).filter(|x| x % 4 < 2) {
                data[y * 64 + x] = 0;
            }
        }
        let request = OcrRequest {
            image: ImageView::gray(64, 24, &data).unwrap(),
            layout: crate::engine::Layout::SingleLine,
            charset: Charset::Allow("b".into()),
            max_choices: 0,
        };
        engine.options.min_row_confidence = 0.7;
        assert!(engine.recognize_text(&request).unwrap().is_empty());
        engine.options.min_row_confidence = 0.55;
        let output = engine.recognize_text(&request).unwrap();
        assert_eq!(output.text(), "b");
        assert!((output.lines[0].confidence - 0.75).abs() < 1e-6);
    }

    #[test]
    fn text_only_matches_cached_output_and_discards_the_cached_read() {
        use crate::engine::Layout;
        let mut engine = engine(8, 4, 1);
        let mut data = vec![255_u8; 64 * 24];
        for y in 6..18 {
            for x in (8..56).filter(|x| x % 4 < 2) {
                data[y * 64 + x] = 0;
            }
        }
        for charset in [Charset::Any, Charset::Allow("b".into())] {
            let request = OcrRequest {
                image: ImageView::gray(64, 24, &data).unwrap(),
                layout: Layout::SingleLine,
                charset,
                max_choices: 0,
            };
            let cached = engine.recognize(&request).unwrap();
            assert!(engine.last.is_some());
            let text = engine.recognize_text(&request).unwrap();
            assert_eq!(cached.lines, text.lines);
            assert!(engine.last.is_none());
        }
    }

    #[test]
    fn scoring_right_after_reading_the_same_crop_reuses_its_rows() {
        use crate::engine::Layout;
        let mut engine = engine(8, 4, 1);
        let mut data = vec![255_u8; 64 * 24];
        for y in 6..18 {
            for x in (8..56).filter(|x| x % 4 < 2) {
                data[y * 64 + x] = 0;
            }
        }
        let set = CandidateSet::new(["ab", "ba"]);
        let ids: Vec<CandidateId> = set.ids().collect();
        let request = OcrRequest {
            image: ImageView::gray(64, 24, &data).unwrap(),
            layout: Layout::SingleLine,
            charset: Charset::Any,
            max_choices: 0,
        };
        engine.score_candidates(&request, &set, &ids).unwrap();
        let cached = engine.last.as_ref().unwrap();
        assert!(!cached.rows.is_empty());
        assert!(cached.rows.iter().all(|row| row.unrestricted.is_none()));
        let run = |engine: &mut PpOcrEngine<Scripted>, data: &[u8]| {
            let request = OcrRequest {
                image: ImageView::gray(64, 24, data).unwrap(),
                layout: Layout::SingleLine,
                charset: Charset::Any,
                max_choices: 0,
            };
            engine.recognize(&request).unwrap();
            let after_read = engine.backend.seen_widths.len();
            let scores = engine.score_candidates(&request, &set, &ids).unwrap();
            assert_eq!(scores.map(|s| s.len()), Some(2));
            (after_read, engine.backend.seen_widths.len())
        };
        let (read, scored) = run(&mut engine, &data);
        assert_eq!(read, scored, "scoring the crop just read runs no model");
        // A different crop is read afresh.
        data[0] = 0;
        let (read_again, _) = run(&mut engine, &data);
        assert_eq!(read_again, read + 1);
    }

    #[test]
    fn rows_are_padded_and_the_padding_frames_dropped() {
        let mut engine = engine(8, 4, 64);
        // 100 px wide, 48 px high: model width 100, padded to 128, so 8 frames cover 6.25 -> 7.
        let input = ModelInput {
            width: 100,
            data: vec![0.0; 3 * MODEL_HEIGHT * 100],
        };
        let posteriors = engine.run_model(&input).unwrap();
        assert_eq!(engine.backend.seen_widths.last(), Some(&128));
        assert_eq!(posteriors.frames(), 7);
    }
}
