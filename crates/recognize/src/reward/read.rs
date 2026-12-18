//! Reads reward cards in screen order and matches them against the squad's known rewards.

use crate::candidates::{CandidateSet, Rescore, engine_pick, normalise};
use crate::engine::{Layout, OcrEngine, OcrError, OcrRequest};
pub use crate::image::prep::CropPrep;
use crate::image::{ImageError, ImageView};
use crate::interface::Interface;

use super::geometry::{MAX_CARDS, title_rect_in};
use super::matching::{
    CardCandidates, MATCH_FLOOR, RewardEntry, best_card_match, best_match, output_text,
};
use super::prep::{prepare_crop, prepare_gray_view};

use super::recognition::RewardObservation;

const BLANK_CARD: &str = "a reward card read as blank";
const NO_MATCH: &str = "reward card text did not match the relic pool";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadOptions {
    pub prep: CropPrep,
    pub rescore: Rescore,
    /// Which interface mode the frame is drawn in (Options > Interface).
    pub interface: Interface,
    /// The card count EE.log has announced. Known, it is the only layout read, so the read has
    /// exactly that many cards or fails; unknown, the layouts are tried widest first.
    pub expected_cards: Option<usize>,
}

/// Why a frame produced no cards.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadFailure {
    #[error("no reward candidates")]
    NoCandidates,
    /// A title band read as no text at all.
    #[error("{BLANK_CARD}")]
    Blank { slot: usize },
    /// A title band read as text that matched nothing in the pool.
    #[error("{NO_MATCH}")]
    NoMatch { slot: usize },
    #[error("the reward card crop lies outside the capture")]
    Crop(#[from] ImageError),
    #[error("the OCR engine failed")]
    Engine(#[from] OcrError),
}

impl ReadFailure {
    /// The reason, which [`poll_failure_is_worth_warning`] classifies.
    ///
    /// [`poll_failure_is_worth_warning`]: super::poll_failure_is_worth_warning
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::NoCandidates => "no reward candidates",
            Self::Blank { .. } => BLANK_CARD,
            Self::NoMatch { .. } => NO_MATCH,
            Self::Crop(_) => "the reward card crop lies outside the capture",
            Self::Engine(_) => "the OCR engine failed",
        }
    }

    /// Whether the frame merely is not a reward screen (or not a readable one) rather than the
    /// reader being broken.
    pub const fn is_routine(&self) -> bool {
        matches!(
            self,
            Self::NoCandidates | Self::Blank { .. } | Self::NoMatch { .. }
        )
    }
}

/// Read the card titles out of a reward-screen frame and match each with
/// [`best_card_match`]. Each card carries the score it matched at, which is what makes the crop
/// geometry testable: a box that clips the title still lands on the right reward through the
/// closed-set match, so a name-only assertion passes against a misaligned crop and proves
/// nothing.
///
/// How many cards there are is not knowable ahead of time. It is the squad size, and EE.log only
/// says so after the screen has already come and gone, so the layouts are simply tried. Each
/// wrong one costs a single crop, because the read stops at the first card that will not match.
///
/// Widest first, and that ordering is load-bearing: a two-card block sits exactly over a
/// four-card block's middle two cards, so a four-card screen reads perfectly clean as "two cards"
/// and would quietly lose half the rewards if two were tried first. A solo run is not tried at
/// all: one card sits where a three-card screen's middle card sits, and a single reward is not a
/// choice worth advising on anyway.
pub fn read_cards(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    candidates: CardCandidates<'_>,
) -> Result<Vec<RewardObservation>, ReadFailure> {
    read_cards_in(engine, frame, candidates, ReadOptions::default())
}

/// [`read_cards`] with explicit [`ReadOptions`].
pub fn read_cards_in(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    candidates: CardCandidates<'_>,
    options: ReadOptions,
) -> Result<Vec<RewardObservation>, ReadFailure> {
    read_layouts(candidates, options, |cards| {
        read_cards_at(engine, frame, cards, candidates, options)
    })
}

