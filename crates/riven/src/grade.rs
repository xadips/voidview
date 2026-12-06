//! Letter grades for a stat's roll.
//!
//! `u` (0 to 1) maps to `lerp(-10, 10, u)` and the thresholds below. A curse is graded on the
//! opposite end: a smaller penalty is the better roll.

use std::fmt;

/// Best first, so `Grade::S < Grade::F` in the derived order.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Grade {
    S,
    APlus,
    A,
    AMinus,
    BPlus,
    B,
    BMinus,
    CPlus,
    C,
    CMinus,
    F,
}

/// The lowest score each grade covers.
const THRESHOLDS: [(f32, Grade); 10] = [
    (9.5, Grade::S),
    (7.5, Grade::APlus),
    (5.5, Grade::A),
    (3.5, Grade::AMinus),
    (1.5, Grade::BPlus),
    (-1.5, Grade::B),
    (-3.5, Grade::BMinus),
    (-5.5, Grade::CPlus),
    (-7.5, Grade::C),
    (-9.5, Grade::CMinus),
];

impl Grade {
    /// The grade of a roll `u` in `[0, 1]`; for a curse, of how small its penalty rolled.
    pub fn from_roll(u: f32, curse: bool) -> Self {
        let u = u.clamp(0.0, 1.0);
        let better = if curse { 1.0 - u } else { u };
        let score = -10.0 + 20.0 * better;
        THRESHOLDS
            .iter()
            .find(|(min, _)| score >= *min)
            .map_or(Self::F, |&(_, grade)| grade)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::S => "S",
            Self::APlus => "A+",
            Self::A => "A",
            Self::AMinus => "A-",
            Self::BPlus => "B+",
            Self::B => "B",
            Self::BMinus => "B-",
            Self::CPlus => "C+",
            Self::C => "C",
            Self::CMinus => "C-",
            Self::F => "F",
        }
    }
}

impl fmt::Display for Grade {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds_sit_where_the_scale_puts_them() {
        // score = -10 + 20u, so S starts at u = 0.975 and the bands are 0.1 wide below it. Values
        // sit mid-band; the edges are one-ulp matters.
        let at = |u| Grade::from_roll(u, false);
        assert_eq!(at(1.0), Grade::S);
        assert_eq!(at(0.98), Grade::S);
        assert_eq!(at(0.97), Grade::APlus);
        assert_eq!(at(0.9), Grade::APlus);
        assert_eq!(at(0.8), Grade::A);
        assert_eq!(at(0.7), Grade::AMinus);
        assert_eq!(at(0.6), Grade::BPlus);
        assert_eq!(at(0.5), Grade::B);
        assert_eq!(at(0.45), Grade::B);
        assert_eq!(at(0.4), Grade::BMinus);
        assert_eq!(at(0.35), Grade::BMinus);
        assert_eq!(at(0.25), Grade::CPlus);
        assert_eq!(at(0.15), Grade::C);
        assert_eq!(at(0.05), Grade::CMinus);
        assert_eq!(at(0.02), Grade::F);
        assert_eq!(at(0.0), Grade::F);
    }

    #[test]
    fn a_curse_grades_from_the_other_end() {
        assert_eq!(Grade::from_roll(0.0, true), Grade::S);
        assert_eq!(Grade::from_roll(1.0, true), Grade::F);
        for step in 0..=100 {
            let u = step as f32 / 100.0;
            assert_eq!(Grade::from_roll(u, true), Grade::from_roll(1.0 - u, false));
        }
    }

    #[test]
    fn out_of_range_rolls_clamp_and_better_sorts_first() {
        assert_eq!(Grade::from_roll(-3.0, false), Grade::F);
        assert_eq!(Grade::from_roll(9.0, false), Grade::S);
        assert!(Grade::S < Grade::APlus && Grade::CMinus < Grade::F);
        assert_eq!(Grade::AMinus.to_string(), "A-");
    }
}
