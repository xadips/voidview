//! Validation and bounded copying of untrusted PipeWire memory buffers.
use crate::Pixels;
use capture::{BufferSize, PixelLayout};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::sync::Arc;
use std::time::Instant;

const MAX_FRAME: usize = 256 * 1024 * 1024;

/// The supplied range is relative to the PipeWire allocation, with map_offset relative to the fd.
#[expect(
    clippy::too_many_arguments,
    reason = "PipeWire buffer metadata and negotiated format are checked together"
)]
pub(crate) fn copy_fd(
    fd: i64,
    map_offset: usize,
    max_size: usize,
    chunk_offset: usize,
    chunk_size: usize,
    width: u32,
    height: u32,
    stride: i32,
    layout: PixelLayout,
    sequence: u64,
) -> Option<Pixels> {
    let stride = u32::try_from(stride).ok()?;
    if width == 0 || height == 0 || stride < width.checked_mul(4)? {
        return None;
    }
    let needed = usize::try_from(stride)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    if needed > MAX_FRAME || needed > chunk_size || chunk_offset.checked_add(chunk_size)? > max_size
    {
        return None;
    }
    let start = map_offset.checked_add(chunk_offset)?;
    // PipeWire owns this descriptor; nonblocking open prevents a substituted FIFO/device
    // from stalling the capture worker before we can reject non-regular files.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(0o4000)
        .open(format!("/proc/self/fd/{fd}"))
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.file_type().is_file()
        || u64::try_from(start.checked_add(needed)?).ok()? > metadata.len()
    {
        return None;
    }
    let mut data: Arc<[u8]> = std::iter::repeat_n(0, needed).collect();
    let bytes = Arc::get_mut(&mut data)?;
    let mut offset = 0;
    let mut interrupted = 0;
    while offset < bytes.len() {
        match file.read_at(
            &mut bytes[offset..],
            u64::try_from(start.checked_add(offset)?).ok()?,
        ) {
            Ok(0) => return None,
            Ok(n) => offset += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted && interrupted < 16 => {
                interrupted += 1
            }
            Err(_) => return None,
        }
    }
    Some(Pixels {
        size: BufferSize::new(width, height),
        layout,
        stride,
        data,
        sequence,
        captured_at: Instant::now(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::fd::AsRawFd;

    #[test]
    fn copies_padded_rows_at_both_offsets_and_rejects_bad_chunks() {
        let mut f = tempfile::tempfile().unwrap();
        f.write_all(&(0..64_u8).collect::<Vec<_>>()).unwrap();
        let fd = i64::from(f.as_raw_fd());
        let read = |max, off, len, width, height, stride| {
            copy_fd(
                fd,
                8,
                max,
                off,
                len,
                width,
                height,
                stride,
                PixelLayout::Xrgb8888,
                1,
            )
        };
        let p = read(48, 4, 24, 2, 2, 12).unwrap();
        assert_eq!(&*p.data, &(12..36_u8).collect::<Vec<_>>());
        assert!(read(20, 4, 24, 2, 2, 12).is_none());
        assert!(read(48, 4, 23, 2, 2, 12).is_none());
        assert!(read(48, 4, 24, 2, 2, -12).is_none());
        assert!(read(48, 4, 24, 4, 2, 12).is_none());
        assert!(read(4096, 4, 512, 2, 2, 256).is_none());
    }
}
