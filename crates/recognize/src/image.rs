//! Borrowed pixel buffers and the gray conversion every engine shares.

use thiserror::Error;

pub mod prep;
pub mod upscale;

pub use hud_geometry::MAX_DIMENSION;
/// A rectangle in pixels of the crop buffer it was reported against.
pub type PixelRect = hud_geometry::Rect<u32>;

/// Memory layout of one pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PixelFormat {
    Gray8,
    Rgb8,
    Rgba8,
}

impl PixelFormat {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Gray8 => 1,
            Self::Rgb8 => 3,
            Self::Rgba8 => 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ImageError {
    #[error("image has no pixels")]
    Empty,
    #[error("image {width}x{height} exceeds {MAX_DIMENSION} pixels on a side")]
    TooLarge { width: u32, height: u32 },
    #[error("row stride is smaller than one row of pixels")]
    StrideTooSmall,
    #[error("pixel buffer holds {got} bytes, {needed} needed")]
    BufferTooShort { needed: usize, got: usize },
    #[error("crop rectangle lies outside the image")]
    CropOutOfBounds,
}

/// A validated, borrowed view of pixel rows. Rows may be padded: `stride` is the distance in bytes
/// between the starts of consecutive rows.
#[derive(Debug, Clone, Copy)]
pub struct ImageView<'a> {
    width: u32,
    height: u32,
    stride: usize,
    format: PixelFormat,
    data: &'a [u8],
}

impl<'a> ImageView<'a> {
    pub fn new(
        width: u32,
        height: u32,
        stride: usize,
        format: PixelFormat,
        data: &'a [u8],
    ) -> Result<Self, ImageError> {
        if width == 0 || height == 0 {
            return Err(ImageError::Empty);
        }
        if width > MAX_DIMENSION || height > MAX_DIMENSION {
            return Err(ImageError::TooLarge { width, height });
        }
        let row_bytes = width as usize * format.bytes_per_pixel();
        if stride < row_bytes {
            return Err(ImageError::StrideTooSmall);
        }
        let needed = stride
            .checked_mul(height as usize - 1)
            .and_then(|bytes| bytes.checked_add(row_bytes))
            .ok_or(ImageError::BufferTooShort {
                needed: usize::MAX,
                got: data.len(),
            })?;
        if data.len() < needed {
            return Err(ImageError::BufferTooShort {
                needed,
                got: data.len(),
            });
        }
        Ok(Self {
            width,
            height,
            stride,
            format,
            data,
        })
    }

    /// A tightly packed 8-bit gray image (`stride == width`).
    pub fn gray(width: u32, height: u32, data: &'a [u8]) -> Result<Self, ImageError> {
        Self::new(width, height, width as usize, PixelFormat::Gray8, data)
    }

    pub const fn width(&self) -> u32 {
        self.width
    }

    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Bytes between the starts of consecutive rows.
    pub const fn stride(&self) -> usize {
        self.stride
    }

    pub const fn format(&self) -> PixelFormat {
        self.format
    }

    /// The backing bytes, starting at the first pixel of the first row. Padding included.
    pub const fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Row `y` without padding: exactly `width * bytes_per_pixel` bytes.
    ///
    /// # Panics
    ///
    /// When `y >= height`.
    pub fn row(&self, y: u32) -> &'a [u8] {
        assert!(
            y < self.height,
            "row {y} outside image of height {}",
            self.height
        );
        let start = y as usize * self.stride;
        &self.data[start..start + self.row_bytes()]
    }

    /// A zero-copy sub-view that shares this view's stride.
    pub fn crop(&self, rect: PixelRect) -> Result<ImageView<'a>, ImageError> {
        let right = rect.x.checked_add(rect.width);
        let bottom = rect.y.checked_add(rect.height);
        match (right, bottom) {
            (Some(right), Some(bottom))
                if rect.width > 0
                    && rect.height > 0
                    && right <= self.width
                    && bottom <= self.height => {}
            _ => return Err(ImageError::CropOutOfBounds),
        }
        let bpp = self.format.bytes_per_pixel();
        let start = rect.y as usize * self.stride + rect.x as usize * bpp;
        ImageView::new(
            rect.width,
            rect.height,
            self.stride,
            self.format,
            &self.data[start..],
        )
    }

    /// Gray copy of the view; RGB uses [`luma`] and alpha is ignored.
    pub fn to_gray(&self) -> GrayImage {
        let mut data = Vec::with_capacity(self.width as usize * self.height as usize);
        for y in 0..self.height {
            let row = self.row(y);
            match self.format {
                PixelFormat::Gray8 => data.extend_from_slice(row),
                PixelFormat::Rgb8 => {
                    data.extend(
                        row.as_chunks::<3>()
                            .0
                            .iter()
                            .map(|[r, g, b]| luma(*r, *g, *b)),
                    );
                }
                PixelFormat::Rgba8 => {
                    data.extend(
                        row.as_chunks::<4>()
                            .0
                            .iter()
                            .map(|[r, g, b, _]| luma(*r, *g, *b)),
                    );
                }
            }
        }
        GrayImage {
            width: self.width,
            height: self.height,
            data,
        }
    }

    /// A 64-bit hash of the view's pixels, its size and `salt`: a word at a time, multiply-rotate
    /// mixing. Not cryptographic; a collision needs two views of one size whose every pixel
    /// hashes alike. Equal pixels hash alike whatever the stride.
    pub fn pixel_hash(&self, salt: u64) -> u64 {
        const K: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut hash = salt ^ (u64::from(self.width) << 32 | u64::from(self.height));
        hash = hash.wrapping_mul(K).rotate_left(29);
        for y in 0..self.height {
            let (words, rest) = self.row(y).as_chunks::<8>();
            for word in words {
                hash = (hash.rotate_left(5) ^ u64::from_le_bytes(*word)).wrapping_mul(K);
            }
            for &byte in rest {
                hash = (hash.rotate_left(5) ^ u64::from(byte)).wrapping_mul(K);
            }
        }
        hash ^ (hash >> 32)
    }

    fn row_bytes(&self) -> usize {
        self.width as usize * self.format.bytes_per_pixel()
    }
}

