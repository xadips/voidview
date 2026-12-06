use std::fs::File;
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};

use capture::{
    BackendKind, BufferSize, CaptureBackend, CaptureError, CaptureStatus, Frame, FrameGeometry,
    GameWindow, GeometryError, PixelLayout, Scale120, SourceKind, Transform,
};
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, ftruncate, memfd_create};
use x11rb::connection::Connection as _;
use x11rb::errors::ReplyError;
use x11rb::protocol::ErrorKind;
use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
use x11rb::protocol::shm::ConnectionExt as _;
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, ImageOrder, VisualClass, Visualid};

use crate::connection::{Connection, check_deadline, id_error, reply_error, request_error};
use crate::discovery::{DescribedWindow, X11Source, identity};

const MAX_SHM_BYTES: usize = 128 * 1024 * 1024;

/// MIT-SHM capture of a Composite pixmap belonging to a verified X11 game window.
pub struct X11Capture {
    display: Option<String>,
    sequence: u64,
    status: CaptureStatus,
}

impl X11Capture {
    pub(crate) fn for_display(display: Option<String>) -> Self {
        Self {
            display,
            sequence: 0,
            status: CaptureStatus::Available,
        }
    }

    fn grab(&self, game: &GameWindow, timeout: Duration) -> Result<Frame, CaptureError> {
        let (window, pid) = identity(game).ok_or(CaptureError::NoGameWindow)?;
        // This connection owns the named pixmap, any temporary redirect and the SHM
        // attachment. Dropping it cleans up all three, even when a server stops replying.
        let source = X11Source::open(self.display.as_deref(), timeout)?;
        let connection = &source.connection;
        let DescribedWindow {
            game: current,
            geometry: window_geometry,
            visual,
            process_start,
        } = source.describe(window)?.ok_or(CaptureError::SourceLost)?;
        validate(game, &current)?;

        check_capture_protocols(connection)?;

        let buffer = BufferSize::new(current.logical_rect.width, current.logical_rect.height);
        let geometry = FrameGeometry::new(
            buffer,
            current.logical_rect,
            current.output.clone(),
            Scale120::ONE,
            Transform::Normal,
            SourceKind::Window,
        )
        .map_err(CaptureError::GeometryMismatch)?
        .with_x11_window(window, pid);
        let format =
            ImageLayout::from_server(&source, visual, window_geometry.depth, buffer.width)?;
        let len = (format.stride as usize)
            .checked_mul(buffer.height as usize)
            .filter(|&len| len <= MAX_SHM_BYTES)
            .ok_or(CaptureError::GeometryMismatch(GeometryError::TooLarge))?;
        let file = create_shm(len)?;

        let pixmap = name_window_pixmap(connection, window)?;
        // Once named, the pixmap cannot be retargeted by a window XID being reused.
        if source
            .game_process(window)?
            .map(|(pid, start)| (Some(pid), start))
            != Some((pid, process_start))
        {
            return Err(CaptureError::SourceLost);
        }
        let pixmap_geometry = connection
            .get_geometry(pixmap)
            .map_err(request_error)?
            .reply()
            .map_err(reply_error)?;
        let border = u32::from(window_geometry.border_width);
        // Composite includes the core window border in its backing pixmap. Read the
        // client rectangle only and verify the layout before giving the server a buffer.
        if pixmap_geometry.root != window_geometry.root
            || pixmap_geometry.depth != window_geometry.depth
            || u32::from(pixmap_geometry.width) != buffer.width + 2 * border
            || u32::from(pixmap_geometry.height) != buffer.height + 2 * border
        {
            return Err(CaptureError::GeometryMismatch(
                GeometryError::OutputMismatch,
            ));
        }
        let border = i16::try_from(border)
            .map_err(|_| CaptureError::GeometryMismatch(GeometryError::TooLarge))?;

        let segment = connection.generate_id().map_err(id_error)?;
        let fd = file.try_clone().map_err(|_| shm_error())?;
        connection
            .shm_attach_fd(segment, fd, false)
            .map_err(request_error)?
            .check()
            .map_err(reply_error)?;
        let reply = connection
            .shm_get_image(
                pixmap,
                border,
                border,
                window_geometry.width,
                window_geometry.height,
                u32::MAX,
                ImageFormat::Z_PIXMAP.into(),
                segment,
                0,
            )
            .map_err(request_error)?
            .reply()
            .map_err(reply_error)?;
        let captured_at = Instant::now();
        if reply.depth != window_geometry.depth || reply.size as usize != len || reply.visual != 0 {
            return Err(CaptureError::Backend(
                "X11 image layout changed during capture".into(),
            ));
        }
        let after = source.describe(window)?.ok_or(CaptureError::SourceLost)?;
        validate(game, &after.game)?;
        if after.process_start != process_start {
            return Err(CaptureError::SourceLost);
        }
        if after.geometry.border_width != window_geometry.border_width
            || after.geometry.depth != window_geometry.depth
            || after.visual != visual
        {
            return Err(CaptureError::GeometryMismatch(
                GeometryError::OutputMismatch,
            ));
        }
        // Confirm server completion and revoke its attachment before reading the bounded file.
        connection
            .shm_detach(segment)
            .map_err(request_error)?
            .check()
            .map_err(reply_error)?;
        check_deadline(connection)?;
        let mut bytes = vec![0; len];
        file.read_exact_at(&mut bytes, 0).map_err(|_| shm_error())?;
        let (layout, stride, bytes) = format.decode(bytes, buffer.width);
        check_deadline(connection)?;
        Frame::new(
            geometry,
            layout,
            stride,
            bytes.into(),
            self.sequence,
            captured_at,
            self.kind(),
        )
        .map_err(|_| CaptureError::Backend("invalid X11 image buffer".into()))
    }
}

