//! Reward-card rectangles calibrated at 1920x1080. Coordinates scale with window height and
//! horizontal offsets are measured from its centre, preserving proportions at other aspect ratios.

use crate::Rect;
type PixelRect = Rect<u32>;
use crate::Interface;

/// A full squad, and the layout the fractions below are calibrated against.
pub const MAX_CARDS: usize = 4;

const CALIBRATION_HEIGHT: f32 = 1080.0;

/// Distance between the left edges of neighbouring cards, in fractions of the window height.
pub const CARD_PITCH: f32 = 242.0 / CALIBRATION_HEIGHT;

/// A card's width, in fractions of the window height.
pub const CARD_WIDTH: f32 = 240.0 / CALIBRATION_HEIGHT;

/// Centre of the four-card block, as a signed fraction of height from the window's horizontal
/// centre. The 1920x1080 block spans x=478 to x=1444, whose centre is x=961, one pixel right of
/// the screen centre. That is measurement noise, not an offset, but keeping the measured value
/// rather than rounding it to zero is what makes the 1920x1080 calibration reproduce exactly.
pub const BLOCK_CENTRE: f32 = (478.0 + (242.0 * 3.0 + 240.0) / 2.0 - 960.0) / CALIBRATION_HEIGHT;

/// Top of the title band, in fractions of the window height.
///
/// Measured against three captured reward screens: the band was y=418 high 76, which was wrong at
/// both edges. The top clipped the ascenders off the first line of a two-line title, and clipped
/// glyphs do not read as noise, they read as confident wrong letters (`Caliban Prime Chassis`
/// came back as `Caliban Flime Gnassis`). The bottom reached past the title into the divider
/// ornament below each card, which read as a trailing `4` or `ty` on every card. y=408 clears the
/// tallest ascender of a wrapped title and a height of 58 stops above the divider. Thresholding
/// cannot substitute for this: clipped pixels are not on the screen to be recovered.
pub const TITLE_TOP: f32 = 408.0 / CALIBRATION_HEIGHT;

/// Height of the title band, room for two lines, in fractions of the window height.
pub const TITLE_HEIGHT: f32 = 58.0 / CALIBRATION_HEIGHT;

/// The underside of the player-name row, with a few pixels of clearance, in fractions of the
/// window height (measured at y=525 on a 2026-07-27 host screen). For anything that needs to sit
/// against the cards rather than read them.
pub const CARD_BLOCK_BOTTOM: f32 = 530.0 / CALIBRATION_HEIGHT;

/// Left edge of the card block for a squad of `cards`, in pixels from the window's left edge.
///
/// Warframe centres the block on however many cards it has, so dropping a card pulls both edges
/// in by half a pitch. That is not a detail: on a three-card screen every card sits 121 px right
/// of where a four-card reader looks, which is enough for slot 0's crop to straddle the gutter
/// and cut the first title in half.
pub fn card_block_left(cards: usize, width: u32, height: u32) -> f32 {
    width as f32 / 2.0 + BLOCK_CENTRE * height as f32 - card_block_width(cards, height) / 2.0
}

/// [`card_block_left`] in `interface`. The screen scales about the window's centre, so the
/// block's left edge moves toward it by the interface's scale ([`Interface::ui_scale`]).
pub fn card_block_left_in(interface: Interface, cards: usize, width: u32, height: u32) -> f32 {
    let scale = interface.ui_scale(height);
    let centre = width as f32 / 2.0;
    if scale == 1.0 && interface.block_shift() == 0.0 {
        return card_block_left(cards, width, height);
    }
    centre + interface.block_shift() + (card_block_left(cards, width, height) - centre) * scale
}

pub fn card_block_width_in(interface: Interface, cards: usize, height: u32) -> f32 {
    card_block_width(cards, height) * interface.ui_scale(height)
}

/// [`card_block_bottom`] in `interface`: scaled about the window's vertical centre.
pub fn card_block_bottom_in(interface: Interface, height: u32) -> f32 {
    let centre = height as f32 / 2.0;
    centre + (card_block_bottom(height) - centre) * interface.ui_scale(height)
}

/// Width of the card block for a squad of `cards`, in pixels.
pub fn card_block_width(cards: usize, height: u32) -> f32 {
    (CARD_PITCH * cards.saturating_sub(1) as f32 + CARD_WIDTH) * height as f32
}

/// The y coordinate of the underside of the card block, in pixels.
pub fn card_block_bottom(height: u32) -> f32 {
    CARD_BLOCK_BOTTOM * height as f32
}

/// The title band of card `slot` on a screen of `cards` cards, in pixels of a `width` x `height`
/// frame. `None` for a card count outside `1..=MAX_CARDS`, a slot outside the screen, or a band
/// that rounds to nothing (a frame a few pixels high).
///
/// The origin truncates toward zero: a negative left edge (a window too
/// narrow for the block) clamps to 0 and the caller's crop then fails or reads what is there.
pub fn title_rect(cards: usize, slot: usize, width: u32, height: u32) -> Option<PixelRect> {
    let rect = title_rect_unchecked_size(cards, slot, width, height)?;
    (!rect.is_empty()).then_some(rect)
}

