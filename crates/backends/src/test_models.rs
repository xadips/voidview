//! Shared model-backed test setup.

/// The reward OCR engine from `VOIDVIEW_MODELS_DIR`, or `None` when models are not requested.
pub(crate) fn model() -> Option<Box<dyn recognize::OcrEngine>> {
    let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
        assert!(std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none());
        return None;
    };
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(models)).unwrap();
    Some(chosen.factory.create().unwrap())
}
