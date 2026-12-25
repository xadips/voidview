//! Plain-data reward, mastery and kiosk views. Runtime constructs them; the overlay only reads them.

use std::collections::HashSet;

use thiserror::Error;

/// A card whose OCR confidence is below this is uncertain.
pub const UNCERTAIN_BELOW: f32 = 0.8;
/// Columns of the reference kiosk grid.
pub const KIOSK_COLUMNS: u8 = hud_geometry::kiosk::GRID_COLS as u8;
/// Rows of the reference kiosk grid.
pub const KIOSK_ROWS: u8 = hud_geometry::kiosk::GRID_ROWS as u8;

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ViewError {
    #[error("{0} cards on screen; a reward screen shows 1 to 4")]
    CardsOnScreen(u8),
    #[error("{cards} cards for a {on_screen}-card screen")]
    TooManyCards { cards: usize, on_screen: u8 },
    #[error("best {metal} index {index} is out of range for {cards} cards")]
    BestOutOfRange {
        metal: &'static str,
        index: u8,
        cards: usize,
    },
    #[error("card {index} has a confidence that is not a finite number in 0..=1")]
    BadConfidence { index: usize },
    #[error("kiosk cell ({col}, {row}) is outside the current grid")]
    CellOutOfRange { col: u8, row: u8 },
    #[error("kiosk cell ({col}, {row}) appears twice")]
    DuplicateCell { col: u8, row: u8 },
    #[error("basket index {0} appears twice")]
    DuplicateBasketIndex(u8),
    #[error("the kiosk scroll offset is not finite")]
    NonFiniteScroll,
}

/// What the reward-screen overlay shows: one card per reward on screen, in screen order.
#[derive(Clone, Debug, PartialEq)]
pub struct RewardView {
    /// The reward session this view belongs to; commands that refer to a session must match it.
    pub session: u64,
    /// How many cards the game shows (1 to 4); the strip is centred on this count even when
    /// fewer cards were read.
    pub cards_on_screen: u8,
    pub cards: Vec<RewardCardView>,
    /// Index of the card with the best platinum price, as chosen by the runtime. An uncertain
    /// card is never crowned: see [`RewardView::is_best_platinum`].
    pub best_platinum: Option<u8>,
    /// Index of the card with the most ducats; the same crowning rule applies.
    pub best_ducats: Option<u8>,
    /// Whether the inventory behind `owned` and `mastery` was verified against the game.
    pub ownership_verified: bool,
}

impl RewardView {
    /// Checks 1 to 4 cards on screen, at most that many cards, best indices inside `cards`, and
    /// every confidence finite within 0..=1.
    pub fn validate(&self) -> Result<(), ViewError> {
        if !(1..=4).contains(&self.cards_on_screen) {
            return Err(ViewError::CardsOnScreen(self.cards_on_screen));
        }
        if self.cards.len() > usize::from(self.cards_on_screen) {
            return Err(ViewError::TooManyCards {
                cards: self.cards.len(),
                on_screen: self.cards_on_screen,
            });
        }
        for (metal, best) in [
            ("platinum", self.best_platinum),
            ("ducats", self.best_ducats),
        ] {
            if let Some(index) = best
                && usize::from(index) >= self.cards.len()
            {
                return Err(ViewError::BestOutOfRange {
                    metal,
                    index,
                    cards: self.cards.len(),
                });
            }
        }
        for (index, card) in self.cards.iter().enumerate() {
            if !(card.confidence.is_finite() && (0.0..=1.0).contains(&card.confidence)) {
                return Err(ViewError::BadConfidence { index });
            }
        }
        Ok(())
    }

    /// The card at `index` is crowned on platinum: it is the best and its reading is trusted.
    pub fn is_best_platinum(&self, index: usize) -> bool {
        self.best_platinum.is_some_and(|b| usize::from(b) == index)
            && self.cards.get(index).is_some_and(|c| !c.is_uncertain())
    }

