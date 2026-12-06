//! The kiosk labels' closed-set name match over a [`CandidateSet`]: [`crate::matching::best_match`]
//! with candidate ids, and the shortlist an engine's own likelihood re-ranks.

use crate::candidates::{CandidateId, CandidateSet, normalise};
use crate::matching;

/// The nearest candidate and its score `1 - distance / longest`, both normalised.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Match {
    pub id: CandidateId,
    pub score: f32,
}

/// The best match for a read among `candidates` ([`crate::matching::best_match`]).
pub fn best_match(text: &str, candidates: &CandidateSet) -> Option<Match> {
    // A read that is a candidate's name needs no scan.
    if let Some(id) = candidates.find_exact(text) {
        return Some(Match { id, score: 1.0 });
    }
    matching::best_match(text, candidates.normalised_names()).map(|(index, score)| Match {
        id: candidates.ids().nth(index).expect("an index of the set"),
        score,
    })
}

/// The `n` candidates nearest the whole read by normalised edit distance, nearest first (ties in
/// set order): the shortlist an engine's own likelihood re-ranks.
pub fn shortlist(text: &str, candidates: &CandidateSet, n: usize) -> Vec<CandidateId> {
    let read = normalise(text);
    if read.is_empty() || n == 0 {
        return Vec::new();
    }
    let mut scored: Vec<(CandidateId, f32)> = candidates
        .ids()
        .map(|id| (id, matching::similarity(&read, candidates.normalised(id))))
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    scored.truncate(n);
    scored.into_iter().map(|(id, _)| id).collect()
}

/// What [`best_match`] would score `id` at if it were the only candidate.
pub fn score_of(text: &str, candidates: &CandidateSet, id: CandidateId) -> Option<f32> {
    matching::score_of(text, candidates.name(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set() -> CandidateSet {
        CandidateSet::new([
            "Forma Blueprint",
            "Dual Zoren Prime Handle",
            "Tiberon Prime Barrel",
            "Tiberon Prime Stock",
        ])
    }

    #[test]
    fn a_read_is_named_by_its_candidate_id() {
        let set = set();
        let found = best_match("| tiberon  PRIME barrel \\:", &set).unwrap();
        assert_eq!(set.name(found.id), "Tiberon Prime Barrel");
        let found = best_match("Dual Zoren Prime\nHandle", &set).unwrap();
        assert_eq!(set.name(found.id), "Dual Zoren Prime Handle");
        let found = best_match("WOH DIGeil\n\nForma Blueprint", &set).unwrap();
        assert_eq!(set.name(found.id), "Forma Blueprint");
        assert_eq!(best_match("", &set), None);
        assert_eq!(
            best_match("Forma Blueprint", &CandidateSet::default()),
            None
        );
    }

    #[test]
    fn the_shortlist_orders_by_similarity_and_truncates() {
        let set = set();
        let near = shortlist("Tiberon Prime Barel", &set, 2);
        assert_eq!(near.len(), 2);
        assert_eq!(set.name(near[0]), "Tiberon Prime Barrel");
        assert_eq!(set.name(near[1]), "Tiberon Prime Stock");
        assert!(shortlist("", &set, 3).is_empty());
        assert!(shortlist("x", &set, 0).is_empty());
    }

    #[test]
    fn a_candidate_scores_as_the_only_one() {
        let set = set();
        let id = set.find_exact("Forma Blueprint").unwrap();
        assert_eq!(score_of("Forma Blueprint", &set, id), Some(1.0));
        assert!(score_of("zz", &set, id).unwrap() < 0.3);
    }
}
