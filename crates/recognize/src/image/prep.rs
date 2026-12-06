//! Normalizes card-title crop contrast, thresholds and inverts bright text, then upscales for OCR.
//! Normalization makes one threshold work across card art and gamma variation. On eleven
//! fixtures, 70% and 74% read all titles exactly; 66% or lower garbled text and 78% or
//! higher degraded at least one title, so the 74% cutoff sits in the successful plateau.

use crate::image::{ImageError, ImageView, PixelRect};

/// A prepared title is upscaled this much: a 58 px band reads poorly and a 174 px one exactly.
pub const UPSCALE: u32 = 3;

/// The threshold as a fraction of full scale; a pixel strictly above it is text.
const THRESHOLD: f32 = 0.74;

/// An owned, tightly packed 8-bit gray crop ready to hand to an engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedCrop {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl PreparedCrop {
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
        ImageView::gray(self.width, self.height, &self.data)
            .expect("a prepared crop is tightly packed and non-empty")
    }
}

/// Crop `rect` out of `source`, convert to gray, normalise, threshold, invert and upscale
/// [`UPSCALE`] times with a Catmull-Rom kernel.
///
/// Fails only when `rect` lies outside the image.
pub fn prepare_crop(source: &ImageView<'_>, rect: PixelRect) -> Result<PreparedCrop, ImageError> {
    Ok(prepare_view(&source.crop(rect)?))
}

/// [`prepare_crop`] of a whole view: gray, normalise, threshold, invert, 3x Catmull-Rom.
pub fn prepare_view(crop: &ImageView<'_>) -> PreparedCrop {
    let gray = crop.to_gray();
    upscaled(
        &threshold_inverted(&normalize_contrast(gray.data())),
        crop.width(),
        crop.height(),
    )
}

/// The gray variant: luma and [`normalize_contrast`], no threshold, 3x Catmull-Rom. Keeps the
/// strokes' anti-aliasing and neutralises the theme's colour, polarity unchanged.
pub fn prepare_gray_view(crop: &ImageView<'_>) -> PreparedCrop {
    let gray = crop.to_gray();
    upscaled(
        &normalize_contrast(gray.data()),
        crop.width(),
        crop.height(),
    )
}

fn upscaled(gray: &[u8], width: u32, height: u32) -> PreparedCrop {
    let (new_width, new_height) = (width * UPSCALE, height * UPSCALE);
    PreparedCrop {
        width: new_width,
        height: new_height,
        data: resize_catmull_rom(gray, width, height, new_width, new_height),
    }
}

/// ImageMagick's `-normalize`, which is `-contrast-stretch 2%x1%` rather than a plain min-max
/// stretch.
///
/// The clipping is what makes one threshold constant work across card art: it discards the
/// darkest 2 % and brightest 1 % of the histogram before stretching, so a stray specular
/// highlight cannot pin the top of the range and leave the actual text sitting well below the
/// cutoff. A flat crop (a capture taken a moment too early is entirely black) has no range to
/// stretch and is returned unchanged.
pub fn normalize_contrast(grey: &[u8]) -> Vec<u8> {
    if grey.is_empty() {
        return Vec::new();
    }
    let mut histogram = [0_u32; 256];
    for value in grey {
        histogram[usize::from(*value)] += 1;
    }
    let total = grey.len() as f64;
    let black_clip = (total * 0.02) as u32;
    let white_clip = (total * 0.01) as u32;

    let mut seen = 0;
    let low = histogram
        .iter()
        .position(|count| {
            seen += count;
            seen > black_clip
        })
        .unwrap_or(0) as u8;
    let mut seen = 0;
    let high = histogram
        .iter()
        .rposition(|count| {
            seen += count;
            seen > white_clip
        })
        .unwrap_or(255) as u8;

    if high <= low {
        return grey.to_vec();
    }
    let span = f32::from(high - low);
    grey.iter()
        .map(|value| (f32::from((*value).clamp(low, high) - low) * 255.0 / span).round() as u8)
        .collect()
}

/// `-threshold 74% -negate` in one pass: keep what is brighter than the cutoff, then invert,
/// because engines are trained on dark-on-light. ImageMagick compares strictly against the scaled
/// cutoff: at 74 % of 255 that is 188.7, so 188 is background and 189 is text.
pub fn threshold_inverted(grey: &[u8]) -> Vec<u8> {
    let cutoff = THRESHOLD * 255.0;
    grey.iter()
        .map(|value| if f32::from(*value) > cutoff { 0 } else { 255 })
        .collect()
}

