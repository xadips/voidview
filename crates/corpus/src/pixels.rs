//! RGBA pixels, PNG conversion and image operations for corpus tooling.

use thiserror::Error;

/// Largest accepted side, shared with recognition.
const MAX_SIDE: u32 = hud_geometry::MAX_DIMENSION;

/// Rectangle as `[x, y, width, height]` in pixels.
pub type Rect = [u32; 4];

#[derive(Debug, Error)]
pub enum PixelError {
    #[error("PNG decode failed: {0}")]
    Decode(String),
    #[error("PNG encode failed: {0}")]
    Encode(String),
    #[error("image {0}x{1} is empty or larger than {MAX_SIDE} pixels on a side")]
    Size(u32, u32),
    #[error("rectangle {0:?} lies outside a {1}x{2} image")]
    OutOfBounds(Rect, u32, u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgba {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl Rgba {
    pub fn filled(width: u32, height: u32, colour: [u8; 4]) -> Result<Self, PixelError> {
        check_size(width, height)?;
        let data = colour
            .iter()
            .copied()
            .cycle()
            .take(width as usize * height as usize * 4)
            .collect();
        Ok(Self {
            width,
            height,
            data,
        })
    }

    pub fn from_raw(width: u32, height: u32, data: Vec<u8>) -> Result<Self, PixelError> {
        check_size(width, height)?;
        if data.len() != width as usize * height as usize * 4 {
            return Err(PixelError::Size(width, height));
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    pub const fn width(&self) -> u32 {
        self.width
    }

    pub const fn height(&self) -> u32 {
        self.height
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn decode_png(bytes: &[u8]) -> Result<Self, PixelError> {
        let image = corpus_test_data::decode_png(bytes).map_err(|error| match error {
            corpus_test_data::DecodeError::Size(width, height) => PixelError::Size(width, height),
            corpus_test_data::DecodeError::Decode(error) => PixelError::Decode(error),
        })?;
        let data = image.rgba().map_err(PixelError::Decode)?;
        Self::from_raw(image.width, image.height, data)
    }

    pub fn encode_png(&self) -> Result<Vec<u8>, PixelError> {
        let opaque = self.data.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::High);
            encoder.set_filter(png::Filter::Adaptive);
            let mut writer = if opaque {
                encoder.set_color(png::ColorType::Rgb);
                encoder
                    .write_header()
                    .map_err(|e| PixelError::Encode(e.to_string()))?
            } else {
                encoder.set_color(png::ColorType::Rgba);
                encoder
                    .write_header()
                    .map_err(|e| PixelError::Encode(e.to_string()))?
            };
            if opaque {
                let rgb: Vec<u8> = self
                    .data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [p[0], p[1], p[2]])
                    .collect();
                writer.write_image_data(&rgb)
            } else {
                writer.write_image_data(&self.data)
            }
            .map_err(|e| PixelError::Encode(e.to_string()))?;
        }
        Ok(out)
    }

    pub fn crop(&self, rect: Rect) -> Result<Self, PixelError> {
        let [x, y, w, h] = rect;
        if w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|r| r > self.width)
            || y.checked_add(h).is_none_or(|b| b > self.height)
        {
            return Err(PixelError::OutOfBounds(rect, self.width, self.height));
        }
        let mut data = Vec::with_capacity(w as usize * h as usize * 4);
        for row in y..y + h {
            let start = (row as usize * self.width as usize + x as usize) * 4;
            data.extend_from_slice(&self.data[start..start + w as usize * 4]);
        }
        Self::from_raw(w, h, data)
    }

    pub fn fill_rect(&mut self, rect: Rect, colour: [u8; 4]) {
        let [x, y, w, h] = rect;
        let right = x.saturating_add(w).min(self.width);
        let bottom = y.saturating_add(h).min(self.height);
        for row in y.min(self.height)..bottom {
            for col in x.min(self.width)..right {
                let at = (row as usize * self.width as usize + col as usize) * 4;
                self.data[at..at + 4].copy_from_slice(&colour);
            }
        }
    }

    pub fn paste(&mut self, src: &Self, x: u32, y: u32) {
        for row in 0..src.height {
            let dy = y.saturating_add(row);
            if dy >= self.height {
                break;
            }
            let width = src.width.min(self.width.saturating_sub(x));
            if width == 0 {
                break;
            }
            let from = row as usize * src.width as usize * 4;
            let to = (dy as usize * self.width as usize + x as usize) * 4;
            self.data[to..to + width as usize * 4]
                .copy_from_slice(&src.data[from..from + width as usize * 4]);
        }
    }

    pub fn resize(&self, width: u32, height: u32) -> Result<Self, PixelError> {
        check_size(width, height)?;
        let mut data = vec![0; width as usize * height as usize * 4];
        for channel in 0..4 {
            let source: Vec<_> = self
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| pixel[channel])
                .collect();
            let resized = recognize::image::prep::resize_catmull_rom(
                &source,
                self.width,
                self.height,
                width,
                height,
            );
            for (pixel, value) in data.as_chunks_mut::<4>().0.iter_mut().zip(resized) {
                pixel[channel] = value;
            }
        }
        Self::from_raw(width, height, data)
    }
}

fn check_size(width: u32, height: u32) -> Result<(), PixelError> {
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(PixelError::Size(width, height));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(width: u32, height: u32) -> Rgba {
        let data = (0..width * height)
            .flat_map(|i| {
                let v = (i % width * 255 / (width - 1).max(1)) as u8;
                [v, v / 2, 255 - v, 255]
            })
            .collect();
        Rgba::from_raw(width, height, data).unwrap()
    }

    #[test]
    fn oversized_png_preserves_the_size_error() {
        let width = MAX_SIDE + 1;
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, width, 1);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&vec![0; width as usize]).unwrap();
        }
        assert!(matches!(Rgba::decode_png(&bytes), Err(PixelError::Size(w, 1)) if w == width));
    }

    #[test]
    fn png_round_trips_opaque_and_translucent_images() {
        let opaque = gradient(7, 5);
        assert_eq!(
            Rgba::decode_png(&opaque.encode_png().unwrap()).unwrap(),
            opaque
        );
        let mut translucent = opaque.clone();
        translucent.data[3] = 10;
        let back = Rgba::decode_png(&translucent.encode_png().unwrap()).unwrap();
        assert_eq!(back, translucent);
    }

    #[test]
    fn crop_copies_the_rectangle_and_rejects_overruns() {
        let image = gradient(8, 6);
        let crop = image.crop([2, 1, 3, 2]).unwrap();
        assert_eq!((crop.width(), crop.height()), (3, 2));
        assert_eq!(
            &crop.data()[..4],
            &image.data()[(8 + 2) * 4..(8 + 2) * 4 + 4]
        );
        assert!(image.crop([6, 0, 3, 1]).is_err());
        assert!(image.crop([0, 0, 0, 1]).is_err());
        assert!(image.crop([u32::MAX, 0, 2, 1]).is_err());
    }

    #[test]
    fn fill_and_paste_clip_to_the_image() {
        let mut image = Rgba::filled(4, 4, [1, 2, 3, 255]).unwrap();
        image.fill_rect([3, 3, 10, 10], [9, 9, 9, 255]);
        assert_eq!(&image.data()[(3 * 4 + 3) * 4..], &[9, 9, 9, 255]);
        assert_eq!(&image.data()[..4], &[1, 2, 3, 255]);
        let patch = Rgba::filled(3, 3, [7, 7, 7, 255]).unwrap();
        image.paste(&patch, 2, 2);
        assert_eq!(
            &image.data()[(2 * 4 + 2) * 4..(2 * 4 + 2) * 4 + 4],
            &[7, 7, 7, 255]
        );
    }

    #[test]
    fn resize_keeps_flat_colour_and_the_requested_size() {
        let flat = Rgba::filled(10, 6, [40, 90, 200, 255]).unwrap();
        for (w, h) in [(30, 18), (5, 3), (10, 6)] {
            let out = flat.resize(w, h).unwrap();
            assert_eq!((out.width(), out.height()), (w, h));
            assert!(
                out.data()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|p| *p == [40, 90, 200, 255])
            );
        }
    }

    #[test]
    fn resize_up_then_down_stays_close_on_a_gradient() {
        let image = gradient(16, 4);
        let back = image.resize(48, 12).unwrap().resize(16, 4).unwrap();
        let worst = image
            .data()
            .iter()
            .zip(back.data())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(worst <= 12, "worst channel error {worst}");
    }
}
