//! The closed vocabulary the matcher scores readings against.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crate::engine::Charset;

/// Compare on alphanumerics only, so a read of `2 X Forma Blueprint W\:` lands on
/// `2X Forma Blueprint` instead of drifting to a different reward.
pub fn normalise(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .flat_map(char::to_lowercase)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CandidateId(u32);

impl CandidateId {
    pub const fn get(self) -> u32 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    name: Arc<str>,
    normalised: String,
}

#[derive(Debug, Clone, Default)]
pub struct CandidateSet {
    entries: Vec<Entry>,
    by_normalised: HashMap<String, CandidateId>,
}

impl CandidateSet {
    /// Names that normalise alike keep the first spelling; names that normalise to nothing are
    /// dropped.
    pub fn new<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<Arc<str>>,
    {
        let mut set = Self::default();
        for name in names {
            let name: Arc<str> = name.into();
            let normalised = normalise(&name);
            if normalised.is_empty() || set.by_normalised.contains_key(&normalised) {
                continue;
            }
            let id =
                CandidateId(u32::try_from(set.entries.len()).expect("candidate count fits in u32"));
            set.by_normalised.insert(normalised.clone(), id);
            set.entries.push(Entry { name, normalised });
        }
        set
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn ids(&self) -> impl ExactSizeIterator<Item = CandidateId> + use<> {
        (0..self.entries.len()).map(|index| CandidateId(index as u32))
    }

    /// # Panics
    ///
    /// When `id` came from a different set.
    pub fn name(&self, id: CandidateId) -> &str {
        &self.entries[id.0 as usize].name
    }

    /// # Panics
    ///
    /// When `id` came from a different set.
    pub fn normalised(&self, id: CandidateId) -> &str {
        &self.entries[id.0 as usize].normalised
    }

    /// Every candidate's normalised form, in id order.
    pub fn normalised_names(&self) -> impl Iterator<Item = &str> + Clone {
        self.entries.iter().map(|entry| entry.normalised.as_str())
    }

    /// The candidate whose normalised form equals that of `text`.
    pub fn find_exact(&self, text: &str) -> Option<CandidateId> {
        self.by_normalised.get(&normalise(text)).copied()
    }

    /// A whitelist hint: every distinct character of the names, plus a space, sorted. Returns
    /// [`Charset::Any`] when the set is empty so nothing is restricted to a lone space.
    pub fn charset(&self) -> Charset {
        if self.entries.is_empty() {
            return Charset::Any;
        }
        let mut chars: BTreeSet<char> = self
            .entries
            .iter()
            .flat_map(|entry| entry.name.chars())
            .collect();
        chars.insert(' ');
        Charset::Allow(chars.into_iter().collect::<String>().into())
    }
}

/// How a closed-vocabulary read picks its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Rescore {
    /// Text similarity alone.
    #[default]
    Text,
    /// Text similarity still decides whether there is a name at all (blank reads, the match
    /// floors); among the `shortlist` candidates nearest the text, the engine's own likelihood
    /// ([`crate::OcrEngine::score_candidates`]) picks it, and the pick must clear the text floor
    /// too. An engine that cannot score keeps the text pick.
    Engine { shortlist: usize },
}

impl Rescore {
    pub fn label(self) -> String {
        match self {
            Self::Text => String::from("text"),
            Self::Engine { shortlist } => format!("engine{shortlist}"),
        }
    }
}

/// The candidate among `subset` the engine finds likeliest for `request`, or `None` when the
/// engine cannot score candidates.
pub fn engine_pick(
    engine: &mut dyn crate::OcrEngine,
    request: &crate::OcrRequest<'_>,
    candidates: &CandidateSet,
    subset: &[CandidateId],
) -> Result<Option<CandidateId>, crate::OcrError> {
    if subset.is_empty() || !engine.info().capabilities.candidate_scoring {
        return Ok(None);
    }
    Ok(engine
        .score_candidates(request, candidates, subset)?
        .and_then(|scores| {
            scores
                .into_iter()
                .max_by(|a, b| a.score.total_cmp(&b.score))
                .map(|best| best.id)
        }))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CandidateScore {
    pub id: CandidateId,
    pub score: f32,
    pub source: ScoreSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScoreSource {
    EngineLikelihood,
    TextSimilarity,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalise_keeps_ascii_alphanumerics_lowercased() {
        assert_eq!(normalise("Dual Zoren Prime Handle"), "dualzorenprimehandle");
        assert_eq!(normalise("2 X Forma Blueprint W\\:"), "2xformablueprintw");
        assert_eq!(normalise("  Ash\tPrime\n Systems!  "), "ashprimesystems");
        assert_eq!(normalise("| @\nn |\n|"), "n");
        assert_eq!(normalise("ÉCLAT 7"), "clat7");
        assert_eq!(normalise("---"), "");
        assert_eq!(normalise(""), "");
    }

    #[test]
    fn dedup_keeps_the_first_spelling() {
        let set = CandidateSet::new(["Forma Blueprint", "forma  blueprint!", "Ash Prime Systems"]);
        assert_eq!(set.len(), 2);
        let first = set.find_exact("FORMABLUEPRINT").unwrap();
        assert_eq!(set.name(first), "Forma Blueprint");
        assert_eq!(first.get(), 0);
    }

    #[test]
    fn names_that_normalise_to_nothing_are_dropped() {
        let set = CandidateSet::new(["", "  ", "---", "Ash Prime Systems"]);
        assert_eq!(set.len(), 1);
        assert!(!set.is_empty());
        let id = set.ids().next().unwrap();
        assert_eq!(id.get(), 0);
        assert_eq!(set.name(id), "Ash Prime Systems");
        assert_eq!(set.normalised(id), "ashprimesystems");
        assert!(CandidateSet::new(["", "--"]).is_empty());
    }

    #[test]
    fn find_exact_compares_normalised_forms() {
        let set = CandidateSet::new(["2X Forma Blueprint", "Ash Prime Systems"]);
        assert_eq!(set.find_exact("2 x forma blueprint W\\:"), None);
        let id = set.find_exact("2 X  Forma-Blueprint").unwrap();
        assert_eq!(set.name(id), "2X Forma Blueprint");
        assert_eq!(set.find_exact("ash prime systems"), set.ids().nth(1));
        assert_eq!(set.find_exact("Ash Prime"), None);
        assert_eq!(set.find_exact(""), None);
    }

    #[test]
    fn ids_follow_insertion_order() {
        let set = CandidateSet::new(vec![String::from("B"), String::from("A")]);
        let ids: Vec<u32> = set.ids().map(CandidateId::get).collect();
        assert_eq!(ids, vec![0, 1]);
        assert_eq!(set.ids().len(), 2);
    }

    #[test]
    fn charset_lists_distinct_characters_and_a_space_sorted() {
        let set = CandidateSet::new(["Ash Prime", "Ash II"]);
        assert_eq!(set.charset(), Charset::Allow(" AIPehimrs".into()));
    }

    #[test]
    fn empty_candidate_set_returns_any_charset() {
        let empty = CandidateSet::new(Vec::<String>::new());
        assert_eq!(empty.charset(), Charset::Any);
    }
}
