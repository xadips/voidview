//! Bounded RGB resampling for retrying a single OCR text row.

use pic_scale::{
    ImageSize, ImageStore, ImageStoreMut, ResamplingFunction, Scaler, ThreadingPolicy,
};

use super::{ImageView, MAX_DIMENSION, PixelFormat};

/// Tightly packed RGB pixels at twice the source dimensions.
pub struct UpscaledRow {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl UpscaledRow {
    pub fn view(&self) -> ImageView<'_> {
        ImageView::new(
            self.width,
            self.height,
            self.width as usize * 3,
            PixelFormat::Rgb8,
            &self.pixels,
        )
        .expect("resampled row has validated dimensions and a packed buffer")
    }
}

/// Upscale a bounded row without changing its colors or using an alpha channel.
pub fn rgb_lanczos_2x(source: &ImageView<'_>) -> Option<UpscaledRow> {
    let width = source.width();
    let height = source.height();
    let pixels = width.checked_mul(height)?;
    // The retry reads one text row. Limit allocations even if its geometry is malformed.
    if pixels > 524_288 {
        return None;
    }
    let out_width = width.checked_mul(2)?;
    let out_height = height.checked_mul(2)?;
    if out_width > MAX_DIMENSION || out_height > MAX_DIMENSION {
        return None;
    }
    let mut rgb = Vec::with_capacity(pixels as usize * 3);
    for y in 0..height {
        let row = source.row(y);
        match source.format() {
            PixelFormat::Rgb8 => rgb.extend_from_slice(row),
            PixelFormat::Rgba8 => {
                for pixel in row.as_chunks::<4>().0.iter() {
                    rgb.extend_from_slice(&pixel[..3]);
                }
            }
            PixelFormat::Gray8 => {
                for &value in row {
                    rgb.extend_from_slice(&[value; 3]);
                }
            }
        }
    }
    let src_size = ImageSize::new(width as usize, height as usize);
    let dst_size = ImageSize::new(out_width as usize, out_height as usize);
    let src = ImageStore::<u8, 3>::from_slice(&rgb, src_size.width, src_size.height).ok()?;
    let mut output = vec![0; pixels as usize * 12];
    let mut dst =
        ImageStoreMut::<u8, 3>::from_slice(&mut output, dst_size.width, dst_size.height).ok()?;
    let scaler =
        Scaler::new(ResamplingFunction::Lanczos3).set_threading_policy(ThreadingPolicy::Single);
    scaler
        .plan_rgb_resampling(src_size, dst_size)
        .ok()?
        .resample(&src, &mut dst)
        .ok()?;
    Some(UpscaledRow {
        width: out_width,
        height: out_height,
        pixels: output,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_rgb_channels_and_excludes_padding_and_alpha() {
        let bytes = [20, 40, 60, 0, 20, 40, 60, 255, 7, 7, 7, 7];
        let image = ImageView::new(2, 1, 12, PixelFormat::Rgba8, &bytes).unwrap();
        let scaled = rgb_lanczos_2x(&image).unwrap();
        assert_eq!((scaled.width, scaled.height), (4, 2));
        assert!(
            scaled
                .pixels
                .as_chunks::<3>()
                .0
                .iter()
                .all(|p| *p == [20, 40, 60])
        );
    }

    #[test]
    fn rejects_large_crops() {
        let data = vec![0; 1024 * 513];
        let image = ImageView::gray(1024, 513, &data).unwrap();
        assert!(rgb_lanczos_2x(&image).is_none());
    }
}
