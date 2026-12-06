//! The backends the window starts the runtime with.
//!
//! The live ones are built by the `backends` crate, shared with the CLI; this module adds only
//! what is the window's own: the in-memory fake backends of `--fake`.
//!
//! The window honours the same debug-only test redirections as the CLI (`VOIDVIEW_PROC_ROOT` and
//! `VOIDVIEW_HOME`; release builds ignore them), so a debug window can be pointed at a fake
//! `/proc` and home without touching a running game.

use backends::Options;
use platform::paths::Paths;
use runtime::fake::FakeBackend;
use runtime::{Backends, Runtime};
use std::sync::Arc;

/// The live backends: the local store under `paths`, the network item data and market, the game
/// log monitor, the setup file and the public worldstate.
pub fn live(paths: &Paths, options: &Options) -> Result<Backends, String> {
    backends::build(paths, options).map_err(|error| error.to_string())
}

/// The runtime's in-memory fake backends: nothing is read from or written to disk, the network,
/// the keyring or any game process. The fake session is loaded by [`load_fake_session`].
pub fn fake() -> Backends {
    Arc::new(FakeBackend::new()).backends()
}

/// Replaces the collection with the runtime's deterministic fake inventory.
pub fn load_fake_session(runtime: &Runtime) {
    runtime.dispatch(runtime::collection::CollectionIntent::LoadFakeSession);
}
