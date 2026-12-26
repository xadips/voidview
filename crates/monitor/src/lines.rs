//! Parse timestamps and inventory-sync markers from EE.log.
//!
//! Lines use engine uptime; the session's UTC marker anchors them to wall time. Uptime drift
//! estimates event time because EE.log is flushed lazily.
/// The line that means the account's inventory was just synced.
const INVENTORY_SYNC_MARKER: &[u8] = b"Inventory sync done";

/// How far before attachment a line may still have happened and count as fresh. `EE.log` reaches
/// this process seconds after the events it describes, measured at about 7.5 s, so a line written
/// just after attach can carry a timestamp from just before it.
pub const ATTACH_GRACE_SECS: u64 = 60;

/// A reward trigger older than this describes a screen that is gone: the vote window is 15 s,
/// and observed flush delays range from 10 to 26 s.
pub const REWARD_STALE_LIMIT_MS: u64 = 20_000;

/// Whether `bytes` holds a complete line that reports an inventory sync. A line still being
/// written (no newline yet) does not count; its tail would otherwise trigger twice.
#[cfg(any(test, feature = "test-support"))]
pub fn contains_inventory_sync_trigger(bytes: &[u8]) -> bool {
    let Some(complete) = bytes.iter().rposition(|byte| *byte == b'\n') else {
        return false;
    };
    bytes[..complete]
        .split(|byte| *byte == b'\n')
        .any(is_inventory_sync_line)
}

/// Parse only engine session markers, returning no identity or line contents.
pub(crate) fn session_boundary(line: &[u8]) -> Option<runtime_api::Observation> {
    let at = line.iter().position(|byte| byte.is_ascii_whitespace())?;
    leading_uptime_ms(line)?;
    let component = line[at..].trim_ascii_start();
    if component.starts_with(b"Sys [Info]: Logged in ") {
        Some(runtime_api::Observation::AccountLogin)
    } else if component.starts_with(b"Sys [Info]: Logged out") {
        Some(runtime_api::Observation::AccountLogout)
    } else {
        None
    }
}

/// Enqueue identity-free boundaries before the corresponding coalesced refresh.
pub(crate) fn record_session_line(
    line: &[u8],
    gate: &mut crate::engine::RefreshGate,
    out: &mut Vec<runtime_api::Observation>,
) {
    if let Some(boundary) = session_boundary(line) {
        if matches!(boundary, runtime_api::Observation::AccountLogout) {
            gate.cancel();
        }
        out.push(boundary);
    }
    if is_inventory_sync_line(line) {
        out.push(runtime_api::Observation::InventoryVerificationRequired);
        gate.request();
    }
}

/// Whether one line (without its newline) reports an inventory sync.
pub fn is_inventory_sync_line(line: &[u8]) -> bool {
    line.windows(INVENTORY_SYNC_MARKER.len())
        .any(|window| window == INVENTORY_SYNC_MARKER)
}