    /// The card at `index` is crowned on ducats: it is the best and its reading is trusted.
    pub fn is_best_ducats(&self, index: usize) -> bool {
        self.best_ducats.is_some_and(|b| usize::from(b) == index)
            && self.cards.get(index).is_some_and(|c| !c.is_uncertain())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RewardCardView {
    /// The item name as resolved from the catalogue.
    pub name: String,
    /// Platinum price; `None` is drawn as a dash (untradeable items such as Forma have no listing
    /// and never will).
    pub platinum: Option<u32>,
    /// Ducat value; `None` is drawn as a dash.
    pub ducats: Option<u32>,
    /// Copies the player owns.
    pub owned: u32,
    /// Whether this card's exact ownership count is supported by current inventory.
    pub ownership_verified: bool,
    pub confidence: f32,
    /// `None` for items mastery never touches or while marks are off.
    pub mastery: Option<MasteryMark>,
}

impl RewardCardView {
    /// `confidence < UNCERTAIN_BELOW`. An uncertain card shows a doubt mark with its confidence as
    /// a percentage, is never crowned on either metal, and earns neither the missing-part rule
    /// nor a set row, because the read may name the wrong item.
    pub fn is_uncertain(&self) -> bool {
        self.confidence < UNCERTAIN_BELOW
    }
}

/// How mastery relates to a reward item. `Option<MasteryMark>::None` means no mark at all;
/// [`MasteryMark::Unknown`] still replaces the ownership line, drawn as a struck dash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MasteryMark {
    /// Mastery cannot be answered for this item.
    Unknown,
    Mastered,
    /// Built, at `rank` of `max_rank`; the word reads `Built R3/5` style (rank/max_rank) with a
    /// non-breaking space before the separator.
    Built {
        rank: u8,
        max_rank: u8,
    },
    InFoundry,
    /// Not yet mastered. `subject` names the consumer a mastered part is still wanted by (a
    /// chain mark reads "Unmastered Aklex" on a Lex part). `parts` is the set the item is built
    /// from. `missing` marks a part that is still needed (loud tone, a rule on the card).
    /// `completes` means this reward finishes the set (a double rule, an inverted word, the text
    /// "Completes set").
    Unmastered {
        subject: Option<String>,
        parts: Vec<SetPart>,
        missing: bool,
        completes: bool,
    },
}

/// One slot of the set a Prime item is built from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetPart {
    pub name: String,
    /// The art file name (for example `lex_barrel.png`); the draw list uses its stem as
    /// `Icon::Part`. `None` or art that is not bundled draws a lozenge. `blueprint.png` draws the
    /// blueprint icon.
    pub image: Option<String>,
    /// Copies the recipe takes.
    pub uses: u32,
    pub held: u32,
    /// Whether this reward is the one that fills the slot.
    pub this: bool,
}

/// What the kiosk overlay shows: price chips on the grid and the basket.
#[derive(Clone, Debug, PartialEq)]
pub struct KioskView {
    /// Reflowed tile positions in the captured game window, if measured.
    pub grid: Option<hud_geometry::kiosk::Grid>,
    pub session: u64,
    /// The poller epoch this payload came from; it increases with every look.
    pub epoch: u64,
    pub cells: Vec<KioskCell>,
    pub basket: Vec<BasketChip>,
    /// Total platinum, or unknown when any basket row has no price.
    pub total_platinum: Option<u32>,
    /// Where the grid sits relative to the view's reference position, in design pixels (the
    /// settled offset; [`crate::message::OverlayCommand::KioskScroll`] deltas accumulate on it).
    pub scroll_dy: f32,
    pub mastery: KioskMasteryStatus,
}

impl KioskView {
    /// Checks cells are unique by `(col, row)` and inside the grid, basket indices are unique and
    /// `scroll_dy` is finite.
    pub fn validate(&self) -> Result<(), ViewError> {
        let mut seen = HashSet::new();
        for cell in &self.cells {
            let inside = match self.grid {
                Some(grid) => grid
                    .tile(usize::from(cell.col), usize::from(cell.row))
                    .is_some(),
                None => cell.col < KIOSK_COLUMNS && cell.row < KIOSK_ROWS,
            };
            if !inside {
                return Err(ViewError::CellOutOfRange {
                    col: cell.col,
                    row: cell.row,
                });
            }
            if !seen.insert((cell.col, cell.row)) {
                return Err(ViewError::DuplicateCell {
                    col: cell.col,
                    row: cell.row,
                });
            }
        }
        let mut indices = HashSet::new();
        for chip in &self.basket {
            if !indices.insert(chip.index) {
                return Err(ViewError::DuplicateBasketIndex(chip.index));
            }
        }
        if !self.scroll_dy.is_finite() {
            return Err(ViewError::NonFiniteScroll);
        }
        Ok(())
    }
}

