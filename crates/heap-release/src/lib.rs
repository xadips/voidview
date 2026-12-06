//! Best-effort release of unused heap pages after bulk background work.

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod gnu;

/// Requests a heap release after the caller has dropped its temporary allocations.
/// Concurrent requests are coalesced, and the allocator runs on a separate thread.
/// On targets without glibc this has no effect.
pub fn request() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    gnu::request();
}
