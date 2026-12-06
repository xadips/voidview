//! Closed-set fuzzy matching shared by reward and kiosk OCR. Whole-read scores handle wrapped
//! names; partial fragments use [`PARTIAL_MATCH_FLOOR`] so generic words cannot name a card alone.
//! Callers set acceptance floors because a nearest candidate is always returned.

use crate::candidates::normalise;

/// Minimum text match score for publication.
pub const MATCH_FLOOR: f32 = 0.6;

/// How near-exact a fragment of a read must be before it may name the whole card or label.
///
/// Scoring fragments is what lets a name be found under the specks a sparse read returns, but it
/// cannot be done at the readers' match floors: `blueprint` is a suffix of most names and alone
/// scores 0.64 against `Forma Blueprint`, so a mis-crop that recovers one generic word would
/// resolve to a confident wrong name.
pub const PARTIAL_MATCH_FLOOR: f32 = 0.85;

/// The read's text split on blank lines, each group's own lines rejoined with a space.
///
/// Blank means whitespace-only rather than exactly `"\n\n"`: an engine's text may carry
/// `"\r\n\r\n"` separators, and a blank line that carries a stray space is common on a dark card.
/// Splitting on the literal `"\n\n"` left both shapes as a single group, which made the whole
/// mechanism silently inert exactly where it was most needed.
pub fn text_groups(text: &str) -> Vec<String> {
    let mut groups = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            if !current.is_empty() {
                groups.push(current.join(" "));
                current.clear();
            }
        } else {
            current.push(line);
        }
    }
    if !current.is_empty() {
        groups.push(current.join(" "));
    }
    groups.retain(|group| !normalise(group).is_empty());
    groups
}

/// The best match for `text` among `known`, the candidates' [`normalise`]d names: the index of
/// the nearest and its score, ties to the later one. `None` for a read with nothing in it or no
/// candidates.
///
/// The whole text scores without a local floor; a fragment counts only at
/// [`PARTIAL_MATCH_FLOOR`] and only when it beats the whole.
pub fn best_match<'a, I>(text: &str, known: I) -> Option<(usize, f32)>
where
    I: Iterator<Item = &'a str> + Clone,
{
    let read = normalise(text);
    let whole = nearest(&read, known.clone());
    // Nothing beats a perfect read, fragments included.
    if whole.is_some_and(|(_, score)| score >= 1.0) {
        return whole;
    }
    let groups = text_groups(text);
    let mut fragments = groups.clone();
    for start in 0..groups.len() {
        fragments.push(groups[start..].join(" "));
    }
    // Deduped on the normalised form, because `normalise` strips the separators that are the only
    // difference between a wrapped name and its rejoined groups. Seeding with the whole text
    // drops the `start == 0` run, which normalises to exactly it.
    let mut seen = vec![read];
    let mut best_fragment: Option<(usize, f32)> = None;
    for fragment in fragments {
        let normalised = normalise(&fragment);
        if normalised.is_empty() || seen.contains(&normalised) {
            continue;
        }
        let found =
            nearest(&normalised, known.clone()).filter(|(_, score)| *score >= PARTIAL_MATCH_FLOOR);
        seen.push(normalised);
        if let Some(found) = found
            && best_fragment.is_none_or(|(_, best)| found.1 >= best)
        {
            best_fragment = Some(found);
        }
    }
    match (whole, best_fragment) {
        (Some(whole), Some(fragment)) => Some(if fragment.1 > whole.1 {
            fragment
        } else {
            whole
        }),
        (whole, fragment) => whole.or(fragment),
    }
}

/// What [`best_match`] scores `name` at if it is the only candidate.
pub fn score_of(text: &str, name: &str) -> Option<f32> {
    let name = normalise(name);
    best_match(text, std::iter::once(name.as_str())).map(|(_, score)| score)
}

