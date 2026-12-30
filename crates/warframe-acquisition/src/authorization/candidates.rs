use memchr::memmem;
use zeroize::Zeroizing;

use crate::{AcquisitionError, InventoryAuthorization};

pub(super) const LOGIN_SEARCH_DISTANCE: usize = 2048;
const CONFIDENT_URL_COPIES: usize = 3;
const MAX_DISTINCT_CANDIDATES_PER_RANK: usize = 8;
const MAX_LOCATIONS_PER_CANDIDATE: usize = 16;
const URL_ACCOUNT_MARKER: &[u8] = b"accountId=";
const URL_NONCE_MARKER: &[u8] = b"&nonce=";
const LOGIN_ID_MARKER: &[u8] = b"\"id\"";
const LOGIN_NONCE_MARKER: &[u8] = b"\"Nonce\"";

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum CandidateRank {
    LoginResponse,
    UrlEncoded,
}

pub(super) struct Candidate {
    pub(super) rank: CandidateRank,
    pub(super) authorization: InventoryAuthorization,
    pub(super) location: u64,
}

#[derive(Default)]
pub(crate) struct CandidateAccumulator {
    pub(super) login: CandidateSet,
    pub(super) url: CandidateSet,
}

#[derive(Default)]
pub(super) struct CandidateSet {
    pub(super) candidates: Vec<CountedCandidate>,
    pub(super) overflowed: bool,
}

pub(super) struct CountedCandidate {
    pub(super) authorization: InventoryAuthorization,
    pub(super) locations: Vec<u64>,
    pub(super) sightings: usize,
}

impl CandidateSet {
    /// Add what a later part of the same scan found.
    fn merge(&mut self, later: Self) {
        self.overflowed |= later.overflowed;
        for mut candidate in later.candidates {
            let Some(existing) = self.candidates.iter_mut().find(|existing| {
                existing.authorization.account_id() == candidate.authorization.account_id()
                    && existing.authorization.nonce() == candidate.authorization.nonce()
            }) else {
                if self.candidates.len() < MAX_DISTINCT_CANDIDATES_PER_RANK {
                    self.candidates.push(candidate);
                } else {
                    self.overflowed = true;
                }
                continue;
            };
            let listed = candidate.locations.len();
            candidate
                .locations
                .retain(|location| !existing.locations.contains(location));
            // Sightings past the location cap have no address left to compare.
            existing.sightings = existing
                .sightings
                .saturating_add(candidate.sightings - (listed - candidate.locations.len()));
            let room = MAX_LOCATIONS_PER_CANDIDATE - existing.locations.len();
            existing
                .locations
                .extend(candidate.locations.into_iter().take(room));
        }
    }

    /// Keep only the newest nonce per account; ambiguity across accounts remains an error.
    pub(super) fn collapse_stale_nonces(&mut self) {
        let mut newest: Vec<usize> = Vec::new();
        for index in 0..self.candidates.len() {
            match newest.iter_mut().find(|kept| {
                self.candidates[**kept].authorization.account_id()
                    == self.candidates[index].authorization.account_id()
            }) {
                Some(kept) => {
                    if nonce_value(&self.candidates[index]) > nonce_value(&self.candidates[*kept]) {
                        *kept = index;
                    }
                }
                None => newest.push(index),
            }
        }
        if newest.len() == self.candidates.len() {
            return;
        }
        newest.sort_unstable();
        let mut index = 0;
        self.candidates.retain(|_| {
            let keep = newest.binary_search(&index).is_ok();
            index += 1;
            keep
        });
        // Overflow records pairs the accumulator never kept, so it still refuses below.
    }
}

fn nonce_value(candidate: &CountedCandidate) -> u64 {
    candidate
        .authorization
        .nonce()
        .parse::<u64>()
        .unwrap_or_default()
}

