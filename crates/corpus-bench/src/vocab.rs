//! Closed-vocabulary matching for OCR text, including near-exact line fragments.

use std::collections::BTreeSet;

use recognize::{CandidateId, CandidateSet, normalise};

/// Below this a closed-set pick counts as no reading.
pub use recognize::matching::MATCH_FLOOR;
/// How near-exact a fragment must be to name the whole card.
pub const PARTIAL_MATCH_FLOOR: f32 = 0.85;

pub struct Vocabulary {
    set: CandidateSet,
    normalised: Vec<Vec<u8>>,
}

impl Vocabulary {
    pub fn from_names<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<std::sync::Arc<str>>,
    {
        let set = CandidateSet::new(names);
        let normalised = set
            .ids()
            .map(|id| set.normalised(id).as_bytes().to_vec())
            .collect();
        Self { set, normalised }
    }

    /// Add Prime-part decoys so near-miss matching is tested against plausible alternatives.
    pub fn with_decoys(names: &[String]) -> Self {
        let mut stems = BTreeSet::new();
        let mut parts = BTreeSet::new();
        for name in names {
            if let Some((stem, part)) = name.split_once(" Prime ") {
                stems.insert(stem.to_owned());
                parts.insert(part.to_owned());
            }
        }
        let mut all: Vec<String> = names.to_vec();
        for stem in &stems {
            for part in &parts {
                all.push(format!("{stem} Prime {part}"));
            }
        }
        all.push(String::from("Forma Blueprint"));
        all.push(String::from("2X Forma Blueprint"));
        Self::from_names(all)
    }

    pub fn set(&self) -> &CandidateSet {
        &self.set
    }

    pub fn len(&self) -> usize {
        self.set.len()
    }

    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }

    /// Per-candidate match score of a read given as its lines.
    pub fn scores(&self, lines: &[String]) -> Vec<f32> {
        let whole = normalise(&lines.join(" ")).into_bytes();
        let mut fragments: Vec<Vec<u8>> = Vec::new();
        for start in 0..lines.len() {
            let tail = normalise(&lines[start..].join(" ")).into_bytes();
            let single = normalise(&lines[start]).into_bytes();
            for fragment in [single, tail] {
                if !fragment.is_empty() && fragment != whole && !fragments.contains(&fragment) {
                    fragments.push(fragment);
                }
            }
        }
        self.normalised
            .iter()
            .map(|known| {
                let mut best = similarity(&whole, known);
                for fragment in &fragments {
                    let s = similarity(fragment, known);
                    if s >= PARTIAL_MATCH_FLOOR && s > best {
                        best = s;
                    }
                }
                best
            })
            .collect()
    }

    /// The best candidate and its score, if the score reaches [`MATCH_FLOOR`].
    pub fn best_match(&self, lines: &[String]) -> Option<(CandidateId, f32)> {
        let scores = self.scores(lines);
        let (index, score) = scores
            .iter()
            .copied()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))?;
        (score >= MATCH_FLOOR).then(|| (self.set.ids().nth(index).expect("index in range"), score))
    }

    /// The `n` best candidates by text similarity, best first: the shortlist an engine's own
    /// likelihood re-ranks.
    pub fn shortlist(&self, lines: &[String], n: usize) -> Vec<CandidateId> {
        let scores = self.scores(lines);
        let mut order: Vec<usize> = (0..scores.len()).collect();
        order.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]).then(a.cmp(b)));
        let ids: Vec<CandidateId> = self.set.ids().collect();
        order.into_iter().take(n).map(|i| ids[i]).collect()
    }
}

/// `1 - edit distance / longer length` on normalised bytes; 0 when either side is empty.
pub fn similarity(read: &[u8], known: &[u8]) -> f32 {
    if read.is_empty() || known.is_empty() {
        return 0.0;
    }
    1.0 - edit_distance(read, known) as f32 / read.len().max(known.len()) as f32
}

pub use recognize::matching::edit_distance_items as edit_distance;

/// The `N X` stack marker of a basket row's text, 1 when there is none. `K` is accepted for `X`, a confusion seen in reads.
pub fn basket_quantity(text: &str) -> u32 {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        let mut k = j;
        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
            k += 1;
        }
        if k < bytes.len()
            && matches!(bytes[k], b'X' | b'x' | b'K' | b'k')
            && bytes.get(k + 1).is_none_or(|b| !b.is_ascii_lowercase())
            && let Ok(count) = text[i..j].parse::<u32>()
        {
            return count;
        }
        i = j;
    }
    1
}
