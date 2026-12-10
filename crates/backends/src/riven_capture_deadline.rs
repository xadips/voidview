use capture::{BackendKind, Frame};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// Allow capture retry and OCR during a focus change before withdrawing stale evidence.
const VALIDATION_GRACE: Duration = Duration::from_secs(8);

pub(super) struct CaptureDeadline {
    scan_until: Instant,
    riven: Mutex<RivenValidation>,
}

#[derive(Default)]
struct RivenValidation {
    placed: bool,
    fresh_until: Option<Instant>,
}

impl CaptureDeadline {
    #[cfg(test)]
    pub(super) fn recently_confirmed_for_test() -> Arc<Self> {
        let now = Instant::now();
        let deadline = Self::new(now - Duration::from_secs(1));
        let validated = now - Duration::from_secs(2);
        assert!(deadline.confirm_at(true, validated, validated));
        assert!(deadline.expired(now));
        deadline
    }

    pub(super) fn new(scan_until: Instant) -> Arc<Self> {
        Arc::new(Self {
            scan_until,
            riven: Mutex::default(),
        })
    }

    pub(super) fn expired(&self, now: Instant) -> bool {
        now >= self.effective(&self.riven.lock().unwrap())
    }

    pub(super) fn confirm(&self, riven: bool, frame: &Frame) -> bool {
        let now = Instant::now();
        // A continuous portal can return its last buffer more than once.
        let validated_at = if frame.backend() == BackendKind::Portal {
            frame.captured_at()
        } else {
            now
        };
        self.confirm_at(riven, validated_at, now)
    }

    fn confirm_at(&self, riven: bool, validated_at: Instant, now: Instant) -> bool {
        let mut validation = self.riven.lock().unwrap();
        if now >= self.effective(&validation) {
            return false;
        }
        if riven {
            let fresh_until = validated_at + VALIDATION_GRACE;
            validation.fresh_until = Some(
                validation
                    .fresh_until
                    .map_or(fresh_until, |old| old.max(fresh_until)),
            );
        } else {
            *validation = RivenValidation::default();
        }
        now < self.effective(&validation)
    }

    fn effective(&self, riven: &RivenValidation) -> Instant {
        // A read early in the scan still has the full acquisition window for transitions.
        if let Some(until) = riven.fresh_until.filter(|_| riven.placed) {
            self.scan_until.max(until)
        } else {
            self.scan_until
        }
    }

    fn set_placed(&self, placed: bool) {
        self.riven.lock().unwrap().placed = placed;
    }
}

impl super::Worker {
    pub(crate) fn set_riven_placed(&self, placed: bool) {
        self.deadline.set_placed(placed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl super::super::Worker {
        pub(crate) fn pending_past_deadline_for_test()
        -> (Self, std::sync::mpsc::Sender<super::super::Message>) {
            let (mut worker, send) = Self::pending_for_test();
            worker.deadline = CaptureDeadline::recently_confirmed_for_test();
            (worker, send)
        }
    }

    #[test]
    fn only_fresh_riven_frames_extend_the_original_scan_window() {
        let start = Instant::now();
        let end = start + Duration::from_secs(45);
        let deadline = CaptureDeadline::new(end);
        assert!(deadline.confirm_at(true, start, start));
        deadline.set_placed(true);
        assert!(!deadline.expired(end - Duration::from_millis(1)));
        assert!(deadline.expired(end));

        let deadline = CaptureDeadline::new(end);
        let before = end - Duration::from_millis(1);
        assert!(deadline.confirm_at(true, before, before));
        assert!(deadline.expired(end));
        deadline.set_placed(true);
        assert!(!deadline.expired(end));
        assert!(deadline.confirm_at(true, before, end + Duration::from_secs(1)));
        assert!(deadline.expired(before + VALIDATION_GRACE));
        assert!(!deadline.confirm_at(true, end + VALIDATION_GRACE, end + VALIDATION_GRACE));

        let deadline = CaptureDeadline::new(end);
        assert!(deadline.confirm_at(true, before, before));
        deadline.set_placed(true);
        assert!(deadline.confirm_at(true, end, end));
        assert!(!deadline.confirm_at(false, end, end));
        assert!(deadline.expired(end));

        let deadline = CaptureDeadline::new(end);
        assert!(deadline.confirm_at(true, before, before));
        deadline.set_placed(true);
        assert!(!deadline.expired(end));
        deadline.set_placed(false);
        assert!(deadline.expired(end));
    }
}