impl CandidateAccumulator {
    pub(super) fn record(&mut self, candidate: Candidate) {
        let set = match candidate.rank {
            CandidateRank::LoginResponse => &mut self.login,
            CandidateRank::UrlEncoded => &mut self.url,
        };
        if let Some(existing) = set.candidates.iter_mut().find(|existing| {
            existing.authorization.account_id() == candidate.authorization.account_id()
                && existing.authorization.nonce() == candidate.authorization.nonce()
        }) {
            if !existing.locations.contains(&candidate.location) {
                existing.sightings = existing.sightings.saturating_add(1);
                if existing.locations.len() < MAX_LOCATIONS_PER_CANDIDATE {
                    existing.locations.push(candidate.location);
                }
            }
        } else if set.candidates.len() < MAX_DISTINCT_CANDIDATES_PER_RANK {
            set.candidates.push(CountedCandidate {
                authorization: candidate.authorization,
                locations: vec![candidate.location],
                sightings: 1,
            });
        } else {
            set.overflowed = true;
        }
    }

    pub(super) fn merge(&mut self, later: Self) {
        self.login.merge(later.login);
        self.url.merge(later.url);
    }

    fn take_confident_url(&mut self) -> Option<InventoryAuthorization> {
        if self.url.overflowed {
            return None;
        }
        // Locations cap out, so the unbounded sightings elect instead of tying at the cap.
        let highest = self
            .url
            .candidates
            .iter()
            .map(|candidate| candidate.sightings)
            .max()?;
        if highest < CONFIDENT_URL_COPIES
            || self
                .url
                .candidates
                .iter()
                .filter(|candidate| candidate.sightings == highest)
                .count()
                != 1
        {
            return None;
        }
        let index = self
            .url
            .candidates
            .iter()
            .position(|candidate| candidate.sightings == highest)
            .expect("unique maximum exists");
        Some(self.url.candidates.swap_remove(index).authorization)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.login.candidates.is_empty()
            && self.url.candidates.is_empty()
            && !self.login.overflowed
            && !self.url.overflowed
    }

    #[cfg(test)]
    pub(super) fn retained_candidate_count(&self) -> usize {
        self.login.candidates.len() + self.url.candidates.len()
    }
}

#[cfg(test)]
pub(super) fn collect_candidates(bytes: &[u8], output: &mut CandidateAccumulator) {
    collect_candidates_at(bytes, 0, output);
}

pub(super) fn collect_candidates_at(bytes: &[u8], base: u64, output: &mut CandidateAccumulator) {
    collect_url_candidates(bytes, base, output);
    collect_login_candidates(bytes, base, output);
}

fn collect_url_candidates(bytes: &[u8], base: u64, output: &mut CandidateAccumulator) {
    for marker_start in find_all(bytes, URL_ACCOUNT_MARKER) {
        let account_start = marker_start + URL_ACCOUNT_MARKER.len();
        let account_end = account_start + 24;
        let nonce_marker_end = account_end + URL_NONCE_MARKER.len();
        if nonce_marker_end > bytes.len()
            || !is_account_id(&bytes[account_start..account_end])
            || &bytes[account_end..nonce_marker_end] != URL_NONCE_MARKER
        {
            continue;
        }

        let Some(nonce_end) = numeric_value_end(bytes, nonce_marker_end) else {
            continue;
        };
        push_candidate(
            output,
            CandidateRank::UrlEncoded,
            &bytes[account_start..account_end],
            &bytes[nonce_marker_end..nonce_end],
            base.saturating_add(marker_start as u64),
        );
    }
}

fn collect_login_candidates(bytes: &[u8], base: u64, output: &mut CandidateAccumulator) {
    for marker_start in find_all(bytes, LOGIN_ID_MARKER) {
        let Some((account, after_account)) =
            quoted_json_value(bytes, marker_start + LOGIN_ID_MARKER.len())
        else {
            continue;
        };
        if !is_account_id(account) || !object_key(bytes, marker_start) {
            continue;
        }

        let Some((nonce_start, nonce_end)) = login_nonce_near(bytes, marker_start, after_account)
        else {
            continue;
        };
        push_candidate(
            output,
            CandidateRank::LoginResponse,
            account,
            &bytes[nonce_start..nonce_end],
            base.saturating_add(marker_start as u64),
        );
    }
}

