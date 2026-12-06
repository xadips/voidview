use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use capture::{BufferRect, BufferSize, LogicalRect};
use overlay::{PixelOrder, Renderer, SurfaceError};
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush,
    HBITMAP, HDC, HGDIOBJ, SelectObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetWindowDisplayAffinity,
    HTTRANSPARENT, HWND_NOTOPMOST, HWND_TOPMOST, IsWindow, MA_NOACTIVATEANDEAT, MSG, PM_REMOVE,
    PeekMessageW, RegisterClassW, SW_HIDE, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SetWindowDisplayAffinity, SetWindowPos, ShowWindow, ULW_ALPHA,
    UPDATELAYEREDWINDOWINFO, UpdateLayeredWindowIndirect, WDA_EXCLUDEFROMCAPTURE, WM_MOUSEACTIVATE,
    WM_NCHITTEST, WM_QUIT, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows_sys::core::w;

use crate::{backend, last_error};

const WINDOW_CLASS: *const u16 = w!("Voidview.GameOverlay");

struct PerMonitorDpi(DPI_AWARENESS_CONTEXT);

impl PerMonitorDpi {
    fn enter() -> Result<Self, SurfaceError> {
        // SAFETY: this changes only the calling thread; the prior valid context is restored on drop.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if previous.is_null() {
            return Err(last_error("SetThreadDpiAwarenessContext"));
        }
        Ok(Self(previous))
    }
}

impl Drop for PerMonitorDpi {
    fn drop(&mut self) {
        // SAFETY: the previous context came from this thread's successful Set call.
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

pub(super) struct NativeWindow(HWND);

impl NativeWindow {
    pub(super) fn new() -> Result<Self, SurfaceError> {
        let _dpi = PerMonitorDpi::enter()?;
        // SAFETY: a null module name obtains the borrowed handle of the current executable.
        let instance = unsafe { GetModuleHandleW(null()) };
        if instance.is_null() {
            return Err(last_error("GetModuleHandleW"));
        }
        register_class(instance)?;
        // SAFETY: the class is registered for this module; the window is initially hidden.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                WINDOW_CLASS,
                w!("Voidview"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                instance,
                null(),
            )
        };
        if hwnd.is_null() {
            return Err(last_error("CreateWindowExW"));
        }
        let window = Self(hwnd);
        // Initialize the layered surface with a transparent pixel while it is still hidden.
        // Game content is uploaded only after the capture exclusion has been verified.
        let empty = Bitmap::new(BufferSize::new(1, 1))?;
        window.update(LogicalRect::new(0, 0, 1, 1), &empty)?;
        window.verify_affinity(true)?;
        Ok(window)
    }

    fn verify_affinity(&self, set: bool) -> Result<(), SurfaceError> {
        // SAFETY: self owns this process's top-level window on its creating thread.
        if set && unsafe { SetWindowDisplayAffinity(self.0, WDA_EXCLUDEFROMCAPTURE) } == 0 {
            return Err(last_error("SetWindowDisplayAffinity"));
        }
        let mut affinity = 0;
        // SAFETY: affinity is writable and the window is owned by self.
        if unsafe { GetWindowDisplayAffinity(self.0, &mut affinity) } == 0 {
            return Err(last_error("GetWindowDisplayAffinity"));
        }
        if affinity != WDA_EXCLUDEFROMCAPTURE {
            return Err(SurfaceError::Unsupported(
                "Windows capture exclusion is unavailable",
            ));
        }
        Ok(())
    }

    pub(super) fn hide(&self) {
        // SAFETY: self owns the window on the current thread. No position or size is passed.
        let hidden = unsafe {
            SetWindowPos(
                self.0,
                HWND_NOTOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_HIDEWINDOW,
            )
        };
        if hidden == 0 {
            // SAFETY: the same window is still owned by this thread.
            unsafe { ShowWindow(self.0, SW_HIDE) };
        }
    }

    pub(super) fn pump(&self) -> Result<(), SurfaceError> {
        let mut msg = MSG::default();
        for _ in 0..64 {
            // SAFETY: the writable MSG receives a copied message from this thread's queue.
            if unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) } == 0 {
                break;
            }
            if msg.message == WM_QUIT {
                return Err(SurfaceError::Closed);
            }
            // SAFETY: PeekMessageW initialized msg and this is its owner thread.
            unsafe { DispatchMessageW(&msg) };
        }
        // SAFETY: tests the validity of the HWND without dereferencing any pointers.
        if unsafe { IsWindow(self.0) } == 0 {
            return Err(SurfaceError::Closed);
        }
        Ok(())
    }

    pub(super) fn present(&self, rect: LogicalRect, bitmap: &Bitmap) -> Result<(), SurfaceError> {
        let _dpi = PerMonitorDpi::enter()?;
        self.verify_affinity(false)?;
        self.update(rect, bitmap)?;
        // SAFETY: self owns the window. Position and size were set by the layered update.
        if unsafe {
            SetWindowPos(
                self.0,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            )
        } == 0
        {
            return Err(last_error("SetWindowPos"));
        }
        Ok(())
    }

    fn update(&self, rect: LogicalRect, bitmap: &Bitmap) -> Result<(), SurfaceError> {
        let destination = POINT {
            x: rect.x,
            y: rect.y,
        };
        let source = POINT { x: 0, y: 0 };
        let size = SIZE {
            cx: rect.width as i32,
            cy: rect.height as i32,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let update = UPDATELAYEREDWINDOWINFO {
            cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
            pptDst: &destination,
            psize: &size,
            hdcSrc: bitmap.dc,
            pptSrc: &source,
            pblend: &blend,
            dwFlags: ULW_ALPHA,
            ..Default::default()
        };
        // SAFETY: the stack inputs live through the call and the source DC contains this
        // frame's premultiplied BGRA DIB. The window is owned by the current thread.
        if unsafe { UpdateLayeredWindowIndirect(self.0, &update) } == 0 {
            return Err(last_error("UpdateLayeredWindowIndirect"));
        }
        Ok(())
    }
}