/// The Catmull-Rom kernel (`B = 0`, `C = 0.5`), the arithmetic of the `image` crate's
/// `catmullrom_kernel` used for resizing.
fn catmull_rom(x: f32) -> f32 {
    let a = x.abs();
    let k = if a < 1.0 {
        (12.0 - 6.0 * 0.5) * a.powi(3) + (-18.0 + 6.0 * 0.5) * a.powi(2) + 6.0
    } else if a < 2.0 {
        (-6.0 * 0.5) * a.powi(3) + (30.0 * 0.5) * a.powi(2) + (-48.0 * 0.5) * a + 24.0 * 0.5
    } else {
        0.0
    };
    k / 6.0
}

/// Taps of one output sample: the first source index and the normalised weights.
fn taps(source: u32, target: u32, out: u32) -> (usize, Vec<f32>) {
    let ratio = source as f32 / target as f32;
    let stretch = ratio.max(1.0);
    let support = 2.0 * stretch;
    let centre = (out as f32 + 0.5) * ratio;
    let left = ((centre - support).floor() as i64).clamp(0, i64::from(source) - 1);
    let right = ((centre + support).ceil() as i64).clamp(left + 1, i64::from(source));
    let centre = centre - 0.5;
    let mut weights: Vec<f32> = (left..right)
        .map(|i| catmull_rom((i as f32 - centre) / stretch))
        .collect();
    let sum: f32 = weights.iter().sum();
    weights.iter_mut().for_each(|w| *w /= sum);
    (left as usize, weights)
}

/// A Catmull-Rom resize of an 8-bit gray image: vertical pass into `f32`, then horizontal pass
/// rounded to nearest, matching the `image` crate's `imageops::resize` (0.25). Checked byte for byte against `image` 0.25.10 on random crops of the title band sizes.
///
/// # Panics
///
/// When a size is zero or `source` is shorter than `width * height`.
pub fn resize_catmull_rom(
    source: &[u8],
    width: u32,
    height: u32,
    new_width: u32,
    new_height: u32,
) -> Vec<u8> {
    assert!(
        width > 0 && height > 0 && new_width > 0 && new_height > 0,
        "resize needs non-empty sizes"
    );
    let (w, nw, nh) = (width as usize, new_width as usize, new_height as usize);
    assert!(
        source.len() >= w * height as usize,
        "pixel buffer too short"
    );
    let mut tall = vec![0.0_f32; w * nh];
    for out in 0..new_height {
        let (first, weights) = taps(height, new_height, out);
        let row = &mut tall[out as usize * w..(out as usize + 1) * w];
        for (x, cell) in row.iter_mut().enumerate() {
            let mut sum = 0.0;
            for (k, weight) in weights.iter().enumerate() {
                sum += f32::from(source[(first + k) * w + x]) * weight;
            }
            *cell = sum;
        }
    }
    let columns: Vec<(usize, Vec<f32>)> = (0..new_width)
        .map(|out| taps(width, new_width, out))
        .collect();
    let mut result = vec![0_u8; nw * nh];
    for y in 0..nh {
        let row = &tall[y * w..(y + 1) * w];
        for (x, (first, weights)) in columns.iter().enumerate() {
            let mut sum = 0.0;
            for (k, weight) in weights.iter().enumerate() {
                sum += row[first + k] * weight;
            }
            result[y * nw + x] = sum.clamp(0.0, 255.0).round() as u8;
        }
    }
    result
}

/// How a title crop reaches the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CropPrep {
    /// Grayscale, contrast stretch, 74 % threshold, invert, 3x Catmull-Rom (for a dark-on-light engine).
    #[default]
    Binarised,
    /// The frame's own pixels, cropped to the band without a copy: for engines that read colour.
    Raw,
    /// Grayscale and contrast stretch, no threshold, 3x Catmull-Rom:
    /// keeps anti-aliased strokes and drops the theme's colour.
    Gray,
}

impl CropPrep {
    pub const ALL: [Self; 3] = [Self::Binarised, Self::Raw, Self::Gray];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Binarised => "binarised",
            Self::Raw => "raw",
            Self::Gray => "gray",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::{PixelFormat, luma};

    // The properties of the preprocess are stated as
    // pixels, so a failing fixture read can say which step drifted.

    #[test]
    fn luma_matches_the_imagemagick_weighting_it_replaced() {
        assert_eq!(luma(255, 0, 0), 54);
        assert_eq!(luma(0, 255, 0), 182);
        assert_eq!(luma(0, 0, 255), 18);
        assert_eq!(luma(255, 255, 255), 255);
        assert_eq!(luma(0, 0, 0), 0);
    }

