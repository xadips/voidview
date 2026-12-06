//! CTC output of a recognition model: per-frame class probabilities, greedy decoding with a
//! character restriction, and the likelihood of a candidate string.

use crate::engine::{Charset, OcrError};

use super::dict::{BLANK, Dictionary};

/// What [`ScoreTable::score`] returns for a candidate the frames cannot spell (more characters than frames).
/// Finite so downstream arithmetic never meets infinity; far below any real log-likelihood.
pub const IMPOSSIBLE_SCORE: f32 = -1.0e6;

/// Per-frame class probabilities, `frames x classes`, each frame summing to 1.
#[derive(Debug, Clone, PartialEq)]
pub struct Posteriors {
    frames: usize,
    classes: usize,
    data: Vec<f32>,
}

impl Posteriors {
    /// Take a model's raw `frames x classes` output. PaddleOCR exports end in a softmax, so values
    /// are usually probabilities already; anything else is treated as logits and softmaxed.
    pub fn from_output(
        frames: usize,
        classes: usize,
        mut data: Vec<f32>,
    ) -> Result<Self, OcrError> {
        if frames == 0 || classes < 3 || data.len() != frames * classes {
            return Err(OcrError::Engine("unexpected model output shape"));
        }
        if data.iter().any(|v| !v.is_finite()) {
            return Err(OcrError::Engine("model output is not finite"));
        }
        let probabilities = data.iter().all(|v| (0.0..=1.0 + 1e-4).contains(v))
            && data
                .chunks_exact(classes)
                .all(|frame| (frame.iter().sum::<f32>() - 1.0).abs() < 1e-2);
        if !probabilities {
            for frame in data.chunks_exact_mut(classes) {
                let max = frame.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                let mut sum = 0.0;
                for v in frame.iter_mut() {
                    *v = (*v - max).exp();
                    sum += *v;
                }
                for v in frame.iter_mut() {
                    *v /= sum;
                }
            }
        }
        Ok(Self {
            frames,
            classes,
            data,
        })
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    pub fn classes(&self) -> usize {
        self.classes
    }

    fn frame(&self, t: usize) -> &[f32] {
        &self.data[t * self.classes..(t + 1) * self.classes]
    }

    /// The first `frames` frames.
    pub fn truncate(&self, frames: usize) -> Self {
        let frames = frames.min(self.frames);
        Self {
            frames,
            classes: self.classes,
            data: self.data[..frames * self.classes].to_vec(),
        }
    }

    /// The frames of every part one after the other: a block read as the lines top to bottom.
    pub fn concat(parts: &[Posteriors]) -> Option<Self> {
        Self::concat_refs(&parts.iter().collect::<Vec<_>>())
    }

    /// [`Posteriors::concat`] over borrowed parts.
    pub fn concat_refs(parts: &[&Posteriors]) -> Option<Self> {
        let first = parts.first()?;
        if parts.iter().any(|p| p.classes != first.classes) {
            return None;
        }
        Some(Self {
            frames: parts.iter().map(|p| p.frames).sum(),
            classes: first.classes,
            data: parts.iter().flat_map(|p| p.data.iter().copied()).collect(),
        })
    }
}

/// Which classes the decoder may emit; the blank is always allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Allowed(Vec<bool>);

impl Allowed {
    pub fn new(dict: &Dictionary, charset: &Charset) -> Self {
        let mut allowed = vec![false; dict.classes()];
        allowed[BLANK] = true;
        match charset {
            Charset::Any => allowed.fill(true),
            Charset::Digits => {
                for ch in '0'..='9' {
                    if let Some(class) = dict.class_of(ch) {
                        allowed[class] = true;
                    }
                }
            }
            Charset::Allow(chars) => {
                for ch in chars.chars() {
                    if let Some(class) = dict.class_of(ch) {
                        allowed[class] = true;
                    }
                }
            }
        }
        Self(allowed)
    }

    fn is_allowed(&self, class: usize) -> bool {
        self.0[class]
    }
}

/// One emitted character.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedChar {
    pub ch: char,
    /// Frames `first..end` carried this character.
    pub first_frame: usize,
    pub end_frame: usize,
    /// Probability at the character's strongest frame, among the allowed classes.
    pub confidence: f32,
    /// Best first, the character itself leading; at most `max_choices`.
    pub choices: Vec<(char, f32)>,
}

