//! Published slices, their epochs, the intent outcome log, and subscriptions.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use crate::access::SetupSlice;
use crate::arbitrations::ArbitrationSlice;
use crate::collection::CollectionSlice;
use crate::data::DataSlice;
use crate::intent::{IntentId, Outcome};
use crate::kiosk_poller::KioskSlice;
use crate::market::{MarketSlice, TradeSales};
use crate::model::HealthSlice;
use crate::overlay::{
    OverlayScanRequest, OverlayScanResult, RelicPickerCue, RivenChatCue, RivenCycleCue, WhisperCue,
};
use crate::reward_session::RewardSlice;
use crate::rivens::RivensSlice;
use crate::selling::SellingSlice;
use crate::slices::MasterySlice;
use crate::worldstate::WorldstateSlice;

/// Outcomes kept for subscribers that have not read them yet.
const OUTCOME_LOG: usize = 256;

/// How many times a slice has been published. `Epoch::NEVER` until the first publish.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Epoch(u64);

impl Epoch {
    pub const NEVER: Self = Self(0);

    pub const fn get(self) -> u64 {
        self.0
    }
}

// Each row defines the public ID, field and slice type together. The order is the epoch order.
macro_rules! define_slices {
    ($( $variant:ident => $field:ident: $slice:ty, )+) => {
        const SLICE_COUNT: usize = <[()]>::len(&[$(define_slices!(@count $variant)),+]);

        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub enum SliceId { $( $variant, )+ }

        impl SliceId {
            pub const ALL: [Self; SLICE_COUNT] = [ $( Self::$variant, )+ ];

            const fn index(self) -> usize { self as usize }
        }

        #[derive(Clone, Debug, Default)]
        pub struct Slices { $( pub $field: Arc<$slice>, )+ }

        impl Slices {
            /// Apply all published slice values in a change notification.
            pub fn apply(&mut self, changes: &Changes) {
                $( if let Some(value) = &changes.$field { self.$field = Arc::clone(value); } )+
            }
        }

        #[derive(Clone, Debug)]
        pub enum SliceUpdate { $( $variant(Arc<$slice>), )+ }

        impl SliceUpdate {
            pub fn id(&self) -> SliceId {
                match self { $( Self::$variant(_) => SliceId::$variant, )+ }
            }

            fn apply(self, slices: &mut Slices) {
                match self { $( Self::$variant(value) => slices.$field = value, )+ }
            }
        }

        /// What changed since the subscriber's previous changes call.
        #[derive(Clone, Debug, Default)]
        pub struct Changes {
            $( pub $field: Option<Arc<$slice>>, )+
            /// Intent outcomes in the order the core recorded them.
            pub outcomes: Vec<(IntentId, Outcome)>,
            /// Outcomes that fell out of the bounded log before this subscriber read them.
            pub outcomes_missed: u64,
            /// Epochs captured under the same lock as the slices.
            epochs: [Epoch; SLICE_COUNT],
        }

        impl Changes {
            fn from_slices(slices: &Slices, epochs: [Epoch; SLICE_COUNT], previous: [Epoch; SLICE_COUNT]) -> Self {
                Self {
                    $( $field: (epochs[SliceId::$variant.index()] > previous[SliceId::$variant.index()])
                        .then(|| Arc::clone(&slices.$field)), )+
                    epochs,
                    ..Self::default()
                }
            }

            pub fn changed(&self) -> Vec<SliceId> {
                let mut changed = Vec::new();
                $( if self.$field.is_some() { changed.push(SliceId::$variant); } )+
                changed
            }
        }
    };
    (@count $variant:ident) => { () };
}

define_slices! {
    Setup => setup: SetupSlice,
    Collection => collection: CollectionSlice,
    Mastery => mastery: MasterySlice,
    Reward => reward: RewardSlice,
    Kiosk => kiosk: KioskSlice,
    RivenCycle => riven_cycle: RivenCycleCue,
    RivenChat => riven_chat: RivenChatCue,
    Whisper => whisper: WhisperCue,
    OverlayScan => overlay_scan: OverlayScanRequest,
    OverlayScanStatus => overlay_scan_status: OverlayScanResult,
    Market => market: MarketSlice,
    TradeSales => trade_sales: TradeSales,
    Health => health: HealthSlice,
    Worldstate => worldstate: WorldstateSlice,
    Arbitrations => arbitrations: ArbitrationSlice,
    Rivens => rivens: RivensSlice,
    Selling => selling: SellingSlice,
    Data => data: DataSlice,
    RelicPicker => relic_picker: RelicPickerCue,
}

