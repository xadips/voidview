//! Warframe's interface modes (Options > Interface) and how to tell which one a screen uses.
//!
//! The game draws its menus in one of three ways: **Full** (the calibration: the HUD scales with
//! the window height), **Legacy** (a fixed pixel size, whatever the window), and **Custom** (the
//! size slider, 50 % to 100 % of Full). The reward screen scales about the window's centre, so one
//! factor, [`Interface::ui_scale`], places it; the kiosk's Legacy layout is a different screen,
//! not a scaled one (see [`crate::kiosk::geometry::Layout`]).
//!
//! [`Interface::from_ee_cfg`] reads `Flash.FlashDrawScaleMode` and `Flash.FlashDrawScale` from `EE.cfg`.
//! When the setting is unavailable, [`search_reward`] estimates the scale from the thin bar
//! below each reward card title.

use crate::image::{ImageView, PixelFormat};
use crate::reward::geometry::{CARD_PITCH, CARD_WIDTH, MAX_CARDS, card_block_left_in};

pub use hud_geometry::interface::{Interface, LEGACY_BLOCK_SHIFT_PX, LEGACY_SCALE_TIMES_HEIGHT};

const CUSTOM_MIN: u16 = 500;
const CUSTOM_MAX: u16 = 1000;

/// Colour distance from the rows above and below at which a column crosses a thin bar.
const BAR_CONTRAST: f32 = 24.0;
/// Share of an interior's columns that must cross the bar for the bar to be there.
const BAR_PRESENT: f32 = 0.7;
/// The bar's centre, as a fraction of the window height at Full (design y 478 of 1080, measured
/// on 2560x1440 captures: rows 635 to 639).
const BAR_Y: f32 = 478.0 / 1080.0;
/// How far the search looks above and below the predicted bar row.
const BAR_ROW_SLACK: i32 = 2;
/// Scales tried, in permille: the slider's range in steps of 5.
const SEARCH_STEP: usize = 5;

/// Find the interface a reward screen is drawn in from the thin bar under each card's title.
///
/// Every scale is tried with every card count, widest first: the scale is right when the bar
/// runs through the middle of each of the count's cards and reaches the block's outer edges, and
/// better the less of it there is just beyond them. Returns the interface and the card count it found, or `None` when the
/// frame holds no row of card bars. The scale is good to a few percent (a plateau of scales
/// passes; Full and Legacy are preferred when they are on it). Cost: a few thousand pixel reads.
pub fn search_reward(frame: &ImageView<'_>) -> Option<(Interface, usize)> {
    let (width, height) = (frame.width(), frame.height());
    if width < 64 || height < 64 || frame.format() == PixelFormat::Gray8 {
        return None;
    }
    let mut tried: Vec<(Interface, f32)> = (usize::from(CUSTOM_MIN)..=usize::from(CUSTOM_MAX))
        .step_by(SEARCH_STEP)
        .map(|permille| {
            let scale = permille as f32 / 1000.0;
            (Interface::custom(scale).unwrap_or_default(), scale)
        })
        .collect();
    // Legacy at its own scale, not at the nearest step.
    tried.push((Interface::Legacy, Interface::Legacy.ui_scale(height)));
    for cards in (1..=MAX_CARDS).rev() {
        let passing: Vec<(f32, Interface)> = tried
            .iter()
            .filter_map(|&(interface, scale)| {
                bar_score(frame, interface, scale, cards).map(|score| (score, interface))
            })
            .collect();
        // The widest count that passes at any scale is the screen: a four-card screen passes a
        // narrower count only where the outer slots would have to be empty, which they are not.
        let Some(top) = passing.iter().map(|p| p.0).max_by(f32::total_cmp) else {
            continue;
        };
        let near_top: Vec<Interface> = passing
            .iter()
            .filter(|p| p.0 >= top - 0.1)
            .map(|p| p.1)
            .collect();
        let pick = [Interface::Legacy, Interface::Full]
            .into_iter()
            .find(|exact| near_top.contains(exact))
            .unwrap_or(near_top[near_top.len() / 2]);
        return Some((pick, cards));
    }
    None
}

