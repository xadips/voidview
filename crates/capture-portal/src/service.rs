use ashpd::desktop::{
    PersistMode,
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
};
use capture::{BufferSize, CaptureError, CaptureStatus, PixelLayout};
use futures_util::StreamExt;
use std::{
    sync::{
        Arc, Condvar, LazyLock, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub struct Source {
    pub generation: u64,
    pub media_name: Option<String>,
    pub node_id: u32,
    /// The desktop portal explicitly identified the returned stream as a window.
    pub window: bool,
}
#[derive(Clone, Debug)]
pub struct Pixels {
    pub size: BufferSize,
    pub layout: PixelLayout,
    pub stride: u32,
    pub data: Arc<[u8]>,
    pub sequence: u64,
    pub captured_at: Instant,
}

type FramePermission = dyn Fn() -> bool + Send + Sync;

fn scan_cancelled() -> CaptureError {
    CaptureError::PermissionDenied("frame request is no longer permitted")
}

struct Demand {
    requested_at: Instant,
    deadline: Instant,
    permitted: Option<Arc<FramePermission>>,
    revoked: AtomicBool,
}

impl Demand {
    fn is_permitted(&self) -> bool {
        if self.revoked.load(Ordering::Acquire) {
            return false;
        }
        if self
            .permitted
            .as_ref()
            .is_some_and(|permitted| !permitted())
        {
            self.revoked.store(true, Ordering::Release);
            return false;
        }
        !self.revoked.load(Ordering::Acquire)
    }
}

struct State {
    generation: u64,
    active: bool,
    source: Option<Source>,
    frame: Option<Pixels>,
    demand: Option<Arc<Demand>>,
    status: CaptureStatus,
}
struct Shared {
    on_demand: bool,
    state: Mutex<State>,
    changed: Condvar,
}
struct Worker {
    cancel: Arc<AtomicBool>,
    join: JoinHandle<()>,
}
pub struct Service {
    shared: Arc<Shared>,
    worker: Mutex<Option<Worker>>,
    lifecycle: Mutex<()>,
}
impl Default for Service {
    fn default() -> Self {
        Self::new(false)
    }
}

impl Service {
    /// Connect to the selected window and copy a frame only on explicit request.
    pub fn on_demand() -> Self {
        Self::new(true)
    }

    fn new(on_demand: bool) -> Self {
        Self {
            shared: Arc::new(Shared {
                on_demand,
                state: Mutex::new(State {
                    generation: 0,
                    active: false,
                    source: None,
                    frame: None,
                    demand: None,
                    status: CaptureStatus::Unavailable(
                        "Authorize window capture in Settings".into(),
                    ),
                }),
                changed: Condvar::new(),
            }),
            worker: Mutex::new(None),
            lifecycle: Mutex::new(()),
        }
    }
}

impl Shared {
    fn receive_frame(
        &self,
        generation: u64,
        received_at: Instant,
        copy: &dyn Fn() -> Option<Pixels>,
    ) {
        let demand = {
            let state = self.state.lock().unwrap();
            if state.generation != generation || !state.active {
                return;
            }
            if self.on_demand
                && (state.frame.is_some()
                    || state.demand.as_ref().is_none_or(|demand| {
                        received_at <= demand.requested_at || Instant::now() >= demand.deadline
                    }))
            {
                return;
            }
            state.demand.clone()
        };
        // The caller's guard and the pixel read both run outside the state lock.
        if demand.as_ref().is_some_and(|demand| !demand.is_permitted()) {
            self.changed.notify_all();
            return;
        }
        if let Some(demand) = demand.as_ref().filter(|demand| demand.permitted.is_some()) {
            let state = self.state.lock().unwrap();
            if state.generation != generation
                || !state.active
                || state
                    .demand
                    .as_ref()
                    .is_none_or(|current| !Arc::ptr_eq(current, demand))
                || Instant::now() >= demand.deadline
                || demand.revoked.load(Ordering::Acquire)
            {
                return;
            }
        }
        let Some(frame) = copy() else {
            return;
        };
        if demand.as_ref().is_some_and(|demand| !demand.is_permitted()) {
            self.changed.notify_all();
            return;
        }
        let mut state = self.state.lock().unwrap();
        if state.generation == generation
            && state.active
            && demand.as_ref().is_none_or(|demand| {
                state
                    .demand
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, demand))
                    && Instant::now() < demand.deadline
            })
        {
            state.frame = Some(frame);
            self.changed.notify_all();
        }
    }
}

