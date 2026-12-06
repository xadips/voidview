//! Hyprland event-socket (`.socket2.sock`) + periodic `j/clients`/`j/monitors` tracker.

use std::io::{self, ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use capture_wayland::HyprlandIpc;
use overlay::Wake;

use crate::hypr::{TrackTarget, TrackedWindow, TrackerError, TrackerEvent, resolve_tracked_window};

/// Maximum length accepted for a single event line on `.socket2.sock`.
pub const MAX_EVENT_LINE_BYTES: usize = 16 * 1024;
/// Maximum buffered unread bytes from `.socket2.sock`.
const MAX_EVENT_BUF_BYTES: usize = 64 * 1024;
/// Consecutive IPC refresh failures before clearing stale state and emitting `Gone`.
const MAX_CONSECUTIVE_IPC_FAILURES: u32 = 3;

/// Configuration for [`HyprlandTracker`].
#[derive(Clone, Debug)]
pub struct TrackerOptions {
    /// Fallback `j/clients` + `j/monitors` re-query interval (runs both when connected to
    /// `.socket2.sock` and while disconnected).
    pub poll_interval: Duration,
    /// Initial delay before reconnecting `.socket2.sock` after a disconnect.
    pub reconnect_initial: Duration,
    /// Maximum backoff delay between `.socket2.sock` reconnect attempts.
    pub reconnect_max: Duration,
    /// Budget per `j/clients` or `j/monitors` IPC call.
    pub ipc_timeout: Duration,
    /// Read timeout on `.socket2.sock` so stop/poll checks stay responsive.
    pub read_timeout: Duration,
}

impl Default for TrackerOptions {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_millis(750),
            reconnect_initial: Duration::from_millis(200),
            reconnect_max: Duration::from_secs(5),
            ipc_timeout: Duration::from_secs(2),
            read_timeout: Duration::from_millis(150),
        }
    }
}

/// Derives the `.socket2.sock` path sitting beside an IPC `.socket.sock`.
pub fn event_socket_for_ipc(ipc: &HyprlandIpc) -> PathBuf {
    let sock = ipc.socket();
    sock.parent().map_or_else(
        || PathBuf::from(".socket2.sock"),
        |d| d.join(".socket2.sock"),
    )
}

/// Whether a Hyprland `.socket2.sock` event name can change window placement, workspace visibility,
/// monitor geometry/scale, or config rules.
pub fn is_placement_event(name: &str) -> bool {
    matches!(
        name,
        "openwindow"
            | "closewindow"
            | "fullscreen"
            | "changefloatingmode"
            | "pin"
            | "windowtitle"
            | "windowtitlev2"
            | "workspace"
            | "workspacev2"
            | "createworkspace"
            | "createworkspacev2"
            | "destroyworkspace"
            | "destroyworkspacev2"
            | "moveworkspace"
            | "moveworkspacev2"
            | "renameworkspace"
            | "activespecial"
            | "activespecialv2"
            | "focusedmon"
            | "focusedmonv2"
            | "movewindow"
            | "movewindowv2"
            | "monitoradded"
            | "monitoraddedv2"
            | "monitorremoved"
            | "monitorremovedv2"
            | "configreloaded"
    )
}

/// Tracks a game window through Hyprland's event socket and `j/clients`/`j/monitors` IPC.
pub struct HyprlandTracker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    rx: Receiver<TrackerEvent>,
    latest: Arc<Mutex<Option<TrackedWindow>>>,
    connected_events: Arc<AtomicBool>,
}

impl HyprlandTracker {
    /// Starts tracking `target` on `ipc` using the sibling `.socket2.sock`.
    pub fn start(
        ipc: HyprlandIpc,
        target: TrackTarget,
        options: TrackerOptions,
        waker: Option<Arc<dyn Wake>>,
    ) -> io::Result<Self> {
        let event_socket = event_socket_for_ipc(&ipc);
        Self::start_with_event_socket(ipc, event_socket, target, options, waker)
    }

    /// Starts tracking `target` with an explicit event socket path.
    pub fn start_with_event_socket(
        ipc: HyprlandIpc,
        event_socket: PathBuf,
        target: TrackTarget,
        options: TrackerOptions,
        waker: Option<Arc<dyn Wake>>,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let latest = Arc::new(Mutex::new(None));
        let connected_events = Arc::new(AtomicBool::new(false));
        let (stop2, latest2, conn2) = (stop.clone(), latest.clone(), connected_events.clone());
        let state = TrackerState {
            ipc,
            target,
            options,
            waker,
            tx,
            latest: latest2,
            emitted: None,
            consecutive_failures: 0,
        };
        let thread = std::thread::Builder::new()
            .name("placement-hypr".into())
            .spawn(move || run_tracker(event_socket, stop2, conn2, state))?;
        Ok(Self {
            stop,
            thread: Some(thread),
            rx,
            latest,
            connected_events,
        })
    }

    pub fn receiver(&self) -> &Receiver<TrackerEvent> {
        &self.rx
    }

