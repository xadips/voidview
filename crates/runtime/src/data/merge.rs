//! Decides how one history joins another. Values only: no storage, clock or randomness of its own.
//!
//! A row matches a stored one by id, or else by describing the same event, and each stored row is
//! matched at most once. Rows are put in a fixed order first, so the order of a file is irrelevant
//! and two PCs importing each other's files settle on the same ids.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::{BalanceSample, RelicOpening, Trade};

/// The most rows a list keeps. The oldest rows give way, so an import never evicts newer ones.
pub const MAX_ROWS: usize = local_store::HISTORY_LIMIT;

/// Rows to merge. A row without an id gets one when it is added.
#[derive(Clone, Default, PartialEq)]
pub struct History {
    pub trades: Vec<Trade>,
    pub relics: Vec<RelicOpening>,
    pub balances: Vec<BalanceSample>,
}

/// The saved rows: ids are the event keys as stored, balances carry their store revision.
#[derive(Clone, Default)]
pub struct Stored {
    pub trades: Vec<Trade>,
    pub relics: Vec<RelicOpening>,
    pub balances: Vec<(i64, BalanceSample)>,
}

impl Stored {
    /// Legacy keys in the same order that `merge` replaces them.
    pub fn legacy_keys(&self) -> impl Iterator<Item = (&'static [u8], &str)> {
        self.trades
            .iter()
            .filter(|row| id_kind(*row).is_none())
            .map(|row| (b"trade".as_slice(), row.id.as_str()))
            .chain(
                self.relics
                    .iter()
                    .filter(|row| id_kind(*row).is_none())
                    .map(|row| (b"relic".as_slice(), row.id.as_str())),
            )
    }

    /// Whether an older version left keys that [`merge`] has to replace.
    pub fn has_old_keys(&self) -> bool {
        self.trades.iter().any(|trade| id_kind(trade).is_none())
            || self.relics.iter().any(|relic| id_kind(relic).is_none())
    }
}

/// What happened to the incoming rows of one list; the four add up to that list's length.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MergeCounts {
    pub added: usize,
    pub already_present: usize,
    /// Already present, and the stored row gained a detail or a better id.
    pub updated: usize,
    /// Older than everything a full list keeps.
    pub not_kept: usize,
    /// Existing stored rows removed to make room for incoming rows.
    pub evicted: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ImportReport {
    pub trades: MergeCounts,
    pub relics: MergeCounts,
    pub balances: MergeCounts,
}

impl ImportReport {
    /// Whether any incoming row was added or improved a stored one.
    pub fn changed(&self) -> bool {
        [self.trades, self.relics, self.balances]
            .iter()
            .any(|counts| counts.added + counts.updated > 0)
    }
}

/// An event to write: over the stored row with the key `replaces`, or as a new row.
pub struct EventChange<T> {
    pub replaces: Option<String>,
    pub event: T,
}

/// A sample to write: over the stored row with this revision, or as a new row.
pub struct BalanceChange {
    pub revision: Option<i64>,
    pub sample: BalanceSample,
}

#[derive(Default)]
pub struct Plan {
    pub trades: Vec<EventChange<Trade>>,
    pub relics: Vec<EventChange<RelicOpening>>,
    pub balances: Vec<BalanceChange>,
    pub report: ImportReport,
}

/// Plan the union of both histories. `random` returns 32 random hex digits.
pub fn merge<E>(
    stored: Stored,
    incoming: History,
    mut random: impl FnMut() -> Result<String, E>,
) -> Result<Plan, E> {
    let (trades, trade_counts) = merge_events(stored.trades, incoming.trades, &mut random)?;
    let (relics, relic_counts) = merge_events(stored.relics, incoming.relics, &mut random)?;
    let (balances, balance_counts) = merge_balances(stored.balances, incoming.balances);
    Ok(Plan {
        trades,
        relics,
        balances,
        report: ImportReport {
            trades: trade_counts,
            relics: relic_counts,
            balances: balance_counts,
        },
    })
}

