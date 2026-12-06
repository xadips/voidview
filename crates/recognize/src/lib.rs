//! In-process OCR and closed-vocabulary recognition.

pub mod candidates;
pub mod choice;
pub mod engine;
#[cfg(any(test, feature = "test-support"))]
pub mod fake;
pub mod image;
pub mod interface;
pub mod kiosk;
pub mod locations;
pub mod matching;
pub mod models;
pub mod ppocr;
pub mod reward;
pub mod riven;
pub mod riven_preview;

pub use candidates::{
    CandidateId, CandidateScore, CandidateSet, Rescore, ScoreSource, engine_pick, normalise,
};
pub use engine::{
    Capabilities, Charset, Choice, EngineFactory, EngineInfo, Layout, OcrEngine, OcrError, OcrLine,
    OcrOutput, OcrRequest, OcrWord, Symbol,
};
#[cfg(any(test, feature = "test-support"))]
pub use fake::{FakeEngine, FakeFactory, FakeScript, RecordedRequest};
pub use image::{GrayImage, ImageError, ImageView, PixelFormat, PixelRect, luma};
pub use interface::Interface;