fn runtime() -> Result<&'static tokio::runtime::Runtime, CaptureError> {
    static RT: LazyLock<Result<tokio::runtime::Runtime, ()>> = LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|_| ())
    });
    RT.as_ref()
        .map_err(|_| CaptureError::Backend("Could not start portal worker".into()))
}
fn retire(shared: &Shared, generation: u64, message: &'static str) {
    let mut state = shared.state.lock().unwrap();
    if state.generation == generation && state.active {
        state.active = false;
        state.source = None;
        state.frame = None;
        state.demand = None;
        state.status = CaptureStatus::Unavailable(message.into());
        shared.changed.notify_all();
    }
}
fn error_status(error: &CaptureError) -> &'static str {
    match error {
        CaptureError::PermissionDenied("selected window is not the game") => {
            "Select the game window in Settings"
        }
        CaptureError::PermissionDenied(_) => "Window capture was denied; try again in Settings",
        CaptureError::Timeout => "Window capture timed out; try again in Settings",
        CaptureError::SourceLost => "Window sharing ended; authorize it again in Settings",
        _ => "Window capture is unavailable; check the desktop portal and try again in Settings",
    }
}
async fn cancellation(flag: &AtomicBool) {
    while !flag.load(Ordering::Acquire) {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}
impl Service {
    pub fn authorize(
        &self,
        cancelled: &dyn Fn() -> bool,
        validate: &(dyn Fn(&Source) -> bool + Send + Sync),
    ) -> Result<(), CaptureError> {
        let guard = self.lifecycle.lock().unwrap();
        self.stop_inner(false);
        if cancelled() {
            return Err(CaptureError::SourceLost);
        }
        let generation = {
            let mut s = self.shared.state.lock().unwrap();
            s.generation = s.generation.wrapping_add(1);
            s.active = true;
            s.status = CaptureStatus::Degraded("Choose the game window".into());
            s.generation
        };
        let flag = Arc::new(AtomicBool::new(false));
        let flag_worker = Arc::clone(&flag);
        let shared = Arc::clone(&self.shared);
        let (identity_tx, identity_rx) = mpsc::channel::<Result<Source, CaptureError>>();
        let (decision_tx, decision_rx) = mpsc::channel::<bool>();
        let join = thread::Builder::new()
            .name("voidview-cast".into())
            .spawn(move || {
                let result = run(
                    Arc::clone(&shared),
                    Arc::clone(&flag_worker),
                    generation,
                    identity_tx.clone(),
                    decision_rx,
                );
                if let Err(e) = result {
                    retire(&shared, generation, error_status(&e));
                    let _ = identity_tx.send(Err(e));
                }
            })
            .map_err(|_| {
                retire(
                    &self.shared,
                    generation,
                    "Window capture is unavailable; try again in Settings",
                );
                CaptureError::Backend("Could not start portal worker".into())
            })?;
        *self.worker.lock().unwrap() = Some(Worker {
            cancel: Arc::clone(&flag),
            join,
        });
        drop(guard);
        let mut validated = false;
        loop {
            let cancelled_now = cancelled();
            if cancelled_now || flag.load(Ordering::Acquire) {
                if cancelled_now {
                    retire(
                        &self.shared,
                        generation,
                        "Window selection cancelled; try again in Settings",
                    );
                }
                self.stop_generation(generation);
                return Err(CaptureError::SourceLost);
            }
            match identity_rx.recv_timeout(Duration::from_millis(25)) {
                Ok(Ok(source)) => {
                    if !validated {
                        let allowed =
                            validate(&source) && !cancelled() && !flag.load(Ordering::Acquire);
                        if !allowed {
                            let _ = decision_tx.send(false);
                            self.stop_generation(generation);
                            let mut state = self.shared.state.lock().unwrap();
                            if state.generation == generation {
                                state.status = CaptureStatus::Unavailable(
                                    "Select the game window in Settings".into(),
                                );
                            }
                            return Err(CaptureError::PermissionDenied(
                                "selected window is not the game",
                            ));
                        }
                        if decision_tx.send(true).is_err() {
                            return Err(CaptureError::SourceLost);
                        }
                        validated = true;
                        continue;
                    }
                    let mut s = self.shared.state.lock().unwrap();
                    if s.generation != generation || !s.active || flag.load(Ordering::Acquire) {
                        return Err(CaptureError::SourceLost);
                    }
                    s.source = Some(source);
                    s.status = CaptureStatus::Available;
                    self.shared.changed.notify_all();
                    return Ok(());
                }
                Ok(Err(e)) => {
                    self.stop_generation(generation);
                    return Err(e);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.stop_generation(generation);
                    return Err(CaptureError::SourceLost);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
    fn stop_generation(&self, generation: u64) {
        let _guard = self.lifecycle.lock().unwrap();
        let matches = self.shared.state.lock().unwrap().generation == generation;
        if matches {
            self.stop_inner(true);
        }
    }
    fn stop_inner(&self, preserve_status: bool) {
        {
            let mut s = self.shared.state.lock().unwrap();
            s.active = false;
            s.source = None;
            s.frame = None;
            s.demand = None;
            if !preserve_status {
                s.status =
                    CaptureStatus::Unavailable("Authorize window capture in Settings".into());
            }
            self.shared.changed.notify_all();
        }
        if let Some(worker) = self.worker.lock().unwrap().take() {
            worker.cancel.store(true, Ordering::Release);
            let _ = worker.join.join();
        }
    }
    pub fn stop(&self) {
        let _guard = self.lifecycle.lock().unwrap();
        self.stop_inner(false);
    }
    pub fn source_lost(&self, generation: u64) {
        retire(
            &self.shared,
            generation,
            "Window sharing ended; authorize it again in Settings",
        );
        self.stop_generation(generation);
    }
    pub fn status(&self) -> CaptureStatus {
        self.shared.state.lock().unwrap().status.clone()
    }
    pub fn is_active(&self, generation: u64) -> bool {
        let state = self.shared.state.lock().unwrap();
        state.generation == generation && state.active
    }
    pub fn snapshot(&self) -> Option<Source> {
        self.shared.state.lock().unwrap().source.clone()
    }
    pub fn frame(&self, generation: u64, timeout: Duration) -> Result<Pixels, CaptureError> {
        let requested_at = Instant::now();
        let end = requested_at
            .checked_add(timeout)
            .ok_or(CaptureError::Timeout)?;
        if self.shared.on_demand {
            return self.demand_frame(generation, requested_at, end, None);
        }
        let mut state = self.shared.state.lock().unwrap();
        loop {
            if state
                .source
                .as_ref()
                .is_none_or(|s| s.generation != generation)
            {
                return Err(CaptureError::SourceLost);
            }
            if let Some(frame) = &state.frame {
                return Ok(frame.clone());
            }
            let Some(left) = end.checked_duration_since(Instant::now()) else {
                return Err(CaptureError::Timeout);
            };
            let (s, wait) = self.shared.changed.wait_timeout(state, left).unwrap();
            state = s;
            if wait.timed_out() {
                return Err(CaptureError::Timeout);
            }
        }
    }

    /// Request one frame while the caller continues to permit copying.
    pub fn frame_guarded(
        &self,
        generation: u64,
        timeout: Duration,
        permitted: Arc<FramePermission>,
    ) -> Result<Pixels, CaptureError> {
        if !self.shared.on_demand {
            return Err(scan_cancelled());
        }
        let requested_at = Instant::now();
        let end = requested_at
            .checked_add(timeout)
            .ok_or(CaptureError::Timeout)?;
        self.demand_frame(generation, requested_at, end, Some(permitted))
    }

    fn demand_frame(
        &self,
        generation: u64,
        requested_at: Instant,
        end: Instant,
        permitted: Option<Arc<FramePermission>>,
    ) -> Result<Pixels, CaptureError> {
        let demand = Arc::new(Demand {
            requested_at,
            deadline: end,
            permitted,
            revoked: AtomicBool::new(false),
        });
        if !demand.is_permitted() {
            return Err(scan_cancelled());
        }
        let mut state = self.shared.state.lock().unwrap();
        if state
            .source
            .as_ref()
            .is_none_or(|source| source.generation != generation)
        {
            return Err(CaptureError::SourceLost);
        }
        if Instant::now() >= end || state.demand.is_some() {
            return Err(CaptureError::Timeout);
        }
        state.demand = Some(Arc::clone(&demand));
        loop {
            drop(state);
            let permitted = demand.is_permitted();
            state = self.shared.state.lock().unwrap();
            if state
                .source
                .as_ref()
                .is_none_or(|source| source.generation != generation)
            {
                return Err(CaptureError::SourceLost);
            }
            if state
                .demand
                .as_ref()
                .is_none_or(|current| !Arc::ptr_eq(current, &demand))
            {
                return Err(CaptureError::Timeout);
            }
            let now = Instant::now();
            if !permitted || now >= end {
                state.demand = None;
                state.frame = None;
                return Err(if permitted {
                    CaptureError::Timeout
                } else {
                    scan_cancelled()
                });
            }
            if let Some(frame) = state.frame.take() {
                state.demand = None;
                drop(state);
                return if demand.is_permitted() {
                    Ok(frame)
                } else {
                    Err(scan_cancelled())
                };
            }
            let wait = if demand.permitted.is_some() {
                (end - now).min(Duration::from_millis(20))
            } else {
                end - now
            };
            state = self.shared.changed.wait_timeout(state, wait).unwrap().0;
        }
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}
type PortalSession = ashpd::desktop::Session<Screencast>;
type Negotiated = (
    Arc<PortalSession>,
    std::os::fd::OwnedFd,
    crate::stream::Target,
    AbortOnDrop,
);
pub(super) async fn negotiate(
    portal: Screencast,
    flag: Arc<AtomicBool>,
    on_closed: Arc<dyn Fn() + Send + Sync>,
) -> Result<Negotiated, CaptureError> {
    let fail = || CaptureError::Backend("Desktop screen capture portal is unavailable".into());
    let create = tokio::time::timeout(
        Duration::from_secs(5),
        portal.create_session(Default::default()),
    );
    let session = Arc::new(tokio::select! {
        result = create => result.map_err(|_| CaptureError::Timeout)?.map_err(|_| fail())?,
        _ = cancellation(&flag) => return Err(CaptureError::SourceLost),
    });
    let closed_session = Arc::clone(&session);
    let closed_flag = Arc::clone(&flag);
    let (subscribed_tx, subscribed_rx) = tokio::sync::oneshot::channel();
    let closed = AbortOnDrop(tokio::spawn(async move {
        match closed_session.receive_closed().await {
            Ok(mut signals) => {
                let _ = subscribed_tx.send(true);
                if signals.next().await.is_some() {
                    closed_flag.store(true, Ordering::Release);
                    on_closed();
                }
            }
            Err(_) => {
                let _ = subscribed_tx.send(false);
                closed_flag.store(true, Ordering::Release);
                on_closed();
            }
        }
    }));
    let subscribed = tokio::select! {
        result = tokio::time::timeout(Duration::from_secs(5), subscribed_rx) => result.ok().and_then(Result::ok).unwrap_or(false),
        _ = cancellation(&flag) => false,
    };
    if !subscribed {
        drop(closed);
        let _ = tokio::time::timeout(Duration::from_secs(1), session.close()).await;
        return if flag.load(Ordering::Acquire) {
            Err(CaptureError::SourceLost)
        } else {
            Err(fail())
        };
    }
    let work = async {
        let options = SelectSourcesOptions::default()
            .set_sources(SourceType::WINDOW)
            .set_multiple(false)
            .set_cursor_mode(CursorMode::HIDDEN)
            .set_persist_mode(PersistMode::DoNot);
        tokio::time::timeout(
            Duration::from_secs(5),
            portal.select_sources(&session, options),
        )
        .await
        .map_err(|_| CaptureError::Timeout)?
        .map_err(|_| fail())?
        .response()
        .map_err(|_| fail())?;
        let started = portal
            .start(&session, None, Default::default())
            .await
            .map_err(|_| fail())?
            .response()
            .map_err(|_| {
                CaptureError::PermissionDenied("window selection was cancelled or refused")
            })?;
        if started.streams().len() != 1 {
            return Err(fail());
        }
        let stream = &started.streams()[0];
        if stream
            .source_type()
            .is_some_and(|t| t != SourceType::WINDOW)
        {
            return Err(fail());
        }
        let target = crate::stream::Target {
            id: stream.pipe_wire_node_id(),
            serial: stream.pipewire_serial(),
            window: stream.source_type() == Some(SourceType::WINDOW),
        };
        let fd = tokio::time::timeout(
            Duration::from_secs(5),
            portal.open_pipe_wire_remote(&session, Default::default()),
        )
        .await
        .map_err(|_| CaptureError::Timeout)?
        .map_err(|_| fail())?;
        Ok((fd, target))
    };
    let result = tokio::select! { result = tokio::time::timeout(Duration::from_secs(60), work) => result.unwrap_or(Err(CaptureError::Timeout)), _ = cancellation(&flag) => Err(CaptureError::SourceLost) };
    match result {
        Ok((fd, target)) => Ok((session, fd, target, closed)),
        Err(e) => {
            drop(closed);
            let _ = tokio::time::timeout(Duration::from_secs(1), session.close()).await;
            Err(e)
        }
    }
}

fn run(
    shared: Arc<Shared>,
    flag: Arc<AtomicBool>,
    generation: u64,
    identity: mpsc::Sender<Result<Source, CaptureError>>,
    decision: mpsc::Receiver<bool>,
) -> Result<(), CaptureError> {
    let rt = runtime()?;
    let connection = rt.block_on(async {
        tokio::select! {
            result = tokio::time::timeout(Duration::from_secs(5), zbus::Connection::session()) => result.map_err(|_| CaptureError::Timeout)?.map_err(|_| CaptureError::Backend("Desktop screen capture portal is unavailable".into())),
            _ = cancellation(&flag) => Err(CaptureError::SourceLost),
        }
    })?;
    let portal = rt.block_on(async {
        tokio::select! {
            result = tokio::time::timeout(Duration::from_secs(5), Screencast::with_connection(connection.clone())) => result.map_err(|_| CaptureError::Timeout)?.map_err(|_| CaptureError::Backend("Desktop screen capture portal is unavailable".into())),
            _ = cancellation(&flag) => Err(CaptureError::SourceLost),
        }
    });
    let portal = match portal {
        Ok(portal) => portal,
        Err(e) => {
            let _ = rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(1), connection.close()).await
            });
            return Err(e);
        }
    };
    let closed_shared = Arc::clone(&shared);
    let on_closed = Arc::new(move || {
        retire(
            &closed_shared,
            generation,
            "Window sharing ended; authorize it again in Settings",
        )
    });
    let negotiated = rt.block_on(negotiate(portal, Arc::clone(&flag), on_closed));
    let (session, fd, target, closed) = match negotiated {
        Ok(value) => value,
        Err(e) => {
            let _ = rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(1), connection.close()).await
            });
            return Err(e);
        }
    };
    let shared_frames = Arc::clone(&shared);
    let frame_cancelled = Arc::clone(&flag);
    let frame = move |received_at, copy: &dyn Fn() -> Option<Pixels>| {
        shared_frames.receive_frame(generation, received_at, &|| {
            if frame_cancelled.load(Ordering::Acquire) {
                return None;
            }
            copy()
        });
    };
    let change_shared = Arc::clone(&shared);
    let changed = Arc::new(move |lost| {
        if lost {
            retire(
                &change_shared,
                generation,
                "Window sharing ended; authorize it again in Settings",
            );
        } else {
            let mut s = change_shared.state.lock().unwrap();
            if s.generation == generation {
                s.frame = None;
                s.demand = None;
                change_shared.changed.notify_all();
            }
        }
    });
    let result = crate::stream::run(
        fd, target, generation, &flag, identity, decision, frame, changed,
    );
    retire(
        &shared,
        generation,
        result
            .as_ref()
            .err()
            .map(error_status)
            .unwrap_or("Window sharing ended; authorize it again in Settings"),
    );
    drop(closed);
    let _ =
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(1), session.close()).await });
    let _ = rt
        .block_on(async { tokio::time::timeout(Duration::from_secs(1), connection.close()).await });
    result
}
#[cfg(test)]
impl Service {
    pub(super) fn set_test_source(&self, source: Source) {
        let mut state = self.shared.state.lock().unwrap();
        state.generation = source.generation;
        state.active = true;
        state.source = Some(source);
    }

