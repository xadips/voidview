//! From a fingerprint's raw roll to the number the riven card shows, and back.
//!
//! The game stores each stat as `round(u * 0x3FFFFFFF)` with `u` in `[0, 1]` and derives the
//! displayed value from the stat's base value (DE's `ExportUpgrades`), the weapon's attenuation,
//! the number of buffs and curses, and the mod's rank:
//!
//! ```text
//! drain  = 1.5 * disposition * 10
//! W      = 0.9 + 0.2 * u
//! buff   = base * drain * 1.25^curses * W * BUFF[buffs] * (rank + 1)
//! curse  = |base| * drain * W * CURSE[buffs] * BUFF[curses] * (rank + 1)    (a magnitude)
//! ```
//!
//! The arithmetic is `f32` in this order, as the game does it. Displayed values round to a tenth
//! of a percent, a tenth for flat stats, a whole number for the initial combo and a hundredth for
//! faction multipliers; [`reverse`]
//! inverts that with the band the rounding leaves.

use serde::{Deserialize, Serialize};

/// Attenuation by the number of buffs (index 0 is unused). The values reflect the game's
/// `f32` representation (0.66000003 is the nearest `f32` to 0.66).
pub const BUFF_ATTENUATION: [f32; 6] = [0.0, 1.0, 0.66, 0.5, 0.4, 0.35];
/// A curse's own table, indexed by the number of buffs.
pub const CURSE_ATTENUATION: [f32; 6] = [0.0, 1.0, 0.33, 0.5, 1.25, 1.5];

const SPECIFIC_FIT: f32 = 1.5;
const BASE_DRAIN: f32 = 10.0;
const ROLL_MAX: f64 = 1_073_741_823.0;

/// What every riven-eligible weapon has been since update 44.1.3 retired dispositions.
pub const DEFAULT_DISPOSITION: f32 = 1.2;
pub const MAX_RANK: u8 = 8;

/// How a stat's value is written on the card.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum Unit {
    /// `+163.3%`
    Percent,
    /// `+3.9` (punch through, range metres, combo duration seconds, parry angle)
    Flat,
    /// `+48`: a whole number (initial combo)
    Count,
    /// `x1.89` (damage to a faction)
    Multiplier,
}

/// A stat's base value on one riven class.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Base {
    /// Signed as DE exports it: recoil and ammo efficiency are negative.
    pub value: f32,
    pub unit: Unit,
    /// DE's `reverseValueSymbol`: the card shows the opposite sign.
    pub reverse: bool,
}

impl Base {
    /// Whether the card shows this stat with the sign flipped. Ammo efficiency is negative in the
    /// export and reads as a plus on the card; `reverseValueSymbol` marks the same for the others.
    fn reversed(&self, tag: &str) -> bool {
        self.reverse || tag == "WeaponAmmoEfficiency"
    }
}

/// The unit a stat is written in when the export gives no hint, from its tag.
pub fn unit_of_tag(tag: &str) -> Unit {
    if tag.contains("FactionDamage") {
        Unit::Multiplier
    } else if tag == "WeaponMeleeComboInitialBonusMod" {
        Unit::Count
    } else if matches!(
        tag,
        "WeaponPunctureDepthMod"
            | "WeaponMeleeRangeIncMod"
            | "ComboDurationMod"
            | "WeaponMeleeParryAngleMod"
    ) {
        Unit::Flat
    } else {
        Unit::Percent
    }
}

/// The unit from DE's display template (`|val|% Critical Chance`, `|val| Damage to Corpus`,
/// `|val|s Combo Duration`), or from the tag when the export has none.
pub fn unit_of_template(template: Option<&str>, tag: &str) -> Unit {
    if tag == "WeaponMeleeComboInitialBonusMod" {
        return Unit::Count;
    }
    match template {
        Some(text) if text.contains("%") => Unit::Percent,
        Some(text) if tag.contains("FactionDamage") && text.contains("Damage to") => {
            Unit::Multiplier
        }
        Some(_) => Unit::Flat,
        None => unit_of_tag(tag),
    }
}

/// What the attenuation and the rank multiply, for one riven.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub disposition: f32,
    pub rank: u8,
    pub buffs: usize,
    pub curses: usize,
}

fn table(values: &[f32; 6], index: usize) -> f32 {
    values[index.min(values.len() - 1)]
}

impl Shape {
    fn drain(&self) -> f32 {
        SPECIFIC_FIT * self.disposition * BASE_DRAIN
    }

