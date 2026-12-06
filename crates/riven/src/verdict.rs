//! Judge a roll against a weapon's sheet builds. Each positive fills at most one slot via maximum
//! matching; slot alternatives can make more stats wanted than slots filled. A negative is
//! harmless only when the sheet lists it.

use serde::{Deserialize, Serialize};

use crate::sheet::{Build, SheetEntry};

/// How good the roll is for this weapon, worst first.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub enum Rating {
    /// Fewer than two desired positives.
    Poor,
    /// Two desired positives, but a harmful negative or a dead-weight positive spoils it.
    Mixed,
    /// The sheet's minimum: two desired positives, a harmless or absent negative, no dead weight.
    Good,
    /// Every slot of a build filled, with nothing spoiling it.
    Excellent,
}

impl Rating {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Poor => "Poor",
            Self::Mixed => "Mixed",
            Self::Good => "Good",
            Self::Excellent => "Excellent",
        }
    }
}

/// What a rolled positive does for the build.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum PositiveFit {
    Wanted,
    DeadWeight,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum NegativeFit {
    /// The riven has no curse.
    None,
    Harmless,
    Harmful,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Verdict {
    pub rating: Rating,
    /// Which of the row's builds fits best, and how many the row has.
    pub build: usize,
    pub builds: usize,
    /// Slots of that build the positives fill, and how many it has.
    pub matched: usize,
    pub required: usize,
    /// Rolled positives that appear in the build.
    pub wanted: usize,
    /// One per rolled buff, in order.
    pub positives: Vec<PositiveFit>,
    pub negative: NegativeFit,
    /// The slots left unfilled, each as its options (`CD/MS/DMG`).
    pub missing: Vec<String>,
    /// The row's notes, verbatim; they carry breakpoints.
    pub notes: Option<String>,
}

/// Judges the buffs (tags, in order) and the curse (if any) against a sheet row. `None` for a row
/// with no build.
pub fn assess(entry: &SheetEntry, buffs: &[&str], curse: Option<&str>) -> Option<Verdict> {
    let (build, fit) = entry
        .builds
        .iter()
        .enumerate()
        .map(|(index, build)| (index, fit(build, buffs)))
        .max_by(|(ia, a), (ib, b)| {
            let key = |f: &Fit| (f.matched * 1000 / f.required.max(1), f.wanted);
            // The earlier build wins a tie.
            key(a).cmp(&key(b)).then(ib.cmp(ia))
        })?;
    let positives: Vec<PositiveFit> = fit
        .useful
        .iter()
        .map(|&wanted| {
            if wanted {
                PositiveFit::Wanted
            } else {
                PositiveFit::DeadWeight
            }
        })
        .collect();
    let negative = match curse {
        None => NegativeFit::None,
        Some(tag) if entry.tolerates(tag) => NegativeFit::Harmless,
        Some(_) => NegativeFit::Harmful,
    };
    let dead_weight = positives.contains(&PositiveFit::DeadWeight);
    let enough = fit.wanted >= buffs.len().min(2);
    let rating = if !enough {
        Rating::Poor
    } else if negative == NegativeFit::Harmful || dead_weight {
        Rating::Mixed
    } else if fit.matched == fit.required {
        Rating::Excellent
    } else {
        Rating::Good
    };
    Some(Verdict {
        rating,
        build,
        builds: entry.builds.len(),
        matched: fit.matched,
        required: fit.required,
        wanted: fit.wanted,
        positives,
        negative,
        missing: fit.missing,
        notes: entry.notes.clone(),
    })
}

struct Fit {
    matched: usize,
    required: usize,
    wanted: usize,
    useful: Vec<bool>,
    missing: Vec<String>,
}

fn fit(build: &Build, buffs: &[&str]) -> Fit {
    let useful: Vec<bool> = buffs
        .iter()
        .map(|tag| build.slots.iter().any(|slot| slot.accepts(tag)))
        .collect();
    // Kuhn's algorithm: slots on the left, rolled stats on the right. Both are tiny.
    let mut owner: Vec<Option<usize>> = vec![None; buffs.len()];
    let mut filled = vec![false; build.slots.len()];
    for (slot, filled) in filled.iter_mut().enumerate() {
        let mut seen = vec![false; buffs.len()];
        *filled = augment(build, buffs, slot, &mut seen, &mut owner);
    }
    Fit {
        matched: filled.iter().filter(|&&f| f).count(),
        required: build.slots.len(),
        wanted: useful.iter().filter(|&&u| u).count(),
        useful,
        missing: build
            .slots
            .iter()
            .zip(&filled)
            .filter(|&(_, &filled)| !filled)
            .map(|(slot, _)| slot.label())
            .collect(),
    }
}

fn augment(
    build: &Build,
    buffs: &[&str],
    slot: usize,
    seen: &mut [bool],
    owner: &mut [Option<usize>],
) -> bool {
    for (stat, tag) in buffs.iter().enumerate() {
        if seen[stat] || !build.slots[slot].accepts(tag) {
            continue;
        }
        seen[stat] = true;
        let free = match owner[stat] {
            None => true,
            Some(holder) => augment(build, buffs, holder, seen, owner),
        };
        if free {
            owner[stat] = Some(slot);
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::{Sheet, SheetTab};

    const CD: &str = "WeaponCritDamageMod";
    const CC: &str = "WeaponCritChanceMod";
    const MS: &str = "WeaponFireIterationsMod";
    const DMG: &str = "WeaponDamageAmountMod";
    const CORRO: &str = "WeaponCorrosiveDamageMod";
    const ZOOM: &str = "WeaponZoomFovMod";
    const IMP: &str = "WeaponImpactDamageMod";
    const FR: &str = "WeaponFireRateMod";
    const RECOIL: &str = "WeaponRecoilReductionMod";

    fn entry(positive: &str, negative: &str) -> SheetEntry {
        let csv = format!(
            "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nfoo,{positive},{negative},\"(NOTE: breakpoint 95%)\"\n"
        );
        Sheet::parse([(SheetTab::Primary, csv.as_str())])
            .unwrap()
            .entries()[0]
            .clone()
    }

    #[test]
    fn a_full_build_with_a_harmless_negative_is_excellent() {
        let verdict = assess(
            &entry("CD/MS/DMG/CC/FR CORRO/VIRAL", "ZOOM/REC"),
            &[CD, CORRO],
            Some(ZOOM),
        )
        .unwrap();
        assert_eq!(verdict.rating, Rating::Excellent);
        assert_eq!(
            (verdict.matched, verdict.required, verdict.wanted),
            (2, 2, 2)
        );
        assert_eq!(verdict.negative, NegativeFit::Harmless);
        assert!(verdict.missing.is_empty());
        assert_eq!(verdict.notes.as_deref(), Some("(NOTE: breakpoint 95%)"));
    }

    #[test]
    fn no_negative_is_as_good_as_a_harmless_one() {
        let verdict = assess(&entry("CD MS", "ZOOM"), &[CD, MS], None).unwrap();
        assert_eq!(verdict.negative, NegativeFit::None);
        assert_eq!(verdict.rating, Rating::Excellent);
    }

    #[test]
    fn a_harmful_negative_spoils_an_otherwise_good_roll() {
        // The row lists ZOOM and REC as harmless, so IMP is not.
        let verdict = assess(&entry("CD MS", "ZOOM/REC"), &[CD, MS], Some(IMP)).unwrap();
        assert_eq!(verdict.negative, NegativeFit::Harmful);
        assert_eq!(verdict.rating, Rating::Mixed);
        // Listing a stat makes it harmless, not harmful.
        let harmless = assess(&entry("CD MS", "ZOOM/REC"), &[CD, MS], Some(RECOIL)).unwrap();
        assert_eq!(harmless.negative, NegativeFit::Harmless);
        assert_eq!(harmless.rating, Rating::Excellent);
    }

    #[test]
    fn a_dead_weight_third_positive_caps_the_rating() {
        let verdict = assess(&entry("CD MS", "ZOOM"), &[CD, MS, FR], Some(ZOOM)).unwrap();
        assert_eq!(
            verdict.positives,
            [
                PositiveFit::Wanted,
                PositiveFit::Wanted,
                PositiveFit::DeadWeight
            ]
        );
        assert_eq!(verdict.rating, Rating::Mixed);
        let useful_third = assess(&entry("CD MS/FR", "ZOOM"), &[CD, MS, FR], Some(ZOOM)).unwrap();
        assert_eq!(
            useful_third.wanted, 3,
            "a slot's other options are wanted too"
        );
        assert_eq!((useful_third.matched, useful_third.required), (2, 2));
        assert_eq!(useful_third.rating, Rating::Excellent);
    }

    #[test]
    fn fewer_than_two_desired_positives_is_poor() {
        let verdict = assess(&entry("CD MS", "ZOOM"), &[CD, FR, DMG], Some(ZOOM)).unwrap();
        assert_eq!(verdict.wanted, 1);
        assert_eq!(verdict.rating, Rating::Poor);
        assert_eq!(verdict.missing, ["MS"]);
    }

    #[test]
    fn two_of_three_slots_is_good_not_excellent() {
        let verdict = assess(&entry("CC CD DMG", "ZOOM"), &[CC, CD], Some(ZOOM)).unwrap();
        assert_eq!((verdict.matched, verdict.required), (2, 3));
        assert_eq!(verdict.rating, Rating::Good);
        assert_eq!(verdict.missing, ["DMG"]);
    }

    #[test]
    fn one_stat_fills_one_slot() {
        // Two slots that both accept CD must not both be filled by one CD.
        let verdict = assess(&entry("CD/CC CD/MS", "ZOOM"), &[CD, DMG], None).unwrap();
        assert_eq!(verdict.matched, 1);
        // An assignment that needs rearranging: CD must go to the second slot for CC to fit.
        let verdict = assess(&entry("CD/CC CD", "ZOOM"), &[CD, CC], None).unwrap();
        assert_eq!(verdict.matched, 2);
    }

    #[test]
    fn the_best_alternative_build_is_chosen() {
        let sheet = entry("CC MS or CD DMG", "ZOOM");
        let first = assess(&sheet, &[CC, MS], None).unwrap();
        assert_eq!((first.build, first.builds, first.matched), (0, 2, 2));
        let second = assess(&sheet, &[CD, DMG], None).unwrap();
        assert_eq!((second.build, second.matched), (1, 2));
        let neither = assess(&sheet, &[FR, ZOOM], None).unwrap();
        assert_eq!(neither.rating, Rating::Poor);
        assert_eq!(
            (neither.build, neither.matched),
            (0, 0),
            "the first build on a tie"
        );
        // The half-filled build with more wanted stats beats an empty one.
        let partial = assess(&sheet, &[CD, FR], None).unwrap();
        assert_eq!((partial.build, partial.matched), (1, 1));
    }

    #[test]
    fn a_riven_with_one_positive_is_judged_by_that_one() {
        let verdict = assess(&entry("CD MS", "ZOOM"), &[CD], None).unwrap();
        assert_eq!(verdict.wanted, 1);
        assert_ne!(verdict.rating, Rating::Poor, "the single stat is wanted");
    }

    #[test]
    fn ratings_sort_worst_first() {
        assert!(
            Rating::Poor < Rating::Mixed
                && Rating::Mixed < Rating::Good
                && Rating::Good < Rating::Excellent
        );
    }
}
