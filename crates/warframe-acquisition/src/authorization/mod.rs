use std::{cmp::Reverse, collections::VecDeque};

use zeroize::{Zeroize, Zeroizing};

use crate::{
    AcquisitionError, GameProcess, InventoryAuthorization, MemoryReader, RegionScanPriority,
};

mod candidates;
mod parallel;
mod remembered;

use parallel::scan_ranges;
pub use remembered::LoginLocation;
use remembered::sole_login_location;

#[cfg(test)]
use candidates::{
    Candidate, CandidateRank, collect_candidates, cross_rank_agreement, select_candidate,
};
use candidates::{
    CandidateAccumulator, Coverage, LOGIN_SEARCH_DISTANCE, candidate_counts, collect_candidates_at,
    confident_or_agreed, distinct_pair_count, select_with_coverage,
};

const CANDIDATE_OVERLAP: usize = LOGIN_SEARCH_DISTANCE + 128;
const MAX_CHUNK_SIZE: usize = 1024 * 1024;
const PREFERRED_SCAN_BYTES: usize = 152 * 1024 * 1024;
const FALLBACK_SCAN_BYTES: usize = 64 * 1024 * 1024;
const MAX_PREFERRED_REGION_BYTES: usize = 128 * 1024 * 1024;
const FALLBACK_SAMPLE_BYTES: usize = 4 * 1024 * 1024;

pub struct AuthorizationScanner {
    chunk_size: usize,
}

impl AuthorizationScanner {
    pub fn new(chunk_size: usize) -> Self {
        Self {
            chunk_size: chunk_size.clamp(1, MAX_CHUNK_SIZE),
        }
    }

    pub fn scan(
        &self,
        memory: &dyn MemoryReader,
        process: &GameProcess,
    ) -> Result<InventoryAuthorization, AcquisitionError> {
        self.scan_with_policy(memory, process, ScanPolicy::default())
    }

    /// Scan, also returning where the login object sits when the scan found exactly one.
    pub(crate) fn scan_located(
        &self,
        memory: &dyn MemoryReader,
        process: &GameProcess,
    ) -> Result<(InventoryAuthorization, Option<u64>), AcquisitionError> {
        self.scan_located_with_policy(memory, process, ScanPolicy::default())
    }

    fn scan_with_policy(
        &self,
        memory: &dyn MemoryReader,
        process: &GameProcess,
        policy: ScanPolicy,
    ) -> Result<InventoryAuthorization, AcquisitionError> {
        self.scan_located_with_policy(memory, process, policy)
            .map(|(authorization, _)| authorization)
    }

    fn scan_located_with_policy(
        &self,
        memory: &dyn MemoryReader,
        process: &GameProcess,
        policy: ScanPolicy,
    ) -> Result<(InventoryAuthorization, Option<u64>), AcquisitionError> {
        let target = ScanTarget { memory, process };
        let mut regions = memory.readable_regions(process)?;
        regions.sort_by_key(|region| (Reverse(region.scan_priority()), region.start()));
        let region_count = regions.len();
        tracing::debug!(
            "authorization scan: regions={region_count} preferred_bytes={} fallback_bytes={}",
            policy.preferred_bytes,
            policy.fallback_bytes
        );
        let mut candidates = CandidateAccumulator::default();
        let mut read_buffer = Zeroizing::new(vec![0_u8; self.chunk_size]);
        let mut fallback = Vec::with_capacity(regions.len());
        let mut preferred_remaining = policy.preferred_bytes;
        let mut skipped_bytes = 0_u64;
        let mut preferred_ranges = Vec::new();

        for region in regions {
            let preferred = region.scan_priority() == RegionScanPriority::WritableAnonymous
                && region.len() <= policy.max_preferred_region_bytes;
            if !preferred || preferred_remaining == 0 {
                fallback.push(ScanRange::whole(region));
                continue;
            }
            let scan_len = region.len().min(preferred_remaining);
            preferred_ranges.push(ScanRange::new(region, 0, scan_len));
            preferred_remaining -= scan_len;
            if scan_len < region.len() {
                let tail_start = scan_len.saturating_sub(CANDIDATE_OVERLAP);
                fallback.push(ScanRange::new(
                    region,
                    tail_start,
                    region.len() - tail_start,
                ));
            }
        }

        let (_, skipped) =
            scan_ranges(target, &preferred_ranges, &mut candidates, self.chunk_size)?;
        skipped_bytes += skipped;

        fallback.sort_by_key(|range| {
            (
                Reverse(range.region.scan_priority()),
                range.region.start(),
                range.offset,
            )
        });
        let mut fallback = fallback
            .into_iter()
            .map(FallbackCursor::new)
            .collect::<VecDeque<_>>();
        let (mut sampled, skipped) = self.drain_fallback(
            target,
            &mut fallback,
            &mut read_buffer,
            &mut candidates,
            policy,
            policy.fallback_bytes,
        )?;
        skipped_bytes += skipped;

        // A bounded scan that found nothing is inconclusive; exhaust remaining ranges before
        // reporting absence. Ambiguous candidates are already a conclusive result.
        let budgeted = Coverage {
            complete: fallback.is_empty(),
            skipped_bytes,
        };
        let mut coverage = budgeted;
        candidates.url.collapse_stale_nonces();
        candidates.login.collapse_stale_nonces();
        let exhaustive = candidates.is_empty();
        if exhaustive {
            let (extra, extra_skipped) =
                self.exhaust_fallback(target, &mut fallback, &mut candidates, policy)?;
            sampled += extra;
            skipped_bytes += extra_skipped;
            coverage = Coverage {
                complete: fallback.is_empty(),
                skipped_bytes,
            };
        } else if distinct_pair_count(&candidates) == 1
            && !candidates.url.overflowed
            && !candidates.login.overflowed
            && (!budgeted.complete || budgeted.skipped_bytes != 0)
        {
            // Re-scan candidate regions because disjoint samples can split a credential.
            let (read, skipped) = self.rescan_lone_pair(target, &mut candidates)?;
            sampled += read;
            skipped_bytes += skipped;
            let location = sole_login_location(&candidates);
            if let Some(decisive) = confident_or_agreed(&mut candidates) {
                trace_candidates(region_count, sampled, exhaustive, &candidates);
                return decisive.map(|authorization| (authorization, location));
            }
            let (extra, extra_skipped) =
                self.exhaust_fallback(target, &mut fallback, &mut candidates, policy)?;
            sampled += extra;
            skipped_bytes += extra_skipped;
            coverage = Coverage {
                complete: fallback.is_empty(),
                skipped_bytes,
            };
        }

        candidates.login.collapse_stale_nonces();
        let location = sole_login_location(&candidates);
        finish_scan(candidates, coverage, region_count, sampled, exhaustive)
            .map(|authorization| (authorization, location))
    }

