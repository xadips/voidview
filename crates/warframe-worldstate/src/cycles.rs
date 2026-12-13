//! Pure cycle and reset calculations from Unix milliseconds, so consumers compute countdowns at
//! render time. These functions take `now_ms`, roll stale bounties forward by 150 minutes, and align
//! phase changes with reported expiries. Earth/Duviri use second boundaries and Cetus uses minutes.

use std::fmt;

const SECOND: i64 = 1000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const WEEK: i64 = 7 * DAY;

/// One Ostron bounty rotation: Cetus night is its last 50 minutes, day the 100 before that;
/// Zariman and Cambion Drift use the same boundary.
pub const BOUNTY_CYCLE_MS: i64 = 150 * MINUTE;
const CETUS_NIGHT_MS: i64 = 50 * MINUTE;

const EARTH_STATE_MS: i64 = 4 * HOUR;
const EARTH_CYCLE_MS: i64 = 2 * EARTH_STATE_MS;

/// The reference's "confirmed starting time for Corpus" (2022-06-14T05:00:00Z).
const ZARIMAN_EPOCH_MS: i64 = 1_655_182_800_000;
const ZARIMAN_CYCLE_MS: i64 = 18_000_000;
const ZARIMAN_STATE_MS: i64 = 9_000_000;

/// 2026-02-04T19:46:48Z.
const VALLIS_EPOCH_MS: i64 = 1_770_234_408_000;
const VALLIS_LOOP_MS: i64 = 1_600_000;
const VALLIS_WARM_MS: i64 = 400_000;

const DUVIRI_OFFSET_S: i64 = 52;
const DUVIRI_CYCLE_S: i64 = 36_000;
const DUVIRI_STATE_S: i64 = 7_200;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CycleKind {
    Earth,
    Cetus,
    OrbVallis,
    CambionDrift,
    Zariman,
    Duviri,
}

impl CycleKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Earth => "Earth",
            Self::Cetus => "Cetus",
            Self::OrbVallis => "Orb Vallis",
            Self::CambionDrift => "Cambion Drift",
            Self::Zariman => "Zariman",
            Self::Duviri => "Duviri",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Phase {
    Day,
    Night,
    Warm,
    Cold,
    Fass,
    Vome,
    Corpus,
    Grineer,
    Sorrow,
    Fear,
    Joy,
    Anger,
    Envy,
}

impl Phase {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Night => "night",
            Self::Warm => "warm",
            Self::Cold => "cold",
            Self::Fass => "fass",
            Self::Vome => "vome",
            Self::Corpus => "corpus",
            Self::Grineer => "grineer",
            Self::Sorrow => "sorrow",
            Self::Fear => "fear",
            Self::Joy => "joy",
            Self::Anger => "anger",
            Self::Envy => "envy",
        }
    }
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// A cycle's current state and when it began and ends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cycle {
    pub kind: CycleKind,
    pub phase: Phase,
    pub next: Phase,
    pub start_ms: i64,
    pub expiry_ms: i64,
}

impl Cycle {
    /// Milliseconds until the state changes; zero or less once it has.
    pub const fn remaining_ms(&self, now_ms: i64) -> i64 {
        self.expiry_ms - now_ms
    }
}

/// Earth: four hours of day, then four of night, from the Unix epoch.
pub fn earth(now_ms: i64) -> Cycle {
    let now_s = now_ms.div_euclid(SECOND);
    let state_s = EARTH_STATE_MS / SECOND;
    let into_s = now_s.rem_euclid(EARTH_CYCLE_MS / SECOND);
    let (phase, next) = if into_s < state_s {
        (Phase::Day, Phase::Night)
    } else {
        (Phase::Night, Phase::Day)
    };
    let expiry_ms = (now_s + state_s - into_s % state_s) * SECOND;
    Cycle {
        kind: CycleKind::Earth,
        phase,
        next,
        start_ms: expiry_ms - EARTH_STATE_MS,
        expiry_ms,
    }
}

