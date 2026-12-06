//! PipeWire is confined to this worker thread. Only the portal's remote is used.
use crate::{Pixels, Source, buffer::copy_fd};
use capture::{CaptureError, PixelLayout};
use pipewire::{self as pw, properties::properties, spa};
use spa::{
    param::{
        format::{MediaSubtype, MediaType},
        format_utils,
        video::{VideoFormat, VideoInfoRaw},
    },
    pod::Pod,
};
use std::{
    cell::{Cell, RefCell},
    os::fd::OwnedFd,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

fn matching_serial(registry: Option<u64>, portal: Option<u64>) -> Option<u64> {
    registry.filter(|serial| portal.is_none_or(|expected| *serial == expected))
}

pub(crate) type FrameCopy<'a> = dyn Fn() -> Option<Pixels> + 'a;

pub(crate) struct Target {
    pub id: u32,
    pub serial: Option<u64>,
    pub window: bool,
}

struct Format {
    raw: VideoInfoRaw,
    sequence: u64,
}

#[expect(
    clippy::too_many_arguments,
    reason = "the worker owns the portal descriptor and its session channels"
)]
pub(crate) fn run(
    fd: OwnedFd,
    target: Target,
    generation: u64,
    cancelled: &AtomicBool,
    identity: mpsc::Sender<Result<Source, CaptureError>>,
    accept: mpsc::Receiver<bool>,
    frame: impl for<'a> Fn(Instant, &'a FrameCopy<'a>) + 'static,
    changed: std::sync::Arc<dyn Fn(bool) + Send + Sync>,
) -> Result<(), CaptureError> {
    let node_id = target.id;
    let portal_serial = target.serial;
    pw::init();
    let fail = || CaptureError::Backend("PipeWire capture could not start".into());
    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(|_| fail())?;
    let context = pw::context::ContextRc::new(&mainloop, None).map_err(|_| fail())?;
    let core = context.connect_fd_rc(fd, None).map_err(|_| fail())?;
    let registry = core.get_registry().map_err(|_| fail())?;
    let selected = Rc::new(RefCell::new(None));
    let removed = Rc::new(Cell::new(false));
    let selected_cb = Rc::clone(&selected);
    let removed_cb = Rc::clone(&removed);
    let registry_lost = std::sync::Arc::clone(&changed);
    let _registry_listener = registry
        .add_listener_local()
        .global(move |g| {
            if g.id != node_id || g.type_ != pw::types::ObjectType::Node {
                return;
            }
            if let Some(props) = g.props {
                let serial = props
                    .get("object.serial")
                    .and_then(|s| s.parse::<u64>().ok());
                if matching_serial(serial, portal_serial).is_some() {
                    *selected_cb.borrow_mut() = Some(g.to_owned());
                }
            }
        })
        .global_remove(move |id| {
            if id == node_id {
                removed_cb.set(true);
                registry_lost(true);
            }
        })
        .register();
    let synced = Rc::new(Cell::new(false));
    let sync_cb = Rc::clone(&synced);
    let pending = core.sync(0).map_err(|_| fail())?;
    let _core_listener = core
        .add_listener_local()
        .done(move |id, seq| {
            if id == pw::core::PW_ID_CORE && seq == pending {
                sync_cb.set(true);
            }
        })
        .register();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !synced.get()
        && !cancelled.load(Ordering::Acquire)
        && !removed.get()
        && Instant::now() < deadline
    {
        mainloop.loop_().iterate(Duration::from_millis(25));
    }
    if cancelled.load(Ordering::Acquire) || removed.get() {
        return Err(CaptureError::SourceLost);
    }
    let selected = selected.borrow_mut().take().ok_or_else(fail)?;
    let serial = selected
        .props
        .as_ref()
        .and_then(|props| props.get("object.serial"))
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or_else(fail)?;
    let node: pw::node::Node = registry.bind(&selected).map_err(|_| fail())?;
    let (node_identity, _node_listener) = watch_node(
        &node,
        node_id,
        serial,
        Rc::clone(&removed),
        std::sync::Arc::clone(&changed),
    );
    let info_deadline = Instant::now() + Duration::from_secs(10);
    while node_identity.borrow().is_none()
        && !cancelled.load(Ordering::Acquire)
        && !removed.get()
        && Instant::now() < info_deadline
    {
        mainloop.loop_().iterate(Duration::from_millis(25));
    }
    if cancelled.load(Ordering::Acquire) || removed.get() {
        return Err(CaptureError::SourceLost);
    }
    let media_name = node_identity.borrow().clone().ok_or_else(fail)?;
    let source = Source {
        generation,
        media_name,
        node_id,
        window: target.window,
    };
    identity
        .send(Ok(source.clone()))
        .map_err(|_| CaptureError::SourceLost)?;
    loop {
        if cancelled.load(Ordering::Acquire) || removed.get() {
            return Err(CaptureError::SourceLost);
        }
        match accept.try_recv() {
            Ok(true) => break,
            Ok(false) | Err(mpsc::TryRecvError::Disconnected) => {
                return Err(CaptureError::PermissionDenied(
                    "selected window is not the game",
                ));
            }
            Err(mpsc::TryRecvError::Empty) => {
                mainloop.loop_().iterate(Duration::from_millis(25));
            }
        }
    }
    capture_stream(
        &mainloop,
        core.clone(),
        serial,
        source,
        cancelled,
        identity,
        removed,
        frame,
        changed,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "the capture worker owns its loop, validated source and callbacks"
)]
fn capture_stream(
    mainloop: &pw::main_loop::MainLoopRc,
    core: pw::core::CoreRc,
    serial: u64,
    source: Source,
    cancelled: &AtomicBool,
    identity: mpsc::Sender<Result<Source, CaptureError>>,
    removed: Rc<Cell<bool>>,
    frame: impl for<'a> Fn(Instant, &'a FrameCopy<'a>) + 'static,
    changed: std::sync::Arc<dyn Fn(bool) + Send + Sync>,
) -> Result<(), CaptureError> {
    let fail = || CaptureError::Backend("PipeWire capture could not start".into());
    let serial = serial.to_string();
    let stream = pw::stream::StreamRc::new(
        core.clone(),
        "voidview-portal",
        properties! {
            *pw::keys::MEDIA_TYPE => "Video", *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen", "target.object" => serial.as_str(),
            *pw::keys::NODE_DONT_RECONNECT => "true", "node.dont-fallback" => "true",
            "node.dont-move" => "true",
        },
    )
    .map_err(|_| fail())?;
    let dead = Rc::new(Cell::new(false));
    let dead_cb = Rc::clone(&dead);
    let stream_change = std::sync::Arc::clone(&changed);
    let format_change = std::sync::Arc::clone(&changed);
    let format_dead = Rc::clone(&dead);
    let ready = Rc::new(Cell::new(false));
    let ready_cb = Rc::clone(&ready);
    let _listener = stream
        .add_local_listener_with_user_data(Format {
            raw: VideoInfoRaw::default(),
            sequence: 0,
        })
        .state_changed(move |_, _, old, new| {
            if matches!(
                new,
                pw::stream::StreamState::Paused | pw::stream::StreamState::Streaming
            ) {
                ready_cb.set(true);
            }
            if matches!(new, pw::stream::StreamState::Error(_))
                || (matches!(new, pw::stream::StreamState::Unconnected)
                    && !matches!(old, pw::stream::StreamState::Unconnected))
            {
                dead_cb.set(true);
                stream_change(true);
            } else if matches!(old, pw::stream::StreamState::Streaming)
                && matches!(new, pw::stream::StreamState::Paused)
            {
                stream_change(false);
            }
        })
        .param_changed(move |stream, data, id, pod| {
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            format_change(false);
            data.raw = VideoInfoRaw::default();
            if let Some(pod) = pod
                && format_utils::parse_format(pod).ok()
                    == Some((MediaType::Video, MediaSubtype::Raw))
                && (data.raw.parse(pod).is_err() || request_memfd(stream).is_err())
            {
                format_dead.set(true);
                format_change(true);
            }
        })
        .process(move |stream, info| process_frame(stream, info, &frame))
        .register()
        .map_err(|_| fail())?;
    let bytes = video_format().map_err(|_| fail())?;
    let mut params = [Pod::from_bytes(&bytes).ok_or_else(fail)?];
    stream
        .connect(
            spa::utils::Direction::Input,
            None,
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::DONT_RECONNECT,
            &mut params,
        )
        .map_err(|_| fail())?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.get()
        && !cancelled.load(Ordering::Acquire)
        && !dead.get()
        && !removed.get()
        && Instant::now() < deadline
    {
        mainloop.loop_().iterate(Duration::from_millis(25));
    }
    if !ready.get() || cancelled.load(Ordering::Acquire) || dead.get() || removed.get() {
        return Err(CaptureError::SourceLost);
    }
    identity
        .send(Ok(source))
        .map_err(|_| CaptureError::SourceLost)?;
    while !cancelled.load(Ordering::Acquire) && !dead.get() && !removed.get() {
        mainloop.loop_().iterate(Duration::from_millis(25));
    }
    Err(CaptureError::SourceLost)
}

