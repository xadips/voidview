//! Crop preparations used by the scoring harness and recognition pipelines.

use recognize::reward::prep::{PreparedCrop, prepare_gray_view, prepare_view};
use recognize::{ImageView, PixelFormat, luma};

use crate::pixels::Rgba;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Prep {
    Raw,
    /// Reward pipeline: luma, contrast stretch (2 % / 1 %), threshold at 74 %,
    /// invert, 3x Catmull-Rom (`recognize::reward::prep::prepare_view`).
    Binarised,
    /// Luma and contrast stretch, no threshold, 3x Catmull-Rom
    /// (`recognize::reward::prep::prepare_gray_view`).
    Gray,
}

impl Prep {
    pub const ALL: [Self; 3] = [Self::Raw, Self::Binarised, Self::Gray];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Binarised => "binarised",
            Self::Gray => "gray",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == text)
    }
}

pub struct Prepared {
    width: u32,
    height: u32,
    format: PixelFormat,
    data: Vec<u8>,
}

impl Prepared {
    pub fn view(&self) -> ImageView<'_> {
        ImageView::new(
            self.width,
            self.height,
            self.width as usize * self.format.bytes_per_pixel(),
            self.format,
            &self.data,
        )
        .expect("prepared buffers are tightly packed and non-empty")
    }

    pub const fn width(&self) -> u32 {
        self.width
    }

    pub const fn height(&self) -> u32 {
        self.height
    }
}

/// `already_prepared` crops (stored binarised) skip the pipeline and are passed as gray.
pub fn prepare(crop: &Rgba, prep: Prep, already_prepared: bool) -> Prepared {
    if already_prepared {
        let gray: Vec<u8> = crop
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| luma(p[0], p[1], p[2]))
            .collect();
        return Prepared {
            width: crop.width(),
            height: crop.height(),
            format: PixelFormat::Gray8,
            data: gray,
        };
    }
    let view = ImageView::new(
        crop.width(),
        crop.height(),
        crop.width() as usize * 4,
        PixelFormat::Rgba8,
        crop.data(),
    )
    .expect("a decoded crop is a valid view");
    match prep {
        Prep::Raw => Prepared {
            width: crop.width(),
            height: crop.height(),
            format: PixelFormat::Rgba8,
            data: crop.data().to_vec(),
        },
        Prep::Binarised => gray_prepared(&prepare_view(&view)),
        Prep::Gray => gray_prepared(&prepare_gray_view(&view)),
    }
}

fn gray_prepared(crop: &PreparedCrop) -> Prepared {
    Prepared {
        width: crop.width(),
        height: crop.height(),
        format: PixelFormat::Gray8,
        data: crop.data().to_vec(),
    }
}
