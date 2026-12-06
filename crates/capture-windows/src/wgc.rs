//! Single-window Windows Graphics Capture. COM and the D3D immediate context stay on
//! the capture thread. Frame callbacks only wake that thread.

use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use capture::{
    BackendKind, BufferRect, BufferSize, CaptureBackend, CaptureError, CaptureStatus, Frame,
    FrameGeometry, GameWindow, GeometryError, Scale120, SourceKind, Transform, WindowHandle,
};
use windows::{
    Foundation::TypedEventHandler,
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
            GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{E_ACCESSDENIED, E_NOINTERFACE, HWND, REGDB_E_CLASSNOTREG, RO_E_CLOSED},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::{
                D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
                D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice,
                ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
            },
            Dxgi::{
                Common::{DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC},
                DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
                DXGI_ERROR_WAS_STILL_DRAWING, IDXGIDevice,
            },
        },
        System::{
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            WinRT::{
                Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
                Graphics::Capture::IGraphicsCaptureItemInterop,
                RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
            },
        },
    },
    core::{Error, Interface, factory},
};

use crate::{
    discovery::{CaptureWindow, inspect_capture_window},
    wgc_pixels::{LAYOUT, capture_crop, decode_row, frame_size},
};

const KIND: BackendKind = BackendKind::WindowsGraphicsCapture;
const POOL_FRAMES: i32 = 2;
const GPU_POLL: Duration = Duration::from_millis(2);
const FORMAT: DirectXPixelFormat = DirectXPixelFormat::R16G16B16A16Float;

#[derive(Default)]
pub struct WindowsCapture {
    worker: Option<Worker>,
    last_error: Option<CaptureError>,
}

impl WindowsCapture {
    pub fn new() -> Self {
        Self::default()
    }
}

impl CaptureBackend for WindowsCapture {
    fn kind(&self) -> BackendKind {
        KIND
    }

    fn status(&self) -> CaptureStatus {
        match &self.last_error {
            None => CaptureStatus::Available,
            Some(error @ (CaptureError::Unsupported(_) | CaptureError::PermissionDenied(_))) => {
                CaptureStatus::Unavailable(error.to_string())
            }
            Some(error) => CaptureStatus::Degraded(error.to_string()),
        }
    }

    fn capture(&mut self, window: &GameWindow, timeout: Duration) -> Result<Frame, CaptureError> {
        if self.worker.is_none() {
            self.worker = Some(Worker::spawn()?);
        }
        let worker = self.worker.as_ref().expect("worker initialized");
        let result = worker.capture(window, timeout);
        if matches!(result, Err(CaptureError::SourceLost)) {
            self.release();
        }
        self.last_error = result.as_ref().err().cloned();
        result
    }

    fn release(&mut self) {
        self.worker.take();
    }
}

struct Request {
    window: GameWindow,
    deadline: Instant,
    reply: SyncSender<Result<Frame, CaptureError>>,
}

struct Worker {
    requests: Option<SyncSender<Request>>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    fn spawn() -> Result<Self, CaptureError> {
        let (send, receive) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("voidview-windows-capture".into())
            .spawn(move || serve(&receive))
            .map_err(|_| backend("start the capture thread"))?;
        Ok(Self {
            requests: Some(send),
            thread: Some(thread),
        })
    }

    fn capture(&self, window: &GameWindow, timeout: Duration) -> Result<Frame, CaptureError> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or(CaptureError::Timeout)?;
        let (reply, result) = mpsc::sync_channel(1);
        let request = Request {
            window: window.clone(),
            deadline,
            reply,
        };
        self.requests
            .as_ref()
            .expect("worker is live")
            .try_send(request)
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => CaptureError::Timeout,
                mpsc::TrySendError::Disconnected(_) => CaptureError::SourceLost,
            })?;
        result
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(wait_error)?
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(requests: &Receiver<Request>) {
    let apartment = Apartment::enter();
    let mut active = None;
    let mut sequence = 0;
    for request in requests {
        let result = match &apartment {
            Ok(_) => grab(&mut active, &request, sequence),
            Err(error) => Err(error.clone()),
        };
        if result.is_ok() {
            sequence += 1;
        } else {
            // Restart a quiet pool after timeout so the next request can get an initial frame.
            active = None;
        }
        let _ = request.reply.try_send(result);
    }
}

