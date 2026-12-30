//! Paths, logging, secrets and desktop integration.

pub mod crash;
#[cfg(target_os = "linux")]
pub mod desktop;
pub mod logging;
#[cfg(any(windows, test))]
mod notification_payload;
#[cfg(windows)]
pub mod notifications;
pub mod paths;

/// Acquire a mutex even if a previous holder panicked.
pub fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Seconds since the Unix epoch, or None when the system clock predates it.
pub fn unix_now() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}