/// An owned, tightly packed 8-bit gray image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrayImage {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl GrayImage {
    pub const fn width(&self) -> u32 {
        self.width
    }

    pub const fn height(&self) -> u32 {
        self.height
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn view(&self) -> ImageView<'_> {
        ImageView {
            width: self.width,
            height: self.height,
            stride: self.width as usize,
            format: PixelFormat::Gray8,
            data: &self.data,
        }
    }
}

/// ImageMagick 7's `-colorspace gray`: Rec.709 weights on the gamma-encoded bytes, not the Rec.601
/// weights of the `image` crate's `to_luma8`, which move near-white text across a threshold.
pub fn luma(red: u8, green: u8, blue: u8) -> u8 {
    let value =
        0.212_656 * f32::from(red) + 0.715_158 * f32::from(green) + 0.072_186 * f32::from(blue);
    value.round().clamp(0.0, 255.0) as u8
}

/// Rec.601 integer luma, truncated to a byte.
pub fn luma_rec601(red: u8, green: u8, blue: u8) -> u8 {
    ((299 * u32::from(red) + 587 * u32::from(green) + 114 * u32::from(blue)) / 1000) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_images() {
        assert_eq!(
            ImageView::gray(0, 4, &[0; 16]).unwrap_err(),
            ImageError::Empty
        );
        assert_eq!(
            ImageView::gray(4, 0, &[0; 16]).unwrap_err(),
            ImageError::Empty
        );
    }

    #[test]
    fn rejects_oversized_images() {
        let err = ImageView::gray(MAX_DIMENSION + 1, 1, &[]).unwrap_err();
        assert_eq!(
            err,
            ImageError::TooLarge {
                width: MAX_DIMENSION + 1,
                height: 1
            }
        );
        let err = ImageView::gray(1, MAX_DIMENSION + 1, &[]).unwrap_err();
        assert!(matches!(err, ImageError::TooLarge { .. }));
    }

    #[test]
    fn accepts_the_largest_dimension() {
        let data = vec![0_u8; MAX_DIMENSION as usize];
        assert!(ImageView::gray(MAX_DIMENSION, 1, &data).is_ok());
    }

    #[test]
    fn rejects_stride_smaller_than_a_row() {
        let err = ImageView::new(4, 2, 11, PixelFormat::Rgb8, &[0; 64]).unwrap_err();
        assert_eq!(err, ImageError::StrideTooSmall);
    }

    #[test]
    fn rejects_short_buffers() {
        let err = ImageView::new(4, 3, 4, PixelFormat::Gray8, &[0; 11]).unwrap_err();
        assert_eq!(
            err,
            ImageError::BufferTooShort {
                needed: 12,
                got: 11
            }
        );
    }

    #[test]
    fn last_row_needs_no_padding() {
        // Stride 6, width 4: the final row may stop at its last pixel.
        assert!(ImageView::new(4, 3, 6, PixelFormat::Gray8, &[0; 16]).is_ok());
        assert_eq!(
            ImageView::new(4, 3, 6, PixelFormat::Gray8, &[0; 15]).unwrap_err(),
            ImageError::BufferTooShort {
                needed: 16,
                got: 15
            }
        );
    }

    #[test]
    fn overflowing_sizes_are_reported_not_wrapped() {
        let err = ImageView::new(2, 3, usize::MAX, PixelFormat::Gray8, &[0; 4]).unwrap_err();
        assert!(matches!(err, ImageError::BufferTooShort { .. }));
    }

    #[test]
    fn row_excludes_padding() {
        let data: Vec<u8> = (0..16).collect();
        let view = ImageView::new(3, 3, 6, PixelFormat::Gray8, &data).unwrap();
        assert_eq!(view.row(0), &[0, 1, 2]);
        assert_eq!(view.row(1), &[6, 7, 8]);
        assert_eq!(view.row(2), &[12, 13, 14]);
    }

    #[test]
    fn crop_is_zero_copy_and_keeps_the_stride() {
        let data: Vec<u8> = (0..40).collect();
        let view = ImageView::gray(8, 5, &data).unwrap();
        let crop = view
            .crop(PixelRect {
                x: 2,
                y: 1,
                width: 3,
                height: 2,
            })
            .unwrap();
        assert_eq!(crop.stride(), 8);
        assert_eq!(crop.width(), 3);
        assert_eq!(crop.height(), 2);
        assert!(std::ptr::eq(
            crop.row(0).as_ptr(),
            view.row(1)[2..].as_ptr()
        ));
        assert_eq!(crop.row(1), &[18, 19, 20]);
    }

    #[test]
    fn crop_of_rgb_offsets_by_pixel_size() {
        let data: Vec<u8> = (0..60).collect();
        let view = ImageView::new(5, 4, 15, PixelFormat::Rgb8, &data).unwrap();
        let crop = view
            .crop(PixelRect {
                x: 1,
                y: 1,
                width: 2,
                height: 1,
            })
            .unwrap();
        assert_eq!(crop.row(0), &[18, 19, 20, 21, 22, 23]);
    }

    #[test]
    fn crop_covering_the_whole_image_is_allowed() {
        let data = [0_u8; 12];
        let view = ImageView::gray(4, 3, &data).unwrap();
        let rect = PixelRect {
            x: 0,
            y: 0,
            width: 4,
            height: 3,
        };
        assert!(view.crop(rect).is_ok());
    }

    #[test]
    fn crop_rejects_out_of_bounds_and_empty_rectangles() {
        let data = [0_u8; 12];
        let view = ImageView::gray(4, 3, &data).unwrap();
        let rect = |x, y, width, height| PixelRect {
            x,
            y,
            width,
            height,
        };
        for bad in [
            rect(2, 0, 3, 1),
            rect(0, 2, 1, 2),
            rect(4, 0, 1, 1),
            rect(0, 0, 0, 1),
            rect(0, 0, 1, 0),
            rect(u32::MAX, 0, 2, 1),
            rect(0, u32::MAX, 1, 2),
        ] {
            assert_eq!(view.crop(bad).unwrap_err(), ImageError::CropOutOfBounds);
        }
    }

    #[test]
    fn luma_matches_reference_weights() {
        assert_eq!(luma(0, 0, 0), 0);
        assert_eq!(luma(255, 255, 255), 255);
        assert_eq!(luma(255, 0, 0), 54);
        assert_eq!(luma(0, 255, 0), 182);
        assert_eq!(luma(0, 0, 255), 18);
        assert_eq!(luma(200, 100, 50), 118);
    }

    #[test]
    fn rgb_to_gray_uses_luma() {
        let data = [255, 0, 0, 0, 255, 0, 0, 0, 255, 200, 100, 50];
        let gray = ImageView::new(4, 1, 12, PixelFormat::Rgb8, &data)
            .unwrap()
            .to_gray();
        assert_eq!(gray.data(), &[54, 182, 18, 118]);
        assert_eq!((gray.width(), gray.height()), (4, 1));
    }

    #[test]
    fn rgba_alpha_is_ignored() {
        let opaque = [255, 0, 0, 255, 10, 20, 30, 255];
        let clear = [255, 0, 0, 0, 10, 20, 30, 7];
        let a = ImageView::new(2, 1, 8, PixelFormat::Rgba8, &opaque)
            .unwrap()
            .to_gray();
        let b = ImageView::new(2, 1, 8, PixelFormat::Rgba8, &clear)
            .unwrap()
            .to_gray();
        assert_eq!(a, b);
        assert_eq!(a.data()[0], 54);
    }

    #[test]
    fn gray_to_gray_drops_padding() {
        let data = [1, 2, 9, 9, 3, 4];
        let gray = ImageView::new(2, 2, 4, PixelFormat::Gray8, &data)
            .unwrap()
            .to_gray();
        assert_eq!(gray.data(), &[1, 2, 3, 4]);
        assert_eq!(gray.view().stride(), 2);
        assert_eq!(gray.view().format(), PixelFormat::Gray8);
    }

    #[test]
    fn to_gray_of_a_crop_reads_only_the_crop() {
        let data: Vec<u8> = (0..20).collect();
        let crop = ImageView::gray(5, 4, &data)
            .unwrap()
            .crop(PixelRect {
                x: 1,
                y: 1,
                width: 2,
                height: 2,
            })
            .unwrap();
        assert_eq!(crop.to_gray().data(), &[6, 7, 11, 12]);
    }
}
