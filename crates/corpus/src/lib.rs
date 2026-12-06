//! Corpus data, image ingestion, and reward fixtures.

pub mod add;
pub mod corpus;
pub mod geometry;
pub mod ingest;
pub mod manifest;
pub mod pipelines;
pub mod pixels;

pub use corpus::{Corpus, LoadedSample, default_data_dir, load_manifests};
pub use manifest::{Frame, Manifest, Origin, Sample, SampleKind};
pub use pixels::{Rect, Rgba};
pub use recognize::Interface;
