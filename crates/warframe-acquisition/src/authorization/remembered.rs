//! Reuses the address of the last verified login object so a refresh can skip the full scan.

use std::sync::{Mutex, PoisonError};

use zeroize::Zeroizing;

use super::{
    AuthorizationScanner, CANDIDATE_OVERLAP, CandidateAccumulator, ScanRange, ScanTarget,
    scan_range,
};
use crate::{GameProcess, InventoryAuthorization, MemoryReader};

/// Where the last verified login object sat in one game process. Holds no credential: the pair is
/// read from the game again on every refresh.
#[derive(Default)]
pub struct LoginLocation(Mutex<Option<(GameProcess, u64)>>);

impl LoginLocation {
    /// The address recorded for exactly this process, including its start time.
    pub(crate) fn recall(&self, process: &GameProcess) -> Option<u64> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .filter(|(recorded, _)| recorded == process)
            .map(|(_, address)| address)
    }

    pub(crate) fn remember(&self, process: &GameProcess, address: Option<u64>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) =
            address.map(|address| (*process, address));
    }
}

impl AuthorizationScanner {
    /// Read the login pair at `address`, or `None` when anything there is not exactly one login
    /// object. Every doubt, including a failed read, is left to the full scan to report.
    pub(crate) fn scan_at(
        &self,
        memory: &dyn MemoryReader,
        process: &GameProcess,
        address: u64,
    ) -> Option<InventoryAuthorization> {
        let region = memory
            .readable_region_containing(process, address)
            .ok()
            .flatten()?;
        let position = usize::try_from(address.checked_sub(region.start())?).ok()?;
        // Clamp to the region: the page before it may be unmapped, which would fail the read.
        let start = position.saturating_sub(CANDIDATE_OVERLAP);
        let end = position.saturating_add(CANDIDATE_OVERLAP).min(region.len());
        let len = end.checked_sub(start)?;
        let mut buffer = Zeroizing::new(vec![0_u8; len]);
        let mut candidates = CandidateAccumulator::default();
        let (read, _) = scan_range(
            ScanTarget { memory, process },
            ScanRange::new(region, start, len),
            &mut buffer,
            &mut candidates,
            len,
        )
        .ok()?;
        if read != len || !candidates.url.candidates.is_empty() || candidates.login.overflowed {
            return None;
        }
        let found = candidates.login.candidates.pop()?;
        (candidates.login.candidates.is_empty() && found.locations == [address])
            .then_some(found.authorization)
    }
}

/// The address of the only login object a scan kept. Call after stale nonces are collapsed.
pub(super) fn sole_login_location(candidates: &CandidateAccumulator) -> Option<u64> {
    match candidates.login.candidates.as_slice() {
        [login] if !candidates.login.overflowed => login.locations.first().copied(),
        _ => None,
    }
}
