//! Foreground game identification and physical-pixel geometry.
use crate::validation::{contains, game_image};
use capture::{
    CaptureError, GameWindow, GameWindowSource, LogicalRect, OutputInfo, Scale120, WindowHandle,
};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MONITORINFOEXW,
    MonitorFromWindow,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetClientRect, GetForegroundWindow, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible,
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CaptureWindow {
    pub window: GameWindow,
    pub frame: LogicalRect,
}

/// Looks only at the foreground game; it never enumerates unrelated windows.
#[derive(Default)]
pub struct Win32WindowSource;
impl Win32WindowSource {
    pub fn new() -> Self {
        Self
    }
}
impl GameWindowSource for Win32WindowSource {
    fn find(&mut self) -> Result<Option<GameWindow>, CaptureError> {
        foreground_game_window()
    }
}

pub fn foreground_game_window() -> Result<Option<GameWindow>, CaptureError> {
    // SAFETY: this API takes no pointers and returns a borrowed HWND.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return Ok(None);
    }
    // SAFETY: the HWND is a borrowed identifier; invalidation is handled below.
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    if root.is_null() {
        return Ok(None);
    }
    inspect_game_window(root as usize as u64)
}

pub fn inspect_game_window(hwnd: u64) -> Result<Option<GameWindow>, CaptureError> {
    Ok(inspect_capture_window(hwnd)?.map(|snapshot| snapshot.window))
}

struct DpiScope(DPI_AWARENESS_CONTEXT);
impl DpiScope {
    fn enter() -> Result<Self, CaptureError> {
        // SAFETY: the documented DPI context is a constant; the previous context is restored.
        let old =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if old.is_null() {
            Err(CaptureError::Backend(
                "could not set physical DPI context".into(),
            ))
        } else {
            Ok(Self(old))
        }
    }
}
impl Drop for DpiScope {
    fn drop(&mut self) {
        // SAFETY: this is the context returned by the corresponding successful call on this thread.
        unsafe {
            SetThreadDpiAwarenessContext(self.0);
        }
    }
}

fn rect(r: RECT) -> Option<LogicalRect> {
    let width = u32::try_from(i64::from(r.right) - i64::from(r.left)).ok()?;
    let height = u32::try_from(i64::from(r.bottom) - i64::from(r.top)).ok()?;
    (width > 0 && height > 0).then(|| LogicalRect::new(r.left, r.top, width, height))
}
fn game_process(pid: u32) -> bool {
    // SAFETY: OpenProcess requests only query permission, never process memory or writes.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let mut buffer = vec![0u16; 32768];
    let mut len = buffer.len() as u32;
    // SAFETY: the handle is live and buffer has len writable UTF-16 elements.
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut len) } != 0;
    // SAFETY: handle was obtained from OpenProcess and is closed exactly once.
    unsafe {
        CloseHandle(handle);
    }
    if !ok {
        return false;
    }
    game_image(&buffer[..len as usize])
}

fn client_rect(hwnd: HWND) -> Option<LogicalRect> {
    let mut client = RECT::default();
    let mut origin = POINT::default();
    // SAFETY: pointers refer to writable local structures, and the HWND is borrowed.
    if unsafe { GetClientRect(hwnd, &mut client) } == 0
        || unsafe { ClientToScreen(hwnd, &mut origin) } == 0
    {
        return None;
    }
    let width = client.right.checked_sub(client.left)?;
    let height = client.bottom.checked_sub(client.top)?;
    rect(RECT {
        left: origin.x,
        top: origin.y,
        right: origin.x.checked_add(width)?,
        bottom: origin.y.checked_add(height)?,
    })
}

pub(crate) fn inspect_capture_window(raw: u64) -> Result<Option<CaptureWindow>, CaptureError> {
    let Ok(value) = usize::try_from(raw) else {
        return Ok(None);
    };
    let hwnd = value as HWND;
    if hwnd.is_null() {
        return Ok(None);
    }
    let _dpi = DpiScope::enter()?;
    // SAFETY: these APIs accept borrowed HWND identifiers, including stale ones.
    let valid = unsafe {
        IsWindow(hwnd) != 0
            && IsWindowVisible(hwnd) != 0
            && IsIconic(hwnd) == 0
            && GetAncestor(hwnd, GA_ROOT) == hwnd
            && GetAncestor(GetForegroundWindow(), GA_ROOT) == hwnd
    };
    if !valid {
        return Ok(None);
    }
    let mut pid = 0;
    // SAFETY: pid is valid out storage and hwnd is a borrowed identifier.
    if unsafe { GetWindowThreadProcessId(hwnd, &mut pid) } == 0 || pid == 0 || !game_process(pid) {
        return Ok(None);
    }
    let Some(client) = client_rect(hwnd) else {
        return Ok(None);
    };
    let mut frame = RECT::default();
    // SAFETY: frame is writable for exactly sizeof(RECT); the queried attribute is a RECT.
    if unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&mut frame as *mut RECT).cast(),
            std::mem::size_of::<RECT>() as u32,
        )
    } < 0
    {
        return Ok(None);
    }
    let Some(frame) = rect(frame) else {
        return Ok(None);
    };
    if !contains(frame, client) {
        return Ok(None);
    }
    // SAFETY: borrowed HWND and a valid flag; monitor remains a borrowed identifier.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) };
    if monitor.is_null() {
        return Ok(None);
    }
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: MONITORINFOEXW begins with MONITORINFO, and cbSize supplies its full size.
    if unsafe {
        GetMonitorInfoW(
            monitor,
            (&mut info as *mut MONITORINFOEXW).cast::<MONITORINFO>(),
        )
    } == 0
    {
        return Ok(None);
    }
    let Some(output_rect) = rect(info.monitorInfo.rcMonitor) else {
        return Ok(None);
    };
    if !contains(output_rect, client) {
        return Ok(None);
    }
    let name_len = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    let Ok(name) = String::from_utf16(&info.szDevice[..name_len]) else {
        return Ok(None);
    };
    if name.is_empty() {
        return Ok(None);
    }
    let mut after_pid = 0;
    // SAFETY: repeated validation catches common focus/window changes during discovery.
    if unsafe { GetWindowThreadProcessId(hwnd, &mut after_pid) } == 0
        || after_pid != pid
        || unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) } != hwnd
    {
        return Ok(None);
    }
    Ok(Some(CaptureWindow {
        window: GameWindow {
            handle: WindowHandle::Win32 { hwnd: raw },
            app_id: "Warframe.x64.exe".into(),
            title: String::new(),
            pid: Some(pid),
            logical_rect: client,
            output: OutputInfo {
                name,
                logical_rect: output_rect,
                scale: Scale120::ONE,
            },
            fullscreen: client == output_rect,
        },
        frame,
    }))
}
