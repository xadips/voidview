//! Registered OCR model and option combinations for benchmark tools.

use recognize::EngineFactory;
use recognize::models::PPOCR_V6_TINY;
use recognize::ppocr::{ChannelOrder, PpOcrOptions};

#[derive(Debug, Clone, Copy)]
pub struct Spec {
    pub name: &'static str,
    pub options: PpOcrOptions,
    pub variant: bool,
}

pub struct Registered {
    pub name: &'static str,
    pub spec: Spec,
    pub factory: Result<Box<dyn EngineFactory>, String>,
}

const fn ppocr(name: &'static str, options: PpOcrOptions, variant: bool) -> Spec {
    Spec {
        name,
        options,
        variant,
    }
}

const BGR: PpOcrOptions = PpOcrOptions {
    rows: recognize::ppocr::RowFinder::TopHat,
    channels: ChannelOrder::Bgr,
    min_row_confidence: 0.0,
};
const BASE: PpOcrOptions = PpOcrOptions {
    rows: recognize::ppocr::RowFinder::TopHat,
    channels: ChannelOrder::Rgb,
    min_row_confidence: 0.0,
};
const REWARD_STRIP: PpOcrOptions = PpOcrOptions::REWARD_STRIP;

pub fn specs() -> Vec<Spec> {
    vec![
        ppocr("ppocr-v6t-rten", BASE, false),
        ppocr("ppocr-v6t-rten-bgr", BGR, true),
        ppocr("ppocr-v6t-rten-projection", REWARD_STRIP, true),
    ]
}

/// Where `cargo xtask fetch-models` puts the pinned models: `VOIDVIEW_MODELS_DIR`, else
/// `<target dir>/models`.
pub fn models_dir() -> std::path::PathBuf {
    use std::path::{Path, PathBuf};
    std::env::var_os("VOIDVIEW_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
                .join("models")
        })
}

pub fn build(spec: Spec) -> Registered {
    build_with_threads(spec, None)
}

/// Build each rten engine with its own `threads`-wide pool.
pub fn build_with_threads(spec: Spec, threads: Option<usize>) -> Registered {
    let factory = ppocr_factory(spec.options, threads);
    Registered {
        name: spec.name,
        spec,
        factory,
    }
}

fn ppocr_factory(
    options: PpOcrOptions,
    threads: Option<usize>,
) -> Result<Box<dyn EngineFactory>, String> {
    let model = recognize::ppocr::PpOcrModel::verified(&models_dir().join(PPOCR_V6_TINY.dir_name))
        .map_err(|e| format!("{e}; run `cargo xtask fetch-models`"))?;
    let factory = recognize::ppocr::rten::PpOcrRtenFactory::with_options(model, options);
    Ok(Box::new(match threads {
        Some(threads) => factory.with_threads(threads),
        None => factory,
    }))
}

pub fn registry() -> Vec<Registered> {
    registry_with_threads(None)
}

pub fn registry_with_threads(threads: Option<usize>) -> Vec<Registered> {
    specs()
        .into_iter()
        .map(|spec| build_with_threads(spec, threads))
        .collect()
}

pub fn base_registry() -> Vec<Registered> {
    specs()
        .into_iter()
        .filter(|spec| !spec.variant)
        .map(build)
        .collect()
}

pub fn find(name: &str) -> Option<Registered> {
    specs()
        .into_iter()
        .find(|spec| spec.name == name)
        .map(build)
}
