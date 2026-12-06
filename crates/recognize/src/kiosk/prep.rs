//! Pixel helpers the kiosk reader shares: the gray conversion the locator was calibrated on and
//! label-crop preparation (stretch, threshold, invert, 3x Catmull-Rom).

use crate::image::{ImageView, PixelFormat};

/// The `image` crate's `to_luma8` (0.25): Rec.709 weights over the gamma-encoded bytes with an
/// integer floor, which is what the scroll locator's edge and presence thresholds were measured
/// on. It differs from [`luma`] (rounded, used by the crop preparation) by at most one level.
pub(super) fn luma_floor(red: u8, green: u8, blue: u8) -> u8 {
    let sum = 2126 * u32::from(red) + 7152 * u32::from(green) + 722 * u32::from(blue);
    (sum / 10_000) as u8
}

/// Tightly packed floor-luma bytes of every pixel of `view`.
pub(super) fn gray_floor(view: &ImageView<'_>) -> Vec<u8> {
    let mut out = Vec::with_capacity(view.width() as usize * view.height() as usize);
    for y in 0..view.height() {
        let row = view.row(y);
        match view.format() {
            PixelFormat::Gray8 => out.extend_from_slice(row),
            PixelFormat::Rgb8 => out.extend(
                row.as_chunks::<3>()
                    .0
                    .iter()
                    .map(|[r, g, b]| luma_floor(*r, *g, *b)),
            ),
            PixelFormat::Rgba8 => out.extend(
                row.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|[r, g, b, _]| luma_floor(*r, *g, *b)),
            ),
        }
    }
    out
}

/// The shared floor-luma plane for one captured frame.
pub struct FrameLuma {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl FrameLuma {
    pub fn new(frame: &ImageView<'_>) -> Self {
        Self {
            width: frame.width(),
            height: frame.height(),
            data: gray_floor(frame),
        }
    }

    pub fn view(&self) -> ImageView<'_> {
        ImageView::gray(self.width, self.height, &self.data).expect("frame dimensions are valid")
    }
}

#[cfg(test)]
use crate::image::prep::resize_catmull_rom;
pub use crate::image::prep::{PreparedCrop, normalize_contrast, threshold_inverted};

/// Luma, stretch, threshold, invert and 3x upscale of one label crop.
///
/// Crop preparation, written for a dark-on-light engine: a 58 px title band read
/// poorly and a 174 px one exactly, hence the inversion. The upscale is
/// Catmull-Rom as in the `image` crate (vertical pass first, `f32` between passes), which the
/// reference swept against Nearest, Triangle and Lanczos3 on its labelled crops. The same
/// preparation as the reward titles' ([`crate::image::prep::prepare_view`]).
pub fn prepare_crop(crop: &ImageView<'_>) -> PreparedCrop {
    crate::image::prep::prepare_view(crop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::luma;

    #[test]
    fn the_locator_luma_floors_where_the_crop_luma_rounds() {
        assert_eq!(luma_floor(0, 0, 0), 0);
        assert_eq!(luma_floor(255, 255, 255), 255);
        assert_eq!(luma_floor(255, 0, 0), 54);
        assert_eq!(luma_floor(0, 255, 0), 182);
        assert_eq!(luma_floor(0, 0, 255), 18);
        // 118.0 on the rounded form, a floor of 117.7 on the integer one.
        assert_eq!(luma_floor(200, 100, 50), 117);
        assert_eq!(luma(200, 100, 50), 118);
    }

    #[test]
    fn threshold_makes_bright_text_black_on_white() {
        assert_eq!(
            threshold_inverted(&[0, 188, 189, 255]),
            vec![255, 255, 0, 0]
        );
    }

    #[test]
    fn contrast_stretch_spans_the_range_and_survives_flat_input() {
        let ramp: Vec<u8> = (50..150).collect();
        let out = normalize_contrast(&ramp);
        assert_eq!((*out.first().unwrap(), *out.last().unwrap()), (0, 255));
        assert_eq!(normalize_contrast(&[7; 20]), vec![7; 20]);
        assert!(normalize_contrast(&[]).is_empty());
    }

    #[test]
    fn a_prepared_crop_is_three_times_larger_with_text_black_on_white() {
        let mut data = vec![10_u8; 8 * 4 * 4];
        for y in 1..3 {
            for x in 2..6 {
                let at = (y * 8 + x) * 4;
                data[at..at + 4].copy_from_slice(&[250, 250, 250, 255]);
            }
        }
        let view = ImageView::new(8, 4, 32, PixelFormat::Rgba8, &data).unwrap();
        let prepared = prepare_crop(&view);
        assert_eq!((prepared.width(), prepared.height()), (24, 12));
        let big = prepared.view();
        assert_eq!(big.row(6)[9], 0, "inside the glyph");
        assert_eq!(big.row(0)[0], 255, "background");
    }

    #[test]
    fn resizing_keeps_flat_colour_and_the_requested_size() {
        for (w, h) in [(30, 18), (5, 3), (10, 6)] {
            let out = resize_catmull_rom(&[40; 60], 10, 6, w, h);
            assert_eq!(out.len(), (w * h) as usize);
            assert!(out.iter().all(|v| *v == 40));
        }
    }

    #[test]
    fn a_flat_crop_prepares_without_dividing_by_zero() {
        let data = vec![0_u8; 6 * 3];
        let view = ImageView::gray(6, 3, &data).unwrap();
        let prepared = prepare_crop(&view);
        assert!(prepared.data().iter().all(|v| *v == 255));
    }
}
