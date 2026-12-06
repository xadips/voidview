//! A captured frame and the one accessor recognition needs.

use std::sync::Arc;
use std::time::Instant;

use thiserror::Error;

use crate::backend::BackendKind;
use crate::format::PixelLayout;
use crate::geometry::{BufferRect, BufferSize, FrameGeometry};

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum FrameError {
    #[error("stride is smaller than one row of pixels")]
    StrideTooSmall,
    #[error("buffer holds {got} bytes, needs {needed}")]
    BufferTooShort { needed: usize, got: usize },
    #[error("nothing remains of the crop inside the frame")]
    EmptyCrop,
}

/// One captured frame: pixels plus the geometry that places them in the compositor's space.
#[derive(Clone, Debug)]
pub struct Frame {
    geometry: FrameGeometry,
    layout: PixelLayout,
    stride: u32,
    data: Arc<[u8]>,
    sequence: u64,
    captured_at: Instant,
    backend: BackendKind,
}

impl Frame {
    /// Checks that `stride` covers a row of pixels and `data` holds every row, the last one
    /// without padding.
    pub fn new(
        geometry: FrameGeometry,
        layout: PixelLayout,
        stride: u32,
        data: Arc<[u8]>,
        sequence: u64,
        captured_at: Instant,
        backend: BackendKind,
    ) -> Result<Self, FrameError> {
        let size = geometry.buffer_px();
        let row = row_bytes(size, layout);
        if (stride as usize) < row {
            return Err(FrameError::StrideTooSmall);
        }
        let needed = (stride as usize)
            .checked_mul(size.height as usize - 1)
            .and_then(|rows| rows.checked_add(row))
            .unwrap_or(usize::MAX);
        if data.len() < needed {
            return Err(FrameError::BufferTooShort {
                needed,
                got: data.len(),
            });
        }
        Ok(Self {
            geometry,
            layout,
            stride,
            data,
            sequence,
            captured_at,
            backend,
        })
    }

    pub fn geometry(&self) -> &FrameGeometry {
        &self.geometry
    }

    pub fn layout(&self) -> PixelLayout {
        self.layout
    }

    pub fn stride(&self) -> u32 {
        self.stride
    }

    pub fn data(&self) -> &Arc<[u8]> {
        &self.data
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn captured_at(&self) -> Instant {
        self.captured_at
    }

    pub fn backend(&self) -> BackendKind {
        self.backend
    }

    /// Writes `rect`, clipped to the buffer, as packed RGBA8 rows (stride `width * 4`) into
    /// `out`, replacing its contents, and returns the written size. Reusing `out` across calls
    /// makes steady-state crops allocation-free.
    pub fn rgba8(&self, rect: BufferRect, out: &mut Vec<u8>) -> Result<BufferSize, FrameError> {
        let rect = rect
            .clip(self.geometry.buffer_px())
            .ok_or(FrameError::EmptyCrop)?;
        let (w, h) = (rect.width as usize, rect.height as usize);
        let bpp = self.layout.bytes_per_pixel();
        out.clear();
        out.resize(w * h * 4, 0);
        for (row, dst) in out.chunks_exact_mut(w * 4).enumerate() {
            let start = (rect.y as usize + row) * self.stride as usize + rect.x as usize * bpp;
            self.layout
                .decode_row(&self.data[start..start + w * bpp], dst);
        }
        Ok(BufferSize::new(rect.width, rect.height))
    }
}

fn row_bytes(size: BufferSize, layout: PixelLayout) -> usize {
    size.width as usize * layout.bytes_per_pixel()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{pattern_coords, pattern_frame};
    use crate::format::encode;
    use crate::geometry::{LogicalRect, OutputInfo, Scale120, SourceKind, Transform};

    fn geometry(width: u32, height: u32) -> FrameGeometry {
        let rect = LogicalRect::new(0, 0, width, height);
        FrameGeometry::new(
            BufferSize::new(width, height),
            rect,
            OutputInfo {
                name: "DP-1".into(),
                logical_rect: rect,
                scale: Scale120::ONE,
            },
            Scale120::ONE,
            Transform::Normal,
            SourceKind::Window,
        )
        .unwrap()
    }

    fn build(g: FrameGeometry, stride: u32, len: usize) -> Result<Frame, FrameError> {
        Frame::new(
            g,
            PixelLayout::Xrgb8888,
            stride,
            vec![0u8; len].into(),
            1,
            Instant::now(),
            BackendKind::Fake,
        )
    }

    #[test]
    fn new_validates_stride_and_length() {
        assert_eq!(
            build(geometry(10, 4), 39, 1000).unwrap_err(),
            FrameError::StrideTooSmall
        );
        assert!(build(geometry(10, 4), 40, 160).is_ok());
        assert_eq!(
            build(geometry(10, 4), 40, 159).unwrap_err(),
            FrameError::BufferTooShort {
                needed: 160,
                got: 159
            }
        );
        // The last row needs no padding.
        assert!(build(geometry(10, 4), 64, 64 * 3 + 40).is_ok());
        assert_eq!(
            build(geometry(10, 4), 64, 64 * 3 + 39).unwrap_err(),
            FrameError::BufferTooShort {
                needed: 64 * 3 + 40,
                got: 64 * 3 + 39
            }
        );
    }

    #[test]
    fn new_survives_arithmetic_overflow() {
        let err = build(geometry(16384, 16384), u32::MAX, 16).unwrap_err();
        assert!(matches!(err, FrameError::BufferTooShort { got: 16, .. }));
    }

    #[test]
    fn accessors_return_the_inputs() {
        let at = Instant::now();
        let f = Frame::new(
            geometry(4, 2),
            PixelLayout::Abgr8888,
            16,
            vec![0u8; 32].into(),
            7,
            at,
            BackendKind::X11Shm,
        )
        .unwrap();
        assert_eq!(f.layout(), PixelLayout::Abgr8888);
        assert_eq!((f.stride(), f.sequence(), f.captured_at()), (16, 7, at));
        assert_eq!(f.backend(), BackendKind::X11Shm);
        assert_eq!(f.data().len(), 32);
        assert_eq!(f.geometry().buffer_px(), BufferSize::new(4, 2));
    }

    #[test]
    fn rgba8_crops_the_pattern() {
        let frame = pattern_frame(geometry(64, 48), 0, 1);
        let mut out = Vec::new();
        let size = frame.rgba8(BufferRect::new(5, 7, 10, 3), &mut out).unwrap();
        assert_eq!(size, BufferSize::new(10, 3));
        assert_eq!(out.len(), 10 * 3 * 4);
        for (i, px) in out.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (5 + i as u32 % 10, 7 + i as u32 / 10);
            assert_eq!(pattern_coords(*px), (x, y));
            assert_eq!(px[3], 255);
        }
    }