struct Apartment;
impl Apartment {
    fn enter() -> Result<Self, CaptureError> {
        // SAFETY: this new thread owns the apartment and balances each successful initialization.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
            .map_err(|error| native("initialize WinRT", &error))?;
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: called once on the initializing thread, after all capture objects are dropped.
        unsafe { RoUninitialize() };
    }
}

fn grab(
    active: &mut Option<Session>,
    request: &Request,
    sequence: u64,
) -> Result<Frame, CaptureError> {
    remaining(request.deadline)?;
    let WindowHandle::Win32 { hwnd } = request.window.handle else {
        return Err(CaptureError::NoGameWindow);
    };
    let snapshot = inspect_capture_window(hwnd)?.ok_or(CaptureError::SourceLost)?;
    if snapshot.window != request.window {
        return Err(CaptureError::GeometryMismatch(
            GeometryError::OutputMismatch,
        ));
    }
    let earliest = FrameTime::now()?;
    if active
        .as_ref()
        .is_none_or(|session| session.target != snapshot)
    {
        *active = None;
        *active = Some(Session::open(hwnd, snapshot)?);
    }
    let session = active.as_ref().expect("session initialized");
    let (data, captured_at) = session.read(earliest, request.deadline)?;
    let current = inspect_capture_window(hwnd)?.ok_or(CaptureError::SourceLost)?;
    if session.closed.load(Ordering::Acquire) {
        return Err(CaptureError::SourceLost);
    }
    if current != session.target {
        return Err(CaptureError::GeometryMismatch(
            GeometryError::OutputMismatch,
        ));
    }
    let pid = current.window.pid.ok_or(CaptureError::SourceLost)?;
    let client = current.window.logical_rect;
    let size = BufferSize::new(client.width, client.height);
    let geometry = FrameGeometry::new(
        size,
        client,
        current.window.output,
        Scale120::ONE,
        Transform::Normal,
        SourceKind::Window,
    )
    .map_err(CaptureError::GeometryMismatch)?
    .with_win32_window(hwnd, pid);
    Frame::new(
        geometry,
        LAYOUT,
        size.width * 4,
        data.into(),
        sequence,
        captured_at,
        KIND,
    )
    .map_err(|_| backend("build the capture frame"))
}

struct Session {
    capture: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    item: GraphicsCaptureItem,
    arrival: Option<i64>,
    close: Option<i64>,
    ready: Receiver<()>,
    closed: Arc<AtomicBool>,
    context: ID3D11DeviceContext,
    staging: ID3D11Texture2D,
    target: CaptureWindow,
    size: BufferSize,
    crop: BufferRect,
}