/// Floors to the minute, as the reference zeroes the seconds of the bounty expiry.
const fn floor_minute(ms: i64) -> i64 {
    ms.div_euclid(MINUTE) * MINUTE
}

/// Rounds to the nearest minute, halves up, as the reference does for Zariman.
const fn round_minute(ms: i64) -> i64 {
    (ms + MINUTE / 2).div_euclid(MINUTE) * MINUTE
}

/// The first `end + n * period` (n >= 0) after `now_ms`.
const fn roll_forward(end_ms: i64, period: i64, now_ms: i64) -> i64 {
    if end_ms > now_ms {
        end_ms
    } else {
        end_ms + ((now_ms - end_ms) / period + 1) * period
    }
}

/// Cetus, from the Ostron bounty expiry (`CetusSyndicate`'s `Expiry`): the bounty rotation ends
/// with the night, the night is its last 50 minutes and the day the 100 before.
pub fn cetus(now_ms: i64, bounty_end_ms: i64) -> Cycle {
    let end = roll_forward(floor_minute(bounty_end_ms), BOUNTY_CYCLE_MS, now_ms);
    if end - now_ms > CETUS_NIGHT_MS {
        Cycle {
            kind: CycleKind::Cetus,
            phase: Phase::Day,
            next: Phase::Night,
            start_ms: end - BOUNTY_CYCLE_MS,
            expiry_ms: end - CETUS_NIGHT_MS,
        }
    } else {
        Cycle {
            kind: CycleKind::Cetus,
            phase: Phase::Night,
            next: Phase::Day,
            start_ms: end - CETUS_NIGHT_MS,
            expiry_ms: end,
        }
    }
}

/// Cambion Drift mirrors Cetus: fass while it is day there, vome while it is night.
pub fn cambion(now_ms: i64, bounty_end_ms: i64) -> Cycle {
    let cetus = cetus(now_ms, bounty_end_ms);
    let (phase, next) = match cetus.phase {
        Phase::Day => (Phase::Fass, Phase::Vome),
        _ => (Phase::Vome, Phase::Fass),
    };
    Cycle {
        kind: CycleKind::CambionDrift,
        phase,
        next,
        ..cetus
    }
}

/// Zariman: Corpus and Grineer alternate every 2.5 hours; which one is decided by the bounty
/// expiry's position in the 5-hour cycle counted from the reference's confirmed start, and the
/// state ends with the bounty.
pub fn zariman(now_ms: i64, bounty_end_ms: i64) -> Cycle {
    let bounty = bounty_end_ms - 5 * SECOND;
    let boundary = round_minute(bounty);
    let expiry_ms = roll_forward(boundary, BOUNTY_CYCLE_MS, now_ms);
    // Preserve the reference's parity calculation on the unrounded bounty while rolling at the
    // same rounded boundary exposed to callers.
    let rolled_bounty = bounty + (expiry_ms - boundary);
    let elapsed = (rolled_bounty - ZARIMAN_EPOCH_MS).rem_euclid(ZARIMAN_CYCLE_MS);
    let corpus = ZARIMAN_CYCLE_MS - elapsed > ZARIMAN_STATE_MS;
    let (phase, next) = if corpus {
        (Phase::Corpus, Phase::Grineer)
    } else {
        (Phase::Grineer, Phase::Corpus)
    };
    Cycle {
        kind: CycleKind::Zariman,
        phase,
        next,
        start_ms: expiry_ms - ZARIMAN_STATE_MS,
        expiry_ms,
    }
}

