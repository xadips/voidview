//! What the overlay draws once the screen has been read.
//!
//! Recognition answers "which slot holds which name"; this module answers "what is that worth".
//! A chip carries a name and a platinum figure and nothing else, so both are joins against data
//! the app already holds: reading the game's own ducat or platinum numerals is a spec non-goal,
//! so they never enter this pipeline. The owned count a player sees is the game's.
//!
//! The types mirror what the overlay's `KioskView` carries (`overlay::view`), so the runtime
//! converts field by field: `col`, `row` and `index` fit `u8`, `total_plat` and `scroll_dy` are
//! integers here. This crate depends on neither the overlay nor the warframe domain: mastery is
//! supplied by the caller as a closure.

use super::ocr::{BasketRow, GridCell};
use crate::image::{ImageError, ImageView, PixelFormat};
use hud_geometry::kiosk::{
    PRICE_CHIP_W_1080, basket_chip_mask, grid_chip_mask, strip_mask_width_1080, total_chip_mask,
};

/// Copies of a part the recipe takes (`uses`) and copies held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KioskMastery {
    pub held: u32,
    pub uses: u32,
}

/// One grid tile's corner chip, kept when its price, its mastery or both resolve. A mastery chip
/// is drawn as a strip that carries the price as well, or a dash when the tile has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellChip {
    pub col: u32,
    pub row: u32,
    pub name: String,
    pub platinum: Option<u32>,
    pub mastery: Option<KioskMastery>,
}

/// Whether the kiosk payload may carry mastery strips. Strips need a live inventory; a saved
/// collection can only say what is mastered, which no strip needs to repeat.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MasteryStatus {
    #[default]
    Off,
    Live,
    Unavailable,
}

/// One basket row's platinum value. The game already draws each row's ducats; this only adds
/// what it does not show. A row the price table cannot price stays listed (the game still
/// drew it, and the overlay decides what a missing price looks like) but contributes nothing
/// to the total.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BasketChip {
    pub index: u32,
    pub name: String,
    pub platinum: Option<u32>,
}

/// One poller epoch's whole overlay payload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KioskView {
    /// Monotonic kiosk-visit identity. The overlay rejects queued scroll verdicts from an
    /// earlier visit after a close/reopen.
    pub session: u64,
    pub epoch: u64,
    pub cells: Vec<CellChip>,
    pub basket: Vec<BasketChip>,
    pub total_plat: u64,
    /// The grid's scroll offset from the calibration rows, in design pixels: the reads were
    /// taken with the label bands shifted by exactly this, so the chips belong this far from
    /// their unscrolled positions. The basket pane never scrolls and needs no offset.
    /// Published in the overlay's design-pixel space (the capture-space measurement is
    /// normalised to design pixels at publication).
    pub scroll_dy: i32,
    /// Whether this payload may carry mastery strips. The overlay draws its note from this,
    /// not from the cells.
    pub mastery_status: MasteryStatus,
}

/// Join recognised slots against the price table and the mastery lookup; a cell survives when
/// either hits. Both are closures so tests and the poller can supply whichever source is live.
pub fn build_view(
    epoch: u64,
    cells: &[GridCell],
    basket: &[BasketRow],
    price: impl Fn(&str) -> Option<u32>,
    mastery: impl Fn(&str) -> Option<KioskMastery>,
    mastery_status: MasteryStatus,
) -> KioskView {
    let cells = cells
        .iter()
        .filter_map(|cell| {
            let platinum = price(&cell.name);
            let cell_mastery = mastery(&cell.name);
            if platinum.is_none() && cell_mastery.is_none() {
                return None;
            }
            Some(CellChip {
                col: cell.col as u32,
                row: cell.row as u32,
                name: cell.name.clone(),
                platinum,
                mastery: cell_mastery,
            })
        })
        .collect();

    // Chips carry the unit price, the number a marketplace listing shows for one copy, so
    // the basket row and the grid tile agree per name, whatever the stack size. Only the
    // total multiplies: that is the one place "what is this basket worth" means the pile.
    let basket_chips: Vec<BasketChip> = basket
        .iter()
        .map(|row| BasketChip {
            index: row.index as u32,
            name: row.name.clone(),
            platinum: price(&row.name),
        })
        .collect();

    let total_plat = basket_chips
        .iter()
        .zip(basket)
        .filter_map(|(chip, row)| {
            chip.platinum
                .map(|unit| u64::from(unit) * u64::from(row.quantity))
        })
        .sum();

    KioskView {
        session: 0,
        epoch,
        scroll_dy: 0,
        cells,
        basket: basket_chips,
        total_plat,
        mastery_status,
    }
}

