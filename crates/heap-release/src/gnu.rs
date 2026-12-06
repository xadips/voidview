use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

const COOLDOWN: Duration = Duration::from_secs(2);
// Give consumers time to replace the previous generation and drop their references.
const SETTLE: Duration = Duration::from_millis(250);

#[derive(Default)]
struct State {
    running: bool,
    pending_since: Option<Instant>,
    last_trim: Option<Instant>,
}

static STATE: Mutex<State> = Mutex::new(State {
    running: false,
    pending_since: None,
    last_trim: None,
});

pub(super) fn request() {
    let mut state = lock(&STATE);
    state.pending_since.get_or_insert_with(Instant::now);
    if !state.running {
        state.running = thread::Builder::new()
            .name("voidview-heap-release".into())
            .spawn(|| run(&STATE, COOLDOWN, SETTLE, trim))
            .is_ok();
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

fn run(state: &Mutex<State>, cooldown: Duration, settle: Duration, mut release: impl FnMut()) {
    loop {
        {
            let mut work = lock(state);
            let Some(requested) = work.pending_since else {
                work.running = false;
                return;
            };
            let wait = settle.saturating_sub(requested.elapsed()).max(
                work.last_trim.map_or(Duration::ZERO, |last| {
                    cooldown.saturating_sub(last.elapsed())
                }),
            );
            if !wait.is_zero() {
                // Keep the first request's deadline while coalescing any further requests.
                drop(work);
                thread::sleep(wait);
                continue;
            }
            work.pending_since = None;
        }
        release();
        lock(state).last_trim = Some(Instant::now());
    }
}

#[expect(
    unsafe_code,
    reason = "glibc malloc_trim has no caller-owned pointers and is MT-Safe"
)]
fn trim() {
    // SAFETY: malloc_trim(3) is MT-Safe and accepts any size_t padding. Zero lets
    // glibc return free whole pages. It has no pointer or lifetime preconditions.
    unsafe { libc::malloc_trim(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_during_a_pass_coalesce_into_one_trailing_pass() {
        let requested = Instant::now();
        let state = Mutex::new(State {
            running: true,
            pending_since: Some(requested),
            ..State::default()
        });
        let cooldown = Duration::from_millis(5);
        let settle = Duration::from_millis(4);
        let mut passes = 0;
        let mut first = None;
        run(&state, cooldown, settle, || {
            passes += 1;
            if let Some(first) = first {
                assert!(Instant::now().duration_since(first) >= cooldown);
            } else {
                let start = Instant::now();
                assert!(start.duration_since(requested) >= settle);
                first = Some(start);
                for _ in 0..3 {
                    lock(&state).pending_since.get_or_insert_with(Instant::now);
                }
            }
        });
        assert_eq!(passes, 2);
        let state = lock(&state);
        assert!(!state.running);
        assert!(state.pending_since.is_none());
    }
}