/// Every slice with its epoch, read atomically.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub slices: Slices,
    epochs: [Epoch; SLICE_COUNT],
}

impl Snapshot {
    pub fn epoch(&self, id: SliceId) -> Epoch {
        self.epochs[id.index()]
    }
}

impl Changes {
    /// The epoch of the slice as of this read.
    pub fn epoch(&self, id: SliceId) -> Epoch {
        self.epochs[id.index()]
    }

    pub fn is_empty(&self) -> bool {
        self.changed().is_empty() && self.outcomes.is_empty() && self.outcomes_missed == 0
    }
}

struct HubState {
    slices: Slices,
    epochs: [Epoch; SLICE_COUNT],
    outcomes: VecDeque<(u64, IntentId, Outcome)>,
    next_outcome: u64,
    active: std::collections::HashSet<IntentId>,
}

impl HubState {
    fn bump(&mut self, index: usize) {
        self.epochs[index] = Epoch(self.epochs[index].0 + 1);
    }
}

struct Subscriber {
    pending: AtomicBool,
    notify: Box<dyn Fn() + Send + Sync>,
}

impl Subscriber {
    /// Calls the consumer unless a wake-up is already pending. A panicking callback is contained.
    fn wake(&self) {
        if !self.pending.swap(true, Ordering::SeqCst) {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (self.notify)();
            }));
        }
    }
}

pub(crate) struct Hub {
    state: Mutex<HubState>,
    subscribers: Mutex<Vec<Weak<Subscriber>>>,
}

use platform::lock;

impl Hub {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(HubState {
                slices: Slices::default(),
                epochs: [Epoch::NEVER; SLICE_COUNT],
                outcomes: VecDeque::new(),
                next_outcome: 0,
                active: std::collections::HashSet::new(),
            }),
            subscribers: Mutex::new(Vec::new()),
        })
    }

    /// Publishes several slices as one change: subscribers see all of them or none.
    pub(crate) fn publish(&self, updates: impl IntoIterator<Item = SliceUpdate>) {
        let mut any = false;
        {
            let mut state = lock(&self.state);
            for update in updates {
                let index = update.id().index();
                state.bump(index);
                update.apply(&mut state.slices);
                any = true;
            }
        }
        if any {
            self.notify();
        }
    }

    // Check and publish under the same lock: a retiring worker cannot replace the outcome of a
    // newer request, even if it completes after the new host has already published its result.
    pub(crate) fn publish_overlay_scan_status(&self, result: OverlayScanResult) {
        let changed = {
            let mut state = lock(&self.state);
            let request = &state.slices.overlay_scan;
            if request.requested_at.is_none()
                || request.sequence != result.sequence
                || request.generation != result.generation
                || *state.slices.overlay_scan_status == result
            {
                false
            } else {
                let index = SliceId::OverlayScanStatus.index();
                state.bump(index);
                state.slices.overlay_scan_status = Arc::new(result);
                true
            }
        };
        if changed {
            self.notify();
        }
    }

    pub(crate) fn record(&self, id: IntentId, outcome: Outcome) {
        {
            let mut state = lock(&self.state);
            if outcome.is_final() {
                state.active.remove(&id);
            } else {
                state.active.insert(id);
            }
            let seq = state.next_outcome;
            state.next_outcome += 1;
            state.outcomes.push_back((seq, id, outcome));
            while state.outcomes.len() > OUTCOME_LOG {
                state.outcomes.pop_front();
            }
        }
        self.notify();
    }

    pub(crate) fn active_intents(&self) -> Vec<IntentId> {
        lock(&self.state).active.iter().copied().collect()
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        let state = lock(&self.state);
        Snapshot {
            slices: state.slices.clone(),
            epochs: state.epochs,
        }
    }

    /// Registers `notify` and calls it once, so the consumer pulls the current state through the
    /// same path as every later change.
    pub(crate) fn subscribe(
        self: &Arc<Self>,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Subscription {
        let subscriber = Arc::new(Subscriber {
            pending: AtomicBool::new(false),
            notify: Box::new(notify),
        });
        let next_outcome = lock(&self.state).next_outcome;
        lock(&self.subscribers).push(Arc::downgrade(&subscriber));
        let subscription = Subscription {
            hub: Arc::clone(self),
            subscriber,
            cursor: Mutex::new(Cursor {
                epochs: [Epoch::NEVER; SLICE_COUNT],
                next_outcome,
            }),
        };
        subscription.wake();
        subscription
    }

    // Callbacks run outside both locks: a consumer may call `changes` from inside its callback.
    fn notify(&self) {
        let live: Vec<Arc<Subscriber>> = {
            let mut subscribers = lock(&self.subscribers);
            subscribers.retain(|s| s.strong_count() > 0);
            subscribers.iter().filter_map(Weak::upgrade).collect()
        };
        for subscriber in live {
            subscriber.wake();
        }
    }
}

