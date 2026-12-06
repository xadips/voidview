//! Corpus scoring and benchmark tools.

pub use ::corpus::{
    Corpus, Interface, LoadedSample, Manifest, Origin, Rect, Rgba, Sample, SampleKind,
    default_data_dir,
};
pub use ::corpus::{corpus, geometry, ingest, manifest, pixels};
#[cfg(feature = "engines")]
pub mod engines;
pub mod pipelines;
pub mod prep;
pub mod report;
pub mod score;
pub mod vocab;
pub use prep::Prep;
pub use score::{EngineReport, GroupBy, Options, Report, render_table, score_engine};
pub use vocab::Vocabulary;