/// Greedy CTC decoding over the allowed classes: the best class per frame, repeats merged,
/// blanks dropped.
pub fn decode(
    posteriors: &Posteriors,
    dict: &Dictionary,
    allowed: &Allowed,
    max_choices: usize,
) -> Vec<DecodedChar> {
    struct Open {
        class: usize,
        first: usize,
        peak_frame: usize,
        peak: f32,
    }
    let mut out = Vec::new();
    let mut open: Option<Open> = None;
    let close = |open: Option<Open>, end: usize, out: &mut Vec<DecodedChar>| {
        let Some(run) = open else { return };
        let Some(ch) = dict.char_of(run.class) else {
            return;
        };
        let choices = if max_choices == 0 {
            Vec::new()
        } else {
            top_choices(
                posteriors,
                dict,
                allowed,
                run.peak_frame,
                run.class,
                max_choices,
            )
        };
        out.push(DecodedChar {
            ch,
            first_frame: run.first,
            end_frame: end,
            confidence: run.peak,
            choices,
        });
    };
    for t in 0..posteriors.frames {
        let frame = posteriors.frame(t);
        let mut mass = 0.0_f32;
        let mut best = BLANK;
        let mut best_p = f32::NEG_INFINITY;
        for (class, &p) in frame.iter().enumerate() {
            if !allowed.is_allowed(class) {
                continue;
            }
            mass += p;
            if p > best_p {
                best_p = p;
                best = class;
            }
        }
        let confidence = if mass > 0.0 { best_p / mass } else { 0.0 };
        match (&mut open, best) {
            (Some(run), class) if class == run.class => {
                if confidence > run.peak {
                    run.peak = confidence;
                    run.peak_frame = t;
                }
            }
            (_, BLANK) => close(open.take(), t, &mut out),
            (_, class) => {
                close(open.take(), t, &mut out);
                open = Some(Open {
                    class,
                    first: t,
                    peak_frame: t,
                    peak: confidence,
                });
            }
        }
    }
    close(open.take(), posteriors.frames, &mut out);
    out
}

fn top_choices(
    posteriors: &Posteriors,
    dict: &Dictionary,
    allowed: &Allowed,
    frame: usize,
    chosen: usize,
    max_choices: usize,
) -> Vec<(char, f32)> {
    let row = posteriors.frame(frame);
    let mass: f32 = row
        .iter()
        .enumerate()
        .filter(|&(class, _)| allowed.is_allowed(class))
        .map(|(_, &p)| p)
        .sum();
    let mut ranked: Vec<(usize, f32)> = row
        .iter()
        .copied()
        .enumerate()
        .filter(|&(class, _)| class != BLANK && allowed.is_allowed(class))
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut choices = Vec::new();
    // The decoded character leads even when the blank beat it at this frame's top spot.
    if let Some(ch) = dict.char_of(chosen) {
        choices.push((ch, row[chosen] / mass.max(f32::MIN_POSITIVE)));
    }
    for (class, p) in ranked {
        if choices.len() >= max_choices {
            break;
        }
        if class != chosen
            && let Some(ch) = dict.char_of(class)
        {
            choices.push((ch, p / mass.max(f32::MIN_POSITIVE)));
        }
    }
    choices.truncate(max_choices);
    choices
}

/// Per-frame emission table for scoring: one probability per lowercase letter or digit (a letter's
/// two cases summed) and one for "nothing" (the blank plus every class that is not a letter or
/// digit, so punctuation and spaces in the reading do not count against a candidate).
#[derive(Debug)]
pub struct ScoreTable {
    frames: usize,
    /// `frames x 37`: 26 letters, 10 digits, then the absorbing blank.
    table: Vec<f32>,
}

const SYMBOLS: usize = 36;
const STRIDE: usize = SYMBOLS + 1;