/// The lines of `bytes`, which must end at a line end (or be empty), without their line ends.
pub(crate) fn complete_lines(bytes: &[u8]) -> Vec<&[u8]> {
    let mut lines: Vec<&[u8]> = bytes
        .split(|byte| *byte == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .collect();
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines
}

/// Network records can be flushed late with an older timestamp than adjacent engine lines.
pub(crate) fn is_authoritative_uptime(line: &[u8]) -> bool {
    line.split(|byte| byte.is_ascii_whitespace())
        .filter(|part| !part.is_empty())
        .nth(1)
        != Some(b"Net".as_slice())
}

/// The engine uptime a line opens with, in milliseconds, when it opens with one at all.
pub fn leading_uptime_ms(line: &[u8]) -> Option<u64> {
    let end = line
        .iter()
        .position(|byte| *byte == b' ' || *byte == b'\t')
        .unwrap_or(line.len());
    let token = std::str::from_utf8(&line[..end]).ok()?;
    let (seconds, fraction) = token.split_once('.')?;
    if seconds.is_empty()
        || fraction.is_empty()
        || !seconds.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let millis = fraction
        .bytes()
        .chain(std::iter::repeat(b'0'))
        .take(3)
        .fold(0_u64, |value, digit| value * 10 + u64::from(digit - b'0'));
    seconds
        .parse::<u64>()
        .ok()?
        .checked_mul(1000)?
        .checked_add(millis)
}

/// Unix seconds of the session a chunk of `EE.log` belongs to, taken from the `[UTC: ...]` clock
/// the game writes near the top of every log. Lines carry only engine uptime, so this is the only
/// place a log says when it happened.
pub fn session_start_utc(bytes: &[u8]) -> Option<u64> {
    let start = find(bytes, b"[UTC: ")? + b"[UTC: ".len();
    let end = start + find(&bytes[start..], b"]")?;
    let clock = std::str::from_utf8(&bytes[start..end]).ok()?;
    civil_from_clock(clock)
}

/// Byte offset of the line carrying the latest `[UTC: ...]` clock and its Unix seconds.
pub fn latest_session_start(bytes: &[u8]) -> Option<(usize, u64)> {
    let mut pos = bytes.len();
    while let Some(rel) = bytes[..pos]
        .windows(b"[UTC: ".len())
        .rposition(|window| window == b"[UTC: ")
    {
        let start = rel + b"[UTC: ".len();
        if let Some(len) = find(&bytes[start..], b"]")
            && let Ok(clock) = std::str::from_utf8(&bytes[start..start + len])
            && let Some(utc) = civil_from_clock(clock)
        {
            let line_start = bytes[..rel]
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |newline| newline + 1);
            return Some((line_start, utc));
        }
        pos = rel;
    }
    None
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// `Sat Aug 22 02:01:50 2026` as seconds since the epoch. The weekday is parsed past, not checked.
fn civil_from_clock(clock: &str) -> Option<u64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut fields = clock.split_whitespace();
    fields.next()?;
    let month_name = fields.next()?;
    let month = u32::try_from(MONTHS.iter().position(|name| *name == month_name)?).ok()? + 1;
    let day = fields.next()?.parse::<u8>().ok()?;
    let mut clock_time = fields.next()?.split(':');
    let hour = clock_time.next()?.parse::<u8>().ok()?;
    let minute = clock_time.next()?.parse::<u8>().ok()?;
    let second = clock_time.next()?.parse::<u8>().ok()?;
    let year = fields.next()?.parse::<i32>().ok()?;
    let month = time::Month::try_from(u8::try_from(month).ok()?).ok()?;
    let date = time::Date::from_calendar_date(year, month, day).ok()?;
    let time = time::Time::from_hms(hour, minute, second).ok()?;
    u64::try_from(date.with_time(time).assume_utc().unix_timestamp()).ok()
}

/// Byte offset of the first line at or after `floor` on the log's wall clock, or `None` when every
/// line is older. A line's wall time is the session start plus its leading uptime; a line without
/// one (the game drops it on a few shutdown lines) rides the uptime of the line above.
pub fn stale_prefix_end(bytes: &[u8], session_start: u64, floor: u64) -> Option<usize> {
    let mut uptime_ms = 0_u64;
    let mut fresh = |line: &[u8]| -> bool {
        if let Some(parsed) = leading_uptime_ms(line) {
            uptime_ms = parsed;
        }
        session_start.saturating_mul(1000).saturating_add(uptime_ms) >= floor.saturating_mul(1000)
    };
    let mut line_start = 0;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            if fresh(&bytes[line_start..index]) {
                return Some(line_start);
            }
            line_start = index + 1;
        }
    }
    if line_start < bytes.len() && fresh(&bytes[line_start..]) {
        return Some(line_start);
    }
    None
}