    /// Drains all pending [`TrackerEvent`]s, oldest first.
    pub fn drain_events(&self) -> Vec<TrackerEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            out.push(ev);
        }
        out
    }

    /// Most recent resolved window state, if any.
    pub fn current(&self) -> Option<TrackedWindow> {
        self.latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Whether the tracker is currently connected to `.socket2.sock`.
    pub fn event_socket_connected(&self) -> bool {
        self.connected_events.load(Ordering::Acquire)
    }

    /// Stops the background thread and waits for it to exit.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for HyprlandTracker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_tracker(
    event_socket: PathBuf,
    stop: Arc<AtomicBool>,
    connected_events: Arc<AtomicBool>,
    mut state: TrackerState,
) {
    state.refresh();

    let mut backoff = state
        .options
        .reconnect_initial
        .max(Duration::from_millis(1));
    let mut next_reconnect = Instant::now();
    let mut next_poll = Instant::now() + state.options.poll_interval;

    while !stop.load(Ordering::SeqCst) {
        let now = Instant::now();
        if now >= next_reconnect {
            match connect_event_stream(&event_socket, state.options.read_timeout, &stop) {
                Ok(stream) => {
                    connected_events.store(true, Ordering::Release);
                    backoff = state
                        .options
                        .reconnect_initial
                        .max(Duration::from_millis(1));
                    // Reconcile once on connect in case events arrived during the gap.
                    state.refresh();
                    next_poll = Instant::now() + state.options.poll_interval;
                    pump_event_stream(stream, &stop, &mut state, &mut next_poll);
                    connected_events.store(false, Ordering::Release);
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    next_reconnect = Instant::now() + backoff;
                    backoff = (backoff * 2).min(state.options.reconnect_max.max(backoff));
                    continue;
                }
                Err(e) => {
                    tracing::debug!(error = %e, "hyprland event socket unavailable; polling");
                    next_reconnect = now + backoff;
                    backoff = (backoff * 2).min(state.options.reconnect_max.max(backoff));
                }
            }
        }

        if Instant::now() >= next_poll {
            state.refresh();
            next_poll = Instant::now() + state.options.poll_interval;
        }

        let until_poll = next_poll.saturating_duration_since(Instant::now());
        let until_reconnect = next_reconnect.saturating_duration_since(Instant::now());
        let wait = until_poll
            .min(until_reconnect)
            .min(state.options.read_timeout.max(Duration::from_millis(5)));
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }
}

struct TrackerState {
    ipc: HyprlandIpc,
    target: TrackTarget,
    options: TrackerOptions,
    waker: Option<Arc<dyn Wake>>,
    tx: Sender<TrackerEvent>,
    latest: Arc<Mutex<Option<TrackedWindow>>>,
    /// `None` before the first poll, `Some(None)` when `Gone`, `Some(Some(w))` when `Tracked`.
    emitted: Option<Option<TrackedWindow>>,
    consecutive_failures: u32,
}

impl TrackerState {
    fn publish(&mut self, next: Option<TrackedWindow>) {
        if self.emitted.as_ref() != Some(&next) {
            let event = match &next {
                Some(w) => TrackerEvent::Tracked(w.clone()),
                None => TrackerEvent::Gone,
            };
            // Hold `latest` across `tx.send` so a caller reading `current()` after seeing or
            // draining the channel never observes `latest` ahead of `rx`.
            let mut guard = self.latest.lock().unwrap_or_else(|e| e.into_inner());
            let sent = self.tx.send(event).is_ok();
            *guard = next.clone();
            drop(guard);
            self.emitted = Some(next);
            if sent && let Some(waker) = &self.waker {
                waker.wake();
            }
        }
    }

    fn refresh(&mut self) {
        match query_state(&self.ipc, &self.target, self.options.ipc_timeout) {
            Ok(next) => {
                self.consecutive_failures = 0;
                self.publish(next);
            }
            Err(e) => {
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                tracing::debug!(
                    error = %e,
                    failures = self.consecutive_failures,
                    "hyprland IPC refresh failed"
                );
                if self.consecutive_failures >= MAX_CONSECUTIVE_IPC_FAILURES {
                    self.publish(None);
                }
            }
        }
    }
}

fn query_state(
    ipc: &HyprlandIpc,
    target: &TrackTarget,
    timeout: Duration,
) -> Result<Option<TrackedWindow>, TrackerError> {
    let windows = ipc
        .clients_until(Instant::now() + timeout)
        .map_err(|e| TrackerError::Ipc(e.to_string()))?;
    let monitors = ipc
        .monitors_until(Instant::now() + timeout)
        .map_err(|e| TrackerError::Ipc(e.to_string()))?;
    resolve_tracked_window(target, &windows, &monitors)
}

fn connect_event_stream(
    path: &Path,
    read_timeout: Duration,
    stop: &AtomicBool,
) -> std::io::Result<UnixStream> {
    let stream = capture_wayland::wl_util::connect_unix_until(
        path,
        Instant::now() + read_timeout.max(Duration::from_millis(5)),
        || stop.load(Ordering::SeqCst),
    )?;
    stream.set_read_timeout(Some(read_timeout.max(Duration::from_millis(5))))?;
    Ok(stream)
}