struct Cursor {
    epochs: [Epoch; SLICE_COUNT],
    next_outcome: u64,
}

/// A consumer's view of the runtime. Dropping it unsubscribes.
pub struct Subscription {
    hub: Arc<Hub>,
    subscriber: Arc<Subscriber>,
    cursor: Mutex<Cursor>,
}

impl Subscription {
    /// Everything published since the previous call. Clears the wake-up flag first, so a publish
    /// racing with this read wakes the consumer again instead of being lost.
    pub fn changes(&self) -> Changes {
        self.subscriber.pending.store(false, Ordering::SeqCst);
        let mut cursor = lock(&self.cursor);
        let state = lock(&self.hub.state);

        let mut changes = Changes::from_slices(&state.slices, state.epochs, cursor.epochs);
        cursor.epochs = state.epochs;

        if let Some(&(oldest, _, _)) = state.outcomes.front() {
            changes.outcomes_missed = oldest.saturating_sub(cursor.next_outcome);
        }
        changes.outcomes = state
            .outcomes
            .iter()
            .filter(|(seq, _, _)| *seq >= cursor.next_outcome)
            .map(|(_, id, outcome)| (*id, outcome.clone()))
            .collect();
        cursor.next_outcome = state.next_outcome;
        changes
    }

    fn wake(&self) {
        self.subscriber.wake();
    }
}

#[cfg(test)]
mod overlay_scan_status_tests {
    use super::*;
    use crate::overlay::OverlayScanStatus;
    use std::time::Instant;

    #[test]
    fn stale_host_or_request_cannot_replace_the_current_result() {
        let hub = Hub::new();
        let request = |sequence, generation, requested_at| {
            SliceUpdate::OverlayScan(Arc::new(OverlayScanRequest {
                sequence,
                generation,
                requested_at,
            }))
        };
        let result = |sequence, generation, status| OverlayScanResult {
            sequence,
            generation,
            status,
        };
        hub.publish([request(1, 2, Some(Instant::now()))]);
        hub.publish_overlay_scan_status(result(1, 2, OverlayScanStatus::Scanning));
        hub.publish([request(2, 3, Some(Instant::now()))]);
        hub.publish_overlay_scan_status(result(2, 3, OverlayScanStatus::Current));
        hub.publish_overlay_scan_status(result(1, 2, OverlayScanStatus::Comparison));
        hub.publish_overlay_scan_status(result(2, 2, OverlayScanStatus::CaptureUnavailable));
        assert_eq!(
            hub.snapshot().slices.overlay_scan_status.status,
            OverlayScanStatus::Current
        );
        hub.publish([request(3, 3, None)]);
        hub.publish_overlay_scan_status(result(2, 3, OverlayScanStatus::Comparison));
        assert_eq!(
            hub.snapshot().slices.overlay_scan_status.status,
            OverlayScanStatus::Current
        );
    }
}