/// Plan a trade the player just entered: always a new event, even next to an identical one.
pub fn add_manual<E>(
    stored: Stored,
    mut trade: Trade,
    mut random: impl FnMut() -> Result<String, E>,
) -> Result<Plan, E> {
    let mut plan = merge(stored, History::default(), &mut random)?;
    assign_id(&mut trade, &mut random)?;
    plan.trades.push(EventChange {
        replaces: None,
        event: trade,
    });
    plan.report.trades.added = 1;
    Ok(plan)
}

/// Where an id came from, the most trustworthy first.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum IdKind {
    /// `<kind>:<session start>:<uptime ms>` from the game's log: two of them are two events.
    Native,
    Manual,
    /// Imported from a file that had no ids.
    Imported,
}

const MANUAL: &str = "manual:";

/// Everything about an event except its id and partner.
type Facts<'a> = (u64, u8, &'a str, u32, u64, &'a str, &'a str);

pub(super) trait Event {
    const NATIVE: &'static str;
    const IMPORTED: &'static str;
    fn id(&self) -> &str;
    fn set_id(&mut self, id: String);
    fn facts(&self) -> Facts<'_>;
    fn is_manual(&self) -> bool {
        false
    }
    fn partner(&self) -> Option<&str> {
        None
    }
    fn set_partner(&mut self, _partner: &str) {}
}

impl Event for Trade {
    const NATIVE: &'static str = "trade:";
    const IMPORTED: &'static str = "import:";
    fn id(&self) -> &str {
        &self.id
    }
    fn set_id(&mut self, id: String) {
        self.id = id;
    }
    fn facts(&self) -> Facts<'_> {
        (
            self.at,
            self.kind as u8,
            &self.item,
            self.quantity,
            self.platinum,
            &self.source,
            &self.category,
        )
    }
    fn is_manual(&self) -> bool {
        Trade::is_manual(self)
    }
    fn partner(&self) -> Option<&str> {
        self.partner.as_deref().filter(|name| !name.is_empty())
    }
    fn set_partner(&mut self, partner: &str) {
        self.partner = Some(partner.to_owned());
    }
}

impl Event for RelicOpening {
    const NATIVE: &'static str = "relic:";
    const IMPORTED: &'static str = "import-relic:";
    fn id(&self) -> &str {
        &self.id
    }
    fn set_id(&mut self, id: String) {
        self.id = id;
    }
    fn facts(&self) -> Facts<'_> {
        (self.at, 0, "", 0, 0, "", "")
    }
}