impl CaptureBackend for X11Capture {
    fn kind(&self) -> BackendKind {
        BackendKind::X11Shm
    }

    fn status(&self) -> CaptureStatus {
        self.status.clone()
    }

    fn capture(&mut self, window: &GameWindow, timeout: Duration) -> Result<Frame, CaptureError> {
        let result = self.grab(window, timeout);
        match &result {
            Ok(_) => {
                self.sequence = self.sequence.wrapping_add(1);
                self.status = CaptureStatus::Available;
            }
            Err(error @ (CaptureError::Unsupported(_) | CaptureError::PermissionDenied(_))) => {
                self.status = CaptureStatus::Unavailable(error.to_string());
            }
            Err(error) => {
                self.status = CaptureStatus::Degraded(error.to_string());
            }
        }
        result
    }

    // Each grab owns its resources, including redirection, for the duration of a single frame.
    fn release(&mut self) {}
}

fn check_capture_protocols(connection: &Connection) -> Result<(), CaptureError> {
    let shm = connection
        .shm_query_version()
        .map_err(request_error)?
        .reply()
        .map_err(reply_error)?;
    if (shm.major_version, shm.minor_version) < (1, 2) {
        return Err(CaptureError::Unsupported("MIT-SHM 1.2"));
    }
    let composite = connection
        .composite_query_version(0, 4)
        .map_err(request_error)?
        .reply()
        .map_err(reply_error)?;
    if (composite.major_version, composite.minor_version) < (0, 2) {
        return Err(CaptureError::Unsupported("XComposite named window pixmaps"));
    }
    Ok(())
}

fn validate(expected: &GameWindow, current: &GameWindow) -> Result<(), CaptureError> {
    if identity(expected) != identity(current) || expected.app_id != current.app_id {
        return Err(CaptureError::SourceLost);
    }
    let old = expected.logical_rect;
    let new = current.logical_rect;
    if old.width != new.width || old.height != new.height {
        return Err(CaptureError::Resized {
            buffer: BufferSize::new(new.width, new.height),
        });
    }
    if old != new || expected.output != current.output || expected.fullscreen != current.fullscreen
    {
        return Err(CaptureError::GeometryMismatch(
            GeometryError::OutputMismatch,
        ));
    }
    Ok(())
}

fn name_window_pixmap(connection: &Connection, window: u32) -> Result<u32, CaptureError> {
    let pixmap = connection.generate_id().map_err(id_error)?;
    let result = connection
        .composite_name_window_pixmap(window, pixmap)
        .map_err(request_error)?
        .check();
    match result {
        Ok(()) => {}
        Err(ReplyError::X11Error(error)) if error.error_kind == ErrorKind::Match => {
            connection
                .composite_redirect_window(window, Redirect::AUTOMATIC)
                .map_err(request_error)?
                .check()
                .map_err(reply_error)?;
            connection
                .composite_name_window_pixmap(window, pixmap)
                .map_err(request_error)?
                .check()
                .map_err(reply_error)?;
        }
        Err(error) => return Err(reply_error(error)),
    }
    Ok(pixmap)
}