    pub(super) fn receive_test_frame(
        &self,
        generation: u64,
        received_at: Instant,
        copy: &dyn Fn() -> Option<Pixels>,
    ) {
        self.shared.receive_frame(generation, received_at, copy);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn activate(service: &Service, generation: u64) {
        service.set_test_source(Source {
            generation,
            media_name: None,
            node_id: 1,
            window: true,
        });
    }

    fn sample_frame(sequence: u64) -> Pixels {
        Pixels {
            size: BufferSize::new(1, 1),
            layout: PixelLayout::Xrgb8888,
            stride: 4,
            data: Arc::from([1_u8, 2, 3, 4]),
            sequence,
            captured_at: Instant::now(),
        }
    }

    fn wait_for_demand(service: &Service) -> Arc<Demand> {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(demand) = &service.shared.state.lock().unwrap().demand {
                return Arc::clone(demand);
            }
            assert!(Instant::now() < deadline, "frame request did not start");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn on_demand_only_copies_a_fresh_frame_and_consumes_it() {
        let service = Arc::new(Service::on_demand());
        activate(&service, 1);
        let unsolicited = || panic!("unsolicited frame copy");
        service
            .shared
            .receive_frame(1, Instant::now(), &unsolicited);
        assert!(matches!(
            service.frame(1, Duration::ZERO),
            Err(CaptureError::Timeout)
        ));
        let received_before_request = Instant::now();
        let reader = Arc::clone(&service);
        let read = thread::spawn(move || reader.frame(1, Duration::from_secs(3)));
        wait_for_demand(&service);
        assert!(matches!(
            service.frame(1, Duration::from_secs(1)),
            Err(CaptureError::Timeout)
        ));
        service
            .shared
            .receive_frame(1, received_before_request, &unsolicited);
        service
            .shared
            .receive_frame(1, Instant::now(), &|| Some(sample_frame(3)));
        service
            .shared
            .receive_frame(1, Instant::now(), &unsolicited);
        assert_eq!(read.join().unwrap().unwrap().sequence, 3);
        let state = service.shared.state.lock().unwrap();
        assert!(state.frame.is_none());
        assert!(state.demand.is_none());
    }

    #[test]
    fn revoked_guard_blocks_a_copy_and_cancels_the_waiter() {
        let service = Arc::new(Service::on_demand());
        activate(&service, 1);
        let permitted = Arc::new(AtomicBool::new(true));
        let reader = Arc::clone(&service);
        let reader_permitted = Arc::clone(&permitted);
        let (result_tx, result_rx) = mpsc::channel();
        let read = thread::spawn(move || {
            let result = reader.frame_guarded(
                1,
                Duration::from_secs(5),
                Arc::new(move || reader_permitted.load(Ordering::Acquire)),
            );
            result_tx.send(result).unwrap();
        });
        wait_for_demand(&service);
        permitted.store(false, Ordering::Release);
        service
            .shared
            .receive_frame(1, Instant::now(), &|| panic!("revoked frame copy"));
        assert!(matches!(
            result_rx.recv_timeout(Duration::from_secs(60)).unwrap(),
            Err(CaptureError::PermissionDenied(_))
        ));
        read.join().unwrap();
        let state = service.shared.state.lock().unwrap();
        assert!(state.demand.is_none());
        assert!(state.frame.is_none());
    }

    #[test]
    fn revoking_during_copy_discards_the_pixels() {
        let service = Arc::new(Service::on_demand());
        activate(&service, 1);
        let permitted = Arc::new(AtomicBool::new(true));
        let reader_permitted = Arc::clone(&permitted);
        let reader = Arc::clone(&service);
        let read = thread::spawn(move || {
            reader.frame_guarded(
                1,
                Duration::from_secs(3),
                Arc::new(move || reader_permitted.load(Ordering::Acquire)),
            )
        });
        wait_for_demand(&service);
        service.shared.receive_frame(1, Instant::now(), &|| {
            permitted.store(false, Ordering::Release);
            Some(sample_frame(1))
        });
        assert!(matches!(
            read.join().unwrap(),
            Err(CaptureError::PermissionDenied(_))
        ));
        let state = service.shared.state.lock().unwrap();
        assert!(state.demand.is_none());
        assert!(state.frame.is_none());
    }

    #[test]
    fn in_flight_copy_cannot_complete_a_later_demand() {
        for generation in [1, 2] {
            let service = Arc::new(Service::on_demand());
            activate(&service, 1);
            let reader = Arc::clone(&service);
            let read = thread::spawn(move || reader.frame(1, Duration::from_millis(250)));
            wait_for_demand(&service);
            let worker = Arc::clone(&service);
            let (started_tx, started_rx) = mpsc::channel();
            let (copied_tx, copied_rx) = mpsc::channel();
            let copy = thread::spawn(move || {
                worker.shared.receive_frame(1, Instant::now(), &|| {
                    started_tx.send(()).unwrap();
                    copied_rx.recv_timeout(Duration::from_secs(60)).unwrap();
                    Some(sample_frame(1))
                });
            });
            started_rx.recv_timeout(Duration::from_secs(60)).unwrap();
            if generation == 2 {
                service.stop();
                assert!(matches!(
                    read.join().unwrap(),
                    Err(CaptureError::SourceLost)
                ));
                activate(&service, 2);
            } else {
                assert!(matches!(read.join().unwrap(), Err(CaptureError::Timeout)));
            }
            let reader = Arc::clone(&service);
            let read = thread::spawn(move || reader.frame(generation, Duration::from_secs(3)));
            wait_for_demand(&service);
            copied_tx.send(()).unwrap();
            copy.join().unwrap();
            service
                .shared
                .receive_frame(generation, Instant::now(), &|| Some(sample_frame(2)));
            assert_eq!(read.join().unwrap().unwrap().sequence, 2);
        }
    }

    #[test]
    fn service_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Service>();
    }

    #[test]
    fn stop_discards_frame_and_wakes_waiters() {
        let service = Arc::new(Service::default());
        {
            let mut s = service.shared.state.lock().unwrap();
            s.generation = 1;
            s.active = true;
            s.source = Some(Source {
                generation: 1,
                media_name: None,
                node_id: 1,
                window: true,
            });
        }
        assert!(service.is_active(1));
        assert!(!service.is_active(2));
        let reader = Arc::clone(&service);
        let wait = thread::spawn(move || reader.frame(1, Duration::from_secs(3)));
        service.stop();
        assert!(matches!(
            wait.join().unwrap(),
            Err(CaptureError::SourceLost)
        ));
        assert!(service.snapshot().is_none());
        assert!(!service.is_active(1));
        service.stop();
    }

    #[test]
    fn old_generation_cannot_read_new_session_frame() {
        let service = Service::default();
        {
            let mut s = service.shared.state.lock().unwrap();
            s.generation = 2;
            s.active = true;
            s.source = Some(Source {
                generation: 2,
                media_name: None,
                node_id: 1,
                window: true,
            });
            s.frame = Some(Pixels {
                size: BufferSize::new(1, 1),
                layout: PixelLayout::Xrgb8888,
                stride: 4,
                data: Arc::from([1_u8, 2, 3, 4]),
                sequence: 1,
                captured_at: Instant::now(),
            });
        }
        assert!(matches!(
            service.frame(1, Duration::ZERO),
            Err(CaptureError::SourceLost)
        ));
        assert_eq!(
            service.frame(2, Duration::ZERO).unwrap().data.as_ref(),
            &[1, 2, 3, 4]
        );
        service.stop();
        assert!(matches!(
            service.frame(2, Duration::ZERO),
            Err(CaptureError::SourceLost)
        ));
    }
}