impl Session {
    fn open(hwnd: u64, target: CaptureWindow) -> Result<Self, CaptureError> {
        if !GraphicsCaptureSession::IsSupported()
            .map_err(|error| native("check capture support", &error))?
        {
            return Err(CaptureError::Unsupported("Windows Graphics Capture"));
        }
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|error| native("find the capture factory", &error))?;
        // SAFETY: the HWND came from checked foreground Warframe discovery on this thread.
        let item: GraphicsCaptureItem =
            unsafe { interop.CreateForWindow(HWND(hwnd as usize as _)) }
                .map_err(|error| native("open the game window capture", &error))?;
        let initial = item
            .Size()
            .map_err(|error| native("read the capture size", &error))?;
        let size = frame_size(initial.Width, initial.Height)?;
        let crop = capture_crop(target.frame, target.window.logical_rect, size)?;
        let (device, context) = create_device()?;
        let staging = staging_texture(&device, crop)?;
        let dxgi: IDXGIDevice = device
            .cast()
            .map_err(|error| native("get the DXGI device", &error))?;
        // SAFETY: dxgi is a live D3D11 device and stays held throughout the conversion.
        let winrt: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .and_then(|device| device.cast())
            .map_err(|error| native("create the WinRT graphics device", &error))?;
        let pool =
            Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt, FORMAT, POOL_FRAMES, initial)
                .map_err(|error| native("create the capture frame pool", &error))?;
        let capture = pool
            .CreateCaptureSession(&item)
            .map_err(|error| native("create the capture session", &error))?;
        let (wake, ready) = mpsc::sync_channel(1);
        let mut session = Self {
            capture,
            pool,
            item,
            arrival: None,
            close: None,
            ready,
            closed: Arc::new(AtomicBool::new(false)),
            context,
            staging,
            target,
            size,
            crop,
        };
        session.start(wake)?;
        Ok(session)
    }

    fn start(&mut self, wake: SyncSender<()>) -> Result<(), CaptureError> {
        let arrival = wake.clone();
        let closed = Arc::clone(&self.closed);
        self.arrival = Some(
            self.pool
                .FrameArrived(&TypedEventHandler::new(move |_, _| {
                    let _ = arrival.try_send(());
                    Ok(())
                }))
                .map_err(|error| native("subscribe to capture frames", &error))?,
        );
        self.close = Some(
            self.item
                .Closed(&TypedEventHandler::new(move |_, _| {
                    closed.store(true, Ordering::Release);
                    let _ = wake.try_send(());
                    Ok(())
                }))
                .map_err(|error| native("watch the game window lifetime", &error))?,
        );
        // Cursor suppression was added after CreateForWindow. The first supported
        // Windows 10 release can still capture if it lacks this optional capability.
        let _ = self.capture.SetIsCursorCaptureEnabled(false);
        self.capture
            .StartCapture()
            .map_err(|error| native("start the game window capture", &error))
    }

    fn next_frame(
        &self,
        earliest: FrameTime,
        deadline: Instant,
    ) -> Result<(Captured, Instant), CaptureError> {
        loop {
            let timeout = remaining(deadline)?;
            if self.closed.load(Ordering::Acquire) {
                return Err(CaptureError::SourceLost);
            }
            let mut latest = None;
            // Drain the bounded queue without waiting for more frames. On a slow
            // OCR visit the newest queued frame is fresher than the first one.
            for _ in 0..POOL_FRAMES {
                match self.pool.TryGetNextFrame() {
                    Ok(frame) => {
                        let frame = Captured(frame);
                        let stamp = frame
                            .0
                            .SystemRelativeTime()
                            .map_err(|error| native("read the frame timestamp", &error))?;
                        if let Some(at) = earliest.presented_at(stamp.Duration) {
                            latest = Some((frame, at));
                        }
                    }
                    // windows-rs represents a successful null result as an empty Error.
                    Err(error) if error.code().is_ok() => break,
                    Err(error) => return Err(native("receive the capture frame", &error)),
                }
            }
            if let Some(frame) = latest {
                return Ok(frame);
            }
            self.ready.recv_timeout(timeout).map_err(wait_error)?;
        }
    }

    fn read(
        &self,
        earliest: FrameTime,
        deadline: Instant,
    ) -> Result<(Vec<u8>, Instant), CaptureError> {
        let (frame, captured_at) = self.next_frame(earliest, deadline)?;
        let SizeInt32 { Width, Height } = frame
            .0
            .ContentSize()
            .map_err(|error| native("read the frame content size", &error))?;
        let size = frame_size(Width, Height)?;
        if size != self.size {
            return Err(CaptureError::GeometryMismatch(
                GeometryError::ScaleMismatch {
                    expected: self.size,
                    got: size,
                },
            ));
        }
        let surface: IDirect3DDxgiInterfaceAccess = frame
            .0
            .Surface()
            .and_then(|surface| surface.cast())
            .map_err(|error| native("get the frame surface", &error))?;
        // SAFETY: the WinRT frame is still open and exposes a D3D11 texture.
        let texture: ID3D11Texture2D = unsafe { surface.GetInterface() }
            .map_err(|error| native("get the frame texture", &error))?;
        self.copy_client(&texture)?;
        let map = Mapped::read(&self.context, &self.staging, deadline)?;
        let data = map.rgba(BufferSize::new(self.crop.width, self.crop.height))?;
        Ok((data, captured_at))
    }

    fn copy_client(&self, texture: &ID3D11Texture2D) -> Result<(), CaptureError> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: desc is writable and texture is live while its capture frame is held.
        unsafe { texture.GetDesc(&mut desc) };
        let region = D3D11_BOX {
            left: self.crop.x,
            top: self.crop.y,
            front: 0,
            right: self.crop.x + self.crop.width,
            bottom: self.crop.y + self.crop.height,
            back: 1,
        };
        if desc.Width < self.size.width
            || desc.Height < self.size.height
            || desc.Format != DXGI_FORMAT_R16G16B16A16_FLOAT
            || desc.SampleDesc.Count != 1
        {
            return Err(backend("validate the frame texture"));
        }
        // SAFETY: same-format live resources from this device. The crop was validated against
        // ContentSize and the texture bounds; it fits exactly in the unmapped staging texture.
        unsafe {
            self.context.CopySubresourceRegion(
                &self.staging,
                0,
                0,
                0,
                0,
                texture,
                0,
                Some(&region),
            );
            self.context.Flush();
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(token) = self.arrival {
            let _ = self.pool.RemoveFrameArrived(token);
        }
        if let Some(token) = self.close {
            let _ = self.item.RemoveClosed(token);
        }
        let _ = self.capture.Close();
        let _ = self.pool.Close();
    }
}