fn create_shm(len: usize) -> Result<File, CaptureError> {
    let fd = memfd_create(
        "voidview-x11-frame",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )
    .map_err(|_| shm_error())?;
    ftruncate(&fd, len as u64).map_err(|_| shm_error())?;
    fcntl_add_seals(&fd, SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL)
        .map_err(|_| shm_error())?;
    Ok(File::from(fd))
}

fn shm_error() -> CaptureError {
    CaptureError::Backend("X11 shared memory operation failed".into())
}

struct ImageLayout {
    masks: [u32; 3],
    bpp: u8,
    stride: u32,
    little_endian: bool,
}

impl ImageLayout {
    fn from_server(
        source: &X11Source,
        visual: Visualid,
        depth: u8,
        width: u32,
    ) -> Result<Self, CaptureError> {
        let setup = source.connection.setup();
        let screen = &setup.roots[source.screen];
        let visual = screen
            .allowed_depths
            .iter()
            .filter(|allowed| allowed.depth == depth)
            .flat_map(|allowed| &allowed.visuals)
            .find(|candidate| {
                candidate.visual_id == visual && candidate.class == VisualClass::TRUE_COLOR
            })
            .ok_or(CaptureError::Unsupported("X11 TrueColor visual"))?;
        let pixel = setup
            .pixmap_formats
            .iter()
            .find(|format| format.depth == depth)
            .ok_or(CaptureError::Unsupported("X11 pixmap format"))?;
        let masks = [visual.red_mask, visual.green_mask, visual.blue_mask];
        if !matches!(pixel.bits_per_pixel, 16 | 24 | 32)
            || !matches!(pixel.scanline_pad, 8 | 16 | 32)
            || masks.iter().any(|&mask| {
                if mask == 0
                    || mask.count_ones() > 16
                    || 32 - mask.leading_zeros() > u32::from(pixel.bits_per_pixel)
                {
                    return true;
                }
                let channel = mask >> mask.trailing_zeros();
                channel & (channel + 1) != 0
            })
            || masks[0] & masks[1] != 0
            || masks[0] & masks[2] != 0
            || masks[1] & masks[2] != 0
        {
            return Err(CaptureError::Unsupported("X11 TrueColor pixel layout"));
        }
        let pad = u32::from(pixel.scanline_pad);
        let stride = (width * u32::from(pixel.bits_per_pixel)).div_ceil(pad) * (pad / 8);
        Ok(Self {
            masks,
            bpp: pixel.bits_per_pixel,
            stride,
            little_endian: setup.image_byte_order == ImageOrder::LSB_FIRST,
        })
    }

    fn decode(&self, bytes: Vec<u8>, width: u32) -> (PixelLayout, u32, Vec<u8>) {
        if self.little_endian && self.bpp == 32 {
            let layout = match self.masks {
                [0xff0000, 0xff00, 0xff] => Some(PixelLayout::Xrgb8888),
                [0xff, 0xff00, 0xff0000] => Some(PixelLayout::Xbgr8888),
                [0x3ff00000, 0x000ffc00, 0x000003ff] => Some(PixelLayout::Xrgb2101010),
                [0x000003ff, 0x000ffc00, 0x3ff00000] => Some(PixelLayout::Xbgr2101010),
                _ => None,
            };
            if let Some(layout) = layout {
                return (layout, self.stride, bytes);
            }
        }
        let bytes_per_pixel = usize::from(self.bpp / 8);
        let mut converted =
            Vec::with_capacity(bytes.len() / self.stride as usize * width as usize * 4);
        for row in bytes.chunks_exact(self.stride as usize) {
            for pixel in row.chunks_exact(bytes_per_pixel).take(width as usize) {
                let mut word = [0; 4];
                let value = if self.little_endian {
                    word[..bytes_per_pixel].copy_from_slice(pixel);
                    u32::from_le_bytes(word)
                } else {
                    word[4 - bytes_per_pixel..].copy_from_slice(pixel);
                    u32::from_be_bytes(word)
                };
                for mask in self.masks {
                    let shift = mask.trailing_zeros();
                    let max = mask >> shift;
                    let level = (value & mask) >> shift;
                    converted.push(((level * 255 + max / 2) / max) as u8);
                }
                converted.push(255);
            }
        }
        (PixelLayout::Rgba8888, width * 4, converted)
    }
}