/// The nearest of `known` to `read` (both normalised) by normalised edit distance; ties go to
/// the later candidate, as `Iterator::max_by` does.
pub fn nearest<'a, I>(read: &str, known: I) -> Option<(usize, f32)>
where
    I: Iterator<Item = &'a str>,
{
    if read.is_empty() {
        return None;
    }
    let read = read.as_bytes();
    let read_bag = Bag::of(read);
    let mut best: Option<(usize, f32)> = None;
    let mut scratch = Scratch::default();
    for (index, name) in known.enumerate() {
        let name = name.as_bytes();
        let longest = read.len().max(name.len()).max(1);
        // The most edits this candidate may cost and still tie the best so far.
        let cap = match best {
            Some((_, score)) => ((1.0 - score) * longest as f32).ceil() as usize + 1,
            None => longest,
        };
        // Letters that are not in common each cost an edit, which rules most names out before
        // any distance is computed.
        if read_bag.distance(name) > cap {
            continue;
        }
        let Some(distance) = scratch.bounded_distance(read, name, cap) else {
            continue;
        };
        let score = 1.0 - distance as f32 / longest as f32;
        if best.is_none_or(|(_, best)| score >= best) {
            best = Some((index, score));
        }
    }
    best
}

/// `1 - distance / longest` of two normalised names; 1.0 for two empty ones.
pub fn similarity(read: &str, known: &str) -> f32 {
    let longest = read.len().max(known.len()).max(1);
    1.0 - edit_distance(read, known) as f32 / longest as f32
}

/// Levenshtein distance over characters.
pub fn edit_distance(left: &str, right: &str) -> usize {
    let (left, right): (Vec<char>, Vec<char>) = (left.chars().collect(), right.chars().collect());
    edit_distance_items(&left, &right)
}

