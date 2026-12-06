//! Memfd-backed `wl_shm` buffers written with `pwrite`. Each buffer tracks stale pixels so a frame
//! copies only the changed region from the renderer's current picture.

use std::fs::File;
use std::os::unix::fs::FileExt;

use capture::{BufferRect, BufferSize};
use overlay::{Renderer, SurfaceError};
use wayland_client::QueueHandle;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_shm::{Format, WlShm};

use crate::state::State;

/// Buffers the compositor may hold at once. Two is the steady state (a compositor releases the
/// previous buffer at the next commit); more only appear when releases lag.
pub(crate) const MAX_BUFFERS: usize = 4;

pub(crate) struct Slot {
    pub id: u64,
    pub buffer: WlBuffer,
    file: File,
    /// The compositor holds this buffer (attached, not yet released).
    pub busy: bool,
    /// What differs between this buffer and the renderer's picture; `None` when identical.
    pub stale: Option<BufferRect>,
}

/// The buffers of one size.
pub(crate) struct Pool {
    size: BufferSize,
    stride: usize,
    slots: Vec<Slot>,
    /// Bounded conversion buffer, reused across writes.
    scratch: Vec<u8>,
}

pub(crate) fn union(a: BufferRect, b: BufferRect) -> BufferRect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = a.right().max(b.right());
    let y1 = a.bottom().max(b.bottom());
    BufferRect::new(
        x0,
        y0,
        (x1 - u64::from(x0)) as u32,
        (y1 - u64::from(y0)) as u32,
    )
}

fn backend(what: impl std::fmt::Display) -> SurfaceError {
    SurfaceError::Backend(what.to_string())
}

impl Pool {
    pub(crate) fn new(size: BufferSize) -> Self {
        Self {
            size,
            stride: size.width as usize * 4,
            slots: Vec::new(),
            scratch: Vec::new(),
        }
    }

    pub(crate) fn size(&self) -> BufferSize {
        self.size
    }

    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }

    pub(crate) fn slot_mut(&mut self, index: usize) -> &mut Slot {
        &mut self.slots[index]
    }

    /// The buffer with this id, if it belongs to the pool.
    pub(crate) fn find(&mut self, id: u64) -> Option<&mut Slot> {
        self.slots.iter_mut().find(|s| s.id == id)
    }

    /// Notes that `region` of the picture changed, for every buffer.
    pub(crate) fn mark_stale(&mut self, region: BufferRect) {
        for slot in &mut self.slots {
            slot.stale = Some(slot.stale.map_or(region, |s| union(s, region)));
        }
    }

    /// The index of a buffer the compositor does not hold, creating one when all are held and
    /// fewer than [`MAX_BUFFERS`] exist. A new buffer starts fully stale.
    pub(crate) fn acquire(
        &mut self,
        shm: &WlShm,
        qh: &QueueHandle<State>,
        next_id: &mut u64,
    ) -> Result<usize, SurfaceError> {
        if let Some(index) = self.slots.iter().position(|s| !s.busy) {
            return Ok(index);
        }
        if self.slots.len() >= MAX_BUFFERS {
            return Err(backend(format_args!(
                "the compositor holds all {MAX_BUFFERS} buffers"
            )));
        }
        let len = self.stride as u64 * u64::from(self.size.height);
        if self.size.is_empty() || len > i32::MAX as u64 {
            return Err(backend(format_args!(
                "unusable buffer size {}x{}",
                self.size.width, self.size.height
            )));
        }
        let file = capture_wayland::wl_util::memfd("voidview-overlay", len).map_err(backend)?;
        let id = *next_id;
        *next_id += 1;
        let pool = capture_wayland::wl_util::shm_pool(shm, &file, len as i32, qh);
        let buffer = pool.create_buffer(
            0,
            self.size.width as i32,
            self.size.height as i32,
            self.stride as i32,
            Format::Argb8888,
            qh,
            id,
        );
        // The buffer stays valid after its pool is destroyed.
        pool.destroy();
        self.slots.push(Slot {
            id,
            buffer,
            file,
            busy: false,
            stale: Some(self.size.full_rect()),
        });
        Ok(self.slots.len() - 1)
    }

    /// Copies what is stale in buffer `index` from the renderer's picture into it.
    pub(crate) fn write(&mut self, index: usize, renderer: &Renderer) -> Result<(), SurfaceError> {
        let Some(region) = self.slots[index].stale else {
            return Ok(());
        };
        let pixels = renderer.rgba().ok_or_else(|| backend("nothing rendered"))?;
        let (x, y) = (region.x as usize, region.y as usize);
        let (w, h) = (region.width as usize, region.height as usize);
        let row_bytes = w * 4;
        // Keep full-width writes contiguous, while bounding resident scratch memory.
        const BAND_BYTES: usize = 1024 * 1024;
        let rows_per_band = (BAND_BYTES / row_bytes).max(1);
        if self.scratch.is_empty() {
            self.scratch = vec![
                0;
                BAND_BYTES
                    .max(self.stride)
                    .min(self.stride * self.size.height as usize)
            ];
        }
        let file = &self.slots[index].file;
        for start in (y..y + h).step_by(rows_per_band) {
            let rows = rows_per_band.min(y + h - start);
            let scratch = &mut self.scratch[..row_bytes * rows];
            for row in 0..rows {
                let offset = (start + row) * self.stride + x * 4;
                let src = &pixels[offset..offset + row_bytes];
                let dst = &mut scratch[row * row_bytes..(row + 1) * row_bytes];
                let (dst, _) = dst.as_chunks_mut::<4>();
                let (src, _) = src.as_chunks::<4>();
                for (d, s) in dst.iter_mut().zip(src) {
                    d.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
                }
            }
            if row_bytes == self.stride {
                file.write_all_at(scratch, (start * self.stride) as u64)
                    .map_err(|e| backend(format_args!("writing a buffer: {e}")))?;
            } else {
                for row in 0..rows {
                    file.write_all_at(
                        &scratch[row * row_bytes..(row + 1) * row_bytes],
                        ((start + row) * self.stride + x * 4) as u64,
                    )
                    .map_err(|e| backend(format_args!("writing a buffer: {e}")))?;
                }
            }
        }
        self.slots[index].stale = None;
        Ok(())
    }

    pub(crate) fn destroy(self) {
        for slot in self.slots {
            slot.buffer.destroy();
        }
    }
}