    fn rank_factor(&self) -> f32 {
        f32::from(self.rank.min(MAX_RANK) + 1)
    }
}

/// `u` for a stored roll.
pub fn unit(raw: u32) -> f32 {
    (f64::from(raw) / ROLL_MAX).clamp(0.0, 1.0) as f32
}

/// The stored roll for `u`, as the game would write it.
pub fn raw_roll(u: f32) -> u32 {
    (f64::from(u.clamp(0.0, 1.0)) * ROLL_MAX).round() as u32
}

fn roll_factor(u: f32) -> f32 {
    0.9 + 0.2 * u.clamp(0.0, 1.0)
}

/// A buff's value before display, signed like its base value.
pub fn buff_value(base: f32, u: f32, shape: &Shape) -> f32 {
    let mut value = base * shape.drain();
    value *= 1.25_f32.powi(shape.curses.try_into().unwrap_or(i32::MAX));
    value *= roll_factor(u);
    value *= table(&BUFF_ATTENUATION, shape.buffs);
    value * shape.rank_factor()
}

/// A curse's magnitude before display; its sign is the opposite of the stat's buff direction.
pub fn curse_magnitude(base: f32, u: f32, shape: &Shape) -> f32 {
    let mut value = base.abs() * shape.drain();
    value *= roll_factor(u);
    value *= table(&CURSE_ATTENUATION, shape.buffs);
    value *= table(&BUFF_ATTENUATION, shape.curses);
    value * shape.rank_factor()
}

/// A stat as the card writes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Displayed {
    /// Percent points for [`Unit::Percent`], the plain number for [`Unit::Flat`], and the factor
    /// for [`Unit::Multiplier`] (1.89 for "x1.89").
    pub value: f64,
    pub unit: Unit,
}

/// The displayed value for stat `tag` at roll `u`.
pub fn display(tag: &str, base: &Base, u: f32, curse: bool, shape: &Shape) -> Displayed {
    let sign = if base.value < 0.0 { -1.0 } else { 1.0 };
    let mut signed = if curse {
        -sign * f64::from(curse_magnitude(base.value, u, shape))
    } else {
        f64::from(buff_value(base.value, u, shape))
    };
    if base.reversed(tag) {
        signed = -signed;
    }
    let value = match base.unit {
        Unit::Percent => (signed * 1000.0).round() / 10.0,
        Unit::Flat => (signed * 10.0).round() / 10.0,
        Unit::Count => signed.round(),
        Unit::Multiplier => ((1.0 + signed) * 100.0).round() / 100.0,
    };
    Displayed {
        value,
        unit: base.unit,
    }
}

/// The values of `u` a displayed value can come from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub low: f32,
    pub high: f32,
}

impl Band {
    /// The middle of the band: the best single guess.
    pub fn estimate(&self) -> f32 {
        (self.low + self.high) / 2.0
    }

    pub fn contains(&self, u: f32) -> bool {
        (self.low..=self.high).contains(&u)
    }

    /// A letter grade only if every possible roll in the rounded band agrees.
    pub fn stable_grade(&self, curse: bool) -> Option<crate::Grade> {
        let low = crate::Grade::from_roll(self.low, curse);
        let high = crate::Grade::from_roll(self.high, curse);
        (low == high).then_some(low)
    }
}

/// How far a rounded display can sit from the exact value, in the display's own unit.
fn half_step(unit: Unit) -> f64 {
    match unit {
        Unit::Percent => 0.05,
        Unit::Flat => 0.05,
        Unit::Count => 0.5,
        Unit::Multiplier => 0.005,
    }
}

/// Inverts [`display`]: the band of rolls that show as `displayed` for a stat with this base, whether
/// it is a curse, and the card's shape. Signs are ignored (an OCR read may drop them); only the magnitude
/// of the effect counts. `None` when the tag has no base value or no roll in `[0, 1]` can show
/// that value.
pub fn reverse(base: &Base, curse: bool, shape: &Shape, displayed: f64) -> Option<Band> {
    reverse_with_half_step(base, curse, shape, displayed, half_step(base.unit))
}