/// One grid tile's corner chip, kept when its price, its mastery or both resolve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KioskCell {
    pub col: u8,
    pub row: u8,
    pub name: String,
    /// `None` when there is no price (the chip shows only mastery, if any).
    pub platinum: Option<u32>,
    pub mastery: Option<KioskMastery>,
}

/// Copies of a part the recipe takes (`uses`) and copies held. The strip's fraction starts at two
/// uses: for a part needed once, the game's own owned badge beside the strip already shows the
/// count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KioskMastery {
    pub held: u32,
    pub uses: u32,
}

/// One basket row's platinum value; the game already draws the row's ducats.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BasketChip {
    /// The basket row, counted from the top.
    pub index: u8,
    pub name: String,
    pub platinum: Option<u32>,
}

/// Whether the kiosk shows mastery strips.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KioskMasteryStatus {
    Off,
    Live,
    /// The preference is on with no live inventory behind it; the overlay says so once.
    Unavailable,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(confidence: f32) -> RewardCardView {
        RewardCardView {
            name: "Lex Prime Barrel".into(),
            platinum: Some(10),
            ducats: Some(45),
            owned: 0,
            ownership_verified: false,
            confidence,
            mastery: None,
        }
    }

    fn reward(on_screen: u8, confidences: &[f32]) -> RewardView {
        RewardView {
            session: 1,
            cards_on_screen: on_screen,
            cards: confidences.iter().map(|&c| card(c)).collect(),
            best_platinum: None,
            best_ducats: None,
            ownership_verified: true,
        }
    }

    #[test]
    fn uncertain_threshold() {
        assert!(card(0.79).is_uncertain());
        assert!(!card(0.8).is_uncertain());
        assert!(!card(1.0).is_uncertain());
        assert!(card(0.0).is_uncertain());
    }

    #[test]
    fn valid_reward_views() {
        assert_eq!(reward(4, &[1.0, 0.9, 0.8, 0.0]).validate(), Ok(()));
        assert_eq!(reward(1, &[]).validate(), Ok(()));
        let mut v = reward(2, &[1.0, 1.0]);
        v.best_platinum = Some(1);
        v.best_ducats = Some(0);
        assert_eq!(v.validate(), Ok(()));
    }

    #[test]
    fn reward_cards_on_screen_range() {
        assert_eq!(reward(0, &[]).validate(), Err(ViewError::CardsOnScreen(0)));
        assert_eq!(
            reward(5, &[1.0]).validate(),
            Err(ViewError::CardsOnScreen(5))
        );
    }

    #[test]
    fn reward_too_many_cards() {
        assert_eq!(
            reward(2, &[1.0, 1.0, 1.0]).validate(),
            Err(ViewError::TooManyCards {
                cards: 3,
                on_screen: 2
            })
        );
    }

    #[test]
    fn reward_best_index_range() {
        let mut v = reward(4, &[1.0, 1.0]);
        v.best_platinum = Some(2);
        assert_eq!(
            v.validate(),
            Err(ViewError::BestOutOfRange {
                metal: "platinum",
                index: 2,
                cards: 2
            })
        );
        v.best_platinum = None;
        v.best_ducats = Some(9);
        assert_eq!(
            v.validate(),
            Err(ViewError::BestOutOfRange {
                metal: "ducats",
                index: 9,
                cards: 2
            })
        );
    }

    #[test]
    fn reward_confidence_range() {
        for bad in [f32::NAN, f32::INFINITY, -0.1, 1.1] {
            assert_eq!(
                reward(3, &[1.0, bad]).validate(),
                Err(ViewError::BadConfidence { index: 1 })
            );
        }
    }

    #[test]
    fn an_uncertain_card_is_never_crowned() {
        let mut v = reward(3, &[0.5, 0.9, 0.7]);
        v.best_platinum = Some(0);
        v.best_ducats = Some(1);
        assert!(!v.is_best_platinum(0));
        assert!(!v.is_best_ducats(0));
        assert!(v.is_best_ducats(1));
        assert!(!v.is_best_platinum(1));
        assert!(!v.is_best_ducats(7));
    }

    fn cell(col: u8, row: u8) -> KioskCell {
        KioskCell {
            col,
            row,
            name: "x".into(),
            platinum: Some(5),
            mastery: Some(KioskMastery { held: 1, uses: 2 }),
        }
    }

    fn kiosk(cells: Vec<KioskCell>, basket_indices: &[u8]) -> KioskView {
        KioskView {
            grid: None,
            session: 1,
            epoch: 1,
            cells,
            basket: basket_indices
                .iter()
                .map(|&index| BasketChip {
                    index,
                    name: "y".into(),
                    platinum: None,
                })
                .collect(),
            total_platinum: Some(0),
            scroll_dy: 0.0,
            mastery: KioskMasteryStatus::Live,
        }
    }

    #[test]
    fn valid_kiosk_view() {
        let v = kiosk(vec![cell(0, 0), cell(5, 3), cell(2, 1)], &[0, 1, 15]);
        assert_eq!(v.validate(), Ok(()));
        assert_eq!(kiosk(vec![], &[]).validate(), Ok(()));
    }

    #[test]
    fn kiosk_cells_in_range() {
        assert_eq!(
            kiosk(vec![cell(6, 0)], &[]).validate(),
            Err(ViewError::CellOutOfRange { col: 6, row: 0 })
        );
        assert_eq!(
            kiosk(vec![cell(0, 4)], &[]).validate(),
            Err(ViewError::CellOutOfRange { col: 0, row: 4 })
        );
    }

    #[test]
    fn kiosk_cells_unique() {
        assert_eq!(
            kiosk(vec![cell(1, 2), cell(0, 0), cell(1, 2)], &[]).validate(),
            Err(ViewError::DuplicateCell { col: 1, row: 2 })
        );
    }

    #[test]
    fn kiosk_basket_indices_unique() {
        assert_eq!(
            kiosk(vec![], &[0, 1, 1]).validate(),
            Err(ViewError::DuplicateBasketIndex(1))
        );
    }

    #[test]
    fn kiosk_scroll_must_be_finite() {
        let mut v = kiosk(vec![], &[]);
        v.scroll_dy = f32::NAN;
        assert_eq!(v.validate(), Err(ViewError::NonFiniteScroll));
        v.scroll_dy = f32::INFINITY;
        assert_eq!(v.validate(), Err(ViewError::NonFiniteScroll));
        v.scroll_dy = -123.5;
        assert_eq!(v.validate(), Ok(()));
    }

    #[test]
    fn mastery_marks_carry_set_parts() {
        let mark = MasteryMark::Unmastered {
            subject: Some("Aklex".into()),
            parts: vec![SetPart {
                name: "Lex Prime Barrel".into(),
                image: Some("lex_barrel.png".into()),
                uses: 1,
                held: 0,
                this: true,
            }],
            missing: true,
            completes: false,
        };
        assert_eq!(mark.clone(), mark);
        assert_ne!(mark, MasteryMark::Unknown);
    }
}