/// Full title coordinates, including bands truncated to zero size for relay placement.
pub fn title_rect_unchecked_size(
    cards: usize,
    slot: usize,
    width: u32,
    height: u32,
) -> Option<PixelRect> {
    if cards == 0 || cards > MAX_CARDS || slot >= cards {
        return None;
    }
    let h = height as f32;
    let left = card_block_left(cards, width, height);
    let rect = PixelRect {
        x: (left + CARD_PITCH * slot as f32 * h) as u32,
        y: (TITLE_TOP * h) as u32,
        width: (CARD_WIDTH * h) as u32,
        height: (TITLE_HEIGHT * h) as u32,
    };
    Some(rect)
}

/// [`title_rect`] in `interface`: the Full band scaled about the window's centre. Legacy's
/// bands at 2560x1440 are 200x48 px at y=610, its cards on a 202 px pitch (measured).
pub fn title_rect_in(
    interface: Interface,
    cards: usize,
    slot: usize,
    width: u32,
    height: u32,
) -> Option<PixelRect> {
    let scale = interface.ui_scale(height);
    if scale == 1.0 && interface.block_shift() == 0.0 {
        return title_rect(cards, slot, width, height);
    }
    if cards == 0 || cards > MAX_CARDS || slot >= cards {
        return None;
    }
    let h = height as f32;
    let left = card_block_left_in(interface, cards, width, height);
    let centre = h / 2.0;
    let rect = PixelRect {
        x: (left + CARD_PITCH * slot as f32 * h * scale).max(0.0) as u32,
        y: (centre + (TITLE_TOP * h - centre) * scale).max(0.0) as u32,
        width: (CARD_WIDTH * h * scale) as u32,
        height: (TITLE_HEIGHT * h * scale) as u32,
    };
    (rect.width > 0 && rect.height > 0).then_some(rect)
}

/// Every nonempty title band in `interface`, from left to right.
pub fn title_rects_in(
    interface: Interface,
    cards: usize,
    width: u32,
    height: u32,
) -> Vec<PixelRect> {
    (0..cards)
        .map_while(|slot| title_rect_in(interface, cards, slot, width, height))
        .collect()
}