    fn rescan_lone_pair(
        &self,
        target: ScanTarget<'_>,
        candidates: &mut CandidateAccumulator,
    ) -> Result<(usize, u64), AcquisitionError> {
        let mut locations = Vec::new();
        for set in [&candidates.url, &candidates.login] {
            for candidate in &set.candidates {
                locations.extend_from_slice(&candidate.locations);
            }
        }
        let mut rescanned: Vec<ScanRange> = Vec::new();
        for region in target.memory.readable_regions(target.process)? {
            let holds = locations.iter().any(|location| {
                *location >= region.start()
                    && *location < region.start().saturating_add(region.len() as u64)
            });
            if holds && !rescanned.iter().any(|range| range.region == region) {
                rescanned.push(ScanRange::whole(region));
            }
        }
        let scanned = scan_ranges(target, &rescanned, candidates, self.chunk_size)?;
        // The rescan may find a newer nonce for this account.
        candidates.url.collapse_stale_nonces();
        candidates.login.collapse_stale_nonces();
        Ok(scanned)
    }

    /// Scan everything left in `fallback`, returning bytes read and bytes skipped.
    fn exhaust_fallback(
        &self,
        target: ScanTarget<'_>,
        fallback: &mut VecDeque<FallbackCursor>,
        candidates: &mut CandidateAccumulator,
        policy: ScanPolicy,
    ) -> Result<(usize, u64), AcquisitionError> {
        let mut samples = Vec::new();
        while let Some(mut cursor) = fallback.pop_front() {
            if let Some((sample, _)) = cursor.next_sample(policy.fallback_sample_bytes) {
                samples.push(sample);
                fallback.push_back(cursor);
            }
        }
        scan_ranges(target, &samples, candidates, self.chunk_size)
    }

    /// Sample fallback ranges round-robin within `budget`, returning bytes read and bytes skipped.
    fn drain_fallback(
        &self,
        target: ScanTarget<'_>,
        fallback: &mut VecDeque<FallbackCursor>,
        read_buffer: &mut Zeroizing<Vec<u8>>,
        candidates: &mut CandidateAccumulator,
        policy: ScanPolicy,
        budget: usize,
    ) -> Result<(usize, u64), AcquisitionError> {
        let mut remaining = budget;
        let mut read_total = 0_usize;
        let mut skipped_total = 0_u64;
        while remaining > 0 {
            let Some(mut cursor) = fallback.pop_front() else {
                break;
            };
            let Some((mut sample, prefix)) = cursor.next_sample(policy.fallback_sample_bytes)
            else {
                continue;
            };
            sample.len = sample.len.min(remaining.saturating_add(prefix));
            let (read, skipped) =
                scan_range(target, sample, read_buffer, candidates, self.chunk_size)?;
            read_total += read;
            skipped_total += skipped;
            // The seam overlap rides along free so a budgeted tail sample still reaches the range end.
            remaining = remaining.saturating_sub(read.saturating_sub(prefix));
            fallback.push_back(cursor);
        }
        Ok((read_total, skipped_total))
    }
}

fn finish_scan(
    candidates: CandidateAccumulator,
    coverage: Coverage,
    region_count: usize,
    sampled: usize,
    exhaustive: bool,
) -> Result<InventoryAuthorization, AcquisitionError> {
    trace_candidates(region_count, sampled, exhaustive, &candidates);
    let (url_pairs, url_max_copies, url_overflowed, login_pairs, login_overflowed) =
        candidate_counts(&candidates);
    let selected = select_with_coverage(candidates, coverage);
    if let Err(error) = &selected {
        tracing::warn!(
            "authorization scan: {error} url_pairs={url_pairs} url_max_copies={url_max_copies} url_overflowed={url_overflowed} login_pairs={login_pairs} login_overflowed={login_overflowed}"
        );
    }
    selected
}