struct Captured(Direct3D11CaptureFrame);
impl Drop for Captured {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext), CaptureError> {
    let mut device = None;
    let mut context = None;
    // SAFETY: the typed outputs live through the call; no software module or feature slice is used.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .map_err(|error| native("create the D3D11 device", &error))?;
    let device = device.ok_or_else(|| backend("get the D3D11 device"))?;
    let context = context.ok_or_else(|| backend("get the D3D11 context"))?;
    let guarded: ID3D11Multithread = context
        .cast()
        .map_err(|error| native("protect the D3D11 context", &error))?;
    // SAFETY: enable synchronization for the shared device before WinRT can use it.
    let _ = unsafe { guarded.SetMultithreadProtected(true) };
    Ok((device, context))
}

fn staging_texture(
    device: &ID3D11Device,
    crop: BufferRect,
) -> Result<ID3D11Texture2D, CaptureError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: crop.width,
        Height: crop.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        ..Default::default()
    };
    let mut texture = None;
    // SAFETY: desc and output storage are live. The copy initializes this texture before mapping.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
        .map_err(|error| native("create the readback texture", &error))?;
    texture.ok_or_else(|| backend("get the readback texture"))
}

struct Mapped<'a> {
    context: &'a ID3D11DeviceContext,
    texture: &'a ID3D11Texture2D,
    layout: D3D11_MAPPED_SUBRESOURCE,
}

impl<'a> Mapped<'a> {
    fn read(
        context: &'a ID3D11DeviceContext,
        texture: &'a ID3D11Texture2D,
        deadline: Instant,
    ) -> Result<Self, CaptureError> {
        loop {
            let left = remaining(deadline)?;
            let mut layout = D3D11_MAPPED_SUBRESOURCE::default();
            // SAFETY: live staging/read texture and writable output; only this thread maps it.
            let result = unsafe {
                context.Map(
                    texture,
                    0,
                    D3D11_MAP_READ,
                    D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                    Some(&mut layout),
                )
            };
            match result {
                Ok(()) => {
                    return Ok(Self {
                        context,
                        texture,
                        layout,
                    });
                }
                Err(error) if error.code() == DXGI_ERROR_WAS_STILL_DRAWING => {
                    thread::sleep(left.min(GPU_POLL))
                }
                Err(error) => return Err(native("map the readback texture", &error)),
            }
        }
    }