fn symbol_index(ch: char) -> Option<usize> {
    match ch {
        'a'..='z' => Some(ch as usize - 'a' as usize),
        '0'..='9' => Some(26 + ch as usize - '0' as usize),
        _ => None,
    }
}

impl ScoreTable {
    pub fn new(posteriors: &Posteriors, dict: &Dictionary) -> Self {
        let frames = posteriors.frames;
        let mut table = vec![0.0_f32; frames * STRIDE];
        let class_symbol: Vec<Option<usize>> = (0..posteriors.classes)
            .map(|class| {
                dict.char_of(class)
                    .and_then(|ch| ch.is_ascii_alphanumeric().then(|| ch.to_ascii_lowercase()))
                    .and_then(symbol_index)
            })
            .collect();
        for t in 0..frames {
            let out = &mut table[t * STRIDE..(t + 1) * STRIDE];
            for (class, &p) in posteriors.frame(t).iter().enumerate() {
                match class_symbol[class] {
                    Some(symbol) => out[symbol] += p,
                    None => out[SYMBOLS] += p,
                }
            }
        }
        Self { frames, table }
    }

    fn at(&self, t: usize, symbol: usize) -> f32 {
        self.table[t * STRIDE + symbol]
    }

    /// The CTC log-likelihood of `name` (case-insensitive; characters other than ASCII letters
    /// and digits are ignored, as the matcher's normalisation ignores them), natural log.
    /// [`IMPOSSIBLE_SCORE`] when the frames cannot spell it.
    pub fn score(&self, name: &str) -> f32 {
        let labels: Vec<usize> = name
            .chars()
            .filter_map(|ch| {
                symbol_index(ch.to_ascii_lowercase()).filter(|_| ch.is_ascii_alphanumeric())
            })
            .collect();
        let l = labels.len();
        if l == 0 || l > self.frames {
            return IMPOSSIBLE_SCORE;
        }
        let states = 2 * l + 1;
        let emission = |t: usize, s: usize| -> f32 {
            if s.is_multiple_of(2) {
                self.at(t, SYMBOLS)
            } else {
                self.at(t, labels[s / 2])
            }
        };
        let mut alpha = vec![0.0_f32; states];
        let mut next = vec![0.0_f32; states];
        alpha[0] = emission(0, 0);
        alpha[1] = emission(0, 1);
        let mut log_likelihood = 0.0_f64;
        let mut scale = alpha.iter().sum::<f32>();
        if scale <= 0.0 {
            return IMPOSSIBLE_SCORE;
        }
        log_likelihood += f64::from(scale).ln();
        alpha.iter_mut().for_each(|a| *a /= scale);
        for t in 1..self.frames {
            for s in 0..states {
                let mut sum = alpha[s];
                if s >= 1 {
                    sum += alpha[s - 1];
                }
                if s >= 3 && !s.is_multiple_of(2) && labels[s / 2] != labels[s / 2 - 1] {
                    sum += alpha[s - 2];
                }
                next[s] = sum * emission(t, s);
            }
            scale = next.iter().sum::<f32>();
            if scale <= 0.0 {
                return IMPOSSIBLE_SCORE;
            }
            log_likelihood += f64::from(scale).ln();
            for (a, n) in alpha.iter_mut().zip(&next) {
                *a = n / scale;
            }
        }
        let end = alpha[states - 1] + alpha[states - 2];
        if end <= 0.0 {
            return IMPOSSIBLE_SCORE;
        }
        log_likelihood += f64::from(end).ln();
        (log_likelihood as f32).max(IMPOSSIBLE_SCORE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Classes: blank, a, b, c, space (dictionary of 3, plus the space).
    fn dict() -> Dictionary {
        Dictionary::from_chars(&['a', 'b', 'c'])
    }

    fn frames(rows: &[[f32; 5]]) -> Posteriors {
        Posteriors::from_output(rows.len(), 5, rows.concat()).unwrap()
    }

    const BLANK_ROW: [f32; 5] = [0.9, 0.025, 0.025, 0.025, 0.025];
    const A_ROW: [f32; 5] = [0.05, 0.85, 0.05, 0.03, 0.02];
    const B_ROW: [f32; 5] = [0.05, 0.05, 0.85, 0.03, 0.02];
    const SPACE_ROW: [f32; 5] = [0.05, 0.03, 0.02, 0.05, 0.85];

    #[test]
    fn output_shape_is_checked() {
        assert!(Posteriors::from_output(2, 5, vec![0.2; 9]).is_err());
        assert!(Posteriors::from_output(0, 5, vec![]).is_err());
        assert!(Posteriors::from_output(1, 2, vec![0.5; 2]).is_err());
        assert!(Posteriors::from_output(1, 5, vec![f32::NAN; 5]).is_err());
    }

    #[test]
    fn logits_are_softmaxed_and_probabilities_kept() {
        let kept = Posteriors::from_output(1, 5, A_ROW.to_vec()).unwrap();
        assert_eq!(kept.frame(0), &A_ROW);
        let logits = Posteriors::from_output(1, 5, vec![0.0, 5.0, -3.0, 1.0, 0.0]).unwrap();
        let sum: f32 = logits.frame(0).iter().sum();
        assert!((sum - 1.0).abs() < 1e-5);
        assert!(logits.frame(0)[1] > 0.9);
    }

    #[test]
    fn multi_frame_probabilities_are_kept_when_every_frame_sums_to_one() {
        let data = [A_ROW, B_ROW, BLANK_ROW].concat();
        let p = Posteriors::from_output(3, 5, data).unwrap();
        assert_eq!(p.frame(0), &A_ROW);
        assert_eq!(p.frame(1), &B_ROW);
        assert_eq!(p.frame(2), &BLANK_ROW);
    }

    #[test]
    fn later_frame_not_summing_to_one_triggers_softmax() {
        let bad_later_frame = [0.2, 0.2, 0.1, 0.0, 0.0];
        let data = [A_ROW, bad_later_frame, BLANK_ROW].concat();
        let p = Posteriors::from_output(3, 5, data).unwrap();
        for t in 0..3 {
            let sum: f32 = p.frame(t).iter().sum();
            assert!((sum - 1.0).abs() < 1e-5, "frame {t} sum was {sum}");
        }
        assert_ne!(p.frame(0), &A_ROW);
        assert_ne!(p.frame(1), &bad_later_frame);
    }

    #[test]
    fn greedy_decode_merges_repeats_and_drops_blanks() {
        let p = frames(&[A_ROW, A_ROW, BLANK_ROW, A_ROW, B_ROW, SPACE_ROW, B_ROW]);
        let allowed = Allowed::new(&dict(), &Charset::Any);
        let decoded = decode(&p, &dict(), &allowed, 0);
        let text: String = decoded.iter().map(|c| c.ch).collect();
        assert_eq!(text, "aab b");
        assert_eq!((decoded[0].first_frame, decoded[0].end_frame), (0, 2));
        assert_eq!((decoded[1].first_frame, decoded[1].end_frame), (3, 4));
        assert!(decoded.iter().all(|c| c.choices.is_empty()));
        assert!((decoded[0].confidence - 0.85).abs() < 1e-6);
    }

    #[test]
    fn a_run_reaching_the_last_frame_is_closed() {
        let p = frames(&[BLANK_ROW, A_ROW, A_ROW]);
        let allowed = Allowed::new(&dict(), &Charset::Any);
        let decoded = decode(&p, &dict(), &allowed, 0);
        assert_eq!(decoded.len(), 1);
        assert_eq!((decoded[0].first_frame, decoded[0].end_frame), (1, 3));
    }

    #[test]
    fn the_character_restriction_changes_the_decoding() {
        let p = frames(&[A_ROW, B_ROW]);
        let only_b = Allowed::new(&dict(), &Charset::Allow("b".into()));
        let decoded = decode(&p, &dict(), &only_b, 0);
        let text: String = decoded.iter().map(|c| c.ch).collect();
        assert_eq!(text, "b");
        // The mass of the removed classes is redistributed, so confidence rises.
        assert!(decoded[0].confidence > 0.85);
        let digits = Allowed::new(&dict(), &Charset::Digits);
        assert!(decode(&p, &dict(), &digits, 0).is_empty());
    }

    #[test]
    fn choices_lead_with_the_decoded_character() {
        let p = frames(&[A_ROW]);
        let allowed = Allowed::new(&dict(), &Charset::Any);
        let decoded = decode(&p, &dict(), &allowed, 3);
        let chars: Vec<char> = decoded[0].choices.iter().map(|c| c.0).collect();
        assert_eq!(chars, vec!['a', 'b', 'c']);
        assert!(decoded[0].choices[0].1 > decoded[0].choices[1].1);
        assert!(
            decoded[0]
                .choices
                .iter()
                .all(|c| (0.0..=1.0).contains(&c.1))
        );
        assert_eq!(decode(&p, &dict(), &allowed, 1)[0].choices.len(), 1);
    }

    #[test]
    fn concat_joins_frames_and_requires_equal_classes() {
        let a = frames(&[A_ROW]);
        let b = frames(&[B_ROW, BLANK_ROW]);
        let joined = Posteriors::concat(&[a.clone(), b]).unwrap();
        assert_eq!(joined.frames(), 3);
        assert_eq!(joined.frame(0), &A_ROW);
        assert_eq!(joined.frame(1), &B_ROW);
        let other = Posteriors::from_output(1, 4, vec![0.25; 4]).unwrap();
        assert!(Posteriors::concat(&[a, other]).is_none());
        assert!(Posteriors::concat(&[]).is_none());
    }

    #[test]
    fn the_spelled_candidate_outscores_the_others() {
        // a, blank, b, blank, a
        let p = frames(&[A_ROW, BLANK_ROW, B_ROW, BLANK_ROW, A_ROW]);
        let table = ScoreTable::new(&p, &dict());
        let aba = table.score("aba");
        for other in ["abb", "bab", "abc", "ab", "abab"] {
            assert!(aba > table.score(other), "aba vs {other}");
        }
        assert!(aba < 0.0 && aba > -2.0, "{aba}");
    }

    #[test]
    fn scoring_ignores_case_spaces_and_punctuation() {
        let p = frames(&[A_ROW, SPACE_ROW, B_ROW]);
        let table = ScoreTable::new(&p, &dict());
        let plain = table.score("ab");
        assert_eq!(table.score("A B"), plain);
        assert_eq!(table.score("a-b!"), plain);
        assert!(plain > table.score("ac"));
    }

    #[test]
    fn repeated_letters_need_a_blank_between_them() {
        let with_blank = frames(&[A_ROW, BLANK_ROW, A_ROW]);
        let without = frames(&[A_ROW, A_ROW, A_ROW]);
        let t1 = ScoreTable::new(&with_blank, &dict());
        let t2 = ScoreTable::new(&without, &dict());
        assert!(t1.score("aa") > t1.score("a"));
        assert!(t2.score("a") > t2.score("aa"));
    }

    #[test]
    fn more_letters_than_frames_is_impossible() {
        let p = frames(&[A_ROW, B_ROW]);
        let table = ScoreTable::new(&p, &dict());
        assert_eq!(table.score("abab"), IMPOSSIBLE_SCORE);
        assert_eq!(table.score(""), IMPOSSIBLE_SCORE);
        assert_eq!(table.score("--- !"), IMPOSSIBLE_SCORE);
    }

    #[test]
    fn a_hopeless_candidate_is_finite() {
        // Letters the model gives zero probability.
        let p = frames(&[[1.0, 0.0, 0.0, 0.0, 0.0]; 4]);
        let table = ScoreTable::new(&p, &dict());
        assert_eq!(table.score("ab"), IMPOSSIBLE_SCORE);
    }

    #[test]
    fn the_total_probability_of_all_paths_is_one() {
        // Two frames over {a, nothing}: P("a") = P(a,_) + P(_,a) + P(a,a) summed over CTC paths.
        let row = [0.5, 0.5, 0.0, 0.0, 0.0];
        let p = frames(&[row, row]);
        let table = ScoreTable::new(&p, &dict());
        let expected = (0.25_f32 + 0.25 + 0.25).ln();
        assert!(
            (table.score("a") - expected).abs() < 1e-5,
            "{}",
            table.score("a")
        );
    }
}
