//! Geometry and scRGB conversion for the window-only capture readback.

use std::sync::OnceLock;

use capture::{BufferRect, BufferSize, CaptureError, GeometryError, LogicalRect, PixelLayout};
use half::f16;

// The DRM name Xbgr8888 addresses RGBX bytes in little-endian memory.
pub(crate) const LAYOUT: PixelLayout = PixelLayout::Xbgr8888;

const MAX_PIXELS: u64 = 8192 * 4096;

pub(crate) fn frame_size(width: i32, height: i32) -> Result<BufferSize, CaptureError> {
    if width <= 0 || height <= 0 {
        return Err(CaptureError::GeometryMismatch(GeometryError::Empty));
    }
    if width as u32 > capture::geometry::MAX_DIMENSION
        || height as u32 > capture::geometry::MAX_DIMENSION
        || width as u64 * height as u64 > MAX_PIXELS
    {
        return Err(CaptureError::GeometryMismatch(GeometryError::TooLarge));
    }
    Ok(BufferSize::new(width as u32, height as u32))
}

pub(crate) fn capture_crop(
    frame: LogicalRect,
    client: LogicalRect,
    size: BufferSize,
) -> Result<BufferRect, CaptureError> {
    let expected = BufferSize::new(frame.width, frame.height);
    if size != expected {
        return Err(CaptureError::GeometryMismatch(
            GeometryError::ScaleMismatch {
                expected,
                got: size,
            },
        ));
    }
    let Some(overlap) = frame.intersect(&client) else {
        return Err(CaptureError::GeometryMismatch(
            GeometryError::OutputMismatch,
        ));
    };
    if overlap != client {
        return Err(CaptureError::GeometryMismatch(
            GeometryError::OutputMismatch,
        ));
    }
    Ok(BufferRect::new(
        (i64::from(client.x) - i64::from(frame.x)) as u32,
        (i64::from(client.y) - i64::from(frame.y)) as u32,
        client.width,
        client.height,
    ))
}

// OCR consumes sRGB bytes. WGC supplies linear scRGB, including on an SDR output.
// Map nominal reference white to 255 and clip brighter out-of-gamut highlights.
pub(crate) fn decode_row(input: &[u8], output: &mut [u8]) {
    static TABLE: OnceLock<Vec<u8>> = OnceLock::new();
    let table = TABLE.get_or_init(|| (0..=u16::MAX).map(srgb).collect());
    let (source_pixels, _) = input.as_chunks::<8>();
    let (target_pixels, _) = output.as_chunks_mut::<4>();
    for (source, target) in source_pixels.iter().zip(target_pixels) {
        for (channel, component) in target[..3].iter_mut().zip(source.as_chunks::<2>().0) {
            *channel = table[usize::from(u16::from_le_bytes(*component))];
        }
        target[3] = 255;
    }
}

fn srgb(bits: u16) -> u8 {
    let linear = f16::from_bits(bits).to_f32().clamp(0.0, 1.0);
    let gamma = if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    (gamma * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_client_crop_at_negative_monitor_origin() {
        let frame = LogicalRect::new(-1608, -200, 1608, 934);
        let client = LogicalRect::new(-1600, -170, 1592, 900);
        let size = frame_size(1608, 934).unwrap();
        assert_eq!(
            capture_crop(frame, client, size),
            Ok(BufferRect::new(8, 30, 1592, 900))
        );
        let shifted = LogicalRect::new(-1600, -220, 1592, 900);
        assert!(capture_crop(frame, shifted, size).is_err());
        assert!(capture_crop(frame, client, BufferSize::new(1607, 934)).is_err());
    }

    #[test]
    fn rejects_empty_or_unreasonably_large_frames() {
        assert!(frame_size(-1, 200).is_err());
        assert!(frame_size(256, 0).is_err());
        assert!(frame_size(8192, 8192).is_err());
        assert!(frame_size(i32::MAX, 1).is_err());
        assert!(frame_size(7680, 4320).is_ok());
    }

    #[test]
    fn linear_colors_convert_to_opaque_srgb_without_swapping_channels() {
        let input = [0.0, 0.18, 1.5, 0.0, f32::NAN, -5.0, 0.5, 1.0]
            .into_iter()
            .flat_map(|value| f16::from_f32(value).to_bits().to_le_bytes())
            .collect::<Vec<_>>();
        let mut output = [0; 8];
        decode_row(&input, &mut output);
        let size = BufferSize::new(2, 1);
        let rect = LogicalRect::new(0, 0, size.width, size.height);
        let geometry = capture::FrameGeometry::new(
            size,
            rect,
            capture::OutputInfo {
                name: "test".into(),
                logical_rect: rect,
                scale: capture::Scale120::ONE,
            },
            capture::Scale120::ONE,
            capture::Transform::Normal,
            capture::SourceKind::Window,
        )
        .unwrap();
        let frame = capture::Frame::new(
            geometry,
            LAYOUT,
            8,
            output.to_vec().into(),
            1,
            std::time::Instant::now(),
            capture::BackendKind::WindowsGraphicsCapture,
        )
        .unwrap();
        let mut recognition_input = Vec::new();
        frame
            .rgba8(size.full_rect(), &mut recognition_input)
            .unwrap();
        assert_eq!(recognition_input, [0, 118, 255, 255, 0, 0, 188, 255]);
    }
}