/// Orb Vallis: 400 s of warmth, then 1200 s of cold, in a 1600 s loop from a fixed epoch.
pub fn orb_vallis(now_ms: i64) -> Cycle {
    let since_loop = (now_ms - VALLIS_EPOCH_MS).rem_euclid(VALLIS_LOOP_MS);
    let loop_start = now_ms - since_loop;
    if since_loop < VALLIS_WARM_MS {
        Cycle {
            kind: CycleKind::OrbVallis,
            phase: Phase::Warm,
            next: Phase::Cold,
            start_ms: loop_start,
            expiry_ms: loop_start + VALLIS_WARM_MS,
        }
    } else {
        Cycle {
            kind: CycleKind::OrbVallis,
            phase: Phase::Cold,
            next: Phase::Warm,
            start_ms: loop_start + VALLIS_WARM_MS,
            expiry_ms: loop_start + VALLIS_LOOP_MS,
        }
    }
}

const DUVIRI_STATES: [Phase; 5] = [
    Phase::Sorrow,
    Phase::Fear,
    Phase::Joy,
    Phase::Anger,
    Phase::Envy,
];

/// Duviri: five moods of two hours each in a ten-hour loop, offset 52 s from the Unix epoch. Not in
/// the worldstate payload.
pub fn duviri(now_ms: i64) -> Cycle {
    let now_s = now_ms.div_euclid(SECOND);
    let delta = (now_s - DUVIRI_OFFSET_S).rem_euclid(DUVIRI_CYCLE_S);
    let index = (delta / DUVIRI_STATE_S) as usize;
    let into_state = delta % DUVIRI_STATE_S;
    let start_s = now_s - into_state;
    Cycle {
        kind: CycleKind::Duviri,
        phase: DUVIRI_STATES[index],
        next: DUVIRI_STATES[(index + 1) % DUVIRI_STATES.len()],
        start_ms: start_s * SECOND,
        expiry_ms: (start_s + DUVIRI_STATE_S) * SECOND,
    }
}

/// Every cycle at `now_ms`. Cetus, Cambion Drift and Zariman need the bounty expiry and are left
/// out without it.
pub fn all(now_ms: i64, bounty_end_ms: Option<i64>) -> Vec<Cycle> {
    let mut cycles = vec![earth(now_ms)];
    if let Some(end) = bounty_end_ms {
        cycles.push(cetus(now_ms, end));
    }
    cycles.push(orb_vallis(now_ms));
    if let Some(end) = bounty_end_ms {
        cycles.push(cambion(now_ms, end));
        cycles.push(zariman(now_ms, end));
    }
    cycles.push(duviri(now_ms));
    cycles
}

/// The next daily reset (00:00 UTC) after `now_ms`.
pub const fn next_daily_reset(now_ms: i64) -> i64 {
    (now_ms.div_euclid(DAY) + 1) * DAY
}

/// The next weekly reset (Monday 00:00 UTC) after `now_ms`.
pub const fn next_weekly_reset(now_ms: i64) -> i64 {
    // 1970-01-01 was a Thursday; the first Monday is 4 days in.
    const FIRST_MONDAY: i64 = 4 * DAY;
    (now_ms - FIRST_MONDAY).div_euclid(WEEK) * WEEK + FIRST_MONDAY + WEEK
}

/// A projected Steel Path Honors offer. The public worldstate does not publish this shop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SteelPathOffer {
    pub item: &'static str,
    pub steel_essence: u16,
}

