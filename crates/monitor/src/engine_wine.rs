//! Suppress duplicate Wine debug-string encodings.
use super::*;

pub(super) fn duplicate_wine_record(
    session: &mut Session,
    record: &proton::Record,
    now_ms: u64,
) -> bool {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    record.text.hash(&mut hasher);
    let hash = hasher.finish();
    session
        .wine_wide
        .retain(|(at, _, _)| now_ms.saturating_sub(*at) <= 1_000);
    let previous = record.thread.and_then(|thread| {
        session
            .wine_wide
            .iter()
            .position(|(_, old_thread, _)| *old_thread == thread)
            .and_then(|index| session.wine_wide.remove(index))
    });
    if !record.wide && previous.is_some_and(|(_, _, old_hash)| hash == old_hash) {
        return true;
    }
    if record.wide
        && let Some(thread) = record.thread
    {
        if session.wine_wide.len() == 64 {
            session.wine_wide.pop_front();
        }
        session.wine_wide.push_back((now_ms, thread, hash));
    }
    false
}
