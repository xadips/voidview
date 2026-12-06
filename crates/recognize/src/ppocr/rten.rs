//! PP-OCR on `rten`.
//!
//! rten runs any input width without per-shape planning, so rows are not padded. A loaded rten
//! model is `Send + Sync` and runs through `&self`, so a factory loads it once and every engine it
//! creates shares it.

use std::sync::{Arc, OnceLock};

use rten::{Model, RunOptions, ThreadPool};
use rten_tensor::NdTensorView;
use rten_tensor::Tensor;
use rten_tensor::prelude::*;

use crate::engine::{EngineFactory, OcrEngine, OcrError};

use super::preprocess::{MODEL_HEIGHT, ModelInput};
use super::{Backend, PpOcrEngine, PpOcrModel, PpOcrOptions};

/// rten's version, as pinned in this crate's manifest.
const RTEN_VERSION: &str = "0.28";

/// Creates rten-backed engines from a verified model.
#[derive(Debug)]
pub struct PpOcrRtenFactory {
    model: PpOcrModel,
    options: PpOcrOptions,
    /// Threads of the pool each engine runs its model on; `None` is rten's shared pool.
    threads: Option<usize>,
    loaded: OnceLock<Result<Arc<Model>, OcrError>>,
}

impl PpOcrRtenFactory {
    pub fn new(model: PpOcrModel) -> Self {
        Self::with_options(model, PpOcrOptions::default())
    }

    pub fn with_options(model: PpOcrModel, options: PpOcrOptions) -> Self {
        Self {
            model,
            options,
            threads: None,
            loaded: OnceLock::new(),
        }
    }

    /// Every engine runs on a pool of its own with `threads` threads, instead of rten's shared
    /// pool (one thread per physical core, which spins while it waits). A row is small: engines
    /// reading different crops at once do better on one or two threads each than all of them
    /// contending for the shared pool.
    #[must_use]
    pub fn with_threads(mut self, threads: usize) -> Self {
        self.threads = Some(threads.max(1));
        self
    }

    fn network(&self) -> Result<Arc<Model>, OcrError> {
        self.loaded
            .get_or_init(|| {
                Model::load(self.model.onnx().to_vec())
                    .map(Arc::new)
                    .map_err(|_| OcrError::Engine("rten could not read the model"))
            })
            .clone()
    }
}

impl EngineFactory for PpOcrRtenFactory {
    fn name(&self) -> &'static str {
        "ppocr-rten"
    }

    fn create(&self) -> Result<Box<dyn OcrEngine>, OcrError> {
        let engine = PpOcrEngine::new(
            RtenBackend {
                model: self.network()?,
                run: self.threads.map(|threads| {
                    RunOptions::default()
                        .with_thread_pool(Some(Arc::new(ThreadPool::with_num_threads(threads))))
                }),
            },
            self.model.dictionary(),
            "ppocr-rten",
            RTEN_VERSION,
            format!(
                "{} {}",
                crate::models::PPOCR_V6_TINY.id,
                self.options.label()
            ),
            self.options,
        )?;
        Ok(Box::new(engine))
    }
}

struct RtenBackend {
    model: Arc<Model>,
    run: Option<RunOptions>,
}

impl Backend for RtenBackend {
    fn infer(&mut self, input: &ModelInput) -> Result<(usize, usize, Vec<f32>), OcrError> {
        let tensor = NdTensorView::from_data([1, 3, MODEL_HEIGHT, input.width], &input.data[..]);
        let output = self
            .model
            .run_one(tensor.into(), self.run.clone())
            .map_err(|_| OcrError::Engine("rten failed to run the model"))?;
        let output: Tensor<f32> = output
            .try_into()
            .map_err(|_| OcrError::Engine("unexpected model output type"))?;
        match *output.shape() {
            [1, frames, classes] => Ok((frames, classes, output.into_data())),
            _ => Err(OcrError::Engine("unexpected model output shape")),
        }
    }
}
