//! Scans ranges on a few threads, with the result a single thread would give.

use std::{
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use zeroize::Zeroizing;

use super::{CANDIDATE_OVERLAP, CandidateAccumulator, ScanRange, ScanTarget, scan_segment};
use crate::AcquisitionError;

/// Swapped-out game memory gains most from this: each thread waits on its own page.
const SCAN_THREADS: usize = 4;
const SEGMENT_BYTES: usize = 8 * 1024 * 1024;

/// Part of `ranges[range]`, starting at `start` within it.
struct Segment {
    range: usize,
    start: usize,
    len: usize,
}

struct Scanned {
    candidates: CandidateAccumulator,
    outcome: Result<(usize, u64), AcquisitionError>,
}

/// Scan every range, returning bytes read and bytes skipped. A range ends at its first unreadable
/// address, so anything a later segment of it found is dropped, as one thread never gets there.
pub(super) fn scan_ranges(
    target: ScanTarget<'_>,
    ranges: &[ScanRange],
    candidates: &mut CandidateAccumulator,
    chunk_size: usize,
) -> Result<(usize, u64), AcquisitionError> {
    // Whole chunks per segment keep the read boundaries where one thread would put them.
    let segment_bytes = SEGMENT_BYTES.next_multiple_of(chunk_size);
    let segments = ranges
        .iter()
        .enumerate()
        .flat_map(|(range, whole)| {
            (0..whole.len)
                .step_by(segment_bytes)
                .map(move |start| Segment {
                    range,
                    start,
                    len: segment_bytes.min(whole.len - start),
                })
        })
        .collect::<Vec<_>>();
    let scanned = segments
        .iter()
        .map(|_| Mutex::new(None))
        .collect::<Vec<_>>();
    let next = AtomicUsize::new(0);
    let work = || {
        let mut buffer = Zeroizing::new(vec![0_u8; chunk_size.max(CANDIDATE_OVERLAP)]);
        while let Some((segment, slot)) = {
            let index = next.fetch_add(1, Ordering::Relaxed);
            segments.get(index).zip(scanned.get(index))
        } {
            let whole = ranges[segment.range];
            let mut found = CandidateAccumulator::default();
            let outcome = scan_segment(
                target,
                ScanRange::new(whole.region, whole.offset + segment.start, segment.len),
                CANDIDATE_OVERLAP.min(segment.start),
                &mut buffer,
                &mut found,
                chunk_size,
            );
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(Scanned {
                candidates: found,
                outcome,
            });
        }
    };
    thread::scope(|scope| {
        for _ in 1..SCAN_THREADS.min(segments.len()) {
            // This thread works too, so a failed spawn only costs speed.
            let _ = thread::Builder::new()
                .name("login-scan".into())
                .spawn_scoped(scope, work);
        }
        work();
    });

    let mut read_total = 0;
    let mut skipped_total = 0;
    let mut ended = None;
    for (segment, slot) in segments.iter().zip(scanned) {
        if ended == Some(segment.range) {
            skipped_total += segment.len as u64;
            continue;
        }
        let scanned = slot
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .expect("every segment was scanned");
        let (read, skipped) = scanned.outcome?;
        candidates.merge(scanned.candidates);
        read_total += read;
        skipped_total += skipped;
        if skipped != 0 {
            ended = Some(segment.range);
        }
    }
    Ok((read_total, skipped_total))
}

#[cfg(test)]
mod tests {
    use super::super::{candidate_counts, scan_range};
    use super::*;
    use crate::{GameProcess, MemoryReader, ReadableRegion, RegionScanPriority};

    const MB: usize = 1024 * 1024;

    /// A page that reads as nothing, or as an error when the flag is set.
    type BadPage = Option<(usize, bool)>;

    struct Regions(Vec<(ReadableRegion, Vec<u8>, BadPage)>);

    impl MemoryReader for Regions {
        fn readable_regions(
            &self,
            _: &GameProcess,
        ) -> Result<Vec<ReadableRegion>, AcquisitionError> {
            Ok(self.0.iter().map(|(region, ..)| *region).collect())
        }

        fn read_at(
            &self,
            process: &GameProcess,
            address: u64,
            output: &mut [u8],
        ) -> Result<usize, AcquisitionError> {
            let (region, bytes, bad) = self
                .0
                .iter()
                .find(|(region, ..)| {
                    address >= region.start() && address < region.start() + region.len() as u64
                })
                .expect("reads stay inside a region");
            let start = usize::try_from(address - region.start()).unwrap();
            let mut end = (start + output.len()).min(bytes.len());
            if let Some((page, fails)) = *bad {
                if (page..page + 4096).contains(&start) {
                    return if fails {
                        Err(AcquisitionError::MemoryReadFailed { pid: process.pid() })
                    } else {
                        Ok(0)
                    };
                }
                if start < page {
                    end = end.min(page);
                }
            }
            output[..end - start].copy_from_slice(&bytes[start..end]);
            Ok(end - start)
        }
    }

    fn region(index: u64, len: usize, logins: &[(usize, u64)]) -> (ReadableRegion, Vec<u8>) {
        let mut bytes = vec![b'.'; len];
        for (offset, nonce) in logins {
            let nonce = 123_456_789_012_345_000 + nonce;
            let login = format!(
                r#"{{"Nonce":{nonce},"Pad":"{}","id":"00112233445566778899aabb"}}"#,
                "x".repeat(700)
            );
            bytes[*offset..offset + login.len()].copy_from_slice(login.as_bytes());
        }
        (
            ReadableRegion::classified(index << 32, len, RegionScanPriority::WritableAnonymous),
            bytes,
        )
    }

    type Found = (
        Vec<(String, Vec<u64>, usize)>,
        (usize, usize, bool, usize, bool),
    );

    fn found(candidates: &CandidateAccumulator) -> Found {
        let logins = candidates
            .login
            .candidates
            .iter()
            .map(|login| {
                (
                    login.authorization.nonce().to_owned(),
                    login.locations.clone(),
                    login.sightings,
                )
            })
            .collect();
        (logins, candidate_counts(candidates))
    }

    /// Both scans of `memory`, which must agree on everything they report.
    fn compare(memory: &Regions) -> Result<(usize, u64, Found), AcquisitionError> {
        let process = GameProcess::new(7);
        let target = ScanTarget {
            memory,
            process: &process,
        };
        let ranges = memory
            .0
            .iter()
            .map(|(region, ..)| ScanRange::whole(*region))
            .collect::<Vec<_>>();

        let mut one = CandidateAccumulator::default();
        let mut buffer = Zeroizing::new(vec![0; MB]);
        let serial = ranges.iter().try_fold((0, 0), |(read, skipped), range| {
            scan_range(target, *range, &mut buffer, &mut one, MB)
                .map(|(more, missed)| (read + more, skipped + missed))
        });
        let mut many = CandidateAccumulator::default();
        let parallel = scan_ranges(target, &ranges, &mut many, MB);

        assert_eq!(parallel, serial);
        if serial.is_ok() {
            assert_eq!(found(&many), found(&one));
        }
        serial.map(|(read, skipped)| (read, skipped, found(&one)))
    }

    #[test]
    fn segments_find_what_one_thread_finds_including_across_their_seams() {
        // The first login straddles a segment seam; nonces repeat and differ across regions.
        let (a, a_bytes) = region(1, 20 * MB, &[(8 * MB - 400, 11), (19 * MB, 12)]);
        let (b, b_bytes) = region(2, 3 * MB + 77, &[(0, 11), (2 * MB, 13)]);
        let (_, _, (logins, _)) =
            compare(&Regions(vec![(a, a_bytes, None), (b, b_bytes, None)])).unwrap();
        assert_eq!(logins.len(), 3);
        assert_eq!(logins[0].2, 2);
    }

    #[test]
    fn a_range_still_ends_at_its_first_unreadable_page() {
        for page in [0, 3 * MB + 4096, 8 * MB - 4096, 8 * MB] {
            let (a, bytes) = region(1, 20 * MB, &[(15 * MB, 11)]);
            let (b, after) = region(2, MB, &[(500, 12)]);
            let (read, skipped, (logins, _)) = compare(&Regions(vec![
                (a, bytes, Some((page, false))),
                (b, after, None),
            ]))
            .unwrap();
            assert_eq!((read, skipped), (page + MB, (20 * MB - page) as u64));
            assert_eq!(logins.len(), 1);
        }
    }

    #[test]
    fn a_failed_read_fails_the_scan() {
        let (a, bytes) = region(1, 20 * MB, &[(500, 11)]);
        let error = compare(&Regions(vec![(a, bytes, Some((12 * MB, true)))])).unwrap_err();
        assert_eq!(error, AcquisitionError::MemoryReadFailed { pid: 7 });
    }

    #[test]
    fn too_many_distinct_logins_still_overflow() {
        let logins = (0..12)
            .map(|index| (index * 3 * MB / 2, 100 + index as u64))
            .collect::<Vec<_>>();
        let (a, bytes) = region(1, 20 * MB, &logins);
        let (_, _, (_, counts)) = compare(&Regions(vec![(a, bytes, None)])).unwrap();
        assert!(counts.4);
    }
}