/// Teshin's eight-week rotation, anchored to the observed 2026-12-07 weekly reset.
/// Returns no estimate for times before that anchor, when the schedule may have differed.
pub fn steel_path_offer(now_ms: i64) -> Option<SteelPathOffer> {
    // Both dated reports identify the 2026-12-07 offer as a Zaw Riven Mod.
    // https://www.reddit.com/r/Warframe/comments/1yexpfu/weekly_missionsrewards/
    // https://note.com/matchaos/n/ne94942d6579a
    const ANCHOR: i64 = 1_796_601_600_000;
    const OFFERS: [SteelPathOffer; 8] = [
        SteelPathOffer {
            item: "Zaw Riven Mod",
            steel_essence: 75,
        },
        SteelPathOffer {
            item: "30,000 Endo",
            steel_essence: 150,
        },
        SteelPathOffer {
            item: "Rifle Riven Mod",
            steel_essence: 75,
        },
        SteelPathOffer {
            item: "Shotgun Riven Mod",
            steel_essence: 75,
        },
        SteelPathOffer {
            item: "Umbra Forma Blueprint",
            steel_essence: 150,
        },
        SteelPathOffer {
            item: "50,000 Kuva",
            steel_essence: 55,
        },
        SteelPathOffer {
            item: "Kitgun Riven Mod",
            steel_essence: 75,
        },
        SteelPathOffer {
            item: "3 Forma",
            steel_essence: 75,
        },
    ];
    let weeks = now_ms.checked_sub(ANCHOR)?.checked_div(WEEK)?;
    if now_ms < ANCHOR {
        return None;
    }
    Some(OFFERS[usize::try_from(weeks.rem_euclid(8)).ok()?])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-17T18:47:05Z, the worldstate fixture's `Time`.
    const FIXTURE_NOW: i64 = 1_794_941_225_000;

    #[test]
    fn steel_path_offer_changes_at_monday_reset_and_repeats() {
        const ANCHOR: i64 = 1_796_601_600_000;
        assert_eq!(steel_path_offer(ANCHOR - 1), None);
        assert_eq!(steel_path_offer(ANCHOR).unwrap().item, "Zaw Riven Mod");
        assert_eq!(
            steel_path_offer(ANCHOR + WEEK - 1).unwrap().steel_essence,
            75
        );
        assert_eq!(steel_path_offer(ANCHOR + WEEK).unwrap().item, "30,000 Endo");
        assert_eq!(
            steel_path_offer(ANCHOR + 5 * WEEK).unwrap().steel_essence,
            55
        );
        assert_eq!(
            steel_path_offer(ANCHOR + 8 * WEEK),
            steel_path_offer(ANCHOR)
        );
    }

    // Expected values were calculated with an injected clock at the same instants.

    #[test]
    fn earth_flips_every_four_hours_from_the_epoch() {
        let at_epoch = earth(0);
        assert_eq!((at_epoch.phase, at_epoch.next), (Phase::Day, Phase::Night));
        assert_eq!((at_epoch.start_ms, at_epoch.expiry_ms), (0, 4 * HOUR));
        let last_of_day = earth(4 * HOUR - 1);
        assert_eq!(last_of_day.phase, Phase::Day);
        assert_eq!(last_of_day.expiry_ms, 4 * HOUR);
        let first_of_night = earth(4 * HOUR);
        assert_eq!(first_of_night.phase, Phase::Night);
        assert_eq!(first_of_night.expiry_ms, 8 * HOUR);
        assert_eq!(earth(8 * HOUR).phase, Phase::Day);
        // Reference: day, expiry 1794945600000 (20:00:00Z), start 1794931200000.
        let fixture = earth(FIXTURE_NOW);
        assert_eq!(fixture.phase, Phase::Day);
        assert_eq!(fixture.expiry_ms, 1_794_945_600_000);
        assert_eq!(fixture.start_ms, 1_794_931_200_000);
        assert_eq!(fixture.remaining_ms(FIXTURE_NOW), (72 * 60 + 55) * SECOND);
        // The reference keeps the milliseconds of `now` in the expiry; the boundary here does not.
        let c = earth(4 * HOUR - 1500);
        assert_eq!(c.expiry_ms, 4 * HOUR);
        assert_eq!(c.remaining_ms(4 * HOUR - 1500), 1500);
        // Before the epoch the pattern continues backwards.
        assert_eq!(earth(-1).phase, Phase::Night);
        assert_eq!(earth(-1).expiry_ms, 0);
    }

    // Cetus. Reference at FIXTURE_NOW with the fixture's CetusSyndicate expiry 1794944265656
    // (19:37:45.656): night, expiry 1794944220000 (19:37:00Z), start 1794941220000.
    const BOUNTY_END: i64 = 1_794_944_265_656;

    #[test]
    fn cetus_night_is_the_last_fifty_minutes_of_the_bounty_cycle() {
        let c = cetus(FIXTURE_NOW, BOUNTY_END);
        assert_eq!((c.phase, c.next), (Phase::Night, Phase::Day));
        assert_eq!(c.expiry_ms, 1_794_944_220_000); // 19:37:00
        assert_eq!(c.start_ms, c.expiry_ms - 50 * MINUTE);
        assert_eq!(c.remaining_ms(FIXTURE_NOW), 2_995_000);
        assert_eq!(c.start_ms, 1_794_941_220_000);
    }

    #[test]
    fn cetus_boundary_between_day_and_night() {
        let end = 1_794_944_220_000; // 19:37:00Z, whole minute
        let night_start = end - 50 * MINUTE; // 18:47:00Z
        // Reference: day (expiry 1794941220000, start 1794935220000) at night_start - 1 ms.
        let before = cetus(night_start - 1, end);
        assert_eq!(before.phase, Phase::Day);
        assert_eq!(before.expiry_ms, night_start);
        assert_eq!(before.start_ms, end - 150 * MINUTE);
        // The reference still says day at night_start itself (it keeps the bounty's 656 ms) and
        // night one second later; here the state changes at the expiry it reports.
        let at = cetus(night_start, end);
        assert_eq!(at.phase, Phase::Night);
        assert_eq!(at.expiry_ms, end);
        assert_eq!(cetus(night_start + SECOND, end).phase, Phase::Night);
        assert_eq!(cetus(end - 1, end).phase, Phase::Night);
        // At the bounty end the next day begins and lasts 100 minutes.
        let next_day = cetus(end, end);
        assert_eq!(next_day.phase, Phase::Day);
        assert_eq!(next_day.expiry_ms, end + 100 * MINUTE);
        // A day further back: reference day, expiry 1794941220000.
        let day = cetus(1_794_934_025_000, BOUNTY_END);
        assert_eq!(day.phase, Phase::Day);
        assert_eq!(day.expiry_ms, 1_794_941_220_000);
        assert_eq!(day.start_ms, 1_794_935_220_000);
    }

    #[test]
    fn cetus_rolls_a_stale_bounty_expiry_forward() {
        let end = 1_794_944_220_000;
        let later = end + 2 * BOUNTY_CYCLE_MS + 10 * MINUTE;
        let c = cetus(later, end);
        assert_eq!(c.phase, Phase::Day);
        assert_eq!(c.expiry_ms, end + 3 * BOUNTY_CYCLE_MS - 50 * MINUTE);
        assert_eq!(c.start_ms, end + 2 * BOUNTY_CYCLE_MS);
    }

    #[test]
    fn cambion_mirrors_cetus() {
        let night = cambion(FIXTURE_NOW, BOUNTY_END);
        assert_eq!((night.phase, night.next), (Phase::Vome, Phase::Fass));
        assert_eq!(night.expiry_ms, cetus(FIXTURE_NOW, BOUNTY_END).expiry_ms);
        let day = cambion(FIXTURE_NOW - 2 * HOUR, BOUNTY_END);
        assert_eq!((day.phase, day.next), (Phase::Fass, Phase::Vome));
    }

    // Zariman at the fixture: (E-5000-epoch) mod 18e6 = 9_000_000 + 460_656 >= 9e6, so grineer;
    // expiry round((E - 5000) / 60000) * 60000 = 19:38:00 (the reference rounds this one).
    #[test]
    fn zariman_state_follows_the_bounty_expiry_parity() {
        let c = zariman(FIXTURE_NOW, BOUNTY_END);
        assert_eq!((c.phase, c.next), (Phase::Grineer, Phase::Corpus));
        assert_eq!(c.expiry_ms, 1_794_944_280_000);
        assert_eq!(c.start_ms, c.expiry_ms - 9_000_000);
        // One bounty cycle later the other faction holds the Zariman.
        let next = zariman(c.expiry_ms + 1, BOUNTY_END + BOUNTY_CYCLE_MS);
        assert_eq!(next.phase, Phase::Corpus);
        // The bounty expiry 5 s before a state boundary of the reference's epoch is the exact
        // case the 5 s subtraction exists for.
        let boundary = ZARIMAN_EPOCH_MS + 9_000_000; // odd half: state ending here is corpus
        assert_eq!(zariman(boundary - HOUR, boundary).phase, Phase::Corpus);
        let even = ZARIMAN_EPOCH_MS + ZARIMAN_CYCLE_MS;
        assert_eq!(zariman(even - HOUR, even).phase, Phase::Grineer);
        // A bounty expiry from before the confirmed start still gives the right parity.
        let before = ZARIMAN_EPOCH_MS - 9_000_000;
        assert_eq!(zariman(before - HOUR, before).phase, Phase::Corpus);
        // Reference at 1794934025000 (earlier in the same bounty cycle): same state and expiry.
        let earlier = zariman(1_794_934_025_000, BOUNTY_END);
        assert_eq!(earlier.phase, Phase::Grineer);
        assert_eq!(earlier.expiry_ms, 1_794_944_280_000);
    }

    #[test]
    fn bounty_derived_phases_roll_at_their_reported_boundaries() {
        // The Zariman calculation rounds the five-second-adjusted expiry both up and down.
        for bounty in [BOUNTY_END, BOUNTY_END - 30_000] {
            let boundary = round_minute(bounty - 5 * SECOND);
            let before = zariman(boundary - 1, bounty);
            assert_eq!(before.expiry_ms, boundary);
            assert!(before.remaining_ms(boundary - 1) > 0);
            let after = zariman(boundary, bounty);
            assert_eq!(after.phase, before.next);
            assert_eq!(after.start_ms, boundary);
            assert_eq!(after.expiry_ms, boundary + BOUNTY_CYCLE_MS);
            let later = zariman(boundary + BOUNTY_CYCLE_MS, bounty);
            assert_eq!(later.phase, before.phase);
            assert_eq!(later.start_ms, boundary + BOUNTY_CYCLE_MS);

            // Cetus uses a floored boundary; Cambion mirrors its two transitions.
            let end = floor_minute(bounty);
            for transition in [end - CETUS_NIGHT_MS, end] {
                for cycle in [cetus as fn(i64, i64) -> Cycle, cambion] {
                    let before = cycle(transition - 1, bounty);
                    let after = cycle(transition, bounty);
                    assert_eq!(before.expiry_ms, transition);
                    assert_eq!(after.start_ms, transition);
                    assert_eq!(after.phase, before.next);
                    assert!(after.expiry_ms > transition);
                }
            }
        }
    }

    #[test]
    fn orb_vallis_warms_for_400_s_of_each_1600_s_loop() {
        let epoch = 1_770_234_408_000; // 2026-02-04T19:46:48Z
        let start = orb_vallis(epoch);
        assert_eq!((start.phase, start.next), (Phase::Warm, Phase::Cold));
        assert_eq!((start.start_ms, start.expiry_ms), (epoch, epoch + 400_000));
        assert_eq!(orb_vallis(epoch + 399_999).phase, Phase::Warm);
        let cold = orb_vallis(epoch + 400_000);
        assert_eq!(cold.phase, Phase::Cold);
        assert_eq!(
            (cold.start_ms, cold.expiry_ms),
            (epoch + 400_000, epoch + 1_600_000)
        );
        assert_eq!(orb_vallis(epoch + 1_599_999).phase, Phase::Cold);
        assert_eq!(orb_vallis(epoch + 1_600_000).phase, Phase::Warm);
        // Before the epoch the loop continues backwards.
        let before = orb_vallis(epoch - 1);
        assert_eq!(before.phase, Phase::Cold);
        assert_eq!(before.expiry_ms, epoch);
        // Reference at FIXTURE_NOW: cold, expiry 1794941608000.
        let f = orb_vallis(FIXTURE_NOW);
        assert_eq!(f.phase, Phase::Cold);
        assert_eq!(f.expiry_ms, 1_794_941_608_000);
        assert_eq!(f.remaining_ms(FIXTURE_NOW), 383_000);
    }

    #[test]
    fn duviri_rotates_through_five_moods_offset_52_seconds() {
        // At epoch + 52 s the loop starts: sorrow, until 2 h later.
        let start = duviri(52 * SECOND);
        assert_eq!((start.phase, start.next), (Phase::Sorrow, Phase::Fear));
        assert_eq!(start.start_ms, 52 * SECOND);
        assert_eq!(start.expiry_ms, (52 + 7200) * SECOND);
        assert_eq!(duviri((52 + 7200) * SECOND - 1).phase, Phase::Sorrow);
        assert_eq!(duviri((52 + 7200) * SECOND).phase, Phase::Fear);
        assert_eq!(duviri((52 + 2 * 7200) * SECOND).phase, Phase::Joy);
        assert_eq!(duviri((52 + 3 * 7200) * SECOND).phase, Phase::Anger);
        let envy = duviri((52 + 4 * 7200) * SECOND);
        assert_eq!((envy.phase, envy.next), (Phase::Envy, Phase::Sorrow));
        assert_eq!(duviri((52 + 36_000) * SECOND).phase, Phase::Sorrow);
        // Before the offset the loop's last mood is still running (the reference indexes past
        // its table there).
        assert_eq!(duviri(0).phase, Phase::Envy);
        // Reference at FIXTURE_NOW: joy, expiry 1794945600000 (floored from 1794945652000).
        let f = duviri(FIXTURE_NOW);
        assert_eq!(f.phase, Phase::Joy);
        assert_eq!(f.expiry_ms, 1_794_945_652_000);
        assert_eq!(floor_minute(f.expiry_ms), 1_794_945_600_000);
        // Reference at 14400000: fear until 14452000 (floored to 14400000).
        assert_eq!(duviri(14_400_000).phase, Phase::Fear);
        assert_eq!(duviri(14_400_000).expiry_ms, 14_452_000);
        assert_eq!(duviri(14_452_000).phase, Phase::Joy);
    }

    #[test]
    fn resets_are_midnight_utc_and_monday_midnight_utc() {
        // 2026-11-17 is a Tuesday.
        let tuesday = FIXTURE_NOW;
        assert_eq!(next_daily_reset(tuesday), 1_794_960_000_000); // 2026-11-18T00:00Z
        assert_eq!(next_weekly_reset(tuesday), 1_795_392_000_000); // 2026-11-23T00:00Z (Mon)
        // Exactly at a reset the next one is a full period away.
        assert_eq!(next_daily_reset(1_794_960_000_000), 1_795_046_400_000);
        assert_eq!(next_weekly_reset(1_795_392_000_000), 1_795_996_800_000);
        // Sunday 23:59:59.999 is still before the Monday reset.
        assert_eq!(next_weekly_reset(1_795_392_000_000 - 1), 1_795_392_000_000);
        // The Unix epoch (a Thursday) waits for 1970-01-05.
        assert_eq!(next_weekly_reset(0), 4 * DAY);
        assert_eq!(next_weekly_reset(-1), 4 * DAY);
        assert_eq!(next_daily_reset(0), DAY);
    }

    #[test]
    fn all_lists_the_cycles_the_inputs_allow() {
        let with = all(FIXTURE_NOW, Some(BOUNTY_END));
        let kinds: Vec<_> = with.iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            [
                CycleKind::Earth,
                CycleKind::Cetus,
                CycleKind::OrbVallis,
                CycleKind::CambionDrift,
                CycleKind::Zariman,
                CycleKind::Duviri
            ]
        );
        let without: Vec<_> = all(FIXTURE_NOW, None).iter().map(|c| c.kind).collect();
        assert_eq!(
            without,
            [CycleKind::Earth, CycleKind::OrbVallis, CycleKind::Duviri]
        );
    }
}