/// 32 lowercase hex digits, as `random` returns them.
fn is_random(digits: &str) -> bool {
    digits.len() == 32
        && digits
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn is_manual_id(id: &str) -> bool {
    id.strip_prefix(MANUAL).is_some_and(is_random)
}

/// `None` unless this version could have written the id for this very event: a missing id, a
/// manual id on a logged trade or the reverse, or an old key that repeats the trade.
pub(super) fn id_kind<T: Event>(event: &T) -> Option<IdKind> {
    fn number(digits: &str) -> bool {
        digits
            .parse::<u64>()
            .is_ok_and(|value| value.to_string() == digits)
    }
    let id = event.id();
    if event.is_manual() {
        return is_manual_id(id).then_some(IdKind::Manual);
    }
    if let Some(digits) = id.strip_prefix(T::IMPORTED) {
        return is_random(digits).then_some(IdKind::Imported);
    }
    let (start, uptime) = id.strip_prefix(T::NATIVE)?.split_once(':')?;
    (number(start) && number(uptime)).then_some(IdKind::Native)
}

fn is_native<T: Event>(event: &T) -> bool {
    id_kind(event) == Some(IdKind::Native)
}

fn assign_id<T: Event, E>(
    event: &mut T,
    random: &mut impl FnMut() -> Result<String, E>,
) -> Result<(), E> {
    let prefix = if event.is_manual() {
        MANUAL
    } else {
        T::IMPORTED
    };
    event.set_id(format!("{prefix}{}", random()?));
    Ok(())
}

struct Row<T> {
    /// The key it is stored under; `None` for an incoming row.
    key: Option<String>,
    event: T,
    changed: bool,
    permanent_manual: bool,
}

fn merge_events<T: Event, E>(
    stored: Vec<T>,
    incoming: Vec<T>,
    random: &mut impl FnMut() -> Result<String, E>,
) -> Result<(Vec<EventChange<T>>, MergeCounts), E> {
    let mut rows = Vec::with_capacity(stored.len() + incoming.len());
    for mut event in stored {
        let key = event.id().to_owned();
        let permanent_manual = id_kind(&event) == Some(IdKind::Manual);
        let changed = id_kind(&event).is_none();
        if changed {
            assign_id(&mut event, random)?;
        }
        rows.push(Row {
            key: Some(key),
            event,
            changed,
            permanent_manual,
        });
    }
    rows.sort_by(|a, b| order(&a.event).cmp(&order(&b.event)));
    let total = incoming.len();
    let incoming = join_same_ids(incoming);
    let mut counts = MergeCounts {
        already_present: total - incoming.len(),
        ..MergeCounts::default()
    };
    let pairs = pair(&rows, &incoming);
    for (mut event, pair) in incoming.into_iter().zip(pairs) {
        if let Some(row) = pair {
            if improve(&mut rows[row].event, &event) {
                rows[row].changed = true;
                counts.updated += 1;
            } else {
                counts.already_present += 1;
            }
            continue;
        }
        if id_kind(&event).is_none() {
            assign_id(&mut event, random)?;
        }
        rows.push(Row {
            key: None,
            event,
            changed: true,
            permanent_manual: false,
        });
    }
    // The store prunes in this order too.
    rows.sort_by(|a, b| (b.event.facts().0, b.event.id()).cmp(&(a.event.facts().0, a.event.id())));
    let mut changes = Vec::new();
    for (place, row) in rows.into_iter().enumerate() {
        if row.key.is_some() && place >= MAX_ROWS {
            counts.evicted += 1;
        }
        if row.key.is_none() {
            if place >= MAX_ROWS {
                counts.not_kept += 1;
                continue;
            }
            counts.added += 1;
        }
        if row.changed {
            changes.push(EventChange {
                replaces: row.key,
                event: row.event,
            });
        }
    }
    Ok((changes, counts))
}

fn order<T: Event>(event: &T) -> (Facts<'_>, Option<&str>, &str) {
    (event.facts(), event.partner(), event.id())
}

/// Sorted rows, one per id. Exports never repeat an id, but an edited file can.
fn join_same_ids<T: Event>(mut incoming: Vec<T>) -> Vec<T> {
    incoming.sort_by(|a, b| order(a).cmp(&order(b)));
    let mut places = HashMap::new();
    let mut joined: Vec<T> = Vec::with_capacity(incoming.len());
    for event in incoming {
        if id_kind(&event).is_some() {
            if let Some(&place) = places.get(event.id()) {
                improve(&mut joined[place], &event);
                continue;
            }
            places.insert(event.id().to_owned(), joined.len());
        }
        joined.push(event);
    }
    joined
}

/// The stored row each incoming event is about.
fn pair<T: Event>(rows: &[Row<T>], incoming: &[T]) -> Vec<Option<usize>> {
    let by_id: HashMap<&str, usize> = rows
        .iter()
        .enumerate()
        .map(|(place, row)| (row.event.id(), place))
        .collect();
    let mut pairs: Vec<Option<usize>> = incoming
        .iter()
        .map(|event| by_id.get(event.id()).copied())
        .collect();
    let mut taken: HashSet<usize> = pairs.iter().flatten().copied().collect();

    let mut groups = HashMap::<Facts<'_>, (Vec<usize>, Vec<usize>)>::new();
    for (place, event) in incoming.iter().enumerate() {
        if pairs[place].is_none() {
            groups.entry(event.facts()).or_default().0.push(place);
        }
    }
    for (place, row) in rows.iter().enumerate() {
        if !taken.contains(&place)
            && let Some(group) = groups.get_mut(&row.event.facts())
        {
            group.1.push(place);
        }
    }
    for (unmatched, candidates) in groups.into_values() {
        for same_partner in [true, false] {
            // Log ids pair up with other rows first, because two of them never match.
            for (native, stored_native) in [(true, false), (false, true), (false, false)] {
                for &place in &unmatched {
                    let event = &incoming[place];
                    if pairs[place].is_some() || is_native(event) != native {
                        continue;
                    }
                    pairs[place] = candidates.iter().copied().find(|row| {
                        let stored = &rows[*row].event;
                        !taken.contains(row)
                            && !(rows[*row].permanent_manual
                                && id_kind(event) == Some(IdKind::Manual))
                            && is_native(stored) == stored_native
                            && partners_match(event.partner(), stored.partner(), same_partner)
                    });
                    taken.extend(pairs[place]);
                }
            }
        }
    }
    pairs
}

/// Either the same partner, or exactly one side that does not say who it was.
fn partners_match(a: Option<&str>, b: Option<&str>, same: bool) -> bool {
    if same {
        a == b
    } else {
        a.is_none() != b.is_none()
    }
}

/// Keep `stored`, taking the better id and a partner it lacks. Returns whether it changed.
fn improve<T: Event>(stored: &mut T, incoming: &T) -> bool {
    let mut changed = false;
    if let Some(kind) = id_kind(incoming)
        && id_kind(stored).is_none_or(|old| (kind, incoming.id()) < (old, stored.id()))
    {
        stored.set_id(incoming.id().to_owned());
        changed = true;
    }
    if stored.partner().is_none()
        && let Some(partner) = incoming.partner()
    {
        stored.set_partner(partner);
        changed = true;
    }
    changed
}

fn merge_balances(
    stored: Vec<(i64, BalanceSample)>,
    mut incoming: Vec<BalanceSample>,
) -> (Vec<BalanceChange>, MergeCounts) {
    let stored_count = stored.len();
    let mut times: Vec<u64> = stored.iter().map(|(_, sample)| sample.at).collect();
    let mut rows: BTreeMap<u64, (i64, BalanceSample)> = stored
        .into_iter()
        .map(|(revision, sample)| (sample.at, (revision, sample)))
        .collect();
    let total = incoming.len();
    incoming.sort_unstable();
    incoming.dedup_by(|next, kept| {
        let same = next.at == kept.at;
        if same {
            fill(kept, next);
        }
        same
    });
    let mut counts = MergeCounts {
        already_present: total - incoming.len(),
        ..MergeCounts::default()
    };
    let mut changes = Vec::new();
    let mut added = Vec::new();
    for sample in incoming {
        match rows.remove(&sample.at) {
            Some((revision, mut row)) => {
                if fill(&mut row, &sample) {
                    counts.updated += 1;
                    changes.push(BalanceChange {
                        revision: Some(revision),
                        sample: row,
                    });
                } else {
                    counts.already_present += 1;
                }
            }
            None => added.push(sample),
        }
    }
    times.extend(added.iter().map(|sample| sample.at));
    times.sort_unstable_by(|a, b| b.cmp(a));
    let oldest_kept = times.get(MAX_ROWS - 1).copied().unwrap_or(0);
    for sample in added {
        if sample.at < oldest_kept {
            counts.not_kept += 1;
        } else {
            counts.added += 1;
            changes.push(BalanceChange {
                revision: None,
                sample,
            });
        }
    }
    counts.evicted = stored_count
        .saturating_add(counts.added)
        .saturating_sub(MAX_ROWS);
    (changes, counts)
}

/// Copy the values `sample` lacks. Returns whether there were any.
fn fill(sample: &mut BalanceSample, from: &BalanceSample) -> bool {
    let mut changed = false;
    for (value, other) in [
        (&mut sample.platinum, from.platinum),
        (&mut sample.credits, from.credits),
        (&mut sample.endo, from.endo),
        (&mut sample.ducats, from.ducats),
        (&mut sample.aya, from.aya),
        (&mut sample.vitus, from.vitus),
        (&mut sample.trades_remaining, from.trades_remaining),
    ] {
        if value.is_none() && other.is_some() {
            *value = other;
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
#[path = "merge_tests.rs"]
mod tests;