impl Drop for NativeWindow {
    fn drop(&mut self) {
        // SAFETY: the raw HWND makes this owner thread-affine.
        unsafe { DestroyWindow(self.0) };
    }
}

fn register_class(instance: HINSTANCE) -> Result<(), SurfaceError> {
    static REGISTRATION: OnceLock<Result<(), SurfaceError>> = OnceLock::new();
    REGISTRATION
        .get_or_init(|| {
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: WINDOW_CLASS,
                ..Default::default()
            };
            // SAFETY: the class name and window procedure have process lifetime.
            if unsafe { RegisterClassW(&class) } == 0 {
                return Err(last_error("RegisterClassW"));
            }
            Ok(())
        })
        .clone()
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_MOUSEACTIVATE => MA_NOACTIVATEANDEAT as LRESULT,
        // SAFETY: forward the untouched message parameters provided by Windows.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

pub(super) struct Bitmap {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
    size: BufferSize,
}

impl Bitmap {
    pub(super) fn new(size: BufferSize) -> Result<Self, SurfaceError> {
        // Bound native and renderer allocations while supporting a full 8K client.
        const MAX_PIXELS: u64 = 32 * 1024 * 1024;
        if size.width == 0
            || size.height == 0
            || size.width > capture::geometry::MAX_DIMENSION
            || size.height > capture::geometry::MAX_DIMENSION
            || u64::from(size.width) * u64::from(size.height) > MAX_PIXELS
        {
            return Err(backend("invalid overlay bitmap size"));
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.width as i32,
                biHeight: -(size.height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: null requests a private memory DC compatible with the current screen.
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        if dc.is_null() {
            return Err(last_error("CreateCompatibleDC"));
        }
        let mut bits = null_mut();
        // SAFETY: info describes a top-down 32-bit DIB; bits is writable and no section is supplied.
        let bitmap =
            unsafe { CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0) };
        let mut dib = Self {
            dc,
            bitmap,
            previous: null_mut(),
            bits: bits.cast(),
            size,
        };
        if dib.bitmap.is_null() || dib.bits.is_null() {
            return Err(last_error("CreateDIBSection"));
        }
        // SAFETY: the DIB is valid and selected only into this memory DC.
        dib.previous = unsafe { SelectObject(dc, bitmap) };
        if dib.previous.is_null() {
            return Err(last_error("SelectObject"));
        }
        // SAFETY: the DIB allocation has four writable bytes per pixel. Initialize the
        // entire allocation before creating a Rust slice over it.
        unsafe {
            dib.bits
                .write_bytes(0, size.width as usize * size.height as usize * 4)
        };
        Ok(dib)
    }

    pub(super) fn copy(
        &mut self,
        renderer: &Renderer,
        region: BufferRect,
    ) -> Result<(), SurfaceError> {
        // SAFETY: flush this thread's pending GDI work before accessing the DIB bits directly.
        if unsafe { GdiFlush() } == 0 {
            return Err(last_error("GdiFlush"));
        }
        let stride = self.size.width as usize * 4;
        // SAFETY: a 32-bit DIB is DWORD-aligned with exactly four bytes per pixel. The
        // bounded dimensions match the allocation and no GDI operation borrows these bits.
        let pixels = unsafe {
            std::slice::from_raw_parts_mut(self.bits, stride * self.size.height as usize)
        };
        renderer
            .copy_to(pixels, stride, PixelOrder::Bgra, region)
            .map_err(backend)
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: these resources belong to this thread and the selected DIB is deselected
        // before deletion. Partially initialized instances have null handles for missing resources.
        unsafe {
            if !self.previous.is_null() {
                SelectObject(self.dc, self.previous);
            }
            DeleteDC(self.dc);
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
        }
    }
}