/// How well a bar fits `cards` cards at `scale` (`None` below the thresholds), by the bar's share
/// at the cards' middle and outer edges less its share just outside the block.
fn bar_score(frame: &ImageView<'_>, interface: Interface, scale: f32, cards: usize) -> Option<f32> {
    let (width, height) = (frame.width(), frame.height());
    let h = height as f32;
    let card_w = CARD_WIDTH * h * scale;
    let pitch = CARD_PITCH * h * scale;
    let first = card_block_left_in(interface, cards, width, height);
    let left_edge = first;
    let right_edge = first + pitch * (cards - 1) as f32 + card_w;
    let centre = h / 2.0;
    let row = (centre + (BAR_Y * h - centre) * scale).round() as i32;
    let reach = ((h / 1080.0 * scale * 5.0).ceil() as i32).max(3);
    let mut best: Option<f32> = None;
    for dy in -BAR_ROW_SLACK..=BAR_ROW_SLACK {
        let row = row + dy;
        if row - reach - 1 < 0 || row + reach + 1 >= height as i32 {
            continue;
        }
        let share = |left: f32, right: f32| bar_share(frame, row, reach, left, right);
        let inside = (0..cards)
            .map(|card| {
                let left = first + pitch * card as f32;
                share(left + card_w * 0.12, left + card_w * 0.88)
            })
            .fold(1.0_f32, f32::min);
        // The bar reaches the block's outer edges and stops there.
        let at_edges = share(left_edge + card_w * 0.04, left_edge + card_w * 0.2)
            .min(share(right_edge - card_w * 0.2, right_edge - card_w * 0.04));
        if inside < BAR_PRESENT || at_edges < BAR_PRESENT {
            continue;
        }
        let beyond = |from: f32, to: f32| {
            if from < 0.0 || to > width as f32 {
                0.0
            } else {
                share(from, to)
            }
        };
        let outside = beyond(left_edge - card_w * 0.3, left_edge - card_w * 0.05).max(beyond(
            right_edge + card_w * 0.05,
            right_edge + card_w * 0.3,
        ));
        // Soft: a busy backdrop draws thin lines of its own just beyond the block, but a scale
        // that is too small sees the real bar there and one that is too large loses the edges.
        let score = inside + at_edges - outside;
        if best.is_none_or(|b| score > b) {
            best = Some(score);
        }
    }
    best
}