/// Inverts a card value using the rounding precision actually read from the card.
///
/// For example, `x1.7` has a half step of `0.05`, while `x0.71` has `0.005`.
/// The caller must retain the printed precision rather than normalizing a numeric value first.
pub fn reverse_with_half_step(
    base: &Base,
    curse: bool,
    shape: &Shape,
    displayed: f64,
    half_step: f64,
) -> Option<Band> {
    if base.value == 0.0 || !displayed.is_finite() || !half_step.is_finite() || half_step <= 0.0 {
        return None;
    }
    let (centre, tolerance) = match base.unit {
        Unit::Percent => (displayed.abs() / 100.0, half_step / 100.0),
        Unit::Flat | Unit::Count => (displayed.abs(), half_step),
        // `x1.05` is a gain of 0.05 on a buff and `x0.55` a loss of 0.45 on a curse.
        Unit::Multiplier => (
            if curse {
                1.0 - displayed
            } else {
                displayed - 1.0
            }
            .abs(),
            half_step,
        ),
    };
    // One ulp of `f32` on top of the rounding, so a value the forward pass produced always lands
    // inside its own band.
    let slack = f64::from(f32::EPSILON) * centre.abs().max(1.0);
    let magnitude = |value: f64| {
        let value = value.max(0.0) as f32;
        let unit_one = if curse {
            curse_magnitude(base.value.abs(), 1.0, shape)
        } else {
            buff_value(base.value.abs(), 1.0, shape)
        };
        let unit_zero = if curse {
            curse_magnitude(base.value.abs(), 0.0, shape)
        } else {
            buff_value(base.value.abs(), 0.0, shape)
        };
        if unit_one <= unit_zero {
            return None;
        }
        Some((value - unit_zero) / (unit_one - unit_zero))
    };
    let low = magnitude(centre - tolerance - slack)?;
    let high = magnitude(centre + tolerance + slack)?;
    if high < 0.0 || low > 1.0 {
        return None;
    }
    Some(Band {
        low: low.clamp(0.0, 1.0),
        high: high.clamp(0.0, 1.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CRIT_CHANCE: Base = Base {
        value: 0.016_666,
        unit: Unit::Percent,
        reverse: false,
    };

    fn shape(buffs: usize, curses: usize, disposition: f32) -> Shape {
        Shape {
            disposition,
            rank: 8,
            buffs,
            curses,
        }
    }

    #[test]
    fn printed_precision_and_grade_uncertainty_are_preserved() {
        let faction = Base {
            value: 0.005,
            unit: Unit::Multiplier,
            reverse: false,
        };
        let s = shape(2, 1, 1.2);
        let value = display("WeaponFactionDamageGrineerMod", &faction, 0.5, false, &s).value;
        let precise = reverse_with_half_step(&faction, false, &s, value, 0.005).unwrap();
        let coarse = reverse_with_half_step(&faction, false, &s, value, 0.05).unwrap();
        assert!(coarse.low <= precise.low && coarse.high >= precise.high);
        assert!(reverse_with_half_step(&faction, false, &s, value, 0.0).is_none());
        assert_eq!(
            Band {
                low: 0.49,
                high: 0.51
            }
            .stable_grade(false),
            Some(crate::Grade::B)
        );
        assert_eq!(
            Band {
                low: 0.42,
                high: 0.43
            }
            .stable_grade(false),
            None
        );
        assert_eq!(
            Band {
                low: 0.0,
                high: 0.01
            }
            .stable_grade(true),
            Some(crate::Grade::S)
        );
    }

    #[test]
    fn rolls_map_to_unit_and_back() {
        assert_eq!(unit(0), 0.0);
        assert_eq!(unit(1_073_741_823), 1.0);
        assert_eq!(unit(u32::MAX), 1.0, "a value past the maximum clamps");
        assert!((unit(536_870_911) - 0.5).abs() < 1e-6);
        // `u` is an `f32`, which keeps 24 of the roll's 30 bits.
        for raw in [0, 1, 12_345_678, 536_870_911, 1_073_741_823] {
            assert!(raw_roll(unit(raw)).abs_diff(raw) <= 64, "{raw}");
        }
    }

    #[test]
    fn rifle_crit_chance_matches_the_wiki_ceiling() {
        // Rifle Critical Chance at disposition 1.0, rank 8, two buffs and no curse, best roll:
        // 0.016666 * 15 * 9 * 1.1 * 0.66 = 163.3 %.
        let displayed = display(
            "WeaponCritChanceMod",
            &CRIT_CHANCE,
            1.0,
            false,
            &shape(2, 0, 1.0),
        );
        assert_eq!(displayed.value, 163.3);
        let worst = display(
            "WeaponCritChanceMod",
            &CRIT_CHANCE,
            0.0,
            false,
            &shape(2, 0, 1.0),
        );
        assert_eq!(worst.value, 133.6);
    }

    #[test]
    fn attenuation_follows_the_buff_and_curse_counts() {
        // Per unit of drain (15 * disposition): one buff 1.0, two 0.66, three 0.5; a curse lifts
        // the buffs by 1.25 and its own value is 0.33 (two buffs) or 0.5 (three).
        let at = |buffs, curses| {
            let s = Shape {
                disposition: 1.0,
                rank: 0,
                buffs,
                curses,
            };
            (
                buff_value(1.0, 0.5, &s) / 15.0,
                curse_magnitude(1.0, 0.5, &s) / 15.0,
            )
        };
        let close = |a: f32, b: f32| (a - b).abs() < 1e-5;
        assert!(close(at(1, 0).0, 1.0));
        assert!(close(at(2, 0).0, 0.66));
        assert!(close(at(3, 0).0, 0.5));
        assert!(close(at(2, 1).0, 0.825), "0.66 * 1.25");
        assert!(close(at(3, 1).0, 0.625), "0.5 * 1.25");
        assert!(close(at(2, 1).1, 0.33));
        assert!(close(at(3, 1).1, 0.5));
        // Doubling the drain's 1.5 gives the numbers the in-game ceiling tables show (0.99 and
        // 1.2375 for two buffs, 0.75 and 0.9375 for three).
        assert!(close(at(2, 0).0 * 1.5, 0.99));
        assert!(close(at(2, 1).0 * 1.5, 1.2375));
        assert!(close(at(3, 0).0 * 1.5, 0.75));
        assert!(close(at(3, 1).0 * 1.5, 0.9375));
    }

    #[test]
    fn rank_scales_linearly() {
        let value = |rank| {
            buff_value(
                1.0,
                0.5,
                &Shape {
                    disposition: 1.0,
                    rank,
                    buffs: 1,
                    curses: 0,
                },
            )
        };
        assert!((value(8) / value(0) - 9.0).abs() < 1e-4);
        // A rank past the maximum counts as the maximum.
        assert_eq!(value(200), value(8));
    }

    #[test]
    fn a_curse_shows_against_the_buff_direction() {
        let damage = Base {
            value: 0.018_333_3,
            unit: Unit::Percent,
            reverse: false,
        };
        let recoil = Base {
            value: -0.01,
            unit: Unit::Percent,
            reverse: false,
        };
        let s = shape(2, 1, 1.2);
        assert!(display("WeaponDamageAmountMod", &damage, 0.5, true, &s).value < 0.0);
        assert!(display("WeaponDamageAmountMod", &damage, 0.5, false, &s).value > 0.0);
        // Recoil: a buff lowers it (negative), a curse raises it.
        assert!(display("WeaponRecoilReductionMod", &recoil, 0.5, false, &s).value < 0.0);
        assert!(display("WeaponRecoilReductionMod", &recoil, 0.5, true, &s).value > 0.0);
    }

    #[test]
    fn sign_reversed_stats_read_as_a_plus() {
        let ammo = Base {
            value: -0.005,
            unit: Unit::Percent,
            reverse: false,
        };
        let s = shape(2, 1, 1.2);
        assert!(display("WeaponAmmoEfficiency", &ammo, 0.5, false, &s).value > 0.0);
        assert!(display("WeaponAmmoEfficiency", &ammo, 0.5, true, &s).value < 0.0);
        let combo = Base {
            value: -0.011_65,
            unit: Unit::Percent,
            reverse: true,
        };
        assert!(display("WeaponMeleeComboPointsOnHitMod", &combo, 0.5, false, &s).value > 0.0);
        assert!(display("WeaponMeleeComboPointsOnHitMod", &combo, 0.5, true, &s).value < 0.0);
    }

    #[test]
    fn faction_damage_is_a_multiplier_and_flat_stats_keep_a_decimal() {
        let faction = Base {
            value: 0.005,
            unit: Unit::Multiplier,
            reverse: false,
        };
        let s = shape(2, 1, 1.2);
        let buff = display("WeaponFactionDamageCorpus", &faction, 1.0, false, &s);
        assert!(
            buff.value > 1.0 && (buff.value * 100.0).fract().abs() < 1e-6,
            "{buff:?}"
        );
        let curse = display("WeaponFactionDamageCorpus", &faction, 1.0, true, &s);
        assert!(curse.value < 1.0 && curse.value > 0.0, "{curse:?}");

        let punch = Base {
            value: 0.03,
            unit: Unit::Flat,
            reverse: false,
        };
        let flat = display(
            "WeaponPunctureDepthMod",
            &punch,
            0.5,
            false,
            &shape(2, 0, 1.2),
        );
        assert_eq!(flat.value, (flat.value * 10.0).round() / 10.0);
        assert!(flat.value > 1.0);
    }

    #[test]
    fn templates_decide_the_unit() {
        assert_eq!(
            unit_of_template(Some("|val|% Critical Chance"), "WeaponCritChanceMod"),
            Unit::Percent
        );
        assert_eq!(
            unit_of_template(Some("|val| Damage to Corpus"), "WeaponFactionDamageCorpus"),
            Unit::Multiplier
        );
        assert_eq!(
            unit_of_template(Some("|val|s Combo Duration"), "ComboDurationMod"),
            Unit::Flat
        );
        assert_eq!(unit_of_template(None, "WeaponPunctureDepthMod"), Unit::Flat);
        assert_eq!(
            unit_of_template(
                Some("|val| Initial Combo"),
                "WeaponMeleeComboInitialBonusMod"
            ),
            Unit::Count
        );
        assert_eq!(unit_of_template(None, "WeaponCritDamageMod"), Unit::Percent);
    }

    #[test]
    fn every_displayed_value_reverses_into_a_band_holding_its_roll() {
        let bases = [
            ("WeaponCritChanceMod", CRIT_CHANCE),
            (
                "WeaponFactionDamageGrineer",
                Base {
                    value: 0.005,
                    unit: Unit::Multiplier,
                    reverse: false,
                },
            ),
            (
                "WeaponMeleeRangeIncMod",
                Base {
                    value: 0.021_58,
                    unit: Unit::Flat,
                    reverse: false,
                },
            ),
            (
                "WeaponMeleeComboInitialBonusMod",
                Base {
                    value: 0.272_24,
                    unit: Unit::Count,
                    reverse: false,
                },
            ),
            (
                "WeaponRecoilReductionMod",
                Base {
                    value: -0.01,
                    unit: Unit::Percent,
                    reverse: false,
                },
            ),
        ];
        let mut checked = 0;
        for (tag, base) in bases {
            for (buffs, curses) in [(1, 0), (2, 0), (3, 0), (2, 1), (3, 1)] {
                for rank in [0, 4, 8] {
                    for curse in [false, true].into_iter().filter(|c| curses == 1 || !c) {
                        let s = Shape {
                            disposition: 1.2,
                            rank,
                            buffs,
                            curses,
                        };
                        for step in 0..=20 {
                            let u = step as f32 / 20.0;
                            let shown = display(tag, &base, u, curse, &s);
                            let band = reverse(&base, curse, &s, shown.value)
                                .unwrap_or_else(|| panic!("{tag} u={u} {shown:?}"));
                            assert!(
                                band.contains(u),
                                "{tag} buffs={buffs} curses={curses} rank={rank} curse={curse} u={u} shown={shown:?} band={band:?}"
                            );
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert!(checked > 1000);
    }

    #[test]
    fn a_wide_band_means_a_coarse_display_and_a_clamped_one_stays_in_range() {
        // Rank 0 shows a ninth of the value, so one display step spans many rolls.
        let s = Shape {
            disposition: 1.2,
            rank: 0,
            buffs: 2,
            curses: 0,
        };
        let shown = display("WeaponCritChanceMod", &CRIT_CHANCE, 0.5, false, &s);
        let band = reverse(&CRIT_CHANCE, false, &s, shown.value).unwrap();
        assert!(band.high - band.low > 0.0);
        assert!((0.0..=1.0).contains(&band.low) && (0.0..=1.0).contains(&band.high));
        assert!((band.estimate() - 0.5).abs() < 0.2);
    }

    #[test]
    fn impossible_values_and_missing_bases_do_not_reverse() {
        let s = shape(2, 0, 1.2);
        assert!(reverse(&CRIT_CHANCE, false, &s, 5000.0).is_none());
        assert!(reverse(&CRIT_CHANCE, false, &s, f64::NAN).is_none());
        let zero = Base {
            value: 0.0,
            unit: Unit::Percent,
            reverse: false,
        };
        assert!(reverse(&zero, false, &s, 10.0).is_none());
    }

    #[test]
    fn the_reverse_ignores_the_sign_an_ocr_read_may_drop() {
        let s = shape(2, 1, 1.2);
        let shown = display("WeaponCritChanceMod", &CRIT_CHANCE, 0.7, true, &s);
        let signed = reverse(&CRIT_CHANCE, true, &s, shown.value).unwrap();
        let bare = reverse(&CRIT_CHANCE, true, &s, shown.value.abs()).unwrap();
        assert_eq!(signed, bare);
    }
}