/// One `"Nonce"` within [`LOGIN_SEARCH_DISTANCE`] of `"id"`, on either side, when no object
/// boundary separates them. The live login object continues far past these two fields, so the
/// pair does not require the rest of that object to fit in the window.
fn login_nonce_near(
    bytes: &[u8],
    id_marker_start: usize,
    after_account: usize,
) -> Option<(usize, usize)> {
    let forward_end = after_account
        .saturating_add(LOGIN_SEARCH_DISTANCE)
        .min(bytes.len());
    let backward_start = id_marker_start.saturating_sub(LOGIN_SEARCH_DISTANCE);
    let forward = nonces_after(bytes, after_account, forward_end);
    let backward = nonces_before(bytes, backward_start, id_marker_start);
    match (backward, forward) {
        (NonceSide::One(bounds), NonceSide::None) => Some(bounds),
        (NonceSide::None, NonceSide::One(bounds)) => Some(bounds),
        _ => None,
    }
}

enum NonceSide {
    None,
    One((usize, usize)),
    Many,
}

fn nonces_after(bytes: &[u8], start: usize, end: usize) -> NonceSide {
    let mut found = NonceSide::None;
    let mut depth = 0_i32;
    let mut in_string = false;
    let mut escaped = false;
    let mut cursor = start;
    while cursor < end {
        let byte = bytes[cursor];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            cursor += 1;
            continue;
        }
        if depth == 0
            && bytes[cursor..end].starts_with(LOGIN_NONCE_MARKER)
            && object_key(bytes, cursor)
            && let Some(bounds) = parse_login_nonce(bytes, cursor)
        {
            found = match found {
                NonceSide::None => NonceSide::One(bounds),
                _ => NonceSide::Many,
            };
            cursor = bounds.1;
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            _ => {}
        }
        cursor += 1;
    }
    found
}

fn nonces_before(bytes: &[u8], start: usize, id_marker_start: usize) -> NonceSide {
    let Some(area) = bytes.get(start..id_marker_start) else {
        return NonceSide::None;
    };
    let mut found = NonceSide::None;
    for relative in find_all(area, LOGIN_NONCE_MARKER) {
        let marker = start + relative;
        if !object_key(bytes, marker) {
            continue;
        }
        let Some(bounds) = parse_login_nonce(bytes, marker) else {
            continue;
        };
        if !reaches_id_in_same_object(bytes, bounds.1, id_marker_start) {
            continue;
        }
        found = match found {
            NonceSide::None => NonceSide::One(bounds),
            _ => NonceSide::Many,
        };
    }
    found
}

fn reaches_id_in_same_object(bytes: &[u8], from: usize, id_marker_start: usize) -> bool {
    let mut depth = 0_i32;
    let mut in_string = false;
    let mut escaped = false;
    let mut cursor = from;
    while cursor < id_marker_start {
        let byte = bytes[cursor];
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            cursor += 1;
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            _ => {}
        }
        cursor += 1;
    }
    depth == 0 && !in_string
}

fn object_key(bytes: &[u8], marker_start: usize) -> bool {
    let mut index = marker_start;
    while index > 0 {
        index -= 1;
        match bytes[index] {
            b' ' | b'\t' | b'\n' | b'\r' => continue,
            b'{' | b',' => return true,
            _ => return false,
        }
    }
    false
}

fn parse_login_nonce(bytes: &[u8], marker_start: usize) -> Option<(usize, usize)> {
    let marker_end = marker_start + LOGIN_NONCE_MARKER.len();
    let nonce_start = json_number_start(bytes, marker_end)?;
    let nonce_end = numeric_value_end(bytes, nonce_start)?;
    Some((nonce_start, nonce_end))
}