/// Every title band of a screen of `cards` cards, left to right; empty when [`title_rect`] has no
/// answer for slot 0.
#[cfg(test)]
fn title_rects(cards: usize, width: u32, height: u32) -> Vec<PixelRect> {
    (0..cards)
        .map_while(|slot| title_rect(cards, slot, width, height))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u32, y: u32, width: u32, height: u32) -> PixelRect {
        PixelRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn four_cards_sit_on_the_calibrated_pitch_at_1080p() {
        assert_eq!(title_rect(4, 0, 1920, 1080), Some(rect(478, 408, 240, 58)));
        assert_eq!(title_rect(4, 1, 1920, 1080), Some(rect(720, 408, 240, 58)));
        assert_eq!(title_rect(4, 2, 1920, 1080), Some(rect(962, 408, 240, 58)));
        assert_eq!(title_rect(4, 3, 1920, 1080), Some(rect(1204, 408, 240, 58)));
    }

    #[test]
    fn dropping_a_card_pulls_both_edges_in_by_half_a_pitch() {
        // A three-card screen sits 121 px right of the four-card reader's positions.
        assert_eq!(title_rect(3, 0, 1920, 1080), Some(rect(599, 408, 240, 58)));
        assert_eq!(title_rect(3, 2, 1920, 1080), Some(rect(1083, 408, 240, 58)));
        assert_eq!(title_rect(2, 0, 1920, 1080), Some(rect(720, 408, 240, 58)));
        assert_eq!(title_rect(1, 0, 1920, 1080), Some(rect(841, 408, 240, 58)));
    }

    #[test]
    fn a_two_card_block_sits_exactly_over_a_four_card_blocks_middle_two() {
        // The ambiguity the reader's tiebreak exists for.
        assert_eq!(title_rect(2, 0, 1920, 1080), title_rect(4, 1, 1920, 1080));
        assert_eq!(title_rect(2, 1, 1920, 1080), title_rect(4, 2, 1920, 1080));
    }

    #[test]
    fn counts_and_slots_outside_the_screen_have_no_band() {
        assert_eq!(title_rect(0, 0, 1920, 1080), None);
        assert_eq!(title_rect(5, 0, 1920, 1080), None);
        assert_eq!(title_rect(4, 4, 1920, 1080), None);
        assert_eq!(title_rect(2, 2, 1920, 1080), None);
        assert!(title_rects(0, 1920, 1080).is_empty());
        assert!(title_rects(5, 1920, 1080).is_empty());
    }

    #[test]
    fn a_frame_too_small_for_a_band_has_none() {
        assert_eq!(title_rect(4, 0, 30, 10), None);
        assert!(title_rects(4, 30, 10).is_empty());
    }

    #[test]
    fn rectangles_scale_with_height_and_centre_on_the_width() {
        // 16:10 at 1280x800: the same screen scaled by height and letterboxed.
        let slots = title_rects(4, 1280, 800);
        assert_eq!(slots.len(), 4);
        assert_eq!(
            slots.iter().map(|r| (r.y, r.height)).collect::<Vec<_>>(),
            vec![(302, 42); 4]
        );
        let centre = slots[0].x as f32 + 0.5 * (242.0 * 3.0 + 240.0) * 800.0 / 1080.0;
        assert!((centre - 640.0).abs() < 2.0, "block centred on {centre}");
        // The same fractions at another height move every rectangle by the height's ratio.
        let doubled = title_rects(4, 3840, 2160);
        let base = title_rects(4, 1920, 1080);
        for (big, small) in doubled.iter().zip(&base) {
            assert!(big.x.abs_diff(small.x * 2) <= 2, "{big:?} vs {small:?}");
            assert_eq!((big.y, big.width, big.height), (816, 480, 116));
        }
    }

    #[test]
    fn the_block_edges_follow_the_card_count() {
        assert!((card_block_left(4, 1920, 1080) - 478.0).abs() < 0.01);
        assert!((card_block_width(4, 1080) - 966.0).abs() < 0.01);
        assert!((card_block_width(1, 1080) - 240.0).abs() < 0.01);
        assert_eq!(card_block_width(0, 1080), card_block_width(1, 1080));
        assert!((card_block_bottom(1080) - 530.0).abs() < 0.01);
    }

    #[test]
    fn full_is_the_calibration_exactly() {
        for cards in 1..=MAX_CARDS {
            for slot in 0..cards {
                assert_eq!(
                    title_rect_in(Interface::Full, cards, slot, 2560, 1440),
                    title_rect(cards, slot, 2560, 1440)
                );
            }
        }
        assert_eq!(
            card_block_left_in(Interface::Full, 4, 1920, 1080),
            card_block_left(4, 1920, 1080)
        );
        assert_eq!(
            card_block_bottom_in(Interface::Full, 1080),
            card_block_bottom(1080)
        );
    }

    #[test]
    fn legacy_cards_sit_where_the_own_captures_measured_them() {
        let bands = title_rects_in(Interface::Legacy, 4, 2560, 1440);
        assert_eq!(bands.len(), 4);
        for (band, centre) in bands.iter().zip([974.0_f32, 1176.0, 1378.0, 1580.0]) {
            let mid = band.x as f32 + band.width as f32 / 2.0;
            assert!(
                (mid - centre).abs() <= 2.5,
                "band {band:?} centred on {mid}, card on {centre}"
            );
            assert!((199..=201).contains(&band.width), "{band:?}");
            assert_eq!((band.y, band.height), (609, 48));
        }
        // The pitch is Legacy's 202 px; the bar under the titles is below the band.
        assert!(bands[1].x.abs_diff(bands[0].x).abs_diff(202) <= 1);
        assert!(bands[0].y + bands[0].height < 667);
    }

    #[test]
    fn legacy_keeps_its_pixel_size_as_the_window_grows() {
        let small = title_rect_in(Interface::Legacy, 4, 0, 1920, 1080).unwrap();
        let big = title_rect_in(Interface::Legacy, 4, 0, 3840, 2160).unwrap();
        assert!(small.width.abs_diff(big.width) <= 1, "{small:?} {big:?}");
        assert!(small.height.abs_diff(big.height) <= 1);
        // Centred rows: both sit the same distance above their window's centre.
        assert!((540 - small.y as i32).abs_diff(1080 - big.y as i32) <= 1);
    }

    #[test]
    fn the_slider_scales_about_the_windows_centre() {
        let half = Interface::Custom(500);
        let full = title_rect(4, 0, 2560, 1440).unwrap();
        let small = title_rect_in(half, 4, 0, 2560, 1440).unwrap();
        assert_eq!(small.width, full.width / 2);
        // A point at the centre line stays on it: the block's own centre does not move.
        let centre = |r: &PixelRect, block: f32| r.x as f32 + block / 2.0;
        assert!((centre(&small, card_block_width_in(half, 4, 1440)) - 1281.0).abs() < 2.0);
        assert!(title_rect_in(half, 0, 0, 2560, 1440).is_none());
    }

    #[test]
    fn the_title_band_clears_the_wrapped_titles_ascenders_and_the_divider() {
        // y=408..466 at 1080p: above the first line's ascenders of a two-line title and below the
        // block's name row (y=525) and well above its underside.
        let band = title_rect(4, 0, 1920, 1080).unwrap();
        assert_eq!(band.y, 408);
        assert!(band.y + band.height < card_block_bottom(1080) as u32);
    }
}