/// The share of columns in `[left, right)` where `row` (give or take a row) stands out from the
/// rows `reach` above and below it: a thin bar crosses them, an edge or a field does not.
fn bar_share(frame: &ImageView<'_>, row: i32, reach: i32, left: f32, right: f32) -> f32 {
    let from = left.max(0.0).round() as usize;
    let to = (right.min(frame.width() as f32).round() as usize).min(frame.width() as usize);
    if to <= from {
        return 0.0;
    }
    let bpp = frame.format().bytes_per_pixel();
    let rgb = |y: i32, x: usize| -> [f32; 3] {
        let px = &frame.row(y as u32)[x * bpp..];
        if bpp == 1 {
            [f32::from(px[0]); 3]
        } else {
            [f32::from(px[0]), f32::from(px[1]), f32::from(px[2])]
        }
    };
    let distance = |a: [f32; 3], b: [f32; 3]| {
        ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
    };
    let mut crossing = 0u32;
    let mut sampled = 0u32;
    for x in (from..to).step_by(2) {
        sampled += 1;
        // A bar shades along its length and its row is only known to a pixel or two.
        let crosses = (-1..=1).any(|dy| {
            let here = rgb(row + dy, x);
            distance(here, rgb(row + dy - reach, x)) > BAR_CONTRAST
                && distance(here, rgb(row + dy + reach, x)) > BAR_CONTRAST
        });
        if crosses {
            crossing += 1;
        }
    }
    crossing as f32 / sampled.max(1) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::{ImageView, PixelFormat};
    use crate::reward::geometry::card_block_left;

    #[test]
    fn full_is_one_and_legacy_falls_with_the_window() {
        assert_eq!(Interface::Full.ui_scale(1080), 1.0);
        assert_eq!(Interface::Full.ui_scale(2160), 1.0);
        // 0.626 at 1440p (the measured pitch 202 over Full's 322.7), 0.31 at 2880p.
        assert!((Interface::Legacy.ui_scale(1440) - 0.6257).abs() < 1e-3);
        assert!((Interface::Legacy.ui_scale(2880) - 0.3128).abs() < 1e-3);
        assert!((Interface::Legacy.ui_scale(1080) - 0.8343).abs() < 1e-3);
        assert_eq!(Interface::Custom(750).ui_scale(1440), 0.75);
        assert_eq!(Interface::Legacy.percent(1440), 63);
    }

    #[test]
    fn the_slider_is_fifty_to_a_hundred_percent() {
        assert_eq!(Interface::custom(0.75), Some(Interface::Custom(750)));
        assert_eq!(Interface::custom(0.5), Some(Interface::Custom(500)));
        assert_eq!(Interface::custom(1.0), Some(Interface::Full));
        assert_eq!(Interface::custom(0.49), None);
        assert_eq!(Interface::custom(1.2), None);
        assert_eq!(Interface::custom(f32::NAN), None);
    }

    /// A scrubbed `EE.cfg`: the layout is the game's (`Key=Value` lines, `Graphics.*` among them),
    /// the values are invented.
    const EE_CFG: &str = "+nowarning\n+version=5\n\n[LotusWindows_KeyBindings,/Lotus/Types/Input/KeyBindings]\nMOVE_X={\n    {\n        key=EN_D\n        scale=1\n    }\n}\nStats.Visible=1\nGraphics.FullScreenSizeX=2560\nGraphics.FullScreenSizeY=1440\nGraphics.WindowMode=MODE_BORDERLESS\n";

    #[test]
    fn ee_cfg_without_the_keys_says_nothing() {
        assert_eq!(Interface::from_ee_cfg(EE_CFG), None);
        assert_eq!(Interface::from_ee_cfg(""), None);
    }

    #[test]
    fn ee_cfg_names_legacy_and_the_slider() {
        let legacy = format!("{EE_CFG}Flash.FlashDrawScaleMode=DSM_MATCH_SCREEN\n");
        assert_eq!(Interface::from_ee_cfg(&legacy), Some(Interface::Legacy));
        let custom =
            format!("{EE_CFG}Flash.FlashDrawScale=0.75\nFlash.FlashDrawScaleMode=DSM_CUSTOM\n");
        assert_eq!(
            Interface::from_ee_cfg(&custom),
            Some(Interface::Custom(750))
        );
        let spaced = "Flash.FlashDrawScaleMode = MSM_CUSTOM\r\nFlash.FlashDrawScale = 0.6\r\n";
        assert_eq!(Interface::from_ee_cfg(spaced), Some(Interface::Custom(600)));
    }

    #[test]
    fn ee_cfg_ignores_a_scale_outside_custom_mode_and_bad_values() {
        // The game ignores the stored scale unless the mode is custom.
        let stale = format!(
            "{EE_CFG}Flash.FlashDrawScale=0.75\nFlash.FlashDrawScaleMode=DSM_MATCH_SCREEN\n"
        );
        assert_eq!(Interface::from_ee_cfg(&stale), Some(Interface::Legacy));
        let no_mode = format!("{EE_CFG}Flash.FlashDrawScale=0.75\n");
        assert_eq!(Interface::from_ee_cfg(&no_mode), None);
        let out_of_range =
            format!("{EE_CFG}Flash.FlashDrawScaleMode=DSM_CUSTOM\nFlash.FlashDrawScale=2.5\n");
        assert_eq!(Interface::from_ee_cfg(&out_of_range), None);
        let garbage =
            format!("{EE_CFG}Flash.FlashDrawScaleMode=DSM_CUSTOM\nFlash.FlashDrawScale=wide\n");
        assert_eq!(Interface::from_ee_cfg(&garbage), None);
        let unknown = format!("{EE_CFG}Flash.FlashDrawScaleMode=DSM_SOMETHING_NEW\n");
        assert_eq!(Interface::from_ee_cfg(&unknown), None);
    }

    #[test]
    fn ee_cfg_takes_the_last_occurrence_of_a_key() {
        let twice = "Flash.FlashDrawScaleMode=DSM_CUSTOM\nFlash.FlashDrawScale=0.9\nFlash.FlashDrawScale=0.55\n";
        assert_eq!(Interface::from_ee_cfg(twice), Some(Interface::Custom(550)));
    }

    /// A reward screen with `cards` cards drawn at `interface`: noisy dark backdrop, a dark panel
    /// per card and the thin bar under each title, the way the bar search sees the real one.
    fn synthetic(width: u32, height: u32, interface: Interface, cards: usize) -> Vec<u8> {
        gray_to_rgb(&synthetic_gray(width, height, interface, cards))
    }

    fn gray_to_rgb(gray: &[u8]) -> Vec<u8> {
        gray.iter().flat_map(|&g| [g, g, g]).collect()
    }

    fn synthetic_gray(width: u32, height: u32, interface: Interface, cards: usize) -> Vec<u8> {
        let (w, h) = (width as usize, height as usize);
        let mut seed = 7_u32;
        let mut gray = vec![0_u8; w * h];
        for px in &mut gray {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *px = 14 + ((seed >> 16) % 9) as u8;
        }
        let scale = interface.ui_scale(height);
        let hf = height as f32;
        let left = card_block_left(cards, width, height);
        let centre = width as f32 / 2.0;
        let first = centre + interface.block_shift() + (left - centre) * scale;
        let row = (hf / 2.0 + (BAR_Y * hf - hf / 2.0) * scale).round() as usize;
        let thick = ((hf / 1080.0 * scale * 3.0).round() as usize).max(2);
        for card in 0..cards {
            let x0 = (first + CARD_PITCH * hf * scale * card as f32).round() as usize;
            let x1 = x0 + (CARD_WIDTH * hf * scale).round() as usize - 2;
            for y in row..row + thick {
                for x in x0..x1.min(w) {
                    gray[y * w + x] = 150;
                }
            }
        }
        gray
    }

    fn found(
        width: u32,
        height: u32,
        interface: Interface,
        cards: usize,
    ) -> Option<(Interface, usize)> {
        let rgb = synthetic(width, height, interface, cards);
        let view =
            ImageView::new(width, height, width as usize * 3, PixelFormat::Rgb8, &rgb).unwrap();
        search_reward(&view)
    }

    #[test]
    fn the_bar_search_finds_full_and_legacy_at_the_measured_sizes() {
        for cards in 1..=MAX_CARDS {
            assert_eq!(
                found(2560, 1440, Interface::Full, cards),
                Some((Interface::Full, cards))
            );
            assert_eq!(
                found(2560, 1440, Interface::Legacy, cards),
                Some((Interface::Legacy, cards))
            );
            assert_eq!(
                found(1920, 1080, Interface::Legacy, cards),
                Some((Interface::Legacy, cards))
            );
        }
    }

    #[test]
    fn the_bar_search_finds_the_slider_to_within_a_step() {
        for permille in [550_u16, 700, 850] {
            let found = found(2560, 1440, Interface::Custom(permille), 4).expect("a screen");
            assert_eq!(found.1, 4);
            let Interface::Custom(got) = found.0 else {
                panic!("{:?}", found.0);
            };
            assert!(got.abs_diff(permille) <= 10, "{got} for {permille}");
        }
    }

    #[test]
    fn the_bar_search_finds_nothing_on_a_frame_without_card_bars() {
        let noise = synthetic(2560, 1440, Interface::Full, 0);
        let view = ImageView::new(2560, 1440, 2560 * 3, PixelFormat::Rgb8, &noise).unwrap();
        assert_eq!(search_reward(&view), None);
        let flat = vec![30_u8; 1920 * 1080 * 3];
        let view = ImageView::new(1920, 1080, 1920 * 3, PixelFormat::Rgb8, &flat).unwrap();
        assert_eq!(search_reward(&view), None);
    }
}