/// Masks published chips in tightly packed RGBA8 frames before profiling or OCR, since monitor
/// captures can include our overlay. Each box is filled with its border-ring median luma; alpha is
/// preserved, and occluded game pixels were unavailable in the capture anyway. `mask_dy` must
/// include streamed scroll deltas so the masks follow the current chips; strip masks use the wider
/// strip width to prevent self-readback into locator and quantity OCR.
///
/// # Errors
///
/// The buffer must be exactly the size the dimensions describe.
pub fn mask_published_chips(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    view: &KioskView,
    mask_dy: i32,
) -> Result<(), ImageError> {
    ImageView::new(
        width,
        height,
        width as usize * 4,
        PixelFormat::Rgba8,
        pixels,
    )?;
    let mut rects = Vec::with_capacity(view.cells.len() + view.basket.len() + 1);
    for cell in &view.cells {
        // A strip replaces its chip and is wider than it: mask the strip's own width, or
        // the strip's text reads back into the scroll locator and the quantity OCR.
        let chip_w_1080 = cell.mastery.map_or(PRICE_CHIP_W_1080, |mastery| {
            strip_mask_width_1080(mastery.held)
        });
        if let Some(rect) = grid_chip_mask(
            width,
            height,
            cell.col as usize,
            cell.row as usize,
            mask_dy,
            chip_w_1080,
        ) {
            rects.push(rect);
        }
    }
    for row in &view.basket {
        if let Some(rect) = basket_chip_mask(width, height, row.index as usize) {
            rects.push(rect);
        }
    }
    if !view.basket.is_empty() {
        rects.push(total_chip_mask(width, height));
    }
    for rect in rects {
        paint_over(
            pixels,
            width,
            height,
            rect.x,
            rect.y,
            rect.width,
            rect.height,
        );
    }
    Ok(())
}

