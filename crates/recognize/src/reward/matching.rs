//! Matches each card against the squad's relic rewards. Out-of-pool names require a near-exact read.

use crate::candidates::normalise;
use crate::engine::OcrOutput;
use crate::matching::nearest;

use warframe_domain::reward_name_matches;

/// Below this, a card's read is a failure rather than a guess to publish.
pub use crate::matching::MATCH_FLOOR;

pub use crate::matching::{PARTIAL_MATCH_FLOOR, edit_distance, text_groups};

/// How near-exact a read must be to name a reward from outside the squad's pool.
///
/// The pool is a couple of dozen rewards, so a garbled read still has one clear nearest name.
/// Outside it there are hundreds of near neighbours, every part of every Prime, so only a
/// near-exact read may name one.
pub const CATALOG_MATCH_FLOOR: f32 = 0.9;

/// One reward a card may show: its name as the relic table spells it, and its ducat value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewardEntry {
    pub(crate) name: String,
    normalised: String,
    pub ducats: u32,
}

impl RewardEntry {
    pub fn new(name: impl Into<String>, ducats: u32) -> Self {
        let name = name.into();
        let normalised = normalise(&name);
        Self {
            name,
            normalised,
            ducats,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

/// What a card may be named from: the squad's relic pool, and the wider catalogue a near-exact
/// read may fall back on.
#[derive(Debug, Clone, Copy)]
pub struct CardCandidates<'a> {
    pub pool: &'a [RewardEntry],
    pub catalog: &'a [RewardEntry],
}

impl CardCandidates<'_> {
    /// Nothing to match against.
    pub fn is_empty(&self) -> bool {
        self.pool.is_empty() && self.catalog.is_empty()
    }
}

/// The text of one engine reading, in the shape the matcher's fragments need: a blank line
/// between text regions and a line break inside one.
///
/// A sparse read returns every region it finds, so a speck above a title is a region of its own
/// and a title wrapped onto two lines is one region of two lines. An engine reports lines with
/// boxes only, so lines that sit closer than half a line height apart stay in one region.
pub fn output_text(output: &OcrOutput) -> String {
    let mut text = String::new();
    let mut previous: Option<(u32, u32)> = None;
    for line in &output.lines {
        let words: Vec<&str> = line.words.iter().map(|word| word.text.as_str()).collect();
        let joined = words.join(" ");
        if joined.trim().is_empty() {
            continue;
        }
        if let Some((bottom, height)) = previous {
            let gap = line.bbox.y.saturating_sub(bottom);
            let reference = height.min(line.bbox.height);
            text.push_str(if gap.saturating_mul(2) < reference {
                "\n"
            } else {
                "\n\n"
            });
        }
        text.push_str(&joined);
        previous = Some((line.bbox.y + line.bbox.height, line.bbox.height));
    }
    text
}

/// The best match for a card among `candidates` ([`crate::matching::best_match`]): the whole text
/// is scored without a floor, since the reader applies [`MATCH_FLOOR`] to the returned score, and
/// a fragment of it only counts at [`PARTIAL_MATCH_FLOOR`].
///
/// Still a closed-set match: it returns the nearest of `candidates`, never "none of these", so
/// the floors are the only guard against a confident wrong answer. Which names a card may reach
/// at all is [`best_card_match`]'s call.
pub fn best_match(text: &str, candidates: &[RewardEntry]) -> Option<(String, f32)> {
    crate::matching::best_match(
        text,
        candidates.iter().map(|entry| entry.normalised.as_str()),
    )
    .map(|(index, score)| (candidates[index].name.clone(), score))
}

/// The best match for a card against the squad's pool, falling back to the reward catalogue.
///
/// A pool read at [`PARTIAL_MATCH_FLOOR`] or better stands untouched, so `Forma Blueprint` still
/// names the pool's `2X Forma Blueprint` rather than the catalogue's `Forma Blueprint`. Below that
/// the catalogue's answer counts only at [`CATALOG_MATCH_FLOOR`], so it can name a card the pool
/// is missing but never redirect a fuzzy read. A relic WFCD lists with no rewards left
/// `Baza Prime Blueprint` out of a live pool, and its clean read was published as
/// `Burston Prime Blueprint`.
///
/// The catalogue is scored on the card's whole text, never on a fragment of it. It lists a
/// Warframe part's component beside its blueprint, so a wrapped `Lavos Prime Chassis Blueprint`
/// whose second line read badly would otherwise be named `Lavos Prime Chassis` from its first.
/// A catalogue answer the pool also lists under the relic table's spelling takes that spelling:
/// a garbled `Forma Blueprint` read still names what the relic drops, `2X Forma Blueprint`.
pub fn best_card_match(text: &str, candidates: CardCandidates<'_>) -> Option<(String, f32)> {
    let pool = best_match(text, candidates.pool);
    if pool
        .as_ref()
        .is_some_and(|(_, score)| *score >= PARTIAL_MATCH_FLOOR)
    {
        return pool;
    }
    let catalog = nearest(
        &normalise(text),
        candidates
            .catalog
            .iter()
            .map(|entry| entry.normalised.as_str()),
    )
    .map(|(index, score)| (candidates.catalog[index].name.clone(), score))
    .filter(|(_, score)| *score >= CATALOG_MATCH_FLOOR)
    .map(|(name, score)| {
        let spelling = candidates
            .pool
            .iter()
            .find(|entry| reward_name_matches(&name, &entry.name))
            .map_or(name, |entry| entry.name.clone());
        (spelling, score)
    });
    match (pool, catalog) {
        (Some(pool), Some(catalog)) => Some(if catalog.1 > pool.1 { catalog } else { pool }),
        (pool, catalog) => pool.or(catalog),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::engine::{OcrLine, OcrWord};
    use crate::image::PixelRect;

    fn entries(names: &[&str]) -> Vec<RewardEntry> {
        names
            .iter()
            .map(|name| RewardEntry::new(*name, 0))
            .collect()
    }

    /// The relic pool from the labelled 2026-07-26 run whose screen produced the reads below.
    fn pool() -> Vec<RewardEntry> {
        [
            ("Braton Prime Blueprint", 15),
            ("2X Forma Blueprint", 0),
            ("Burston Prime Stock", 15),
            ("Trumna Prime Blueprint", 15),
            ("Braton Prime Receiver", 15),
            ("Burston Prime Receiver", 15),
            ("Trumna Prime Barrel", 45),
            ("Paris Prime Lower Limb", 45),
        ]
        .into_iter()
        .map(|(name, ducats)| RewardEntry::new(name, ducats))
        .collect()
    }

    /// Meso K8's six rewards: the squad's other relic, Meso I3 Radiant, is listed by WFCD with no
    /// rewards at all, so none of its rewards reached the pool.
    fn meso_k8_pool() -> Vec<RewardEntry> {
        entries(&[
            "Kestrel Prime Grip",
            "Alternox Prime Barrel",
            "2X Forma Blueprint",
            "Xaku Prime Neuroptics Blueprint",
            "Burston Prime Blueprint",
            "Lex Prime Barrel",
        ])
    }

    /// That pool plus the card it was missing and the neighbours a looser match could drift to.
    fn meso_k8_catalogue() -> Vec<RewardEntry> {
        let mut catalogue = meso_k8_pool();
        catalogue.extend(entries(&[
            "Baza Prime Blueprint",
            "Burston Prime Barrel",
            "Burston Prime Receiver",
            "Burston Prime Stock",
            "Braton Prime Blueprint",
            "Braton Prime Barrel",
            "Braton Prime Receiver",
            "Braton Prime Stock",
            "Forma Blueprint",
        ]));
        catalogue
    }

    // In these captured reads, the card divider corrupted the trailing characters.
    #[test]
    fn garbled_card_reads_still_land_on_the_right_reward() {
        let pool = pool();
        for (read, expected) in [
            ("Braton Prime Blueprint FF", "Braton Prime Blueprint"),
            ("Braton Prime Blueprint |", "Braton Prime Blueprint"),
            ("Braton Prime Blueprint A", "Braton Prime Blueprint"),
            ("2 X Forma Blueprint W\\:", "2X Forma Blueprint"),
            ("2 X Forma Blueprint e\\", "2X Forma Blueprint"),
            ("2 X Forma Blueprint Aw", "2X Forma Blueprint"),
            ("Burston Prime Stock", "Burston Prime Stock"),
            ("Trumna Prime Blueprint", "Trumna Prime Blueprint"),
        ] {
            let (name, score) = best_match(read, &pool).expect("a candidate always scores");
            assert_eq!(name, expected, "read {read:?}");
            assert!(score >= MATCH_FLOOR, "read {read:?} scored only {score}");
        }
    }

    #[test]
    fn near_identical_rewards_stay_separable() {
        let pool = pool();
        for (read, expected) in [
            ("Braton Prime Receiver", "Braton Prime Receiver"),
            ("Burston Prime Receiver", "Burston Prime Receiver"),
            ("Trumna Prime Barrel", "Trumna Prime Barrel"),
        ] {
            let (name, _) = best_match(read, &pool).expect("a candidate always scores");
            assert_eq!(name, expected, "read {read:?}");
        }
    }

    #[test]
    fn an_empty_or_unreadable_card_matches_nothing() {
        assert!(best_match("", &pool()).is_none());
        assert!(best_match("   \n", &pool()).is_none());
    }

    #[test]
    fn text_from_outside_the_pool_scores_below_the_floor() {
        let (_, score) = best_match("Orokin Catalyst Blueprint", &pool()).expect("scores");
        assert!(score < MATCH_FLOOR, "unrelated text scored {score}");
    }

    // WFCD omitted this relic’s rewards. The live read matched an unrelated pool item at 0.714.
    #[test]
    fn a_card_missing_from_the_pool_is_named_by_an_exact_catalogue_read() {
        let pool = meso_k8_pool();
        let catalog = meso_k8_catalogue();
        assert_eq!(
            best_card_match(
                "Baza Prime Blueprint\n",
                CardCandidates {
                    pool: &pool,
                    catalog: &catalog
                }
            ),
            Some(("Baza Prime Blueprint".to_owned(), 1.0))
        );
    }

    #[test]
    fn a_fuzzy_read_never_names_a_reward_outside_the_pool() {
        let pool = meso_k8_pool();
        let catalog = meso_k8_catalogue();
        let read = "Burston Prime\n\nBlue";
        // Otherwise the catalogue would merely agree with the pool and this would test nothing.
        assert_eq!(
            best_match(read, &catalog).map(|(name, _)| name).as_deref(),
            Some("Burston Prime Barrel"),
        );
        let (name, _) = best_card_match(
            read,
            CardCandidates {
                pool: &pool,
                catalog: &catalog,
            },
        )
        .expect("a pool read always scores");
        assert_eq!(name, "Burston Prime Blueprint");
    }

    // The catalogue’s exact Forma match omits the stack count carried by the pool entry.
    #[test]
    fn a_trusted_pool_read_is_not_outbid_by_the_catalogue() {
        let pool = meso_k8_pool();
        let catalog = meso_k8_catalogue();
        let (name, _) = best_card_match(
            "Forma Blueprint",
            CardCandidates {
                pool: &pool,
                catalog: &catalog,
            },
        )
        .expect("a pool read always scores");
        assert_eq!(name, "2X Forma Blueprint");
    }

    #[test]
    fn a_wrapped_frame_part_outside_the_pool_keeps_its_blueprint_name() {
        let pool = meso_k8_pool();
        let catalog = entries(&["Lavos Prime Chassis", "Lavos Prime Chassis Blueprint"]);
        let (name, score) = best_card_match(
            "Lavos Prime Chassis\n\nBluepr1nt",
            CardCandidates {
                pool: &pool,
                catalog: &catalog,
            },
        )
        .expect("a near-exact read names the card");
        assert_eq!(name, "Lavos Prime Chassis Blueprint");
        assert!(score >= CATALOG_MATCH_FLOOR, "scored {score}");
    }

    #[test]
    fn a_garbled_stacked_read_keeps_the_count_the_relic_drops() {
        let pool = meso_k8_pool();
        let catalog = meso_k8_catalogue();
        let (name, _) = best_card_match(
            "Forma Bluepr1nt",
            CardCandidates {
                pool: &pool,
                catalog: &catalog,
            },
        )
        .expect("a near-exact read names the card");
        assert_eq!(name, "2X Forma Blueprint");
    }

    // Three noise fragments above the name brought the whole-block score down to 0.636.
    #[test]
    fn a_card_read_with_noise_above_it_scores_on_its_own_line() {
        let pool = entries(&[
            "Forma Blueprint",
            "Wisp Prime Neuroptics Blueprint",
            "Dual Zoren Prime Blueprint",
        ]);
        let (name, score) = best_match("&\n\nvr\n\ni STrTl\n\nForma Blueprint", &pool)
            .expect("a noisy read still resolves");
        assert_eq!(name, "Forma Blueprint");
        assert!(
            score > 0.9,
            "scored {score}: the noise is still being scored against the pool"
        );
    }

    #[test]
    fn a_wrapped_reward_name_still_matches_across_its_lines() {
        let pool = entries(&["Dual Zoren Prime Blueprint", "Forma Blueprint"]);
        let (name, score) =
            best_match("Dual Zoren Prime\n\nBlueprint", &pool).expect("a wrapped name resolves");
        assert_eq!(name, "Dual Zoren Prime Blueprint");
        assert!(score > 0.99, "scored {score} on an exact wrapped read");
    }

    #[test]
    fn pure_noise_still_scores_below_the_match_floor() {
        let pool = entries(&["Forma Blueprint", "Wisp Prime Neuroptics Blueprint"]);
        for noise in ["&\n\nvr\n\ni STrTl", "xx\n\nzzz qq"] {
            let score = best_match(noise, &pool)
                .map(|(_, score)| score)
                .unwrap_or_default();
            assert!(
                score < MATCH_FLOOR,
                "{noise:?} scored {score}, at or above the {MATCH_FLOOR} floor"
            );
        }
        // Asserted as an absence rather than a low score: a score of 0.0 from `unwrap_or_default`
        // is below the floor whatever the implementation does, so it would pass vacuously.
        assert!(
            best_match("\n\n\n", &pool).is_none(),
            "a read with no alphanumerics has nothing to match and must be an absence"
        );
    }

    // “Blueprint” alone clears the 0.6 floor. “WOH DIGeil” came from a wrong-monitor capture.
    #[test]
    fn a_mis_cropped_read_that_recovers_one_generic_word_is_rejected() {
        let pool = entries(&[
            "Forma Blueprint",
            "Wisp Prime Neuroptics Blueprint",
            "Dual Zoren Prime Blueprint",
        ]);
        for mis_crop in ["WOH DIGeil\n\nBlueprint", "aaaa bbbb\n\ncccc\n\nBlueprint"] {
            let score = best_match(mis_crop, &pool)
                .map(|(_, score)| score)
                .unwrap_or_default();
            assert!(
                score < MATCH_FLOOR,
                "{mis_crop:?} scored {score}, at or above the {MATCH_FLOOR} floor: one generic \
                 word is naming a card it cannot identify"
            );
        }
    }

    #[test]
    fn noise_above_a_name_is_read_through_a_windows_line_ending() {
        let pool = entries(&["Forma Blueprint", "Wisp Prime Neuroptics Blueprint"]);
        let (name, score) = best_match("&\r\n\r\nvr\r\n\r\ni STrTl\r\n\r\nForma Blueprint", &pool)
            .expect("a CRLF read still resolves");
        assert_eq!(name, "Forma Blueprint");
        assert!(score > 0.9, "scored {score} on a CRLF read");
    }

    #[test]
    fn a_blank_line_carrying_a_space_still_separates_groups() {
        let pool = entries(&["Forma Blueprint", "Wisp Prime Neuroptics Blueprint"]);
        let (name, score) = best_match("&\n \nvr\n \ni STrTl\n \nForma Blueprint", &pool)
            .expect("a read whose blank lines carry spaces still resolves");
        assert_eq!(name, "Forma Blueprint");
        assert!(score > 0.9, "scored {score} on a space-separated read");
    }

    #[test]
    fn a_trailing_run_of_groups_recovers_a_wrapped_name_under_noise() {
        let pool = entries(&[
            "Dual Zoren Prime Blueprint",
            "Forma Blueprint",
            "Wisp Prime Neuroptics Blueprint",
        ]);
        let (name, score) = best_match("vr\n\nDual Zoren Prime\n\nBlueprint", &pool)
            .expect("a wrapped name under noise resolves");
        assert_eq!(name, "Dual Zoren Prime Blueprint");
        // Near-exact, not merely over the floor: the whole-text read already carries this to
        // 0.92, so only the rejoined run `Dual Zoren Prime Blueprint` reaches 1.0.
        assert!(score > 0.99, "scored {score} on a wrapped name under noise");
    }

    #[test]
    fn edit_distance_counts_insertions_deletions_and_substitutions() {
        assert_eq!(edit_distance("", ""), 0);
        assert_eq!(edit_distance("abc", ""), 3);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("same", "same"), 0);
    }

    #[test]
    fn groups_drop_regions_with_nothing_to_compare() {
        assert_eq!(
            text_groups("&&\n\n--\n\nForma\nBlueprint"),
            vec!["Forma Blueprint"]
        );
        assert!(text_groups(" \n\n ").is_empty());
    }

    fn line(text: &str, y: u32, height: u32) -> OcrLine {
        OcrLine {
            words: text
                .split(' ')
                .map(|word| OcrWord {
                    text: word.to_owned(),
                    confidence: 1.0,
                    bbox: PixelRect {
                        x: 0,
                        y,
                        width: 10,
                        height,
                    },
                    symbols: Vec::new(),
                })
                .collect(),
            bbox: PixelRect {
                x: 0,
                y,
                width: 100,
                height,
            },
            confidence: 1.0,
        }
    }

    fn output(lines: Vec<OcrLine>) -> OcrOutput {
        OcrOutput {
            lines,
            elapsed: Duration::ZERO,
        }
    }

    #[test]
    fn tight_lines_stay_one_region_and_distant_ones_split() {
        // A wrapped title: two lines 36 px high, 4 px apart.
        let wrapped = output(vec![
            line("Dual Zoren Prime", 10, 36),
            line("Blueprint", 50, 36),
        ]);
        assert_eq!(output_text(&wrapped), "Dual Zoren Prime\nBlueprint");
        // A speck 60 px above the title is a region of its own.
        let speck = output(vec![line("vr", 0, 12), line("Forma Blueprint", 80, 36)]);
        assert_eq!(output_text(&speck), "vr\n\nForma Blueprint");
        let empty = output(vec![line(" ", 0, 12)]);
        assert_eq!(output_text(&empty), "");
    }

    #[test]
    fn a_wrapped_read_through_the_engine_shape_matches_across_its_lines() {
        let pool = entries(&["Dual Zoren Prime Blueprint", "Forma Blueprint"]);
        let wrapped = output(vec![
            line("Dual Zoren Prime", 10, 36),
            line("Blueprint", 50, 36),
        ]);
        let (name, score) = best_match(&output_text(&wrapped), &pool).unwrap();
        assert_eq!(name, "Dual Zoren Prime Blueprint");
        assert!(score > 0.99);
    }
}
