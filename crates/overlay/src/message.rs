//! Messages between the runtime and the overlay thread.
//!
//! The runtime sends [`OverlayCommand`]s through an [`OverlaySender`]; the overlay thread wakes
//! (its surface's waker is normally the [`Wake`] given to [`channel`]), drains the commands in
//! order and reports [`OverlayEvent`]s back through whatever channel the host provides. The queue
//! here is a plain ordered list: coalescing (for example dropping stale scroll offsets) is the
//! state machine's job, not this crate's.

use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use thiserror::Error;

use crate::placement::Placement;
use crate::view::{KioskView, RewardView};

/// Which overlay content is meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContentKind {
    Reward,
    Kiosk,
}

/// What to show. The views are shared, so sending one never copies it.
#[derive(Clone, Debug, PartialEq)]
pub enum OverlayContent {
    Reward(Arc<RewardView>),
    Kiosk(Arc<KioskView>),
}

impl OverlayContent {
    pub fn kind(&self) -> ContentKind {
        match self {
            Self::Reward(_) => ContentKind::Reward,
            Self::Kiosk(_) => ContentKind::Kiosk,
        }
    }
}

/// Why content was hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HideReason {
    /// The display time ran out.
    Timeout,
    Dismissed,
    /// The game window went away.
    GameLost,
    /// The reward or kiosk session ended.
    SessionEnded,
    /// The access mode was lowered so the overlay may no longer read the game.
    AccessRevoked,
    Shutdown,
}

/// A command from the runtime to the overlay thread.
#[derive(Clone, Debug, PartialEq)]
pub enum OverlayCommand {
    /// Show (or replace) content of that kind.
    Show(OverlayContent),
    /// How far the kiosk grid moved since the previous look, in design pixels; the overlay adds
    /// it to the view's `scroll_dy` so chips ride the scroll until the next settled view
    /// republishes the true offset. `dy: None` is an unreadable look:
    /// the overlay should fade the chips only after a short run of consecutive unreadable looks
    /// (three), so one noisy look cannot blink a good view.
    KioskScroll { session: u64, dy: Option<f32> },
    /// Hide content of that kind.
    Hide {
        kind: ContentKind,
        reason: HideReason,
    },
    /// The surface and game placement. `None` means the game window is unknown and nothing may be
    /// shown.
    Place(Option<Placement>),
    /// Stop the overlay thread.
    Shutdown,
}

/// A report from the overlay thread to its host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverlayEvent {
    Shown(ContentKind),
    Hidden {
        kind: ContentKind,
        reason: HideReason,
    },
    /// The surface was lost (closed or its output went away); the text says why.
    SurfaceLost(String),
    /// The overlay failed in a way it cannot recover from by itself.
    Failed(String),
}

/// A [`Wake`] that a surface can block on with a timeout.
#[derive(Default)]
pub struct WakeSignal {
    pending: Mutex<bool>,
    ready: Condvar,
}

impl Wake for WakeSignal {
    fn wake(&self) {
        *self.pending.lock().unwrap() = true;
        self.ready.notify_one();
    }
}

impl WakeSignal {
    /// Blocks until woken or `timeout` elapses; returns whether a wake was pending.
    pub fn wait(&self, timeout: Duration) -> bool {
        let pending = self.pending.lock().unwrap();
        let (mut pending, _) = self
            .ready
            .wait_timeout_while(pending, timeout, |p| !*p)
            .unwrap();
        let woke = *pending;
        *pending = false;
        woke
    }
}

/// Wakes the overlay thread's blocking wait from any thread.
pub trait Wake: Send + Sync {
    fn wake(&self);
}

/// The receiving side is gone (or every sender is, for [`OverlayReceiver::is_disconnected`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("the overlay channel is disconnected")]
pub struct Disconnected;

#[derive(Default)]
struct State {
    queue: Vec<OverlayCommand>,
    receiver_alive: bool,
    senders: usize,
}

struct Shared {
    state: Mutex<State>,
    wake: Arc<dyn Wake>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Creates the command channel. `wake` is called once after every successful send.
pub fn channel(wake: Arc<dyn Wake>) -> (OverlaySender, OverlayReceiver) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            queue: Vec::new(),
            receiver_alive: true,
            senders: 1,
        }),
        wake,
    });
    (
        OverlaySender {
            shared: Arc::clone(&shared),
        },
        OverlayReceiver { shared },
    )
}

/// The runtime's end: cheap to clone, usable from any thread.
pub struct OverlaySender {
    shared: Arc<Shared>,
}

impl OverlaySender {
    /// Queues `cmd` behind the commands already queued, then calls the waker once. Fails with
    /// [`Disconnected`] (and does not wake) once the receiver is dropped.
    pub fn send(&self, cmd: OverlayCommand) -> Result<(), Disconnected> {
        {
            let mut state = self.shared.lock();
            if !state.receiver_alive {
                return Err(Disconnected);
            }
            state.queue.push(cmd);
        }
        self.shared.wake.wake();
        Ok(())
    }
}

