//! Corpus fixture locations and normalized, lossless PNG decoding.

use std::io::Cursor;
use std::path::{Path, PathBuf};

/// The committed corpus data directory.
pub fn corpus_data_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../corpus/data")
}

/// Normalized PNG image and its uncompressed text metadata.
pub struct Png {
    pub width: u32,
    pub height: u32,
    pub color: png::ColorType,
    pub pixels: Vec<u8>,
    pub text: Vec<(String, String)>,
}

/// Failure to decode a PNG, preserving invalid image dimensions.
#[derive(Debug)]
pub enum DecodeError {
    /// An image is empty or exceeds the supported dimension.
    Size(u32, u32),
    /// The PNG data could not be decoded.
    Decode(String),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Size(width, height) => write!(f, "image {width}x{height} is empty or too large"),
            Self::Decode(error) => f.write_str(error),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Decode a PNG with the same 8-bit normalization used for the OCR fixtures.
///
/// # Errors
///
/// Returns an error if the image is malformed, oversized, or cannot be decoded.
pub fn decode_png(bytes: &[u8]) -> Result<Png, DecodeError> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|error| DecodeError::Decode(error.to_string()))?;
    let (width, height) = reader.info().size();
    if width == 0
        || height == 0
        || width > hud_geometry::MAX_DIMENSION
        || height > hud_geometry::MAX_DIMENSION
    {
        return Err(DecodeError::Size(width, height));
    }
    let text = reader
        .info()
        .uncompressed_latin1_text
        .iter()
        .map(|entry| (entry.keyword.clone(), entry.text.clone()))
        .collect();
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| DecodeError::Decode("image too large".into()))?;
    let mut pixels = vec![0; size];
    let info = reader
        .next_frame(&mut pixels)
        .map_err(|error| DecodeError::Decode(error.to_string()))?;
    pixels.truncate(info.buffer_size());
    Ok(Png {
        width: info.width,
        height: info.height,
        color: info.color_type,
        pixels,
        text,
    })
}

impl Png {
    /// Expand normalized pixels to RGBA.
    ///
    /// # Errors
    ///
    /// Returns an error for indexed data that was not expanded.
    pub fn rgba(&self) -> Result<Vec<u8>, String> {
        Ok(match self.color {
            png::ColorType::Rgba => self.pixels.clone(),
            png::ColorType::Rgb => self
                .pixels
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[1], p[2], 255])
                .collect(),
            png::ColorType::Grayscale => self.pixels.iter().flat_map(|&g| [g, g, g, 255]).collect(),
            png::ColorType::GrayscaleAlpha => self
                .pixels
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[0], p[0], p[1]])
                .collect(),
            png::ColorType::Indexed => return Err("indexed colour not expanded".into()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_sixteen_bit_gray_preserves_text() {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
            encoder.set_color(png::ColorType::Grayscale);
            encoder.set_depth(png::BitDepth::Sixteen);
            encoder
                .add_text_chunk("fixture".into(), "value".into())
                .unwrap();
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[0x12, 0x34, 0xab, 0xcd]).unwrap();
        }
        let image = decode_png(&bytes).unwrap();
        assert_eq!(image.color, png::ColorType::Grayscale);
        assert_eq!(image.pixels, [0x12, 0xab]);
        assert_eq!(
            image.rgba().unwrap(),
            [0x12, 0x12, 0x12, 255, 0xab, 0xab, 0xab, 255]
        );
        assert_eq!(image.text, [("fixture".into(), "value".into())]);
    }

    #[test]
    fn normalized_indexed_transparency_expands_to_rgba() {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
            encoder.set_color(png::ColorType::Indexed);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_palette(vec![1, 2, 3, 4, 5, 6]);
            encoder.set_trns(vec![0, 128]);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[0, 1]).unwrap();
        }
        let image = decode_png(&bytes).unwrap();
        assert_eq!(image.color, png::ColorType::Rgba);
        assert_eq!(image.rgba().unwrap(), [1, 2, 3, 0, 4, 5, 6, 128]);
    }
}