fn video_format() -> Result<Vec<u8>, ()> {
    let object = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaType,
            Id,
            MediaType::Video
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaSubtype,
            Id,
            MediaSubtype::Raw
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::RGBx,
            VideoFormat::BGRA,
            VideoFormat::RGBA
        )
    );
    let bytes = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .map_err(|_| ())?
    .0
    .into_inner();
    Ok(bytes)
}

fn valid_chunk(flags: spa::buffer::ChunkFlags) -> bool {
    !flags.contains(spa::buffer::ChunkFlags::CORRUPTED)
}

fn process_frame(
    stream: &pw::stream::Stream,
    info: &mut Format,
    frame: &impl for<'a> Fn(Instant, &'a FrameCopy<'a>),
) {
    let received_at = Instant::now();
    let Some(mut buf) = stream.dequeue_buffer() else {
        return;
    };
    let layout = match info.raw.format() {
        VideoFormat::BGRx => PixelLayout::Xrgb8888,
        VideoFormat::BGRA => PixelLayout::Argb8888,
        VideoFormat::RGBx => PixelLayout::Xbgr8888,
        VideoFormat::RGBA => PixelLayout::Abgr8888,
        _ => return,
    };
    let Some(data) = buf.datas_mut().first_mut() else {
        return;
    };
    if data.as_raw().chunk.is_null() || data.type_() != spa::buffer::DataType::MemFd {
        return;
    }
    let chunk = data.chunk();
    if !valid_chunk(chunk.flags()) {
        return;
    }
    let raw = data.as_raw();
    let size = info.raw.size();
    info.sequence = info.sequence.saturating_add(1);
    frame(received_at, &|| {
        copy_fd(
            raw.fd,
            raw.mapoffset as usize,
            raw.maxsize as usize,
            chunk.offset() as usize,
            chunk.size() as usize,
            size.width,
            size.height,
            chunk.stride(),
            layout,
            info.sequence,
        )
    });
}

