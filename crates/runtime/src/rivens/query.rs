//! Filtering and ordering of graded rivens.

use std::cmp::Ordering;

use riven::{Grade, Rating, RivenClass};

use super::OwnedRiven;

/// The longest weapon filter kept; anything beyond is dropped.
const MAX_FILTER_CHARS: usize = 64;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum RivensSort {
    /// Best overall roll first.
    #[default]
    RollGradeDesc,
    RollGradeAsc,
    /// The sheet's verdict, best first; rivens the sheet could not judge sort last.
    RatingDesc,
    WeaponAsc,
    RerollsDesc,
    RerollsAsc,
}

/// What the rivens page shows. Applied synchronously by [`super::RivensIntent::SetQuery`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RivensQuery {
    /// Case-insensitive part of the weapon's name.
    pub weapon: String,
    pub class: Option<RivenClass>,
    /// Keeps rivens whose overall roll grade is this or better.
    pub min_grade: Option<Grade>,
    /// Keeps rivens the sheet rates this or better; a riven the sheet could not judge is dropped
    /// by it.
    pub min_rating: Option<Rating>,
    pub sort: RivensSort,
}

impl RivensQuery {
    pub fn normalized(mut self) -> Self {
        self.weapon = self.weapon.trim().chars().take(MAX_FILTER_CHARS).collect();
        self
    }

    fn matches(&self, owned: &OwnedRiven, needle: &str) -> bool {
        let riven = &owned.riven;
        (needle.is_empty() || owned.weapon_label().to_lowercase().contains(needle))
            && self.class.is_none_or(|class| riven.class == class)
            && self.min_grade.is_none_or(|grade| riven.roll_grade <= grade)
            && self
                .min_rating
                .is_none_or(|rating| owned.rating().is_some_and(|have| have >= rating))
    }
}

fn compare(sort: RivensSort, a: &OwnedRiven, b: &OwnedRiven) -> Ordering {
    let by_grade = |a: &OwnedRiven, b: &OwnedRiven| {
        a.riven
            .roll_grade
            .cmp(&b.riven.roll_grade)
            .then(b.riven.roll_average.total_cmp(&a.riven.roll_average))
    };
    let primary = match sort {
        RivensSort::RollGradeDesc => by_grade(a, b),
        RivensSort::RollGradeAsc => by_grade(b, a),
        // `None` (no verdict) must sort after every rating when best-first.
        RivensSort::RatingDesc => b.rating().cmp(&a.rating()).then(by_grade(a, b)),
        RivensSort::WeaponAsc => a
            .weapon_label()
            .to_lowercase()
            .cmp(&b.weapon_label().to_lowercase())
            .then(by_grade(a, b)),
        RivensSort::RerollsDesc => b.riven.rerolls.cmp(&a.riven.rerolls),
        RivensSort::RerollsAsc => a.riven.rerolls.cmp(&b.riven.rerolls),
    };
    primary
        .then_with(|| a.weapon_label().cmp(&b.weapon_label()))
        .then(a.key.cmp(&b.key))
}

/// The rivens `query` keeps, in its order.
pub(super) fn select(owned: &[OwnedRiven], query: &RivensQuery) -> Vec<OwnedRiven> {
    let needle = query.weapon.to_lowercase();
    let mut kept: Vec<OwnedRiven> = owned
        .iter()
        .filter(|riven| query.matches(riven, &needle))
        .cloned()
        .collect();
    kept.sort_by(|a, b| compare(query.sort, a, b));
    kept
}