fn push_candidate(
    output: &mut CandidateAccumulator,
    rank: CandidateRank,
    account: &[u8],
    nonce: &[u8],
    location: u64,
) {
    if !(5..=20).contains(&nonce.len()) {
        return;
    }
    let Ok(nonce_text) = std::str::from_utf8(nonce) else {
        return;
    };
    if nonce_text.parse::<u64>().is_err() {
        return;
    }

    let account_id = Zeroizing::new(String::from_utf8(account.to_vec()).expect("validated ASCII"));
    let nonce = Zeroizing::new(String::from_utf8(nonce.to_vec()).expect("validated ASCII"));
    let authorization = InventoryAuthorization::from_zeroizing(account_id, nonce);
    output.record(Candidate {
        rank,
        authorization,
        location,
    });
}

#[derive(Clone, Copy)]
pub(crate) struct Coverage {
    pub complete: bool,
    pub skipped_bytes: u64,
}

impl Coverage {
    #[cfg(test)]
    pub(crate) fn complete() -> Self {
        Self {
            complete: true,
            skipped_bytes: 0,
        }
    }
}

enum Agreement {
    None,
    Single(InventoryAuthorization),
    Multiple,
}

fn agreement(candidates: &CandidateAccumulator) -> Agreement {
    if candidates.url.overflowed || candidates.login.overflowed {
        return Agreement::None;
    }
    let mut agreed: Option<&CountedCandidate> = None;
    for url in &candidates.url.candidates {
        let shared = candidates.login.candidates.iter().any(|login| {
            login.authorization.account_id() == url.authorization.account_id()
                && login.authorization.nonce() == url.authorization.nonce()
        });
        if shared {
            if agreed.is_some() {
                return Agreement::Multiple;
            }
            agreed = Some(url);
        }
    }
    match agreed {
        None => Agreement::None,
        Some(candidate) => Agreement::Single(InventoryAuthorization::from_zeroizing(
            Zeroizing::new(candidate.authorization.account_id().to_owned()),
            Zeroizing::new(candidate.authorization.nonce().to_owned()),
        )),
    }
}

#[cfg(test)]
pub(crate) fn cross_rank_agreement(
    candidates: &CandidateAccumulator,
) -> Option<InventoryAuthorization> {
    match agreement(candidates) {
        Agreement::Single(authorization) => Some(authorization),
        Agreement::None | Agreement::Multiple => None,
    }
}

pub(super) fn distinct_pair_count(candidates: &CandidateAccumulator) -> usize {
    let mut count = candidates.url.candidates.len();
    for login in &candidates.login.candidates {
        let shared = candidates.url.candidates.iter().any(|url| {
            url.authorization.account_id() == login.authorization.account_id()
                && url.authorization.nonce() == login.authorization.nonce()
        });
        if !shared {
            count += 1;
        }
    }
    count
}

pub(super) fn confident_or_agreed(
    candidates: &mut CandidateAccumulator,
) -> Option<Result<InventoryAuthorization, AcquisitionError>> {
    let agreed = agreement(candidates);
    if matches!(agreed, Agreement::Multiple) {
        return Some(Err(AcquisitionError::AuthorizationAmbiguous));
    }
    if let Some(authorization) = candidates.take_confident_url() {
        if let Agreement::Single(single) = &agreed
            && (single.account_id() != authorization.account_id()
                || single.nonce() != authorization.nonce())
        {
            return Some(Err(AcquisitionError::AuthorizationAmbiguous));
        }
        let conflict = candidates.login.candidates.iter().any(|candidate| {
            candidate.authorization.account_id() != authorization.account_id()
                || candidate.authorization.nonce() != authorization.nonce()
        });
        if conflict {
            return Some(Err(AcquisitionError::AuthorizationAmbiguous));
        }
        if candidates.login.overflowed {
            return Some(Err(AcquisitionError::AuthorizationAmbiguous));
        }
        return Some(Ok(authorization));
    }
    match agreed {
        Agreement::Single(authorization) => Some(Ok(authorization)),
        Agreement::None | Agreement::Multiple => None,
    }
}

