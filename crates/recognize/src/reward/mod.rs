//! Reward screen recognition: card geometry, crop preparation, reading and matching the reward
//! cards.
//!
//! [`geometry`] is pure and reusable without any OCR engine (the overlay sits against the cards
//! it does not read). [`read`] runs any [`OcrEngine`](crate::OcrEngine) over a frame and
//! [`matching`] names each card from the squad's closed vocabulary. [`recognition`] holds the
//! publication and failure decisions; `runtime` owns the worker thread, epochs and timing.
//! [`FrameCache`] returns the last read of a screen whose title bands have not changed, and a
//! known card count ([`ReadOptions::expected_cards`]) is the only layout read.

pub mod cache;
pub mod geometry;
pub mod matching;
pub mod names;
pub use crate::image::prep;
pub mod read;
pub mod recognition;

pub use cache::FrameCache;
pub use geometry::{
    BLOCK_CENTRE, CARD_BLOCK_BOTTOM, CARD_PITCH, CARD_WIDTH, MAX_CARDS, TITLE_HEIGHT, TITLE_TOP,
    card_block_bottom, card_block_bottom_in, card_block_left, card_block_left_in, card_block_width,
    card_block_width_in, title_rect, title_rect_in, title_rects_in,
};
pub use matching::{
    CATALOG_MATCH_FLOOR, CardCandidates, MATCH_FLOOR, PARTIAL_MATCH_FLOOR, RewardEntry,
    best_card_match, best_match, edit_distance, output_text, text_groups,
};
pub use names::{names_logged_reward, reward_name_matches, without_quantity};
pub use prep::{
    CropPrep, PreparedCrop, UPSCALE, normalize_contrast, prepare_crop, threshold_inverted,
};
pub use read::{ReadFailure, ReadOptions, read_cards, read_cards_in, read_slot};
pub use recognition::{
    FailureTrace, MIN_PUBLISHED_CARDS, PublicationGate, ROUTINE_MISS_WARNING_STREAK,
    ReadConstraint, RecognitionUpdate, RecognizedRewards, RewardObservation, RewardPublication,
    Withheld, card_catalogue, check_read, is_readable, poll_failure_is_worth_warning, pool_entries,
};