    #[test]
    fn normalize_clips_the_histogram_tails_before_stretching() {
        // 1000 pixels: 5 black, 990 spread over 100..=150, 5 white. The tails are inside the
        // clip, so the stretch runs on 100..=150 and ignores the outliers entirely.
        let mut pixels = vec![0_u8; 5];
        pixels.extend((0..990).map(|index| 100 + (index * 50 / 989) as u8));
        pixels.extend([255_u8; 5]);
        let stretched = normalize_contrast(&pixels);
        assert_eq!(stretched[0], 0, "clipped darks stay at the bottom");
        assert_eq!(stretched[999], 255, "clipped lights stay at the top");
        assert_eq!(stretched[5], 0, "the darkest unclipped value maps to 0");
        assert_eq!(
            stretched[994], 255,
            "the brightest unclipped value maps to 255"
        );
        let middle = stretched[500];
        assert!(
            (120..=136).contains(&middle),
            "the midpoint should land near mid-grey, not at {middle}"
        );
    }

    #[test]
    fn normalize_leaves_a_flat_image_alone() {
        assert_eq!(normalize_contrast(&[128; 64]), vec![128; 64]);
        assert_eq!(normalize_contrast(&[]), Vec::<u8>::new());
    }

    #[test]
    fn threshold_keeps_text_and_inverts() {
        assert_eq!(
            threshold_inverted(&[188, 189, 0, 255]),
            vec![255, 0, 255, 0]
        );
    }

    #[test]
    fn a_resize_keeps_flat_images_flat_and_edges_in_range() {
        for value in [0_u8, 1, 128, 254, 255] {
            let flat = resize_catmull_rom(&[value; 12], 4, 3, 12, 9);
            assert!(flat.iter().all(|v| *v == value), "{value}: {flat:?}");
        }
        // Catmull-Rom overshoots at a step; the result still fits a byte.
        let step = [0, 0, 255, 255, 0, 0, 255, 255];
        let out = resize_catmull_rom(&step, 4, 2, 12, 6);
        assert_eq!(out.len(), 72);
        assert_eq!(out[0], 0);
        assert_eq!(out[11], 255);
    }

    #[test]
    fn a_threefold_upscale_interpolates_between_source_pixels() {
        // One row of a ramp: 0, 100, 200. The output samples sit at 1/6, 1/2, 5/6 of a pixel.
        let out = resize_catmull_rom(&[0, 100, 200], 3, 1, 9, 1);
        assert_eq!(out.len(), 9);
        assert!(out.windows(2).all(|pair| pair[0] <= pair[1]), "{out:?}");
        assert_eq!(out[4], 100, "the centre output sample is the middle pixel");
    }

    #[test]
    fn the_catmull_rom_kernel_passes_through_the_samples() {
        assert!((catmull_rom(0.0) - 1.0).abs() < 1e-6);
        assert!(catmull_rom(1.0).abs() < 1e-6);
        assert!(catmull_rom(2.0).abs() < 1e-6);
        assert!(catmull_rom(0.5) > 0.5);
        assert!(catmull_rom(1.5) < 0.0);
    }

    #[test]
    fn prepare_crop_triples_the_band_and_turns_text_black_on_white() {
        // 12x6 RGB: a dark card with a bright word in the middle.
        let mut data = vec![20_u8; 12 * 6 * 3];
        for y in 2..4 {
            for x in 3..9 {
                let at = (y * 12 + x) * 3;
                data[at..at + 3].copy_from_slice(&[250, 250, 250]);
            }
        }
        let view = ImageView::new(12, 6, 36, PixelFormat::Rgb8, &data).unwrap();
        let crop = prepare_crop(
            &view,
            PixelRect {
                x: 0,
                y: 0,
                width: 12,
                height: 6,
            },
        )
        .unwrap();
        assert_eq!((crop.width(), crop.height()), (36, 18));
        let prepared = crop.view();
        assert_eq!(prepared.row(9)[18], 0, "text is black");
        assert_eq!(prepared.row(0)[0], 255, "the background is white");
    }

    #[test]
    fn prepare_crop_rejects_a_rectangle_outside_the_image() {
        let data = [0_u8; 16];
        let view = ImageView::gray(4, 4, &data).unwrap();
        let outside = PixelRect {
            x: 2,
            y: 0,
            width: 4,
            height: 2,
        };
        assert_eq!(
            prepare_crop(&view, outside).unwrap_err(),
            ImageError::CropOutOfBounds
        );
    }

    #[test]
    fn a_black_frame_prepares_without_panicking() {
        let data = [0_u8; 64];
        let view = ImageView::gray(8, 8, &data).unwrap();
        let rect = PixelRect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        };
        let crop = prepare_crop(&view, rect).unwrap();
        assert!(crop.data().iter().all(|v| *v == 255));
    }
}