#[derive(Clone, Copy)]
struct ScanTarget<'a> {
    memory: &'a dyn MemoryReader,
    process: &'a GameProcess,
}

#[derive(Clone, Copy)]
struct ScanPolicy {
    preferred_bytes: usize,
    fallback_bytes: usize,
    max_preferred_region_bytes: usize,
    fallback_sample_bytes: usize,
}

impl Default for ScanPolicy {
    fn default() -> Self {
        Self {
            preferred_bytes: PREFERRED_SCAN_BYTES,
            fallback_bytes: FALLBACK_SCAN_BYTES,
            max_preferred_region_bytes: MAX_PREFERRED_REGION_BYTES,
            fallback_sample_bytes: FALLBACK_SAMPLE_BYTES,
        }
    }
}

#[derive(Clone, Copy)]
struct ScanRange {
    region: crate::ReadableRegion,
    offset: usize,
    len: usize,
}

impl ScanRange {
    fn new(region: crate::ReadableRegion, offset: usize, len: usize) -> Self {
        Self {
            region,
            offset,
            len,
        }
    }

    fn whole(region: crate::ReadableRegion) -> Self {
        Self::new(region, 0, region.len())
    }
}

struct FallbackCursor {
    range: ScanRange,
    round: usize,
    visited_offsets: Vec<usize>,
}

impl FallbackCursor {
    fn new(range: ScanRange) -> Self {
        Self {
            range,
            round: 0,
            visited_offsets: Vec::new(),
        }
    }

    /// The next sample, and how many of its leading bytes overlap what came before it.
    fn next_sample(&mut self, slice_bytes: usize) -> Option<(ScanRange, usize)> {
        let sample_offset = self.next_sample_offset(slice_bytes)?;
        // Non-zero samples start overlap-early so no credential falls in a blind seam.
        let overlap_start = sample_offset.saturating_sub(CANDIDATE_OVERLAP);
        let prefix = sample_offset - overlap_start;
        let len = slice_bytes
            .saturating_add(prefix)
            .min(self.range.len - overlap_start);
        Some((
            ScanRange::new(self.range.region, self.range.offset + overlap_start, len),
            prefix,
        ))
    }

    fn next_sample_offset(&mut self, slice_bytes: usize) -> Option<usize> {
        if self.range.len == 0 || slice_bytes == 0 {
            return None;
        }
        let max_offset = self
            .range
            .len
            .saturating_sub(slice_bytes.min(self.range.len));
        let sequential_rounds = self.range.len.div_ceil(slice_bytes);
        while self.round < sequential_rounds.saturating_add(3) {
            let round = self.round;
            self.round += 1;
            let offset = match round {
                0 => 0,
                1 => max_offset / 2,
                2 => max_offset,
                _ => (round - 2).saturating_mul(slice_bytes).min(max_offset),
            };
            if !self.visited_offsets.contains(&offset) {
                self.visited_offsets.push(offset);
                return Some(offset);
            }
        }
        None
    }
}

fn scan_range(
    target: ScanTarget<'_>,
    range: ScanRange,
    read_buffer: &mut Zeroizing<Vec<u8>>,
    candidates: &mut CandidateAccumulator,
    chunk_size: usize,
) -> Result<(usize, u64), AcquisitionError> {
    scan_segment(target, range, 0, read_buffer, candidates, chunk_size)
}

/// Scan `range`, first reading the `lead` bytes before it so a credential across its start is
/// seen. `read_buffer` must hold both a chunk and the lead.
fn scan_segment(
    target: ScanTarget<'_>,
    range: ScanRange,
    lead: usize,
    read_buffer: &mut Zeroizing<Vec<u8>>,
    candidates: &mut CandidateAccumulator,
    chunk_size: usize,
) -> Result<(usize, u64), AcquisitionError> {
    let mut consumed = 0_usize;
    let mut skipped = 0_u64;
    let mut overlap = Zeroizing::new(Vec::with_capacity(CANDIDATE_OVERLAP));
    if lead != 0 {
        let address = range.region.start() + (range.offset - lead) as u64;
        let read = target
            .memory
            .read_at(target.process, address, &mut read_buffer[..lead])?;
        // A short lead does not reach this range, so it cannot join onto it.
        if read == lead {
            append_read_and_wipe(&mut overlap, read_buffer, read);
        }
    }
    while consumed < range.len {
        let requested = chunk_size.min(range.len - consumed);
        let absolute_offset =
            range
                .offset
                .checked_add(consumed)
                .ok_or(AcquisitionError::MemoryReadFailed {
                    pid: target.process.pid(),
                })?;
        let address = range
            .region
            .start()
            .checked_add(absolute_offset as u64)
            .ok_or(AcquisitionError::MemoryReadFailed {
                pid: target.process.pid(),
            })?;
        let read = target
            .memory
            .read_at(target.process, address, &mut read_buffer[..requested])?;
        if read == 0 {
            skipped += (range.len - consumed) as u64;
            break;
        }

        let mut window = Zeroizing::new(Vec::with_capacity(overlap.len() + read));
        window.extend_from_slice(&overlap);
        append_read_and_wipe(&mut window, read_buffer, read);
        let window_start = address.checked_sub(overlap.len() as u64).ok_or(
            AcquisitionError::MemoryReadFailed {
                pid: target.process.pid(),
            },
        )?;
        collect_candidates_at(&window, window_start, candidates);

        let keep = CANDIDATE_OVERLAP.min(window.len());
        wipe_bytes(&mut overlap);
        overlap.clear();
        overlap.extend_from_slice(&window[window.len() - keep..]);
        consumed += read;
    }
    Ok((consumed, skipped))
}

