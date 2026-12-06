//! OCR engines and preparation options used by the product readers.

use std::path::PathBuf;

use crate::candidates::Rescore;
use crate::engine::{EngineFactory, OcrError};
use crate::interface::Interface;
use crate::kiosk::{QuantityPrep, ReadOptions as KioskOptions};
#[cfg(feature = "rten")]
use crate::models::PPOCR_V6_TINY;
use crate::ppocr::{ChannelOrder, PpOcrOptions, RowFinder};
use crate::reward::{CropPrep, ReadOptions as RewardOptions};

/// Stable label used by product status rows and logs.
pub const ENGINE_LABEL: &str = "ppocr-v6-tiny-rec/rten";

const REWARD_READ: RewardOptions = RewardOptions {
    prep: CropPrep::Raw,
    rescore: Rescore::Text,
    interface: Interface::Full,
    expected_cards: None,
};

/// Raw name crops, the stack count parsed from the name's own read, and a binarised retry when
/// the first read found no name. The top-hat row finder takes bright gold art for ink on a few
/// tiles (`Kogake Prime Blueprint`) and reads nothing.
const KIOSK_READ: KioskOptions = KioskOptions {
    names: CropPrep::Raw,
    quantity: QuantityPrep::FromName,
    rescore: Rescore::Text,
    interface: Interface::Full,
    retry: Some(CropPrep::Binarised),
};

/// Where the engine loads its model from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locations {
    /// The `cargo xtask fetch-models` cache layout: one directory per [`crate::models::ModelSet::dir_name`].
    pub models: PathBuf,
}

impl Locations {
    /// Models under `models`, as `cargo xtask fetch-models` lays them out.
    pub fn with_models(models: impl Into<PathBuf>) -> Self {
        Self {
            models: models.into(),
        }
    }
}

/// The verified product engine and its reader options.
pub struct Chosen<R> {
    pub factory: Box<dyn EngineFactory>,
    pub read: R,
}

impl<R> std::fmt::Debug for Chosen<R>
where
    R: std::fmt::Debug,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Chosen")
            .field("factory", &self.factory.name())
            .field("read", &self.read)
            .finish()
    }
}

/// Workers a kiosk look's slots are shared over ([`crate::kiosk::look_parallel`]): a Legacy grid
/// is 33 labels and a full basket 16 more, a few milliseconds of model each.
pub const KIOSK_WORKERS: usize = 4;

/// The reward reader's verified PP-OCRv6 tiny engine.
pub fn reward(at: &Locations) -> Result<Chosen<RewardOptions>, OcrError> {
    Ok(Chosen {
        factory: factory(at, PpOcrOptions::REWARD_STRIP, None)?,
        read: REWARD_READ,
    })
}

/// The kiosk reader's verified PP-OCRv6 tiny engine.
pub fn kiosk(at: &Locations) -> Result<Chosen<KioskOptions>, OcrError> {
    kiosk_with_threads(at, None)
}

/// [`kiosk`] for parallel readers: each engine runs on a one-thread pool of its own.
pub fn kiosk_workers(at: &Locations) -> Result<Chosen<KioskOptions>, OcrError> {
    kiosk_with_threads(at, Some(1))
}

fn kiosk_with_threads(
    at: &Locations,
    threads: Option<usize>,
) -> Result<Chosen<KioskOptions>, OcrError> {
    Ok(Chosen {
        factory: factory(
            at,
            PpOcrOptions {
                rows: RowFinder::TopHat,
                channels: ChannelOrder::Rgb,
                min_row_confidence: 0.0,
            },
            threads,
        )?,
        read: KIOSK_READ,
    })
}

/// Verify the product model and build its factory. The model is hashed here; it is parsed at the
/// factory's first `create`.
fn factory(
    at: &Locations,
    options: PpOcrOptions,
    threads: Option<usize>,
) -> Result<Box<dyn EngineFactory>, OcrError> {
    #[cfg(feature = "rten")]
    {
        let model = crate::ppocr::PpOcrModel::verified(&at.models.join(PPOCR_V6_TINY.dir_name))?;
        let factory = crate::ppocr::rten::PpOcrRtenFactory::with_options(model, options);
        Ok(Box::new(match threads {
            Some(threads) => factory.with_threads(threads),
            None => factory,
        }))
    }
    #[cfg(not(feature = "rten"))]
    {
        let _ = (at, options, threads);
        Err(OcrError::Unavailable("built without rten"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_tiny_model_is_reported() {
        let empty = tempfile::tempdir().unwrap();
        let at = Locations::with_models(empty.path());
        let error = reward(&at).unwrap_err();
        assert!(matches!(
            error,
            OcrError::ModelMissing | OcrError::Unavailable(_)
        ));
    }
}