impl Clone for OverlaySender {
    fn clone(&self) -> Self {
        self.shared.lock().senders += 1;
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl Drop for OverlaySender {
    fn drop(&mut self) {
        self.shared.lock().senders -= 1;
    }
}

impl fmt::Debug for OverlaySender {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OverlaySender").finish_non_exhaustive()
    }
}

/// The overlay thread's end.
pub struct OverlayReceiver {
    shared: Arc<Shared>,
}

impl OverlayReceiver {
    /// Everything queued so far, oldest first, without blocking.
    pub fn drain(&self) -> Vec<OverlayCommand> {
        std::mem::take(&mut self.shared.lock().queue)
    }

    /// Every sender has been dropped: no further command can arrive (commands already queued are
    /// still returned by [`drain`](Self::drain)).
    pub fn is_disconnected(&self) -> bool {
        self.shared.lock().senders == 0
    }
}

impl Drop for OverlayReceiver {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.receiver_alive = false;
        state.queue.clear();
    }
}

impl fmt::Debug for OverlayReceiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OverlayReceiver").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::KioskMasteryStatus;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct CountingWake(AtomicUsize);

    impl Wake for CountingWake {
        fn wake(&self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn setup() -> (Arc<CountingWake>, OverlaySender, OverlayReceiver) {
        let wake = Arc::new(CountingWake::default());
        let (tx, rx) = channel(wake.clone());
        (wake, tx, rx)
    }

    fn kiosk() -> Arc<KioskView> {
        Arc::new(KioskView {
            grid: None,
            session: 1,
            epoch: 1,
            cells: vec![],
            basket: vec![],
            total_platinum: Some(0),
            scroll_dy: 0.0,
            mastery: KioskMasteryStatus::Off,
        })
    }

    #[test]
    fn order_is_kept() {
        let (_wake, tx, rx) = setup();
        let cmds = vec![
            OverlayCommand::Place(None),
            OverlayCommand::Show(OverlayContent::Kiosk(kiosk())),
            OverlayCommand::KioskScroll {
                session: 1,
                dy: Some(3.0),
            },
            OverlayCommand::KioskScroll {
                session: 1,
                dy: None,
            },
            OverlayCommand::Hide {
                kind: ContentKind::Kiosk,
                reason: HideReason::Timeout,
            },
            OverlayCommand::Shutdown,
        ];
        for c in &cmds {
            tx.send(c.clone()).unwrap();
        }
        assert_eq!(rx.drain(), cmds);
        assert!(rx.drain().is_empty());
    }

    #[test]
    fn one_wake_per_send() {
        let (wake, tx, rx) = setup();
        assert_eq!(wake.0.load(Ordering::SeqCst), 0);
        tx.send(OverlayCommand::Place(None)).unwrap();
        assert_eq!(wake.0.load(Ordering::SeqCst), 1);
        tx.clone().send(OverlayCommand::Shutdown).unwrap();
        assert_eq!(wake.0.load(Ordering::SeqCst), 2);
        rx.drain();
        assert_eq!(wake.0.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn send_after_receiver_dropped_fails_without_waking() {
        let (wake, tx, rx) = setup();
        drop(rx);
        assert_eq!(tx.send(OverlayCommand::Shutdown), Err(Disconnected));
        assert_eq!(wake.0.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn receiver_sees_all_senders_gone() {
        let (_wake, tx, rx) = setup();
        let tx2 = tx.clone();
        assert!(!rx.is_disconnected());
        drop(tx);
        assert!(!rx.is_disconnected());
        tx2.send(OverlayCommand::Shutdown).unwrap();
        drop(tx2);
        assert!(rx.is_disconnected());
        // Queued commands survive the senders.
        assert_eq!(rx.drain(), vec![OverlayCommand::Shutdown]);
    }

    #[test]
    fn content_kind() {
        assert_eq!(OverlayContent::Kiosk(kiosk()).kind(), ContentKind::Kiosk);
    }

    #[test]
    fn send_and_sync_assertions() {
        fn send<T: Send>() {}
        fn sync<T: Sync>() {}
        send::<OverlaySender>();
        sync::<OverlaySender>();
        send::<OverlayReceiver>();
        sync::<OverlayReceiver>();
        send::<OverlayCommand>();
        send::<OverlayEvent>();
        sync::<OverlayCommand>();
        send::<Arc<dyn Wake>>();
    }

    #[test]
    fn senders_work_from_other_threads() {
        let (wake, tx, rx) = setup();
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let tx = tx.clone();
                std::thread::spawn(move || {
                    for _ in 0..10 {
                        tx.send(OverlayCommand::Place(None)).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(rx.drain().len(), 40);
        assert_eq!(wake.0.load(Ordering::SeqCst), 40);
    }
}