/// Scan counts only; never include credential bytes.
fn trace_scan(line: &str) {
    tracing::debug!("{line}");
}

fn trace_candidates(
    region_count: usize,
    sampled: usize,
    exhaustive: bool,
    candidates: &CandidateAccumulator,
) {
    let (url_pairs, url_max_copies, url_overflowed, login_pairs, login_overflowed) =
        candidate_counts(candidates);
    trace_scan(&format!(
        "[authorization] regions={region_count} sampled_bytes={sampled} exhaustive={exhaustive} url_pairs={url_pairs} url_max_copies={url_max_copies} url_overflowed={url_overflowed} login_pairs={login_pairs} login_overflowed={login_overflowed}"
    ));
}

fn wipe_bytes(bytes: &mut [u8]) {
    bytes.zeroize();
}

fn append_read_and_wipe(destination: &mut Vec<u8>, source: &mut [u8], read: usize) {
    debug_assert!(read <= source.len());
    destination.extend_from_slice(&source[..read]);
    wipe_bytes(source);
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::{
        Candidate, CandidateAccumulator, CandidateRank, ScanPolicy, append_read_and_wipe,
        collect_candidates, collect_candidates_at, select_candidate, wipe_bytes,
    };
    use crate::{
        AcquisitionError, GameProcess, InventoryAuthorization, MemoryReader, ReadableRegion,
        RegionScanPriority,
    };

    const URL: &[u8] = include_bytes!("../../tests/fixtures/authorization-url-encoded.bin");
    const LOGIN: &[u8] = include_bytes!("../../tests/fixtures/authorization-login-response.bin");
    const CURRENT_ACCOUNT: &str = "00112233445566778899aabb";
    const STALE_URL: &[u8] =
        b"?accountId=ffeeddccbbaa998877665544&nonce=222222222222222222&ct=synthetic";

    #[test]
    fn extracts_the_exact_synthetic_fixture_values() {
        let mut url_candidates = CandidateAccumulator::default();
        for offset in 0..3_u64 {
            collect_candidates_at(URL, offset, &mut url_candidates);
        }
        let url = select_candidate(url_candidates).unwrap();
        assert_eq!(url.account_id(), "00112233445566778899aabb");
        assert_eq!(url.nonce(), "123456789012345678");

        let mut login_candidates = CandidateAccumulator::default();
        collect_candidates(LOGIN, &mut login_candidates);
        let login = select_candidate(login_candidates).unwrap();
        assert_eq!(login.account_id(), "aabbccddeeff001122334455");
        assert_eq!(login.nonce(), "987654321012345678");
    }

    #[test]
    fn a_different_login_object_blocks_three_url_copies() {
        let mut candidates = CandidateAccumulator::default();
        collect_candidates(LOGIN, &mut candidates);
        for offset in 0..3_u64 {
            collect_candidates_at(URL, offset, &mut candidates);
        }

        assert!(matches!(
            select_candidate(candidates),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn a_re_login_keeps_the_newest_nonce_rather_than_refusing() {
        let mut candidates = CandidateAccumulator::default();
        for (nonce, location) in [
            ("123456789012345670", 0),
            ("123456789012345670", 1),
            ("123456789012345670", 2),
            ("123456789012345670", 3),
            ("123456789012345678", 4),
            ("123456789012345678", 5),
            ("123456789012345678", 6),
        ] {
            candidates.record(Candidate {
                rank: CandidateRank::UrlEncoded,
                authorization: InventoryAuthorization::from_zeroizing(
                    Zeroizing::new(CURRENT_ACCOUNT.to_owned()),
                    Zeroizing::new(nonce.to_owned()),
                ),
                location,
            });
        }

        let selected = select_candidate(candidates).unwrap();

        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "123456789012345678");
    }

    #[test]
    fn two_different_accounts_still_refuse() {
        let mut candidates = CandidateAccumulator::default();
        for (account, location) in [(CURRENT_ACCOUNT, 0), ("ffeeddccbbaa998877665544", 1)] {
            for copy in 0..4 {
                candidates.record(Candidate {
                    rank: CandidateRank::UrlEncoded,
                    authorization: InventoryAuthorization::from_zeroizing(
                        Zeroizing::new(account.to_owned()),
                        Zeroizing::new("123456789012345678".to_owned()),
                    ),
                    location: location * 10 + copy,
                });
            }
        }

        assert!(matches!(
            select_candidate(candidates),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn overlap_wipe_overwrites_contents_before_the_buffer_is_reused() {
        let mut overlap = b"synthetic-sensitive-overlap".to_vec();

        wipe_bytes(&mut overlap);

        assert!(overlap.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn read_buffer_copy_wipes_the_copied_prefix_and_stale_suffix() {
        let mut read_buffer = b"new-secretstale-secret".to_vec();
        let mut window = Vec::new();

        append_read_and_wipe(&mut window, &mut read_buffer, 10);

        assert_eq!(window, b"new-secret");
        assert!(read_buffer.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn adversarial_candidates_leave_bounded_per_rank_state() {
        let mut candidates = CandidateAccumulator::default();
        for index in 0..10_000_u64 {
            candidates.record(Candidate {
                rank: CandidateRank::UrlEncoded,
                authorization: InventoryAuthorization::from_zeroizing(
                    Zeroizing::new(format!("{index:024x}")),
                    Zeroizing::new(format!("{}", index + 100_000)),
                ),
                location: index,
            });
        }

        assert_eq!(candidates.retained_candidate_count(), 8);
        assert!(candidates.url.overflowed);
    }

    struct BudgetMemory {
        confident: Vec<u8>,
    }

    impl MemoryReader for BudgetMemory {
        fn readable_regions(
            &self,
            _process: &GameProcess,
        ) -> Result<Vec<ReadableRegion>, AcquisitionError> {
            Ok(vec![
                ReadableRegion::classified(0x1000, 64, RegionScanPriority::WritableAnonymous),
                ReadableRegion::classified(
                    0x2000,
                    self.confident.len(),
                    RegionScanPriority::WritableAnonymous,
                ),
            ])
        }

        fn read_at(
            &self,
            _process: &GameProcess,
            address: u64,
            buffer: &mut [u8],
        ) -> Result<usize, AcquisitionError> {
            buffer.fill(0);
            if address >= 0x2000 {
                let offset = usize::try_from(address - 0x2000).unwrap();
                let len = self
                    .confident
                    .len()
                    .saturating_sub(offset)
                    .min(buffer.len());
                buffer[..len].copy_from_slice(&self.confident[offset..offset + len]);
            }
            Ok(buffer.len())
        }
    }

    #[test]
    fn fallback_reaches_regions_beyond_the_preferred_budget() {
        let memory = BudgetMemory {
            confident: [URL, URL, URL].concat(),
        };
        let scanner = super::AuthorizationScanner::new(64);

        let result = scanner.scan_with_policy(
            &memory,
            &GameProcess::new(7),
            ScanPolicy {
                preferred_bytes: 64,
                fallback_bytes: 512,
                max_preferred_region_bytes: 128,
                fallback_sample_bytes: 512,
            },
        );

        assert!(result.is_ok());
    }

    struct TierMemory {
        regions: Vec<(ReadableRegion, Vec<u8>)>,
    }

    impl MemoryReader for TierMemory {
        fn readable_regions(
            &self,
            _process: &GameProcess,
        ) -> Result<Vec<ReadableRegion>, AcquisitionError> {
            Ok(self.regions.iter().map(|(region, _)| *region).collect())
        }

        fn read_at(
            &self,
            _process: &GameProcess,
            address: u64,
            buffer: &mut [u8],
        ) -> Result<usize, AcquisitionError> {
            let (region, bytes) = self
                .regions
                .iter()
                .find(|(region, _)| {
                    address >= region.start()
                        && address < region.start() + u64::try_from(region.len()).unwrap()
                })
                .unwrap();
            let offset = usize::try_from(address - region.start()).unwrap();
            buffer.fill(0);
            let len = bytes.len().saturating_sub(offset).min(buffer.len());
            buffer[..len].copy_from_slice(&bytes[offset..offset + len]);
            Ok(buffer.len())
        }
    }

    fn tier_policy() -> ScanPolicy {
        ScanPolicy {
            preferred_bytes: 4096,
            fallback_bytes: 4096,
            max_preferred_region_bytes: 4096,
            fallback_sample_bytes: 4096,
        }
    }

    #[test]
    fn four_fallback_copies_outvote_three_preferred_stale_copies() {
        let memory = TierMemory {
            regions: vec![
                (
                    ReadableRegion::classified(
                        0x1000,
                        STALE_URL.len() * 3,
                        RegionScanPriority::WritableAnonymous,
                    ),
                    [STALE_URL, STALE_URL, STALE_URL].concat(),
                ),
                (
                    ReadableRegion::classified(
                        0x3000,
                        URL.len() * 4,
                        RegionScanPriority::FileBacked,
                    ),
                    [URL, URL, URL, URL].concat(),
                ),
            ],
        };

        let authorization = super::AuthorizationScanner::new(4096)
            .scan_with_policy(&memory, &GameProcess::new(7), tier_policy())
            .unwrap();

        assert_eq!(authorization.account_id(), CURRENT_ACCOUNT);
    }

    #[test]
    fn four_fallback_stale_copies_outvote_three_preferred_current_copies() {
        let memory = TierMemory {
            regions: vec![
                (
                    ReadableRegion::classified(
                        0x1000,
                        URL.len() * 3,
                        RegionScanPriority::WritableAnonymous,
                    ),
                    [URL, URL, URL].concat(),
                ),
                (
                    ReadableRegion::classified(
                        0x3000,
                        STALE_URL.len() * 4,
                        RegionScanPriority::FileBacked,
                    ),
                    [STALE_URL, STALE_URL, STALE_URL, STALE_URL].concat(),
                ),
            ],
        };

        let authorization = super::AuthorizationScanner::new(4096)
            .scan_with_policy(&memory, &GameProcess::new(7), tier_policy())
            .unwrap();

        assert_eq!(authorization.account_id(), "ffeeddccbbaa998877665544");
    }

    struct SparseRangeMemory {
        len: usize,
        candidate_offset: usize,
        candidate: Vec<u8>,
    }

    impl MemoryReader for SparseRangeMemory {
        fn readable_regions(
            &self,
            _process: &GameProcess,
        ) -> Result<Vec<ReadableRegion>, AcquisitionError> {
            Ok(vec![ReadableRegion::classified(
                0x10_0000,
                self.len,
                RegionScanPriority::FileBacked,
            )])
        }

        fn read_at(
            &self,
            _process: &GameProcess,
            address: u64,
            buffer: &mut [u8],
        ) -> Result<usize, AcquisitionError> {
            let read_start = usize::try_from(address - 0x10_0000).unwrap();
            let read_end = read_start + buffer.len();
            let candidate_end = self.candidate_offset + self.candidate.len();
            buffer.fill(0);
            let overlap_start = read_start.max(self.candidate_offset);
            let overlap_end = read_end.min(candidate_end);
            if overlap_start < overlap_end {
                let source_start = overlap_start - self.candidate_offset;
                let destination_start = overlap_start - read_start;
                let len = overlap_end - overlap_start;
                buffer[destination_start..destination_start + len]
                    .copy_from_slice(&self.candidate[source_start..source_start + len]);
            }
            Ok(buffer.len())
        }
    }

    fn sparse_policy(fallback_bytes: usize) -> ScanPolicy {
        ScanPolicy {
            preferred_bytes: 0,
            fallback_bytes,
            max_preferred_region_bytes: 0,
            fallback_sample_bytes: 4 * 1024 * 1024,
        }
    }

    #[test]
    fn fallback_samples_beyond_the_first_four_mebibytes() {
        let candidate = [URL, URL, URL].concat();
        let memory = SparseRangeMemory {
            len: 20 * 1024 * 1024,
            candidate_offset: 5 * 1024 * 1024,
            candidate,
        };

        assert!(
            super::AuthorizationScanner::new(1024 * 1024)
                .scan_with_policy(
                    &memory,
                    &GameProcess::new(7),
                    sparse_policy(16 * 1024 * 1024),
                )
                .is_ok()
        );
    }

    #[test]
    fn fallback_samples_near_the_tail_of_a_large_region() {
        let candidate = [URL, URL, URL].concat();
        let len = 20 * 1024 * 1024;
        let memory = SparseRangeMemory {
            len,
            candidate_offset: len - candidate.len() - 128,
            candidate,
        };

        assert!(
            super::AuthorizationScanner::new(1024 * 1024)
                .scan_with_policy(
                    &memory,
                    &GameProcess::new(7),
                    sparse_policy(12 * 1024 * 1024),
                )
                .is_ok()
        );
    }

    fn login_bytes(account: &str, nonce: &str) -> Vec<u8> {
        format!(r#"{{"id":"{account}","Nonce":{nonce}}}"#).into_bytes()
    }

    fn login_bytes_nonce_first(account: &str, nonce: &str) -> Vec<u8> {
        format!(
            r#"{{"CountrySubDivisionCode":"00","Nonce":{nonce},"BuildLabel":"synthetic","MatchmakingBuildId":"synthetic","CrossPlatformAllowed":true,"platformCDNs":[],"IRC":{{}},"HUB":{{}},"id":"{account}"}}"#
        )
        .into_bytes()
    }

    fn url_bytes(account: &str, nonce: &str) -> Vec<u8> {
        format!(r#"?accountId={account}&nonce={nonce}&ct=synthetic"#).into_bytes()
    }

    fn record_pair(
        candidates: &mut CandidateAccumulator,
        rank: CandidateRank,
        account: &str,
        nonce: &str,
        location: u64,
    ) {
        candidates.record(Candidate {
            rank,
            authorization: InventoryAuthorization::from_zeroizing(
                Zeroizing::new(account.to_owned()),
                Zeroizing::new(nonce.to_owned()),
            ),
            location,
        });
    }

    #[test]
    fn agreement_finds_the_pair_present_in_both_ranks() {
        let mut candidates = CandidateAccumulator::default();
        collect_candidates_at(
            &url_bytes(CURRENT_ACCOUNT, "123456789012345678"),
            0,
            &mut candidates,
        );
        collect_candidates_at(
            &login_bytes(CURRENT_ACCOUNT, "123456789012345678"),
            4096,
            &mut candidates,
        );

        let agreed = super::cross_rank_agreement(&candidates).unwrap();
        assert_eq!(agreed.account_id(), CURRENT_ACCOUNT);
        assert_eq!(agreed.nonce(), "123456789012345678");
    }

    #[test]
    fn agreement_rejects_same_account_with_different_nonces() {
        let mut candidates = CandidateAccumulator::default();
        collect_candidates_at(
            &url_bytes(CURRENT_ACCOUNT, "123456789012345678"),
            0,
            &mut candidates,
        );
        collect_candidates_at(
            &login_bytes(CURRENT_ACCOUNT, "987654321012345678"),
            4096,
            &mut candidates,
        );

        assert!(super::cross_rank_agreement(&candidates).is_none());
    }

    #[test]
    fn agreement_rejects_different_accounts() {
        let mut candidates = CandidateAccumulator::default();
        collect_candidates_at(
            &url_bytes(CURRENT_ACCOUNT, "123456789012345678"),
            0,
            &mut candidates,
        );
        collect_candidates_at(
            &login_bytes("ffeeddccbbaa998877665544", "123456789012345678"),
            4096,
            &mut candidates,
        );

        assert!(super::cross_rank_agreement(&candidates).is_none());
    }

    #[test]
    fn nonce_before_id_selects_the_login_pair() {
        let mut candidates = CandidateAccumulator::default();
        collect_candidates_at(
            &login_bytes_nonce_first(CURRENT_ACCOUNT, "123456789012345678"),
            0,
            &mut candidates,
        );

        let selected = select_candidate(candidates).unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "123456789012345678");
    }

    #[test]
    fn two_nonces_in_one_object_are_rejected() {
        let mut candidates = CandidateAccumulator::default();
        let bytes = format!(
            r#"{{"Nonce":111111111111111111,"id":"{CURRENT_ACCOUNT}","Nonce":123456789012345678}}"#
        );
        collect_candidates_at(bytes.as_bytes(), 0, &mut candidates);

        assert!(matches!(
            select_candidate(candidates),
            Err(AcquisitionError::AuthorizationNotFound)
        ));
    }

    #[test]
    fn a_nonce_in_another_object_is_not_the_login_pair() {
        let mut candidates = CandidateAccumulator::default();
        let bytes = format!(r#"{{"Nonce":111111111111111111}}{{"id":"{CURRENT_ACCOUNT}"}}"#);
        collect_candidates_at(bytes.as_bytes(), 0, &mut candidates);

        assert!(matches!(
            select_candidate(candidates),
            Err(AcquisitionError::AuthorizationNotFound)
        ));
    }

    #[test]
    fn a_following_object_nonce_does_not_replace_the_login_nonce() {
        let mut candidates = CandidateAccumulator::default();
        let bytes = format!(
            r#"{{"Nonce":123456789012345678,"IRC":{{}},"HUB":{{}},"note":"end }} here","id":"{CURRENT_ACCOUNT}"}}{{"Nonce":111111111111111111}}"#
        );
        collect_candidates_at(bytes.as_bytes(), 0, &mut candidates);

        let selected = select_candidate(candidates).unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "123456789012345678");
    }

    #[test]
    fn a_nested_id_does_not_take_the_outer_nonce() {
        let mut candidates = CandidateAccumulator::default();
        let bytes =
            format!(r#"{{"Nonce":123456789012345678,"child":{{"id":"{CURRENT_ACCOUNT}"}}}}"#);
        collect_candidates_at(bytes.as_bytes(), 0, &mut candidates);

        assert!(matches!(
            select_candidate(candidates),
            Err(AcquisitionError::AuthorizationNotFound)
        ));
    }

    #[test]
    fn covered_single_url_copy_selects() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );

        let selected =
            super::select_with_coverage(candidates, super::Coverage::complete()).unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "123456789012345678");
    }

    #[test]
    fn covered_two_copy_singleton_selects() {
        let mut candidates = CandidateAccumulator::default();
        for location in [0, 1] {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                CURRENT_ACCOUNT,
                "123456789012345678",
                location,
            );
        }

        let selected =
            super::select_with_coverage(candidates, super::Coverage::complete()).unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
    }

    #[test]
    fn truncated_singleton_stays_unconfirmed() {
        // A partial scan cannot confirm a lone candidate.
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );

        assert!(matches!(
            super::select_with_coverage(
                candidates,
                super::Coverage {
                    complete: false,
                    skipped_bytes: 0
                },
            ),
            Err(AcquisitionError::AuthorizationUnconfirmed)
        ));
    }

    #[test]
    fn skipped_bytes_keep_singleton_unconfirmed() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );

        assert!(matches!(
            super::select_with_coverage(
                candidates,
                super::Coverage {
                    complete: true,
                    skipped_bytes: 1024
                },
            ),
            Err(AcquisitionError::AuthorizationUnconfirmed)
        ));
    }

    #[test]
    fn unfinished_login_singleton_stays_unconfirmed() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );

        assert!(matches!(
            super::select_with_coverage(
                candidates,
                super::Coverage {
                    complete: false,
                    skipped_bytes: 0,
                },
            ),
            Err(AcquisitionError::AuthorizationUnconfirmed)
        ));
    }

    #[test]
    fn covered_two_accounts_stay_ambiguous() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            "ffeeddccbbaa998877665544",
            "123456789012345678",
            1,
        );

        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn overflowed_candidates_stay_ambiguous() {
        let mut candidates = CandidateAccumulator::default();
        for index in 0..9_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                &format!("{index:024x}"),
                &format!("{}", index + 100_000),
                index,
            );
        }

        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn covered_empty_scan_is_not_found() {
        assert!(matches!(
            super::select_with_coverage(
                CandidateAccumulator::default(),
                super::Coverage::complete()
            ),
            Err(AcquisitionError::AuthorizationNotFound)
        ));
    }

    #[test]
    fn stale_mix_resolves_to_the_login_confirmed_nonce() {
        let mut candidates = CandidateAccumulator::default();
        for location in [0, 1] {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                CURRENT_ACCOUNT,
                "123456789012345670",
                location,
            );
        }
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            2,
        );
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            CURRENT_ACCOUNT,
            "123456789012345678",
            4096,
        );

        let selected =
            super::select_with_coverage(candidates, super::Coverage::complete()).unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "123456789012345678");
    }

    fn single_region_policy(fallback_bytes: usize) -> ScanPolicy {
        ScanPolicy {
            preferred_bytes: 4096,
            fallback_bytes,
            max_preferred_region_bytes: 4096,
            fallback_sample_bytes: 4096,
        }
    }

    fn file_backed_memory(bytes: Vec<u8>) -> TierMemory {
        TierMemory {
            regions: vec![(
                ReadableRegion::classified(0x1000, bytes.len(), RegionScanPriority::FileBacked),
                bytes,
            )],
        }
    }

    #[test]
    fn rescan_conflict_collapses_to_newer_nonce() {
        let stale = url_bytes(CURRENT_ACCOUNT, "123456789012345670");
        let current = url_bytes(CURRENT_ACCOUNT, "123456789012345678");
        let mut bytes = vec![0_u8; 12_288];
        for (offset, copy) in [(0, &stale), (256, &stale), (512, &stale), (8192, &current)] {
            bytes[offset..offset + copy.len()].copy_from_slice(copy);
        }
        let authorization = super::AuthorizationScanner::new(4096)
            .scan_with_policy(
                &file_backed_memory(bytes),
                &GameProcess::new(7),
                single_region_policy(4096),
            )
            .unwrap();
        assert_eq!(authorization.account_id(), CURRENT_ACCOUNT);
        assert_eq!(authorization.nonce(), "123456789012345678");
    }

    #[test]
    fn nine_same_account_overflow_refuses() {
        let mut candidates = CandidateAccumulator::default();
        for index in 0..9_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                CURRENT_ACCOUNT,
                &format!("{}", 100_000 + index),
                index,
            );
        }
        assert!(candidates.url.overflowed);
        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn recomputed_coverage_promotes_lone_pair() {
        let single = url_bytes(CURRENT_ACCOUNT, "123456789012345678");
        let mut bytes = vec![0_u8; 8192];
        bytes[..single.len()].copy_from_slice(&single);
        let selected = super::AuthorizationScanner::new(4096)
            .scan_with_policy(
                &file_backed_memory(bytes),
                &GameProcess::new(7),
                single_region_policy(4096),
            )
            .unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "123456789012345678");
    }

    #[test]
    fn finished_login_singleton_survives_skipped_bytes() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );
        let selected = super::select_with_coverage(
            candidates,
            super::Coverage {
                complete: true,
                skipped_bytes: 1,
            },
        )
        .unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
        assert_eq!(selected.nonce(), "123456789012345678");
    }

    #[test]
    fn sightings_elect_twenty_over_sixteen() {
        let mut candidates = CandidateAccumulator::default();
        for location in 0..20_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                CURRENT_ACCOUNT,
                "123456789012345678",
                location,
            );
        }
        for location in 0..16_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                "ffeeddccbbaa998877665544",
                "123456789012345678",
                1000 + location,
            );
        }
        let selected =
            super::select_with_coverage(candidates, super::Coverage::complete()).unwrap();
        assert_eq!(selected.account_id(), CURRENT_ACCOUNT);
    }

    #[test]
    fn same_account_cross_rank_singleton_contradiction_refuses() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            CURRENT_ACCOUNT,
            "987654321012345678",
            4096,
        );
        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn cross_rank_different_accounts_still_select() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            "ffeeddccbbaa998877665544",
            "123456789012345678",
            4096,
        );
        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn confident_url_yielding_to_a_different_agreed_pair_refuses() {
        let mut candidates = CandidateAccumulator::default();
        for location in 0..3_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                CURRENT_ACCOUNT,
                "123456789012345678",
                location,
            );
        }
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            "ffeeddccbbaa998877665544",
            "987654321012345678",
            3,
        );
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            "ffeeddccbbaa998877665544",
            "987654321012345678",
            4096,
        );
        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn url_singleton_with_login_overflow_refuses() {
        let mut candidates = CandidateAccumulator::default();
        record_pair(
            &mut candidates,
            CandidateRank::UrlEncoded,
            CURRENT_ACCOUNT,
            "123456789012345678",
            0,
        );
        for index in 0..9_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::LoginResponse,
                &format!("{index:024x}"),
                &format!("{}", index + 100_000),
                4096 + index,
            );
        }
        assert!(candidates.login.overflowed);
        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }

    #[test]
    fn login_singleton_with_url_overflow_refuses() {
        let mut candidates = CandidateAccumulator::default();
        for index in 0..9_u64 {
            record_pair(
                &mut candidates,
                CandidateRank::UrlEncoded,
                &format!("{index:024x}"),
                &format!("{}", index + 100_000),
                index,
            );
        }
        record_pair(
            &mut candidates,
            CandidateRank::LoginResponse,
            CURRENT_ACCOUNT,
            "123456789012345678",
            4096,
        );
        assert!(candidates.url.overflowed);
        assert!(matches!(
            super::select_with_coverage(candidates, super::Coverage::complete()),
            Err(AcquisitionError::AuthorizationAmbiguous)
        ));
    }
}