    #[test]
    fn rgba8_handles_a_padded_stride() {
        let frame = pattern_frame(geometry(30, 20), 24, 1);
        assert_eq!(frame.stride(), 30 * 4 + 24);
        let mut out = Vec::new();
        let size = frame
            .rgba8(BufferRect::new(25, 15, 5, 5), &mut out)
            .unwrap();
        assert_eq!(size, BufferSize::new(5, 5));
        for (i, px) in out.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (25 + i as u32 % 5, 15 + i as u32 / 5);
            assert_eq!(pattern_coords(*px), (x, y));
        }
    }

    #[test]
    fn rgba8_clips_and_reports_empty_crops() {
        let frame = pattern_frame(geometry(16, 16), 0, 1);
        let mut out = Vec::new();
        let size = frame
            .rgba8(BufferRect::new(12, 10, 100, 100), &mut out)
            .unwrap();
        assert_eq!(size, BufferSize::new(4, 6));
        assert_eq!(out.len(), 4 * 6 * 4);
        assert_eq!(
            frame.rgba8(BufferRect::new(16, 0, 4, 4), &mut out),
            Err(FrameError::EmptyCrop)
        );
        assert_eq!(
            frame.rgba8(BufferRect::new(0, 0, 0, 4), &mut out),
            Err(FrameError::EmptyCrop)
        );
    }

    #[test]
    fn rgba8_replaces_out_and_reuses_capacity() {
        let frame = pattern_frame(geometry(32, 32), 0, 1);
        let mut out = vec![9u8; 7];
        frame
            .rgba8(BufferRect::new(0, 0, 16, 16), &mut out)
            .unwrap();
        let (ptr, cap) = (out.as_ptr(), out.capacity());
        frame.rgba8(BufferRect::new(8, 8, 8, 8), &mut out).unwrap();
        assert_eq!(out.len(), 8 * 8 * 4);
        assert_eq!((out.as_ptr(), out.capacity()), (ptr, cap));
    }

    #[test]
    fn rgba8_decodes_a_10_bit_layout() {
        let (w, h, stride) = (3u32, 2u32, 3 * 4 + 8);
        let colours = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [12, 200, 77, 255],
            [255, 255, 255, 255],
            [0, 0, 0, 255],
        ];
        let mut data = vec![0xee; (stride * h) as usize];
        for (i, c) in colours.iter().enumerate() {
            let (x, y) = (i as u32 % w, i as u32 / w);
            let at = (y * stride + x * 4) as usize;
            data[at..at + 4].copy_from_slice(&encode(PixelLayout::Xbgr2101010, *c));
        }
        let frame = Frame::new(
            geometry(w, h),
            PixelLayout::Xbgr2101010,
            stride,
            data.into(),
            1,
            Instant::now(),
            BackendKind::Fake,
        )
        .unwrap();
        let mut out = Vec::new();
        let size = frame.rgba8(BufferRect::new(1, 0, 2, 2), &mut out).unwrap();
        assert_eq!(size, BufferSize::new(2, 2));
        let want = [colours[1], colours[2], colours[4], colours[5]];
        for (px, want) in out.as_chunks::<4>().0.iter().zip(want) {
            for c in 0..4 {
                assert!(px[c].abs_diff(want[c]) <= 1, "{px:?} vs {want:?}");
            }
        }
    }
}