/// The layout search over `read_at`, which reads one layout of `cards` cards.
fn read_layouts(
    candidates: CardCandidates<'_>,
    options: ReadOptions,
    mut read_at: impl FnMut(usize) -> Result<Vec<RewardObservation>, (usize, ReadFailure)>,
) -> Result<Vec<RewardObservation>, ReadFailure> {
    if candidates.is_empty() {
        return Err(ReadFailure::NoCandidates);
    }
    if let Some(cards) = options.expected_cards {
        // The log has said how many cards there are: no layout is guessed, and a read never has
        // another count. A count no screen has reads nothing.
        if !(1..=MAX_CARDS).contains(&cards) {
            return Err(ReadFailure::Crop(ImageError::CropOutOfBounds));
        }
        return read_at(cards).map_err(|(_, f)| f);
    }
    // Up to three layouts per poll rather than one, so a poll off the reward screen costs one to
    // three crops.
    let widest = match read_at(MAX_CARDS) {
        Ok(read) => return Ok(read),
        Err(failure) => failure,
    };
    // A broken engine or a crop outside the frame is not a narrower screen.
    if !widest.1.is_routine() {
        return Err(widest.1);
    }
    // Ordering alone does not settle the four-against-two ambiguity, because it is the same
    // pixels either way: "two cards" and "four cards whose outer two would not match" are
    // indistinguishable at the two positions they share. The four-card slot 0 is the tiebreak.
    // Blank means there is genuinely nothing out there and the block really is narrower; any text
    // at all means a wider screen with a pool gap, and publishing its middle two as the whole
    // screen would be a confident half-answer. That case fails closed.
    let outside_the_block_is_empty = matches!(&widest, (0, ReadFailure::Blank { .. }));
    for cards in (2..MAX_CARDS).rev() {
        // Dropping one card shifts the block half a pitch, so a layout two cards narrower is
        // shifted a whole pitch and its slots land exactly on the widest layout's. Those are the
        // ambiguous ones, and only those need the tiebreak.
        let shares_slots_with_the_widest = (MAX_CARDS - cards).is_multiple_of(2);
        if shares_slots_with_the_widest && !outside_the_block_is_empty {
            break;
        }
        if let Ok(read) = read_at(cards) {
            return Ok(read);
        }
    }
    Err(widest.1)
}

/// Reads the `cards` title slots of one layout, stopping at the first that will not match. The
/// failing slot comes back with the failure because [`read_cards_in`] needs to know whether the
/// *first* slot was the one that failed, which is what tells a misplaced block apart from a pool
/// gap.
pub(crate) fn read_cards_at(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    cards: usize,
    candidates: CardCandidates<'_>,
    options: ReadOptions,
) -> Result<Vec<RewardObservation>, (usize, ReadFailure)> {
    let mut read = Vec::with_capacity(cards);
    for slot in 0..cards {
        let card = read_slot_card(engine, frame, cards, slot, candidates, options)
            .map_err(|f| (slot, f))?;
        read.push(card);
    }
    Ok(read)
}

/// One card of a `cards`-card layout, named from the candidates.
fn read_slot_card(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    cards: usize,
    slot: usize,
    candidates: CardCandidates<'_>,
    options: ReadOptions,
) -> Result<RewardObservation, ReadFailure> {
    with_slot_request(frame, cards, slot, options, |request| {
        let output = match options.rescore {
            Rescore::Text => engine.recognize_text(request)?,
            Rescore::Engine { .. } => engine.recognize(request)?,
        };
        let text = output_text(&output);
        // Blank means no text, not no match: with an empty pool an unmatched card has no
        // match either, and taking it for blank would let `read_cards_in` read a four-card
        // screen's middle two as a whole two-card screen.
        if normalise(&text).is_empty() {
            return Err(ReadFailure::Blank { slot });
        }
        let Some((name, score)) =
            best_card_match(&text, candidates).filter(|(_, score)| *score >= MATCH_FLOOR)
        else {
            return Err(ReadFailure::NoMatch { slot });
        };
        let (name, confidence) = match options.rescore {
            Rescore::Text => (name, score),
            Rescore::Engine { shortlist } => {
                rescored(engine, request, &text, candidates, (name, score), shortlist)?
            }
        };
        Ok(RewardObservation { name, confidence })
    })
}