type NodeIdentity = Rc<RefCell<Option<Option<String>>>>;

fn watch_node(
    node: &pw::node::Node,
    node_id: u32,
    serial: u64,
    removed: Rc<Cell<bool>>,
    changed: std::sync::Arc<dyn Fn(bool) + Send + Sync>,
) -> (NodeIdentity, pw::node::NodeListener) {
    let node_identity = Rc::new(RefCell::new(None::<Option<String>>));
    let node_identity_cb = Rc::clone(&node_identity);
    let node_removed_cb = Rc::clone(&removed);
    let node_lost = std::sync::Arc::clone(&changed);
    let node_listener = node
        .add_listener_local()
        .info(move |info| {
            if info.id() != node_id {
                node_removed_cb.set(true);
                node_lost(true);
                return;
            }
            if info.change_mask().contains(pw::node::NodeChangeMask::PROPS)
                && let Some(props) = info.props()
            {
                if props
                    .get("object.serial")
                    .and_then(|value| value.parse::<u64>().ok())
                    != Some(serial)
                {
                    node_removed_cb.set(true);
                    node_lost(true);
                    return;
                }
                let name = props
                    .get(*pw::keys::MEDIA_NAME)
                    .filter(|value| value.len() <= 256)
                    .map(str::to_owned);
                let mut current = node_identity_cb.borrow_mut();
                if let Some(previous) = current.as_ref()
                    && *previous != name
                {
                    node_removed_cb.set(true);
                    node_lost(true);
                }
                *current = Some(name);
            }
        })
        .register();
    (node_identity, node_listener)
}

fn request_memfd(stream: &pw::stream::Stream) -> Result<(), ()> {
    let mask = 1_i32 << spa::sys::SPA_DATA_MemFd;
    let object = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamBuffers.as_raw(),
        id: spa::param::ParamType::Buffers.as_raw(),
        properties: vec![spa::pod::Property::new(
            spa::sys::SPA_PARAM_BUFFERS_dataType,
            spa::pod::Value::Choice(spa::pod::ChoiceValue::Int(spa::utils::Choice(
                spa::utils::ChoiceFlags::empty(),
                spa::utils::ChoiceEnum::Flags {
                    default: mask,
                    flags: vec![mask],
                },
            ))),
        )],
    };
    let bytes = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .map_err(|_| ())?
    .0
    .into_inner();
    let pod = Pod::from_bytes(&bytes).ok_or(())?;
    stream.update_params(&mut [pod]).map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::{matching_serial, valid_chunk};
    use pipewire::spa::buffer::ChunkFlags;

    #[test]
    fn corrupt_chunks_are_never_published() {
        assert!(valid_chunk(ChunkFlags::empty()));
        assert!(!valid_chunk(ChunkFlags::CORRUPTED));
    }

    #[test]
    fn identity_requires_registry_serial_and_matches_portal_serial() {
        assert_eq!(matching_serial(Some(33), Some(33)), Some(33));
        assert_eq!(matching_serial(Some(33), Some(34)), None);
        assert_eq!(matching_serial(None, Some(33)), None);
        assert_eq!(matching_serial(None, None), None);
        assert_eq!(matching_serial(Some(33), None), Some(33));
    }
}