/// Where a from-zero read of a replacement `EE.log` may start, given the moment the monitor
/// attached to the game process it reads for. `None` means the whole file predates the session
/// and none of it may be replayed.
///
/// A prefix flip on 2026-08-22 is why this exists: the resolved path moved between
/// Wine prefixes a second after attach, the flip reset the read offset to zero, and the
/// morning's fissure replayed as if it were live. A file that cannot be placed in time at all is
/// treated as stale: a missed reward is quieter than a false report.
pub fn rotation_keep_from(
    bytes: &[u8],
    file_created_unix: Option<u64>,
    attached_since: Option<u64>,
) -> Option<usize> {
    let Some(attached) = attached_since else {
        return Some(0);
    };
    let floor = attached.saturating_sub(ATTACH_GRACE_SECS);
    if let Some((session_offset, session_start)) = latest_session_start(bytes) {
        return stale_prefix_end(&bytes[session_offset..], session_start, floor)
            .map(|keep| session_offset + keep);
    }
    if file_created_unix.is_some_and(|created| created >= floor) {
        return Some(0);
    }
    None
}

/// Estimates how long file lines trail the events they describe, from the least drift between
/// the engine uptime and the reader's clock seen so far.
///
/// A batch is judged as a whole, newest line first: lines that reach the reader in one flush were
/// all read at the same instant, so each one's age is its distance from the newest line plus the
/// drift of that newest line.
#[derive(Debug, Default)]
pub struct UptimeTracker {
    offset_ms: Option<i128>,
    last_authoritative_uptime_ms: Option<u64>,
    last_staleness_ms: u64,
}

impl UptimeTracker {
    /// A restart of the game resets the uptime by more than this.
    const RESTART_DROP_MS: u64 = 5_000;

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The staleness of each line of one read, in milliseconds, given the uptime each line opens
    /// with (`None` for lines without one, which inherit the batch's latest known delay) and the
    /// reader's monotonic clock when the batch was read.
    #[cfg(any(test, feature = "test-support"))]
    pub fn observe_batch(&mut self, uptimes: &[Option<u64>], now_ms: u64) -> Vec<u64> {
        self.observe_batch_split(uptimes, now_ms, |_| true).0
    }