fn pump_event_stream(
    mut stream: UnixStream,
    stop: &AtomicBool,
    state: &mut TrackerState,
    next_poll: &mut Instant,
) {
    let mut reader = BoundedLines::new();
    let mut chunk = [0u8; 4096];
    while !stop.load(Ordering::SeqCst) {
        match stream.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => {
                let mut should_refresh = false;
                for line in reader.push(&chunk[..n]) {
                    if let Some((name, _)) = line.split_once(">>")
                        && is_placement_event(name)
                    {
                        should_refresh = true;
                    }
                }
                if should_refresh {
                    state.refresh();
                    *next_poll = Instant::now() + state.options.poll_interval;
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if Instant::now() >= *next_poll {
                    state.refresh();
                    *next_poll = Instant::now() + state.options.poll_interval;
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => {
                tracing::debug!(error = %e, "hyprland event stream read failed");
                return;
            }
        }
    }
}

/// Bounded newline splitter for `.socket2.sock`: lines exceeding [`MAX_EVENT_LINE_BYTES`] are
/// discarded up to the next `\n` without unbounded allocation.
struct BoundedLines {
    buf: Vec<u8>,
    discarding: bool,
}

impl BoundedLines {
    fn new() -> Self {
        Self {
            buf: Vec::new(),
            discarding: false,
        }
    }

    fn push(&mut self, data: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        let mut slice = data;
        while !slice.is_empty() {
            if self.discarding {
                if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
                    self.discarding = false;
                    slice = &slice[pos + 1..];
                } else {
                    break;
                }
                continue;
            }
            if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
                let take = &slice[..pos];
                if self.buf.len() + take.len() <= MAX_EVENT_LINE_BYTES {
                    self.buf.extend_from_slice(take);
                    let line = String::from_utf8_lossy(&self.buf).into_owned();
                    out.push(line);
                }
                self.buf.clear();
                slice = &slice[pos + 1..];
            } else {
                if self.buf.len() + slice.len() > MAX_EVENT_LINE_BYTES
                    || self.buf.len() + slice.len() > MAX_EVENT_BUF_BYTES
                {
                    self.buf.clear();
                    self.discarding = true;
                } else {
                    self.buf.extend_from_slice(slice);
                }
                break;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poisoned_latest_state_is_recovered() {
        let latest = Arc::new(Mutex::new(None));
        let poisoned = Arc::clone(&latest);
        let _ = std::thread::spawn(move || {
            let _guard = poisoned.lock().unwrap();
            panic!("poison test mutex");
        })
        .join();
        let (tx, rx) = mpsc::channel();
        let mut state = TrackerState {
            ipc: HyprlandIpc::at("/nonexistent/test.sock"),
            target: TrackTarget::Criteria(crate::hypr::GameMatch::default()),
            options: TrackerOptions::default(),
            waker: None,
            tx,
            latest: Arc::clone(&latest),
            emitted: None,
            consecutive_failures: 0,
        };
        state.publish(None);
        assert_eq!(rx.try_recv().unwrap(), TrackerEvent::Gone);
        let tracker = HyprlandTracker {
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
            rx,
            latest,
            connected_events: Arc::new(AtomicBool::new(false)),
        };
        assert!(tracker.current().is_none());
    }

    #[test]
    fn event_socket_sits_next_to_ipc_socket() {
        let ipc = HyprlandIpc::at("/run/user/1000/hypr/sig/.socket.sock");
        assert_eq!(
            event_socket_for_ipc(&ipc),
            PathBuf::from("/run/user/1000/hypr/sig/.socket2.sock")
        );
    }

    #[test]
    fn placement_events_cover_window_workspace_monitor_and_config() {
        for ev in [
            "openwindow",
            "closewindow",
            "fullscreen",
            "changefloatingmode",
            "workspace",
            "workspacev2",
            "movewindow",
            "movewindowv2",
            "moveworkspace",
            "moveworkspacev2",
            "focusedmon",
            "focusedmonv2",
            "activespecial",
            "activespecialv2",
            "monitoradded",
            "monitoraddedv2",
            "monitorremoved",
            "monitorremovedv2",
            "configreloaded",
        ] {
            assert!(is_placement_event(ev), "{ev} should trigger refresh");
        }
        assert!(!is_placement_event("urgent"));
        assert!(!is_placement_event("activelayout"));
        assert!(!is_placement_event("minimized"));
    }

    #[test]
    fn bounded_lines_drops_oversized_lines_and_recovers() {
        let mut lines = BoundedLines::new();
        let huge = vec![b'x'; MAX_EVENT_LINE_BYTES + 1024];
        assert!(lines.push(&huge).is_empty());
        assert!(lines.push(b"still-too-long\n").is_empty());
        assert_eq!(lines.push(b"openwindow>>1\n"), vec!["openwindow>>1"]);
    }
}