/// The engine's pick among the pool entries nearest the text (plus the text's own pick, which
/// may come from the catalogue), kept only when its text score clears [`MATCH_FLOOR`] too.
fn rescored(
    engine: &mut dyn OcrEngine,
    request: &OcrRequest<'_>,
    text: &str,
    candidates: CardCandidates<'_>,
    picked: (String, f32),
    shortlist: usize,
) -> Result<(String, f32), OcrError> {
    let mut near: Vec<(&RewardEntry, f32)> = candidates
        .pool
        .iter()
        .map(|entry| {
            let score = best_match(text, std::slice::from_ref(entry)).map_or(0.0, |(_, s)| s);
            (entry, score)
        })
        .collect();
    near.sort_by(|a, b| b.1.total_cmp(&a.1));
    near.truncate(shortlist.max(1));
    let mut names: Vec<&str> = near.iter().map(|(entry, _)| entry.name.as_str()).collect();
    names.push(&picked.0);
    let set = CandidateSet::new(names.iter().copied());
    let ids: Vec<_> = set.ids().collect();
    let Some(id) = engine_pick(engine, request, &set, &ids)? else {
        return Ok(picked);
    };
    let name = set.name(id);
    if normalise(name) == normalise(&picked.0) {
        return Ok(picked);
    }
    let entry = RewardEntry::new(name, 0);
    Ok(match best_match(text, std::slice::from_ref(&entry)) {
        Some((_, score)) if score >= MATCH_FLOOR => (name.to_owned(), score),
        _ => picked,
    })
}

