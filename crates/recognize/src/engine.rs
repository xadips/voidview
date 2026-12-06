//! The engine contract: request, output, capabilities and the traits every OCR backend implements.

use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;

use crate::candidates::{CandidateId, CandidateScore, CandidateSet};
use crate::image::{ImageError, ImageView, PixelRect};

/// How the engine should segment the crop into text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Layout {
    SingleLine,
    SingleWord,
    /// One uniform block. What kiosk labels need: it keeps a label's lines together as one
    /// block, where sparse text would split them.
    Block,
    /// Every text region found, in no assumed order. What reward titles need: a speck above a
    /// one-line title made a block read return the speck instead of `Dual Zoren Prime Handle`,
    /// while a sparse read finds the title.
    Sparse,
}

/// Which characters the engine may emit. A hint: an engine that cannot restrict says so in
/// [`Capabilities::charset`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Charset {
    Any,
    Digits,
    Allow(Arc<str>),
}

#[derive(Debug, Clone)]
pub struct OcrRequest<'a> {
    pub image: ImageView<'a>,
    pub layout: Layout,
    pub charset: Charset,
    /// Alternatives per symbol to report in [`OcrWord::symbols`]; 0 asks for none.
    pub max_choices: u8,
}

impl<'a> OcrRequest<'a> {
    /// Unconstrained text with no per-symbol alternatives.
    pub fn text(image: ImageView<'a>, layout: Layout) -> Self {
        Self {
            image,
            layout,
            charset: Charset::Any,
            max_choices: 0,
        }
    }
}

/// Recognised text. Every confidence is normalised to `0.0..=1.0`; an engine reporting another
/// scale (say 0..100) converts and clamps before it returns.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrOutput {
    pub lines: Vec<OcrLine>,
    pub elapsed: Duration,
}

impl OcrOutput {
    /// Words joined by one space, lines by `\n`.
    pub fn text(&self) -> String {
        let lines: Vec<String> = self
            .lines
            .iter()
            .map(|line| {
                let words: Vec<&str> = line.words.iter().map(|w| w.text.as_str()).collect();
                words.join(" ")
            })
            .collect();
        lines.join("\n")
    }

    pub fn is_empty(&self) -> bool {
        self.lines.iter().all(|line| line.words.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrLine {
    pub words: Vec<OcrWord>,
    pub bbox: PixelRect,
    pub confidence: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrWord {
    pub text: String,
    pub confidence: f32,
    pub bbox: PixelRect,
    /// One entry per recognised symbol; empty when `max_choices == 0` or the engine has no
    /// alternatives.
    pub symbols: Vec<Symbol>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Symbol {
    /// Best first.
    pub choices: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub text: String,
    pub confidence: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub layout: bool,
    pub charset: bool,
    pub word_boxes: bool,
    pub choices: bool,
    pub candidate_scoring: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineInfo {
    pub name: &'static str,
    pub version: String,
    pub model: String,
    pub capabilities: Capabilities,
}

/// Messages are fixed strings: paths contain the user name and engine text can echo input.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum OcrError {
    #[error(transparent)]
    Image(#[from] ImageError),
    #[error("OCR model not found")]
    ModelMissing,
    #[error("OCR model does not match its pinned hash")]
    ModelRejected,
    #[error("OCR engine unavailable: {0}")]
    Unavailable(&'static str),
    #[error("OCR engine failed: {0}")]
    Engine(&'static str),
}

/// An OCR backend. Not `Send`: an engine is created on the thread that uses it.
pub trait OcrEngine {
    fn info(&self) -> &EngineInfo;

    fn recognize(&mut self, request: &OcrRequest<'_>) -> Result<OcrOutput, OcrError>;

    /// Recognize without retaining the crop for subsequent candidate scoring.
    fn recognize_text(&mut self, request: &OcrRequest<'_>) -> Result<OcrOutput, OcrError> {
        self.recognize(request)
    }

    /// The likelihood of each candidate as a reading of the crop (CTC log-likelihood for engines
    /// that expose it); `Ok(None)` when unsupported, in which case matching uses text similarity.
    fn score_candidates(
        &mut self,
        request: &OcrRequest<'_>,
        candidates: &CandidateSet,
        subset: &[CandidateId],
    ) -> Result<Option<Vec<CandidateScore>>, OcrError> {
        let _ = (request, candidates, subset);
        Ok(None)
    }
}

/// Model loading is the expensive part, so a worker creates its engine once and keeps it.
pub trait EngineFactory: Send + Sync {
    fn name(&self) -> &'static str;

    fn create(&self) -> Result<Box<dyn OcrEngine>, OcrError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str) -> OcrWord {
        OcrWord {
            text: text.to_owned(),
            confidence: 1.0,
            bbox: PixelRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            symbols: Vec::new(),
        }
    }

    fn line(words: &[&str]) -> OcrLine {
        OcrLine {
            words: words.iter().map(|w| word(w)).collect(),
            bbox: PixelRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            confidence: 1.0,
        }
    }

    #[test]
    fn text_joins_words_with_spaces_and_lines_with_newlines() {
        let output = OcrOutput {
            lines: vec![line(&["Dual", "Zoren"]), line(&["Prime", "Handle"])],
            elapsed: Duration::ZERO,
        };
        assert_eq!(output.text(), "Dual Zoren\nPrime Handle");
        assert!(!output.is_empty());
    }

    #[test]
    fn no_lines_or_no_words_is_empty() {
        let none = OcrOutput {
            lines: Vec::new(),
            elapsed: Duration::ZERO,
        };
        assert!(none.is_empty());
        assert_eq!(none.text(), "");
        let hollow = OcrOutput {
            lines: vec![line(&[])],
            elapsed: Duration::ZERO,
        };
        assert!(hollow.is_empty());
    }

    #[test]
    fn error_messages_are_fixed_strings() {
        assert_eq!(OcrError::ModelMissing.to_string(), "OCR model not found");
        assert_eq!(
            OcrError::Engine("recognition failed").to_string(),
            "OCR engine failed: recognition failed"
        );
        assert_eq!(
            OcrError::from(ImageError::Empty).to_string(),
            "image has no pixels"
        );
    }
}