/// Fill `[x, y, w, h)` with the median luma of its one-pixel border ring, clamped to the
/// image. A degenerate rect or one pasted clean off screen paints nothing.
fn paint_over(pixels: &mut [u8], width: u32, height: u32, x: u32, y: u32, w: u32, h: u32) {
    let (x1, y1) = (x.min(width), y.min(height));
    let (x2, y2) = (
        x.saturating_add(w).min(width),
        y.saturating_add(h).min(height),
    );
    if x2 - x1 < 3 || y2 - y1 < 3 {
        return;
    }
    let at = |px: u32, py: u32| (py as usize * width as usize + px as usize) * 4;
    let mut ring = Vec::new();
    let push = |px: u32, py: u32, ring: &mut Vec<u8>| {
        if px < width && py < height {
            let p = &pixels[at(px, py)..at(px, py) + 3];
            ring.push(crate::image::luma_rec601(p[0], p[1], p[2]));
        }
    };
    for px in x1.saturating_sub(1)..=x2.min(width.saturating_sub(1)) {
        push(px, y1.saturating_sub(1), &mut ring);
        push(px, y2.min(height.saturating_sub(1)), &mut ring);
    }
    for py in y1.saturating_sub(1)..=y2.min(height.saturating_sub(1)) {
        push(x1.saturating_sub(1), py, &mut ring);
        push(x2.min(width.saturating_sub(1)), py, &mut ring);
    }
    if ring.is_empty() {
        return;
    }
    ring.sort_unstable();
    let fill = ring[ring.len() / 2];
    for py in y1..y2 {
        for px in x1..x2 {
            let start = at(px, py);
            pixels[start..start + 3].fill(fill);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(col: usize, row: usize, name: &str) -> GridCell {
        GridCell {
            col,
            row,
            name: name.to_owned(),
            score: 0.9,
        }
    }

    fn basket_row(index: usize, name: &str) -> BasketRow {
        BasketRow {
            index,
            name: name.to_owned(),
            score: 0.9,
            quantity: 1,
        }
    }

    #[test]
    fn priced_cells_become_chips() {
        let cells = [
            cell(0, 0, "Tiberon Prime Barrel"),
            cell(1, 0, "Atlas Prime Chassis Blueprint"),
        ];
        let view = build_view(
            3,
            &cells,
            &[],
            |name| (name == "Tiberon Prime Barrel").then_some(12),
            |_| None,
            MasteryStatus::Off,
        );
        assert_eq!(view.cells.len(), 1);
        assert_eq!(view.cells[0].platinum, Some(12));
    }

    #[test]
    fn basket_rows_carry_platinum_and_the_total_sums_only_priced_rows() {
        let basket = [
            basket_row(0, "Afentis Prime Blade"),
            basket_row(1, "Fulmin Prime Receiver"),
        ];
        let view = build_view(
            1,
            &[],
            &basket,
            |name| match name {
                "Afentis Prime Blade" => Some(6),
                "Fulmin Prime Receiver" => Some(20),
                _ => None,
            },
            |_| None,
            MasteryStatus::Off,
        );
        assert_eq!(view.basket.len(), 2);
        assert_eq!(view.basket[0].platinum, Some(6));
        assert_eq!(view.basket[1].platinum, Some(20));
        assert_eq!(view.total_plat, 26);
    }

    #[test]
    fn basket_rows_show_the_unit_price_and_the_total_sums_copies() {
        let basket = [BasketRow {
            quantity: 2,
            ..basket_row(0, "Kompressa Prime Barrel")
        }];
        let view = build_view(
            1,
            &[],
            &basket,
            |name| (name == "Kompressa Prime Barrel").then_some(7),
            |_| None,
            MasteryStatus::Off,
        );

        assert_eq!(view.basket[0].platinum, Some(7));
        assert_eq!(view.total_plat, 14);
    }

    #[test]
    fn a_single_basket_row_keeps_unit_price() {
        let basket = [basket_row(0, "Kompressa Prime Barrel")];
        let view = build_view(
            1,
            &[],
            &basket,
            |name| (name == "Kompressa Prime Barrel").then_some(7),
            |_| None,
            MasteryStatus::Off,
        );

        assert_eq!(view.basket[0].platinum, Some(7));
        assert_eq!(view.total_plat, 7);
    }

    #[test]
    fn the_same_name_prices_identically_on_the_card_and_in_the_basket() {
        let cells = [cell(0, 0, "Kompressa Prime Barrel")];
        let mut stacked = basket_row(0, "Kompressa Prime Barrel");
        stacked.quantity = 3;
        let view = build_view(
            0,
            &cells,
            &[stacked],
            |name| match name {
                "Kompressa Prime Barrel" => Some(18),
                _ => None,
            },
            |_| None,
            MasteryStatus::Off,
        );
        assert_eq!(view.cells[0].platinum, Some(18));
        assert_eq!(
            view.basket[0].platinum,
            Some(18),
            "the basket shows the unit price"
        );
        assert_eq!(view.total_plat, 54, "only the total multiplies copies");
    }

    #[test]
    fn the_epoch_passes_through_for_the_overlay_transform_reset() {
        let view = build_view(42, &[], &[], |_| None, |_| None, MasteryStatus::Off);
        assert_eq!(view.epoch, 42);
        assert_eq!(view.total_plat, 0);
    }

    #[test]
    fn a_cell_with_mastery_but_no_price_still_becomes_a_chip() {
        let cells = [cell(0, 0, "Guandao Prime Blade")];
        let view = build_view(
            7,
            &cells,
            &[],
            |_| None,
            |_| Some(KioskMastery { held: 1, uses: 2 }),
            MasteryStatus::Live,
        );
        let chip = &view.cells[0];
        assert_eq!(
            (chip.platinum, chip.mastery),
            (None, Some(KioskMastery { held: 1, uses: 2 }))
        );
        assert_eq!(view.mastery_status, MasteryStatus::Live);
    }

    #[test]
    fn a_cell_with_neither_price_nor_mastery_is_still_dropped() {
        let cells = [cell(0, 0, "Forma Blueprint")];
        let view = build_view(7, &cells, &[], |_| None, |_| None, MasteryStatus::Live);
        assert!(view.cells.is_empty());
    }

    // Masking.

    fn flat(width: u32, height: u32, grey: u8) -> Vec<u8> {
        [grey, grey, grey, 255].repeat(width as usize * height as usize)
    }

    fn pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let at = (y as usize * width as usize + x as usize) * 4;
        pixels[at..at + 4].try_into().unwrap()
    }

    fn chip_view() -> KioskView {
        KioskView {
            cells: vec![CellChip {
                col: 0,
                row: 0,
                name: String::from("Tiberon Prime Barrel"),
                platinum: Some(12),
                mastery: None,
            }],
            basket: vec![BasketChip {
                index: 1,
                name: String::from("Fulmin Prime Receiver"),
                platinum: None,
            }],
            total_plat: 0,
            ..KioskView::default()
        }
    }

    #[test]
    fn a_published_chip_is_filled_with_the_median_of_its_border_ring() {
        let (width, height) = (1920, 1080);
        let mut pixels = flat(width, height, 40);
        // Text-bright pixels inside the chip's box, over the label background of 40.
        let crate::PixelRect {
            x,
            y,
            width: w,
            height: h,
        } = grid_chip_mask(width, height, 0, 0, 0, PRICE_CHIP_W_1080).expect("a visible tile");
        for py in y + 4..y + h - 4 {
            for px in x + 4..x + w - 4 {
                let at = (py as usize * width as usize + px as usize) * 4;
                pixels[at..at + 4].copy_from_slice(&[250, 250, 250, 255]);
            }
        }
        mask_published_chips(&mut pixels, width, height, &chip_view(), 0).unwrap();
        assert_eq!(
            pixel(&pixels, width, x + w / 2, y + h / 2),
            [40, 40, 40, 255]
        );
        // The basket row's chip box is on the same background, so it is filled likewise.
        let crate::PixelRect {
            x: bx,
            y: by,
            width: bw,
            height: bh,
        } = basket_chip_mask(width, height, 1).unwrap();
        assert_eq!(
            pixel(&pixels, width, bx + bw / 2, by + bh / 2),
            [40, 40, 40, 255]
        );
    }

    #[test]
    fn masking_changes_nothing_without_published_chips() {
        let (width, height) = (640, 360);
        let mut pixels = flat(width, height, 90);
        pixels[400] = 7;
        let before = pixels.clone();
        mask_published_chips(&mut pixels, width, height, &KioskView::default(), 0).unwrap();
        assert_eq!(pixels, before);
    }

    #[test]
    fn a_masked_box_follows_the_published_scroll() {
        let (width, height) = (1920, 1080);
        let bright = |dy: i32| {
            let mut pixels = flat(width, height, 40);
            let crate::PixelRect {
                x,
                y,
                width: w,
                height: h,
            } = grid_chip_mask(width, height, 2, 1, dy, PRICE_CHIP_W_1080).unwrap();
            for py in y + 4..y + h - 4 {
                for px in x + 4..x + w - 4 {
                    let at = (py as usize * width as usize + px as usize) * 4;
                    pixels[at..at + 3].fill(255);
                }
            }
            (pixels, (x, y, w, h))
        };
        let view = KioskView {
            cells: vec![CellChip {
                col: 2,
                row: 1,
                name: String::from("Atlas Prime Chassis Blueprint"),
                platinum: Some(3),
                mastery: None,
            }],
            ..KioskView::default()
        };
        let (mut pixels, (x, y, w, h)) = bright(60);
        mask_published_chips(&mut pixels, width, height, &view, 60).unwrap();
        assert_eq!(pixel(&pixels, width, x + w / 2, y + h / 2)[0], 40);
        // The same pixels masked at the wrong phase stay bright: the mask is where the chip is.
        let (mut pixels, (x, y, w, h)) = bright(60);
        mask_published_chips(&mut pixels, width, height, &view, 0).unwrap();
        assert_eq!(pixel(&pixels, width, x + w / 2, y + h / 2)[0], 255);
    }

    #[test]
    fn an_empty_or_mis_sized_buffer_is_refused_not_painted() {
        let view = chip_view();
        assert_eq!(
            mask_published_chips(&mut [], 0, 0, &view, 0),
            Err(ImageError::Empty)
        );
        let mut short = vec![0_u8; 10];
        assert!(matches!(
            mask_published_chips(&mut short, 1920, 1080, &view, 0),
            Err(ImageError::BufferTooShort { .. })
        ));
    }

    #[test]
    fn a_degenerate_box_paints_nothing() {
        let mut pixels = flat(8, 8, 10);
        let before = pixels.clone();
        paint_over(&mut pixels, 8, 8, 2, 2, 2, 2);
        paint_over(&mut pixels, 8, 8, 100, 100, 50, 50);
        assert_eq!(pixels, before);
    }
}