    /// Like `observe_batch`, also returning the index of the latest in-batch restart (`0`
    /// when none happened). Lines before that index belong to the previous process and count as
    /// beyond [`REWARD_STALE_LIMIT_MS`] so live reward triggers are dropped.
    pub(crate) fn observe_batch_split(
        &mut self,
        uptimes: &[Option<u64>],
        now_ms: u64,
        authoritative: impl Fn(usize) -> bool,
    ) -> (Vec<u64>, Option<usize>) {
        let mut restart_at = None;
        let mut previous = self.last_authoritative_uptime_ms;
        for (index, uptime) in uptimes.iter().enumerate() {
            let Some(uptime) = uptime.filter(|_| authoritative(index)) else {
                continue;
            };
            if previous.is_some_and(|last| uptime.saturating_add(Self::RESTART_DROP_MS) < last) {
                restart_at = Some(index);
                self.offset_ms = None;
            }
            previous = Some(uptime);
        }
        self.last_authoritative_uptime_ms = previous;
        let split = restart_at.unwrap_or(0);
        let drift = |uptime: u64| i128::from(now_ms) - i128::from(uptime);
        for uptime in uptimes[split..].iter().flatten() {
            let offset = drift(*uptime);
            if self.offset_ms.is_none_or(|known| offset < known) {
                self.offset_ms = Some(offset);
            }
        }
        let mut stalenesses = Vec::with_capacity(uptimes.len());
        for (index, uptime) in uptimes.iter().enumerate() {
            if index < split {
                stalenesses.push(REWARD_STALE_LIMIT_MS + 1);
                continue;
            }
            match uptime {
                Some(uptime) => {
                    let base = self.offset_ms.unwrap_or_else(|| drift(*uptime));
                    let staleness = u64::try_from((drift(*uptime) - base).max(0)).unwrap_or(0);
                    self.last_staleness_ms = staleness;
                    stalenesses.push(staleness);
                }
                None => stalenesses.push(self.last_staleness_ms),
            }
        }
        (stalenesses, restart_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uptime_prefixes_parse_to_milliseconds() {
        assert_eq!(
            leading_uptime_ms(b"2535.221 Sys [Info]: x"),
            Some(2_535_221)
        );
        assert_eq!(leading_uptime_ms(b"0.028\tSys"), Some(28));
        assert_eq!(leading_uptime_ms(b"10.5 Sys"), Some(10_500));
        assert_eq!(leading_uptime_ms(b"no uptime here"), None);
        assert_eq!(leading_uptime_ms(b"12 Sys"), None);
        assert_eq!(leading_uptime_ms(b"-1.000 Sys"), None);
        assert_eq!(leading_uptime_ms(b"1e5.000 Sys"), None);
        assert_eq!(leading_uptime_ms(b""), None);
    }

    #[test]
    fn the_first_batch_judges_lines_against_its_newest() {
        let mut tracker = UptimeTracker::default();
        // Read at t=100 s; the newest line is from uptime 99 s, the oldest from 79 s.
        let stalenesses =
            tracker.observe_batch(&[Some(79_000), None, Some(90_000), Some(99_000)], 100_000);
        assert_eq!(stalenesses, vec![20_000, 20_000, 9_000, 0]);
    }

    #[test]
    fn a_later_flush_that_trails_the_best_known_drift_is_stale() {
        let mut tracker = UptimeTracker::default();
        tracker.observe_batch(&[Some(10_000)], 11_000);
        // Same drift (1 s) a minute later: fresh.
        assert_eq!(tracker.observe_batch(&[Some(70_000)], 71_000), vec![0]);
        // The next line is read 25 s after it happened.
        assert_eq!(
            tracker.observe_batch(&[Some(80_000)], 106_000),
            vec![25_000]
        );
    }

    #[test]
    fn a_game_restart_forgets_the_drift() {
        let mut tracker = UptimeTracker::default();
        tracker.observe_batch(&[Some(500_000)], 501_000);
        // The next process starts its uptime again, with a different offset from our clock.
        assert_eq!(tracker.observe_batch(&[Some(3_000)], 900_000), vec![0]);
    }

    #[test]
    fn asynchronous_records_keep_their_staleness_without_masking_a_restart() {
        let mut tracker = UptimeTracker::default();
        assert_eq!(
            tracker.observe_batch_split(&[Some(100_000)], 110_000, |_| true),
            (vec![0], None)
        );
        assert_eq!(
            tracker.observe_batch_split(&[Some(70_000)], 111_000, |_| false),
            (vec![31_000], None)
        );
        assert_eq!(
            tracker.observe_batch_split(&[Some(102_000)], 112_000, |_| true),
            (vec![0], None)
        );
        assert_eq!(
            tracker.observe_batch_split(&[Some(3_000)], 113_000, |_| true),
            (vec![0], Some(0))
        );
    }

    #[test]
    fn a_restart_inside_one_batch_only_judges_the_new_session() {
        let mut tracker = UptimeTracker::default();
        tracker.observe_batch(&[Some(500_000)], 501_000);
        let stalenesses =
            tracker.observe_batch(&[Some(499_000), None, Some(1_000), Some(4_000)], 900_000);
        assert_eq!(
            stalenesses,
            vec![
                REWARD_STALE_LIMIT_MS + 1,
                REWARD_STALE_LIMIT_MS + 1,
                3_000,
                0
            ]
        );
    }

    #[test]
    fn latest_session_start_picks_the_last_valid_clock() {
        let log = b"0.028 Sys [Diag]: Current time: x [UTC: Fri Aug 21 15:01:50 2026]\n\
                    10.000 Sys [Info]: older\n\
                    0.028 Sys [Diag]: Current time: x [UTC: Sat Aug 22 02:01:50 2026]\n\
                    1.000 Sys [Info]: newer\n";
        let second = log
            .windows(b"0.028".len())
            .rposition(|w| w == b"0.028")
            .unwrap();
        assert_eq!(latest_session_start(log), Some((second, 1_787_364_110)));
    }

    #[test]
    fn inventory_sync_needs_a_complete_line() {
        assert!(contains_inventory_sync_trigger(
            b"123 Inventory sync done\n"
        ));
        assert!(!contains_inventory_sync_trigger(b"123 Inventory sync do"));
        assert!(!contains_inventory_sync_trigger(b"123 Inventory sync done"));
        assert!(!contains_inventory_sync_trigger(
            b"authorization request done\n"
        ));
    }
}