/// A comparison reads pixels, not the player's stored roll. An unread or uncertain grade stays
/// absent and renders as unknown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RivenStatView {
    pub text: String,
    /// Unique verified public-export attribute tag, absent when recognition is ambiguous.
    pub identity: Option<String>,
    pub grade: Option<String>,
    /// Numerically sorted displayed endpoints of the possible roll range.
    pub range: Option<(String, String)>,
    /// Known curse polarity, independent of the sign printed on the card.
    pub curse: Option<bool>,
    /// Approximate roll quality, where a smaller curse has the higher quality.
    pub quality: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RivenRecommendation {
    pub text: String,
    pub matched: bool,
}

/// Details of one recognized roll, derived only from the visible card and cached public sheet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RivenRollDetails {
    pub weapon: Option<String>,
    pub suffix: Option<String>,
    pub rank: Option<u8>,
    pub verdict: Option<String>,
    pub build: Option<String>,
    pub positives: Vec<RivenRecommendation>,
    pub negatives: Vec<RivenRecommendation>,
    pub advice_available: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RivenView {
    /// A single selected card, without a second comparison roll.
    pub single: bool,
    pub old: Vec<RivenStatView>,
    pub new: Vec<RivenStatView>,
    pub old_complete: bool,
    pub new_complete: bool,
    pub old_details: Box<RivenRollDetails>,
    pub new_details: Box<RivenRollDetails>,
}
