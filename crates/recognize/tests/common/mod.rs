//! Shared by the integration tests that need the pinned models or the contract fixture.

use std::path::{Path, PathBuf};

use recognize::{GrayImage, ImageView, PixelFormat};

/// The directory holding the pinned model `dir_name`, or `None` after printing why the calling
/// test is skipped. When `VOIDVIEW_REQUIRE_MODELS` is set (`cargo xtask verify` sets it), a
/// missing model fails the test instead.
pub fn model_dir(dir_name: &str) -> Option<PathBuf> {
    let root = std::env::var_os("VOIDVIEW_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
                .join("models")
        });
    let dir = root.join(dir_name);
    if dir.is_dir() {
        return Some(dir);
    }
    assert!(
        std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none(),
        "model {dir_name} is missing from {}; run `cargo xtask fetch-models`",
        root.display()
    );
    eprintln!(
        "SKIPPED: model {dir_name} not found in {}; run `cargo xtask fetch-models` to enable this test",
        root.display()
    );
    None
}

pub struct Fixture {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub data: Vec<u8>,
}

/// The fixture is a 16-bit grayscale PNG; `normalize_to_color8` reduces it to 8 bits.
pub fn fixture() -> Fixture {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/reward-crop-ornament.png");
    let image = corpus_test_data::decode_png(&std::fs::read(path).unwrap()).unwrap();
    let format = match image.color {
        png::ColorType::Grayscale => PixelFormat::Gray8,
        png::ColorType::Rgb => PixelFormat::Rgb8,
        png::ColorType::Rgba => PixelFormat::Rgba8,
        other => panic!("unexpected fixture colour type {other:?}"),
    };
    Fixture {
        width: image.width,
        height: image.height,
        format,
        data: image.pixels,
    }
}

pub fn fixture_gray() -> GrayImage {
    let f = fixture();
    ImageView::new(
        f.width,
        f.height,
        f.width as usize * f.format.bytes_per_pixel(),
        f.format,
        &f.data,
    )
    .unwrap()
    .to_gray()
}
