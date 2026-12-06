//! Test-only helpers: PNG fixtures as RGBA frames, and an engine for the ported OCR tests.

use std::path::PathBuf;

use crate::image::{ImageView, PixelFormat};

/// An owned, tightly packed RGBA frame.
pub(super) struct TestFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl TestFrame {
    pub fn view(&self) -> ImageView<'_> {
        ImageView::new(
            self.width,
            self.height,
            self.width as usize * 4,
            PixelFormat::Rgba8,
            &self.rgba,
        )
        .expect("test frames are tightly packed")
    }

    /// Copy `source` into this frame with its top-left corner at `(x, y)`.
    pub fn paste(&mut self, source: &Self, x: u32, y: u32) {
        for row in 0..source.height {
            let from = row as usize * source.width as usize * 4;
            let to = ((y + row) as usize * self.width as usize + x as usize) * 4;
            let len = source.width as usize * 4;
            self.rgba[to..to + len].copy_from_slice(&source.rgba[from..from + len]);
        }
    }

    pub fn crop(&self, x: u32, y: u32, width: u32, height: u32) -> Self {
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        for row in y..y + height {
            let from = (row as usize * self.width as usize + x as usize) * 4;
            rgba.extend_from_slice(&self.rgba[from..from + width as usize * 4]);
        }
        Self {
            width,
            height,
            rgba,
        }
    }
}

pub(super) fn decode_png(bytes: &[u8]) -> TestFrame {
    let image = corpus_test_data::decode_png(bytes).expect("a decodable PNG");
    TestFrame {
        width: image.width,
        height: image.height,
        rgba: image.rgba().expect("an expanded PNG"),
    }
}

fn load(path: PathBuf) -> TestFrame {
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    decode_png(&bytes)
}

/// A kiosk frame from the corpus, read by path.
pub(super) fn corpus_frame(file: &str) -> TestFrame {
    load(
        corpus_test_data::corpus_data_dir()
            .join("kiosk-calibration/frames")
            .join(file),
    )
}

/// A kiosk fixture the corpus does not hold as a frame.
pub(super) fn fixture_frame(file: &str) -> TestFrame {
    load(
        [env!("CARGO_MANIFEST_DIR"), "tests/fixtures/kiosk", file]
            .iter()
            .collect(),
    )
}

/// A fixture kept as the grid pane's strip only, laid back onto a black frame of the original
/// size at the original offset: everything the scroll locator reads is inside the strip.
pub(super) fn strip_frame(file: &str) -> TestFrame {
    let (width, height, x, y) = match file {
        "kiosk-baseline-strip.png" => (1920, 1080, 66, 189),
        "kiosk-hover-polluted-strip.png" => (2480, 1413, 71, 248),
        "kiosk-selected-chips-1440p-strip.png" => (2560, 1440, 89, 253),
        other => panic!("{other} is not a strip fixture"),
    };
    let strip = fixture_frame(file);
    let mut frame = TestFrame {
        width,
        height,
        rgba: [0, 0, 0, 255].repeat(width as usize * height as usize),
    };
    frame.paste(&strip, x, y);
    frame
}

/// The production kiosk reader the ported accuracy tests run against, with its production options.
pub(super) struct Reader {
    engine: Box<dyn crate::OcrEngine>,
    options: super::ReadOptions,
}

impl Reader {
    /// The reader, or `None` (after printing why) when its model is not fetched. With
    /// `VOIDVIEW_REQUIRE_MODELS` set (`cargo xtask verify` sets it) a missing model fails.
    pub fn production() -> Option<Self> {
        use crate::choice::{self, Locations};
        let root = std::env::var_os("VOIDVIEW_MODELS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::var_os("CARGO_TARGET_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target")
                    })
                    .join("models")
            });
        match choice::kiosk(&Locations::with_models(root.clone())) {
            Ok(chosen) => Some(Self {
                engine: chosen.factory.create().expect("the kiosk model loads"),
                options: chosen.read,
            }),
            Err(e) => {
                assert!(
                    std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none(),
                    "the kiosk model is unavailable in {}: {e:?}",
                    root.display()
                );
                eprintln!(
                    "SKIPPED: the kiosk model is unavailable in {}",
                    root.display()
                );
                None
            }
        }
    }

    pub fn grid(
        &mut self,
        frame: &TestFrame,
        candidates: &crate::CandidateSet,
        dy: i32,
    ) -> Vec<super::GridCell> {
        super::read_grid_in(
            &mut *self.engine,
            &frame.view(),
            candidates,
            dy,
            self.options,
        )
        .expect("the grid reads")
    }

    pub fn basket(
        &mut self,
        frame: &TestFrame,
        candidates: &crate::CandidateSet,
    ) -> Vec<super::BasketRow> {
        super::read_basket_in(&mut *self.engine, &frame.view(), candidates, self.options)
            .expect("the basket reads")
    }
}