    fn rgba(&self, size: BufferSize) -> Result<Vec<u8>, CaptureError> {
        let width = size.width as usize;
        let height = size.height as usize;
        let pitch = self.layout.RowPitch as usize;
        let bytes = width * 8;
        let pointer = self.layout.pData.cast::<u8>();
        if pointer.is_null()
            || pitch < bytes
            || (height - 1)
                .checked_mul(pitch)
                .and_then(|offset| offset.checked_add(bytes))
                .is_none_or(|end| {
                    end > isize::MAX as usize || pointer.addr().checked_add(end).is_none()
                })
        {
            return Err(backend("validate the mapped texture"));
        }
        let mut pixels = vec![0; width * height * 4];
        for (row, output) in pixels.chunks_exact_mut(width * 4).enumerate() {
            // SAFETY: Map succeeded for this staging texture, which was fully initialized by
            // the copy. Read only the pixel bytes of this row while the mapping is alive.
            let mapped = unsafe { std::slice::from_raw_parts(pointer.add(row * pitch), bytes) };
            decode_row(mapped, output);
        }
        Ok(pixels)
    }
}

impl Drop for Mapped<'_> {
    fn drop(&mut self) {
        // SAFETY: exactly balances this guard's successful Map on the same thread.
        unsafe { self.context.Unmap(self.texture, 0) };
    }
}

// WGC SystemRelativeTime uses QPC in units of 100 ns. Reject presentations queued
// before the foreground/client precheck and report their time on the Instant clock.
#[derive(Clone, Copy)]
struct FrameTime {
    ticks: i64,
    at: Instant,
}

impl FrameTime {
    fn now() -> Result<Self, CaptureError> {
        static FREQUENCY: OnceLock<i64> = OnceLock::new();
        let frequency = *FREQUENCY.get_or_init(|| {
            let mut value = 0;
            // SAFETY: value is writable storage for the system frequency.
            if unsafe { QueryPerformanceFrequency(&mut value) }.is_ok() {
                value
            } else {
                0
            }
        });
        if frequency <= 0 {
            return Err(backend("read the capture clock frequency"));
        }
        let mut counter = 0;
        // SAFETY: counter is writable storage for the current system timestamp.
        unsafe { QueryPerformanceCounter(&mut counter) }
            .map_err(|error| native("read the capture clock", &error))?;
        let ticks = i64::try_from(i128::from(counter) * 10_000_000 / i128::from(frequency))
            .map_err(|_| backend("convert the capture timestamp"))?;
        Ok(Self {
            ticks,
            at: Instant::now(),
        })
    }

    fn presented_at(self, ticks: i64) -> Option<Instant> {
        let delta = u64::try_from(ticks.checked_sub(self.ticks)?).ok()?;
        let at = self
            .at
            .checked_add(Duration::from_nanos(delta.checked_mul(100)?))?;
        Some(at.min(Instant::now()))
    }
}

fn remaining(deadline: Instant) -> Result<Duration, CaptureError> {
    deadline
        .checked_duration_since(Instant::now())
        .ok_or(CaptureError::Timeout)
}

fn wait_error(error: mpsc::RecvTimeoutError) -> CaptureError {
    match error {
        mpsc::RecvTimeoutError::Timeout => CaptureError::Timeout,
        mpsc::RecvTimeoutError::Disconnected => CaptureError::SourceLost,
    }
}

fn backend(operation: &'static str) -> CaptureError {
    CaptureError::Backend(format!("could not {operation}"))
}

fn native(operation: &'static str, error: &Error) -> CaptureError {
    match error.code() {
        E_NOINTERFACE | REGDB_E_CLASSNOTREG => {
            CaptureError::Unsupported("Windows Graphics Capture")
        }
        E_ACCESSDENIED => CaptureError::PermissionDenied("Windows Graphics Capture"),
        DXGI_ERROR_ACCESS_LOST
        | DXGI_ERROR_DEVICE_REMOVED
        | DXGI_ERROR_DEVICE_RESET
        | RO_E_CLOSED => CaptureError::SourceLost,
        code => CaptureError::Backend(format!("could not {operation} ({code})")),
    }
}