/// Levenshtein distance over a slice of comparable values.
pub fn edit_distance_items<T: Eq>(left: &[T], right: &[T]) -> usize {
    let mut previous = (0..=right.len()).collect::<Vec<_>>();
    let mut current = vec![0; right.len() + 1];
    for (row, left_char) in left.iter().enumerate() {
        current[0] = row + 1;
        for (column, right_char) in right.iter().enumerate() {
            let substitution = previous[column] + usize::from(left_char != right_char);
            current[column + 1] = substitution
                .min(previous[column + 1] + 1)
                .min(current[column] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

/// How many of each ASCII letter and digit a normalised string holds.
struct Bag([u8; 36]);

impl Bag {
    fn index(byte: u8) -> Option<usize> {
        match byte {
            b'a'..=b'z' => Some(usize::from(byte - b'a')),
            b'0'..=b'9' => Some(26 + usize::from(byte - b'0')),
            _ => None,
        }
    }

    fn of(text: &[u8]) -> Self {
        let mut counts = [0_u8; 36];
        for &byte in text {
            if let Some(at) = Self::index(byte) {
                counts[at] = counts[at].saturating_add(1);
            }
        }
        Self(counts)
    }

    /// A lower bound on the edit distance to `other`: a substitution fixes one surplus letter
    /// and one missing letter at once, an insertion or deletion one of either, so at least as
    /// many edits as the larger of the two sides.
    fn distance(&self, other: &[u8]) -> usize {
        let mut surplus = 0_usize;
        let mut missing = 0_usize;
        let mut counts = self.0;
        for &byte in other {
            match Self::index(byte) {
                Some(at) if counts[at] > 0 => counts[at] -= 1,
                _ => missing += 1,
            }
        }
        for count in counts {
            surplus += usize::from(count);
        }
        surplus.max(missing)
    }
}

/// Rolling rows for [`Scratch::bounded_distance`], kept across candidates.
#[derive(Default)]
struct Scratch {
    previous: Vec<usize>,
    current: Vec<usize>,
}

impl Scratch {
    /// The Levenshtein distance of two byte strings, or `None` once it must exceed `cap`: a
    /// length difference over `cap` rules it out at once, and a row whose smallest cell is over
    /// `cap` cannot come back under it.
    fn bounded_distance(&mut self, left: &[u8], right: &[u8], cap: usize) -> Option<usize> {
        if left.len().abs_diff(right.len()) > cap {
            return None;
        }
        self.previous.clear();
        self.previous.extend(0..=right.len());
        self.current.clear();
        self.current.resize(right.len() + 1, 0);
        for (row, left_byte) in left.iter().enumerate() {
            self.current[0] = row + 1;
            let mut row_min = self.current[0];
            for (column, right_byte) in right.iter().enumerate() {
                let substitution = self.previous[column] + usize::from(left_byte != right_byte);
                let cell = substitution
                    .min(self.previous[column + 1] + 1)
                    .min(self.current[column] + 1);
                self.current[column + 1] = cell;
                row_min = row_min.min(cell);
            }
            if row_min > cap {
                return None;
            }
            std::mem::swap(&mut self.previous, &mut self.current);
        }
        let distance = self.previous[right.len()];
        (distance <= cap).then_some(distance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| normalise(name)).collect()
    }

    fn pick(text: &str, list: &[String]) -> Option<(String, f32)> {
        best_match(text, list.iter().map(String::as_str)).map(|(i, s)| (list[i].clone(), s))
    }

    fn set() -> Vec<String> {
        names(&[
            "Forma Blueprint",
            "Dual Zoren Prime Handle",
            "Tiberon Prime Barrel",
            "Tiberon Prime Stock",
        ])
    }

    #[test]
    fn an_exact_read_scores_one() {
        let set = set();
        let (name, score) = pick("Tiberon Prime Barrel", &set).unwrap();
        assert_eq!(name, "tiberonprimebarrel");
        assert!((score - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn punctuation_and_case_do_not_matter() {
        let (name, score) = pick("| tiberon  PRIME barrel \\:", &set()).unwrap();
        assert_eq!(name, "tiberonprimebarrel");
        assert!((score - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn a_wrapped_name_resolves_from_its_whole_text() {
        let (name, _) = pick("Dual Zoren Prime\nHandle", &set()).unwrap();
        assert_eq!(name, "dualzorenprimehandle");
    }

    #[test]
    fn a_near_exact_fragment_names_the_read_under_noise() {
        let (name, score) = pick("WOH DIGeil\n\nForma Blueprint", &set()).unwrap();
        assert_eq!(name, "formablueprint");
        assert!(score >= PARTIAL_MATCH_FLOOR);
    }

    #[test]
    fn a_lone_generic_word_stays_below_the_fragment_floor() {
        let (_, score) = pick("zq\n\nBlueprint", &set()).unwrap();
        assert!(score < PARTIAL_MATCH_FLOOR, "{score}");
    }

    #[test]
    fn an_empty_read_or_set_matches_nothing() {
        let set = set();
        assert_eq!(pick("", &set), None);
        assert_eq!(pick(" \n | \n", &set), None);
        assert_eq!(pick("Forma Blueprint", &[]), None);
    }

    #[test]
    fn ties_go_to_the_later_candidate() {
        let list = names(&["Aaaa", "Bbbb"]);
        // Both are four edits away.
        assert_eq!(
            best_match("zzzz", list.iter().map(String::as_str))
                .unwrap()
                .0,
            1
        );
    }

    #[test]
    fn groups_split_on_whitespace_only_lines_and_rejoin_their_own_lines() {
        assert_eq!(
            text_groups("a b\nc\n \n\td\r\n\r\ne"),
            vec!["a b c", "d", "e"]
        );
        assert!(text_groups("| \n\n ,").is_empty());
    }

    #[test]
    fn edit_distance_counts_insertions_deletions_and_substitutions() {
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("abc", "abc"), 0);
        assert!((similarity("abc", "abd") - 2.0 / 3.0).abs() < 1e-6);
    }

    #[test]
    fn the_pruned_search_agrees_with_the_plain_one() {
        let list = names(&[
            "Braton Prime Blueprint",
            "2X Forma Blueprint",
            "Burston Prime Stock",
            "Trumna Prime Blueprint",
            "Braton Prime Receiver",
            "Burston Prime Receiver",
            "Trumna Prime Barrel",
            "Paris Prime Lower Limb",
            "Kogake Prime Blueprint",
            "Kogake Prime Gauntlet",
        ]);
        for read in [
            "braton prime bluepr1nt",
            "trumna prime barel",
            "paris prime upper limb",
            "kogake prime",
            "zzzz",
            "burston prime sto",
            "a",
        ] {
            let read = normalise(read);
            let plain = list
                .iter()
                .enumerate()
                .map(|(i, known)| (i, similarity(&read, known)))
                .max_by(|a, b| a.1.total_cmp(&b.1));
            assert_eq!(
                nearest(&read, list.iter().map(String::as_str)),
                plain,
                "{read}"
            );
        }
    }

    #[test]
    fn score_of_is_the_single_candidate_match() {
        assert_eq!(score_of("Forma Blueprint", "Forma Blueprint"), Some(1.0));
        assert!(score_of("Forma Blueprin", "Forma Blueprint").unwrap() > 0.9);
        assert_eq!(score_of("", "Forma Blueprint"), None);
    }
}