/// Cut and prepare the title band of one slot and hand `read` the engine request for it, so a
/// read and its candidate scoring see the same crop.
fn with_slot_request<R>(
    frame: &ImageView<'_>,
    cards: usize,
    slot: usize,
    options: ReadOptions,
    read: impl FnOnce(&OcrRequest<'_>) -> Result<R, ReadFailure>,
) -> Result<R, ReadFailure> {
    let interface = options.interface;
    let rect = title_rect_in(interface, cards, slot, frame.width(), frame.height())
        .ok_or(ReadFailure::Crop(ImageError::CropOutOfBounds))?;
    with_rect_request(frame, rect, options, read)
}

fn with_rect_request<R>(
    frame: &ImageView<'_>,
    rect: crate::image::PixelRect,
    options: ReadOptions,
    read: impl FnOnce(&OcrRequest<'_>) -> Result<R, ReadFailure>,
) -> Result<R, ReadFailure> {
    let prep = options.prep;
    // The title band reserves room above the title for a second line, and on a one-line title
    // that room is empty, so anything the game draws up there arrives as a speck floating above
    // the words. A single-block layout has to call one of them "the block", and when it picks the
    // speck it does not merely add noise, it returns the speck instead of the title: a real crop
    // reading `Dual Zoren Prime Handle` came back as `"| @\nn |\n|"`. Sparse text does not have
    // to choose, since it reads every text region it finds. What it costs is a little leading
    // punctuation, which `normalise` drops before the match ever sees it.
    let layout = Layout::Sparse;
    let prepared;
    let image = match prep {
        CropPrep::Binarised => {
            prepared = prepare_crop(frame, rect)?;
            prepared.view()
        }
        CropPrep::Gray => {
            prepared = prepare_gray_view(&frame.crop(rect)?);
            prepared.view()
        }
        CropPrep::Raw => frame.crop(rect)?,
    };
    read(&OcrRequest::text(image, layout))
}

/// The engine's text for one title slot of a `cards`-card layout, in the shape the matcher's
/// fragments need ([`output_text`]).
pub fn read_slot(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    cards: usize,
    slot: usize,
    options: ReadOptions,
) -> Result<String, ReadFailure> {
    with_slot_request(frame, cards, slot, options, |request| {
        Ok(output_text(&engine.recognize_text(request)?))
    })
}

/// Read the parts of four-card outer title bands beyond a centred three-card block.
pub fn read_three_outer(
    engine: &mut dyn OcrEngine,
    frame: &ImageView<'_>,
    slot: usize,
    options: ReadOptions,
) -> Result<String, ReadFailure> {
    if slot != 0 && slot != 3 {
        return Err(ReadFailure::Crop(ImageError::CropOutOfBounds));
    }
    let mut rect = title_rect_in(options.interface, 4, slot, frame.width(), frame.height())
        .ok_or(ReadFailure::Crop(ImageError::CropOutOfBounds))?;
    let left = title_rect_in(options.interface, 3, 0, frame.width(), frame.height())
        .ok_or(ReadFailure::Crop(ImageError::CropOutOfBounds))?;
    let right = title_rect_in(options.interface, 3, 2, frame.width(), frame.height())
        .ok_or(ReadFailure::Crop(ImageError::CropOutOfBounds))?;
    if slot == 0 {
        rect.width = left.x.saturating_sub(rect.x).min(rect.width);
    } else {
        let end = rect.x.saturating_add(rect.width);
        rect.x = rect.x.max(right.x.saturating_add(right.width));
        rect.width = end.saturating_sub(rect.x);
    }
    if rect.width == 0 {
        return Err(ReadFailure::Crop(ImageError::CropOutOfBounds));
    }
    with_rect_request(frame, rect, options, |request| {
        Ok(output_text(&engine.recognize_text(request)?))
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::Charset;
    use crate::engine::{OcrLine, OcrOutput, OcrWord};
    use crate::fake::{FakeEngine, FakeScript};
    use crate::image::{PixelFormat, PixelRect};
    use crate::reward::RewardEntry;

    fn text(text: &str) -> Result<OcrOutput, OcrError> {
        let bbox = PixelRect {
            x: 0,
            y: 0,
            width: 10,
            height: 30,
        };
        let lines = text
            .lines()
            .map(|line| OcrLine {
                words: vec![OcrWord {
                    text: line.to_owned(),
                    confidence: 1.0,
                    bbox,
                    symbols: Vec::new(),
                }],
                bbox,
                confidence: 1.0,
            })
            .collect();
        Ok(OcrOutput {
            lines,
            elapsed: Duration::ZERO,
        })
    }

    fn blank() -> Result<OcrOutput, OcrError> {
        text("")
    }

    fn pool() -> Vec<RewardEntry> {
        [
            "Braton Prime Blueprint",
            "2X Forma Blueprint",
            "Burston Prime Stock",
            "Trumna Prime Blueprint",
        ]
        .into_iter()
        .map(|name| RewardEntry::new(name, 0))
        .collect()
    }

    fn engine(responses: Vec<Result<OcrOutput, OcrError>>) -> (FakeEngine, FakeScript) {
        let script = FakeScript::new();
        for response in responses {
            script.push(response);
        }
        (FakeEngine::with_script(script.clone()), script)
    }

    fn names(cards: &[RewardObservation]) -> Vec<&str> {
        cards.iter().map(|card| card.name.as_str()).collect()
    }

    const WIDTH: u32 = 1920;
    const HEIGHT: u32 = 1080;

    fn frame_data() -> Vec<u8> {
        vec![0; (WIDTH * HEIGHT) as usize]
    }

    #[test]
    fn failure_reasons_use_expected_wording() {
        assert_eq!(
            ReadFailure::Blank { slot: 0 }.reason(),
            "a reward card read as blank"
        );
        assert_eq!(
            ReadFailure::NoMatch { slot: 1 }.reason(),
            "reward card text did not match the relic pool"
        );
        assert!(ReadFailure::Blank { slot: 0 }.is_routine());
        assert!(!ReadFailure::Engine(OcrError::Engine("x")).is_routine());
        assert!(!ReadFailure::Crop(ImageError::Empty).is_routine());
    }

    #[test]
    fn nothing_to_match_against_reads_nothing() {
        let data = frame_data();
        let frame = ImageView::gray(WIDTH, HEIGHT, &data).unwrap();
        let (mut engine, script) = engine(Vec::new());
        let none = CardCandidates {
            pool: &[],
            catalog: &[],
        };
        assert_eq!(
            read_cards(&mut engine, &frame, none),
            Err(ReadFailure::NoCandidates)
        );
        assert!(script.requests().is_empty(), "no crop is spent on it");
    }

    #[test]
    fn four_cards_are_read_left_to_right_from_prepared_bands() {
        let data = frame_data();
        let frame = ImageView::gray(WIDTH, HEIGHT, &data).unwrap();
        let (mut engine, script) = engine(vec![
            text("Braton Prime Blueprint FF"),
            text("2 X Forma Blueprint W\\:"),
            text("Burston Prime Stock"),
            text("Trumna Prime Blueprint"),
        ]);
        let pool = pool();
        let cards = read_cards(
            &mut engine,
            &frame,
            CardCandidates {
                pool: &pool,
                catalog: &[],
            },
        )
        .unwrap();
        assert_eq!(
            names(&cards),
            [
                "Braton Prime Blueprint",
                "2X Forma Blueprint",
                "Burston Prime Stock",
                "Trumna Prime Blueprint"
            ]
        );
        assert!(cards.iter().all(|card| card.confidence >= MATCH_FLOOR));
        let requests = script.requests();
        assert_eq!(requests.len(), 4);
        for request in requests {
            // 240x58 band, tripled.
            assert_eq!((request.width, request.height), (720, 174));
            assert_eq!(request.format, PixelFormat::Gray8);
            assert_eq!(request.layout, Layout::Sparse);
            assert_eq!(request.charset, Charset::Any);
        }
    }

    #[test]
    fn a_four_card_screen_is_not_mistaken_for_a_narrower_one() {
        let data = frame_data();
        let frame = ImageView::gray(WIDTH, HEIGHT, &data).unwrap();
        let (mut engine, script) = engine(vec![
            text("Braton Prime Blueprint"),
            text("2X Forma Blueprint"),
            text("Burston Prime Stock"),
            text("Trumna Prime Blueprint"),
        ]);
        let pool = pool();
        let cards = read_cards(
            &mut engine,
            &frame,
            CardCandidates {
                pool: &pool,
                catalog: &[],
            },
        )
        .unwrap();
        assert_eq!(cards.len(), 4);
        assert_eq!(script.requests().len(), 4);
    }

    #[test]
    fn a_blank_widest_slot_falls_back_to_the_narrower_layout() {
        let data = frame_data();
        let frame = ImageView::gray(WIDTH, HEIGHT, &data).unwrap();
        let (mut engine, script) = engine(vec![
            blank(),
            text("Braton Prime Blueprint"),
            text("2X Forma Blueprint"),
            text("Burston Prime Stock"),
        ]);
        let pool = pool();
        let cards = read_cards(
            &mut engine,
            &frame,
            CardCandidates {
                pool: &pool,
                catalog: &[],
            },
        )
        .unwrap();
        assert_eq!(
            names(&cards),
            [
                "Braton Prime Blueprint",
                "2X Forma Blueprint",
                "Burston Prime Stock"
            ]
        );
        assert_eq!(script.requests().len(), 4, "one blank crop, then three");
    }

    #[test]
    fn a_two_card_screen_is_found_after_the_wider_layouts_read_blank() {
        let data = frame_data();
        let frame = ImageView::gray(WIDTH, HEIGHT, &data).unwrap();
        let (mut engine, _) = engine(vec![
            blank(),
            blank(),
            text("Braton Prime Blueprint"),
            text("Burston Prime Stock"),
        ]);
        let pool = pool();
        let cards = read_cards(
            &mut engine,
            &frame,
            CardCandidates {
                pool: &pool,
                catalog: &[],
            },
        )
        .unwrap();
        assert_eq!(
            names(&cards),
            ["Braton Prime Blueprint", "Burston Prime Stock"]
        );
    }

    // The two middle slots of a four-card screen also align with the two-card layout.
    #[test]
    fn a_reward_missing_from_the_pool_still_fails_closed() {
        let data = frame_data();
        let frame = ImageView::gray(WIDTH, HEIGHT, &data).unwrap();
        let (mut engine, script) = engine(vec![
            text("Orokin Catalyst Blueprint"), // four-card slot 0, nothing the pool can name
            blank(),                           // three-card slot 0
        ]);
        let gap: Vec<RewardEntry> = pool()
            .into_iter()
            .filter(|e| ["2X Forma Blueprint", "Burston Prime Stock"].contains(&e.name.as_str()))
            .collect();
        let read = read_cards(
            &mut engine,
            &frame,
            CardCandidates {
                pool: &gap,
                catalog: &[],
            },
        );
        assert_eq!(read, Err(ReadFailure::NoMatch { slot: 0 }));
        assert_eq!(
            script.requests().len(),
            2,
            "the two-card layout shares the widest's slots and is never tried"
        );
    }

    #[test]
    fn a_reward_missing_from_the_pool_is_named_from_the_catalogue() {
        let data = frame_data();
        let frame = ImageView::gray(WIDTH, HEIGHT, &data).unwrap();
        let (mut engine, _) = engine(vec![
            text("Braton Prime Blueprint"),
            text("2 X Forma Blueprint"),
            text("Burston Prime Stock"),
            text("Trumna Prime Blueprint"),
        ]);
        let catalog = pool();
        let gap: Vec<RewardEntry> = catalog
            .iter()
            .filter(|e| ["2X Forma Blueprint", "Burston Prime Stock"].contains(&e.name.as_str()))
            .cloned()
            .collect();
        let cards = read_cards(
            &mut engine,
            &frame,
            CardCandidates {
                pool: &gap,
                catalog: &catalog,
            },
        )
        .unwrap();
        assert_eq!(
            names(&cards),
            [
                "Braton Prime Blueprint",
                "2X Forma Blueprint",
                "Burston Prime Stock",
                "Trumna Prime Blueprint"
            ]
        );
    }

    #[test]
    fn an_unnamed_card_fails_closed_when_the_pool_is_empty() {
        let data = frame_data();
        let frame = ImageView::gray(WIDTH, HEIGHT, &data).unwrap();
        let (mut engine, script) = engine(vec![text("Orokin Catalyst Blueprint"), blank()]);
        let catalog: Vec<RewardEntry> = pool()
            .into_iter()
            .filter(|e| ["2X Forma Blueprint", "Burston Prime Stock"].contains(&e.name.as_str()))
            .collect();
        let read = read_cards(
            &mut engine,
            &frame,
            CardCandidates {
                pool: &[],
                catalog: &catalog,
            },
        );
        assert_eq!(read, Err(ReadFailure::NoMatch { slot: 0 }));
        assert_eq!(script.requests().len(), 2);
    }

    #[test]
    fn a_screen_of_nothing_fails_as_blank_after_every_layout() {
        let data = frame_data();
        let frame = ImageView::gray(WIDTH, HEIGHT, &data).unwrap();
        let (mut engine, script) = engine(Vec::new());
        script.set_default(blank());
        let pool = pool();
        let read = read_cards(
            &mut engine,
            &frame,
            CardCandidates {
                pool: &pool,
                catalog: &[],
            },
        );
        assert_eq!(read, Err(ReadFailure::Blank { slot: 0 }));
        assert_eq!(script.requests().len(), 3, "four, three and two cards");
    }

    #[test]
    fn a_failing_engine_ends_the_read_at_once() {
        let data = frame_data();
        let frame = ImageView::gray(WIDTH, HEIGHT, &data).unwrap();
        let (mut engine, script) = engine(vec![Err(OcrError::Engine("recognition failed"))]);
        let pool = pool();
        let read = read_cards(
            &mut engine,
            &frame,
            CardCandidates {
                pool: &pool,
                catalog: &[],
            },
        );
        assert_eq!(
            read,
            Err(ReadFailure::Engine(OcrError::Engine("recognition failed")))
        );
        assert_eq!(script.requests().len(), 1);
    }

    #[test]
    fn a_frame_too_small_for_a_band_is_a_crop_failure() {
        let data = [0_u8; 300];
        let frame = ImageView::gray(30, 10, &data).unwrap();
        let (mut engine, script) = engine(Vec::new());
        let pool = pool();
        let read = read_cards(
            &mut engine,
            &frame,
            CardCandidates {
                pool: &pool,
                catalog: &[],
            },
        );
        assert_eq!(read, Err(ReadFailure::Crop(ImageError::CropOutOfBounds)));
        assert!(script.requests().is_empty());
    }

    #[test]
    fn a_noisy_read_above_the_title_still_names_the_card() {
        // A speck line far above the title is its own region.
        let bbox = |y| PixelRect {
            x: 0,
            y,
            width: 10,
            height: 12,
        };
        let line = |text: &str, y| OcrLine {
            words: vec![OcrWord {
                text: text.to_owned(),
                confidence: 1.0,
                bbox: bbox(y),
                symbols: Vec::new(),
            }],
            bbox: bbox(y),
            confidence: 1.0,
        };
        let noisy = OcrOutput {
            lines: vec![line("vr", 0), line("Forma Blueprint", 90)],
            elapsed: Duration::ZERO,
        };
        let data = frame_data();
        let frame = ImageView::gray(WIDTH, HEIGHT, &data).unwrap();
        let (mut engine, _) = engine(vec![
            Ok(noisy),
            text("Burston Prime Stock"),
            blank(),
            blank(),
        ]);
        // Widest layout reads slot 0 then fails at slot 2 (blank); only the first read is the
        // point here.
        let pool = pool();
        let read = read_cards_at(
            &mut engine,
            &frame,
            1,
            CardCandidates {
                pool: &pool,
                catalog: &[],
            },
            ReadOptions::default(),
        )
        .unwrap();
        assert_eq!(read[0].name, "2X Forma Blueprint");
    }

    /// Reads a fixed text and finds `prefer` the likeliest of any candidates it is asked about.
    struct Prefers {
        text: &'static str,
        prefer: &'static str,
        info: crate::engine::EngineInfo,
    }

    impl Prefers {
        fn new(text: &'static str, prefer: &'static str) -> Self {
            Self {
                text,
                prefer,
                info: crate::engine::EngineInfo {
                    name: "prefers",
                    version: String::from("0"),
                    model: String::from("test"),
                    capabilities: crate::engine::Capabilities {
                        layout: true,
                        charset: true,
                        word_boxes: true,
                        choices: false,
                        candidate_scoring: true,
                    },
                },
            }
        }
    }

    impl OcrEngine for Prefers {
        fn info(&self) -> &crate::engine::EngineInfo {
            &self.info
        }

        fn recognize(&mut self, _request: &OcrRequest<'_>) -> Result<OcrOutput, OcrError> {
            text(self.text)
        }

        fn score_candidates(
            &mut self,
            _request: &OcrRequest<'_>,
            candidates: &CandidateSet,
            subset: &[crate::candidates::CandidateId],
        ) -> Result<Option<Vec<crate::candidates::CandidateScore>>, OcrError> {
            Ok(Some(
                subset
                    .iter()
                    .map(|&id| crate::candidates::CandidateScore {
                        id,
                        score: if normalise(candidates.name(id)) == normalise(self.prefer) {
                            0.0
                        } else {
                            -10.0
                        },
                        source: crate::candidates::ScoreSource::EngineLikelihood,
                    })
                    .collect(),
            ))
        }
    }

    fn one_card(engine: &mut dyn OcrEngine, rescore: Rescore) -> Result<String, ReadFailure> {
        let data = frame_data();
        let frame = ImageView::gray(WIDTH, HEIGHT, &data).unwrap();
        let pool: Vec<RewardEntry> = [
            "Burston Prime Stock",
            "Burston Prime Barrel",
            "Trumna Prime Blueprint",
        ]
        .into_iter()
        .map(|name| RewardEntry::new(name, 0))
        .collect();
        read_cards_at(
            engine,
            &frame,
            1,
            CardCandidates {
                pool: &pool,
                catalog: &[],
            },
            ReadOptions {
                rescore,
                ..ReadOptions::default()
            },
        )
        .map(|cards| cards[0].name.clone())
        .map_err(|(_, failure)| failure)
    }

    #[test]
    fn engine_rescoring_picks_the_likeliest_name_that_clears_the_text_floor() {
        let engine_rescore = Rescore::Engine { shortlist: 8 };
        let mut near = Prefers::new("Burston Prime Stoc", "Burston Prime Barrel");
        assert_eq!(
            one_card(&mut near, Rescore::Text).unwrap(),
            "Burston Prime Stock"
        );
        assert_eq!(
            one_card(&mut near, engine_rescore).unwrap(),
            "Burston Prime Barrel"
        );
        // A name the text is nowhere near cannot be picked, whatever the engine thinks.
        let mut far = Prefers::new("Burston Prime Stoc", "Trumna Prime Blueprint");
        assert_eq!(
            one_card(&mut far, engine_rescore).unwrap(),
            "Burston Prime Stock"
        );
        // A blank band stays blank: the engine is never asked to name nothing.
        let mut blank = Prefers::new("", "Burston Prime Barrel");
        assert_eq!(
            one_card(&mut blank, engine_rescore),
            Err(ReadFailure::Blank { slot: 0 })
        );
    }

    #[test]
    fn an_engine_that_cannot_score_keeps_the_text_pick() {
        let (mut engine, _) = engine(vec![text("Burston Prime Stoc")]);
        assert_eq!(
            one_card(&mut engine, Rescore::Engine { shortlist: 8 }).unwrap(),
            "Burston Prime Stock"
        );
    }

    #[test]
    fn raw_prep_hands_the_engine_the_frames_own_band() {
        let data = vec![0_u8; (WIDTH * HEIGHT * 4) as usize];
        let frame =
            ImageView::new(WIDTH, HEIGHT, WIDTH as usize * 4, PixelFormat::Rgba8, &data).unwrap();
        let (mut engine, script) = engine(vec![text("Braton Prime Blueprint")]);
        let pool = pool();
        let read = read_cards_at(
            &mut engine,
            &frame,
            1,
            CardCandidates {
                pool: &pool,
                catalog: &[],
            },
            ReadOptions {
                prep: CropPrep::Raw,
                ..ReadOptions::default()
            },
        )
        .unwrap();
        assert_eq!(read[0].name, "Braton Prime Blueprint");
        let request = &script.requests()[0];
        assert_eq!((request.width, request.height), (240, 58));
        assert_eq!(request.format, PixelFormat::Rgba8);
    }

    #[test]
    fn a_known_card_count_reads_only_that_layout() {
        let data = frame_data();
        let frame = ImageView::gray(WIDTH, HEIGHT, &data).unwrap();
        let (mut engine, script) = engine(vec![
            text("Braton Prime Blueprint"),
            text("Burston Prime Stock"),
        ]);
        let pool = pool();
        let candidates = CardCandidates {
            pool: &pool,
            catalog: &[],
        };
        let options = ReadOptions {
            expected_cards: Some(2),
            ..ReadOptions::default()
        };
        let cards = read_cards_in(&mut engine, &frame, candidates, options).unwrap();
        assert_eq!(
            names(&cards),
            ["Braton Prime Blueprint", "Burston Prime Stock"]
        );
        assert_eq!(script.requests().len(), 2, "no wider layout is tried first");
        // The two bands are the two-card layout's, 121 px right of the four-card slot 0.
        let (mut silent, silent_script) = super::tests::engine(vec![blank(), blank()]);
        let narrower = ReadOptions {
            expected_cards: Some(3),
            ..options
        };
        assert_eq!(
            read_cards_in(&mut silent, &frame, candidates, narrower),
            Err(ReadFailure::Blank { slot: 0 })
        );
        assert_eq!(
            silent_script.requests().len(),
            1,
            "it stops at the first card that will not read"
        );
    }

    #[test]
    fn a_known_count_that_cannot_be_a_screen_is_a_crop_failure() {
        let data = frame_data();
        let frame = ImageView::gray(WIDTH, HEIGHT, &data).unwrap();
        let (mut engine, script) = engine(Vec::new());
        let pool = pool();
        let candidates = CardCandidates {
            pool: &pool,
            catalog: &[],
        };
        for cards in [0, 5, 9] {
            let options = ReadOptions {
                expected_cards: Some(cards),
                ..ReadOptions::default()
            };
            assert!(matches!(
                read_cards_in(&mut engine, &frame, candidates, options),
                Err(ReadFailure::Crop(_))
            ));
        }
        assert!(script.requests().is_empty());
    }

    #[test]
    fn the_legacy_interface_cuts_the_legacy_bands() {
        let data = vec![0_u8; 2560 * 1440];
        let frame = ImageView::gray(2560, 1440, &data).unwrap();
        let (mut engine, script) = engine(vec![
            text("Braton Prime Blueprint"),
            text("2X Forma Blueprint"),
            text("Burston Prime Stock"),
            text("Trumna Prime Blueprint"),
        ]);
        let pool = pool();
        let options = ReadOptions {
            prep: CropPrep::Raw,
            interface: Interface::Legacy,
            ..ReadOptions::default()
        };
        let cards = read_cards_in(
            &mut engine,
            &frame,
            CardCandidates {
                pool: &pool,
                catalog: &[],
            },
            options,
        )
        .unwrap();
        assert_eq!(cards.len(), 4);
        for request in script.requests() {
            assert_eq!((request.width, request.height), (200, 48));
        }
        // Read as Full, the same frame cuts 320x77 bands.
        let (mut as_full, full_script) =
            super::tests::engine(vec![text("Braton Prime Blueprint"); 4]);
        let _ = read_cards_in(
            &mut as_full,
            &frame,
            CardCandidates {
                pool: &pool,
                catalog: &[],
            },
            ReadOptions {
                interface: Interface::Full,
                ..options
            },
        );
        assert_eq!(
            (
                full_script.requests()[0].width,
                full_script.requests()[0].height
            ),
            (320, 77)
        );
    }
}