pub(crate) fn select_with_coverage(
    mut candidates: CandidateAccumulator,
    coverage: Coverage,
) -> Result<InventoryAuthorization, AcquisitionError> {
    candidates.url.collapse_stale_nonces();
    candidates.login.collapse_stale_nonces();
    if let Some(decisive) = confident_or_agreed(&mut candidates) {
        return decisive;
    }
    if candidates.url.overflowed || candidates.url.candidates.len() > 1 {
        return Err(AcquisitionError::AuthorizationAmbiguous);
    }
    if let Some(candidate) = candidates.url.candidates.pop() {
        if !candidates.login.candidates.is_empty() {
            return Err(AcquisitionError::AuthorizationAmbiguous);
        }
        if candidates.login.overflowed {
            return Err(AcquisitionError::AuthorizationAmbiguous);
        }
        return if coverage.complete && coverage.skipped_bytes == 0 {
            Ok(candidate.authorization)
        } else {
            Err(AcquisitionError::AuthorizationUnconfirmed)
        };
    }
    if candidates.login.overflowed || candidates.login.candidates.len() > 1 {
        return Err(AcquisitionError::AuthorizationAmbiguous);
    }
    if let Some(candidate) = candidates.login.candidates.pop() {
        if !candidates.url.candidates.is_empty() {
            return Err(AcquisitionError::AuthorizationAmbiguous);
        }
        if candidates.url.overflowed {
            return Err(AcquisitionError::AuthorizationAmbiguous);
        }
        // The client keeps one login object. A finished scan confirms it; pages that return no
        // bytes are normal and stay in skipped_bytes.
        return if coverage.complete {
            Ok(candidate.authorization)
        } else {
            Err(AcquisitionError::AuthorizationUnconfirmed)
        };
    }
    Err(AcquisitionError::AuthorizationNotFound)
}

#[cfg(test)]
pub(super) fn select_candidate(
    candidates: CandidateAccumulator,
) -> Result<InventoryAuthorization, AcquisitionError> {
    select_with_coverage(candidates, Coverage::complete())
}

pub(super) fn candidate_counts(
    candidates: &CandidateAccumulator,
) -> (usize, usize, bool, usize, bool) {
    let url_max_copies = candidates
        .url
        .candidates
        .iter()
        .map(|candidate| candidate.locations.len())
        .max()
        .unwrap_or(0);
    (
        candidates.url.candidates.len(),
        url_max_copies,
        candidates.url.overflowed,
        candidates.login.candidates.len(),
        candidates.login.overflowed,
    )
}

fn find_all<'a>(bytes: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    memmem::find_iter(bytes, needle)
}

fn is_account_id(value: &[u8]) -> bool {
    value.len() == 24 && value.iter().all(u8::is_ascii_hexdigit)
}

fn quoted_json_value(bytes: &[u8], mut cursor: usize) -> Option<(&[u8], usize)> {
    cursor = skip_ascii_whitespace(bytes, cursor);
    if bytes.get(cursor) != Some(&b':') {
        return None;
    }
    cursor = skip_ascii_whitespace(bytes, cursor + 1);
    if bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    let value_start = cursor + 1;
    let quote = bytes[value_start..].iter().position(|byte| *byte == b'"')?;
    let value_end = value_start + quote;
    Some((&bytes[value_start..value_end], value_end + 1))
}

fn json_number_start(bytes: &[u8], mut cursor: usize) -> Option<usize> {
    cursor = skip_ascii_whitespace(bytes, cursor);
    if bytes.get(cursor) != Some(&b':') {
        return None;
    }
    Some(skip_ascii_whitespace(bytes, cursor + 1))
}

fn skip_ascii_whitespace(bytes: &[u8], mut cursor: usize) -> usize {
    while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
        cursor += 1;
    }
    cursor
}

fn numeric_value_end(bytes: &[u8], start: usize) -> Option<usize> {
    let digits = bytes[start..]
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits == 0 {
        return None;
    }
    let end = start + digits;
    match bytes.get(end) {
        Some(byte) if is_value_terminator(*byte) => Some(end),
        _ => None,
    }
}

fn is_value_terminator(byte: u8) -> bool {
    matches!(byte, b'&' | b'}' | b',' | b'"' | 0) || byte.is_ascii_whitespace()
}
