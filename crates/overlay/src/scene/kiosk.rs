//! The kiosk chips: price and mastery chips on the ducat kiosk's tiles and basket.
//!
//! With calibrated anchors from `hud_geometry::kiosk`: grid chips hang from the top-right corner of their tile by their
//! right edge, basket and total chips right-align on their pair edge with the digits' baseline on
//! the game's. Reflowed tiles use the same capture coordinates as OCR, mapped to the
//! game rectangle (not the monitor). The grid rides the scroll offset inside the pane's clip,
//! the basket does not move, and the whole overlay fades with `opacity`.

use capture::BufferSize;
use hud_geometry::kiosk::{
    BADGE_CLEARANCE_1080, BADGE_CLEARANCE_TWO_DIGITS_1080, basket_row_pair, grid_strip,
    tile_anchor, total_row_pair,
};

use crate::draw::{DrawList, DrawOp, Icon, Stroke};
use crate::icon;
use crate::layout::{HAlign, HudFrame, VAlign, anchor_rect, snap_rect};
use crate::scene::theme::{CHIP_FRAME, CHIP_INK, CHIP_PLATE, CHIP_SHADOW, PLATINUM_DIM};
use crate::scene::{Scene, wrap_opacity};
use crate::text::{FontRole, TextMeasure, TextRun, TextStyle, Weight, place_text};
use crate::units::{PxPoint, PxRect, PxSize};
use crate::view::{KioskCell, KioskMastery, KioskMasteryStatus, KioskView};

use hud_geometry::kiosk::chip::{
    CHIP_MARK, CHIP_TEXT, FACT_SIZE, FRACTION_SIZE, GAP, PAD_X, PAD_Y, PAIR_DESCENT, PAIR_TEXT,
    RADIUS, ROW_MARK, STRIP_GAP, STRIP_MARK, TILE_W, TOTAL_MARK,
};

/// Where the no-live-inventory note sits, in absolute design pixels (`NOTE_LEFT`, `NOTE_TOP`).
const NOTE_LEFT: f64 = 150.0;
const NOTE_TOP: f64 = 154.0;
const NOTE_SIZE: f64 = 10.0;
/// The total sums recognized basket rows, which may omit unreadable or off-screen items.
const TOTAL_SCOPE: &str = "MATCHED";
/// Keep the total within its 140-design-pixel recognition mask, including snap rounding.
const TOTAL_MAX_WIDTH: f64 = 134.0;
/// The chip text's drop shadow offset.
const SHADOW_DY: f64 = 1.0;

/// What changes from frame to frame: the grid's scroll offset (the view's `scroll_dy` plus the
/// deltas riding it, interpolated by [`crate::anim::KioskMotion`]) and the overlay's opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KioskFrame {
    /// Design pixels the grid sits below its calibrated position.
    pub scroll_dy: f32,
    /// 0 (hidden) to 1.
    pub opacity: f32,
}

impl KioskFrame {
    /// The view as published: its settled offset, fully visible.
    pub fn settled(view: &KioskView) -> Self {
        Self {
            scroll_dy: view.scroll_dy,
            opacity: 1.0,
        }
    }
}

/// Lays out the kiosk chips for `view` on a surface of `size` buffer pixels.
pub fn kiosk_scene<M: TextMeasure + ?Sized>(
    size: BufferSize,
    hud: &HudFrame,
    view: &KioskView,
    frame: KioskFrame,
    measure: &mut M,
) -> DrawList {
    let window = *hud;
    let fitted = view.grid.map(|grid| {
        let (w, h) = grid.size();
        let canvas = hud_geometry::kiosk::canvas_height(w, h);
        let sy = window.size.height / h as f32;
        HudFrame::new(
            PxPoint::new(
                window.origin.x,
                window.origin.y + ((h - canvas) / 2) as f32 * sy,
            ),
            PxSize::new(window.size.width, canvas as f32 * sy),
        )
    });
    let mut s = Scene::new(size, fitted.unwrap_or(window), measure);
    grid_chips(&mut s, window, view, frame);
    fixed_chips(&mut s, view);
    wrap_opacity(s.list, frame.opacity)
}

fn grid_chips<M: TextMeasure + ?Sized>(
    s: &mut Scene<'_, M>,
    window: HudFrame,
    view: &KioskView,
    frame: KioskFrame,
) {
    let hud = s.hud;
    let dy = if frame.scroll_dy.is_finite() {
        f64::from(frame.scroll_dy)
    } else {
        0.0
    };
    let hud_geometry::Rect {
        y: pane_y,
        height: pane_h,
        ..
    } = grid_strip(1920, 1080);
    let (pane_top, pane_bottom) = (f64::from(pane_y), f64::from(pane_y + pane_h));
    let live = view.mastery == KioskMasteryStatus::Live;

    // The grid: chips ride the scroll inside the pane's own clip.
    let clip = if let Some(grid) = view.grid {
        let bounds = grid.bounds();
        let (w, h) = grid.size();
        let sx = window.size.width / w as f32;
        let sy = window.size.height / h as f32;
        PxRect::new(
            window.origin.x + bounds.x as f32 * sx,
            window.origin.y + bounds.y as f32 * sy,
            bounds.width as f32 * sx,
            bounds.height as f32 * sy,
        )
    } else {
        PxRect::new(
            hud.origin.x,
            hud.y(pane_top),
            hud.size.width,
            hud.y(pane_bottom) - hud.y(pane_top),
        )
    };
    s.list.push(DrawOp::PushLayer {
        clip: Some(clip),
        opacity: 1.0,
    });
    for cell in &view.cells {
        let (col, row) = (usize::from(cell.col), usize::from(cell.row));
        let (at, tile_width) = if let Some(grid) = view.grid {
            let Some(tile) = grid.tile(col, row) else {
                continue;
            };
            let (w, h) = grid.size();
            let sx = window.size.width / w as f32;
            (
                PxPoint::new(
                    window.origin.x + (tile.x + tile.width - 1) as f32 * sx,
                    window.origin.y + tile.y as f32 * window.size.height / h as f32 + hud.len(dy),
                ),
                tile.width as f32 * sx,
            )
        } else {
            let Some((x, y)) = tile_anchor(1920, 1080, col, row) else {
                continue;
            };
            let top = f64::from(y) + dy;
            if top > pane_bottom || top + 40.0 < pane_top {
                continue;
            }
            (
                PxPoint::new(hud.x_from_centre(f64::from(x)), hud.y(top)),
                s.len(TILE_W),
            )
        };
        match (&cell.mastery, live) {
            (Some(m), true) => mastery_strip(s, at, tile_width, cell, *m),
            _ => {
                if let Some(p) = cell.platinum {
                    price_chip(s, at, &p.to_string());
                }
            }
        }
    }
    s.list.push(DrawOp::PopLayer);
}

/// The note and the basket use the fitted HUD and do not scroll.
fn fixed_chips<M: TextMeasure + ?Sized>(s: &mut Scene<'_, M>, view: &KioskView) {
    let hud = s.hud;
    if view.mastery == KioskMasteryStatus::Unavailable {
        let text = "MASTERY: NO LIVE INVENTORY";
        let style = s.style(FontRole::Ui, Weight::Bold, NOTE_SIZE, CHIP_INK, 0.0);
        let anchor = PxPoint::new(
            hud.x_from_left(NOTE_LEFT),
            hud.y(NOTE_TOP) + s.len(NOTE_SIZE / 2.0),
        );
        let metrics = s.measure(text, &style);
        let (pad_x, pad_y) = (s.len(PAD_X), s.len(PAD_Y));
        chip_plate(
            s,
            PxRect::new(
                anchor.x - pad_x,
                anchor.y - metrics.height() / 2.0 - pad_y,
                metrics.advance + 2.0 * pad_x,
                metrics.height() + 2.0 * pad_y,
            ),
        );
        shadowed_text(s, text, &style, anchor, HAlign::Start, VAlign::Centre);
    }
    for chip in &view.basket {
        let Some((right, baseline)) = basket_row_pair(1920, 1080, usize::from(chip.index)) else {
            continue;
        };
        let text = chip
            .platinum
            .map_or_else(|| "—".to_owned(), |p| p.to_string());
        pair_chip(
            s,
            hud.x_from_centre(f64::from(right)),
            hud.y(f64::from(baseline)),
            &text,
            ROW_MARK,
            None,
        );
    }
    if !view.basket.is_empty() {
        let (right, baseline) = total_row_pair(1920, 1080);
        pair_chip(
            s,
            hud.x_from_centre(f64::from(right)),
            hud.y(f64::from(baseline)),
            &view
                .total_platinum
                .map_or_else(|| "—".to_owned(), |total| total.to_string()),
            TOTAL_MARK,
            Some(TOTAL_SCOPE),
        );
    }
}

/// The chips' text over its 1 px shadow.
fn shadowed_text<M: TextMeasure + ?Sized>(
    s: &mut Scene<'_, M>,
    text: &str,
    style: &TextStyle,
    anchor: PxPoint,
    h: HAlign,
    v: VAlign,
) -> TextRun {
    let run = place_text(&mut *s.measure, text, style, anchor, h, v);
    let dy = s.hairline(SHADOW_DY);
    let mut shadow = run.clone();
    shadow.style.color = CHIP_SHADOW;
    shadow.origin.y += dy;
    s.list.push(DrawOp::Text(shadow));
    s.list.push(DrawOp::Text(run.clone()));
    run
}

/// The glass plate: a rounded fill and its inset frame. Returns the snapped rectangle.
fn chip_plate<M: TextMeasure + ?Sized>(s: &mut Scene<'_, M>, rect: PxRect) -> PxRect {
    let rect = snap_rect(rect);
    let radius = s.len(RADIUS);
    let t = s.hairline(1.0);
    s.list.push(DrawOp::Rect {
        rect,
        radius,
        fill: Some(CHIP_PLATE),
        stroke: None,
    });
    s.list.push(DrawOp::Rect {
        rect: rect.inflate(-t / 2.0),
        radius: (radius - t / 2.0).max(0.0),
        fill: None,
        stroke: Some(Stroke {
            color: CHIP_FRAME,
            width: t,
        }),
    });
    rect
}

/// A grid chip: `[platinum mark][price]` hanging from `at`, the tile's top-right corner.
fn price_chip<M: TextMeasure + ?Sized>(s: &mut Scene<'_, M>, at: PxPoint, text: &str) {
    let style = s.style(FontRole::Figure, Weight::Regular, CHIP_TEXT, CHIP_INK, 0.0);
    let adv = s.measure(text, &style).advance;
    let mark_h = s.len(CHIP_MARK);
    let mark_w = mark_h * icon::aspect(&Icon::Platinum);
    let (pad_x, gap) = (s.len(PAD_X), s.len(GAP));
    let size = PxSize::new(
        2.0 * pad_x + mark_w + gap + adv,
        s.len(CHIP_TEXT + 2.0 * PAD_Y),
    );
    let plate = chip_plate(s, anchor_rect(size, at, HAlign::End, VAlign::Top));
    let mid = plate.y + plate.height / 2.0;
    let mark = anchor_rect(
        PxSize::new(mark_w, mark_h),
        PxPoint::new(plate.x + pad_x, mid),
        HAlign::Start,
        VAlign::Centre,
    );
    s.list.push(DrawOp::Icon {
        icon: Icon::Platinum,
        rect: snap_rect(mark),
        color: CHIP_INK,
    });
    shadowed_text(
        s,
        text,
        &style,
        PxPoint::new(plate.x + pad_x + mark_w + gap, mid),
        HAlign::Start,
        VAlign::Centre,
    );
}

/// A basket or total chip: `[mark][digits]` right-aligned on `right`, the digits' baseline on
/// `baseline`, the plate reaching its descent below it.
fn pair_chip<M: TextMeasure + ?Sized>(
    s: &mut Scene<'_, M>,
    right: f32,
    baseline: f32,
    text: &str,
    mark: f64,
    label: Option<&str>,
) {
    let mut style = s.style(FontRole::Figure, Weight::Bold, PAIR_TEXT, CHIP_INK, 0.0);
    let mut label_style = s.style(FontRole::Ui, Weight::Bold, FACT_SIZE, CHIP_INK, 0.0);
    let mut adv = s.measure(text, &style).advance;
    let mut mark_h = s.len(mark);
    let mut mark_w = mark_h * icon::aspect(&Icon::Platinum);
    let (mut pad_x, mut gap) = (s.len(PAD_X), s.len(GAP));
    let mut label_width = label.map_or(0.0, |label| s.measure(label, &label_style).advance + gap);
    if label.is_some() {
        let width = 2.0 * pad_x + label_width + mark_w + gap + adv;
        let scale = (s.len(TOTAL_MAX_WIDTH) / width).min(1.0);
        style.size_px *= scale;
        label_style.size_px *= scale;
        adv = s.measure(text, &style).advance;
        mark_h *= scale;
        mark_w *= scale;
        pad_x *= scale;
        gap *= scale;
        label_width = label.map_or(0.0, |label| s.measure(label, &label_style).advance + gap);
    }
    let size = PxSize::new(
        2.0 * pad_x + label_width + mark_w + gap + adv,
        s.len(mark + 2.0 * PAD_Y),
    );
    let bottom = baseline + s.len(PAIR_DESCENT);
    let plate = chip_plate(
        s,
        anchor_rect(
            size,
            PxPoint::new(right, bottom),
            HAlign::End,
            VAlign::Bottom,
        ),
    );
    if let Some(label) = label {
        shadowed_text(
            s,
            label,
            &label_style,
            PxPoint::new(plate.x + pad_x, plate.y + plate.height / 2.0),
            HAlign::Start,
            VAlign::Centre,
        );
    }
    s.list.push(DrawOp::Icon {
        icon: Icon::Platinum,
        rect: snap_rect(PxRect::new(
            plate.x + pad_x + label_width,
            plate.y + s.len(PAD_Y),
            mark_w,
            mark_h,
        )),
        color: CHIP_INK,
    });
    shadowed_text(
        s,
        text,
        &style,
        PxPoint::new(plate.x + pad_x + label_width + mark_w + gap, baseline),
        HAlign::Start,
        VAlign::Baseline,
    );
}

/// An unmastered part's strip in place of its price chip. The built box is measured and detail
/// drops (the mark, then the fraction) until it fits the tile less the game's owned badge; the
/// word and the price never drop.
fn mastery_strip<M: TextMeasure + ?Sized>(
    s: &mut Scene<'_, M>,
    at: PxPoint,
    tile_width: f32,
    cell: &KioskCell,
    mastery: KioskMastery,
) {
    let fact = s.style(FontRole::Ui, Weight::Bold, FACT_SIZE, CHIP_INK, 0.0);
    let fraction = s.style(FontRole::Ui, Weight::Bold, FRACTION_SIZE, PLATINUM_DIM, 0.0);
    let price = s.style(FontRole::Figure, Weight::Bold, PAIR_TEXT, CHIP_INK, 0.0);
    let marked_price = cell
        .platinum
        .map_or_else(|| "—".to_owned(), |p| p.to_string());
    let plain_price = cell
        .platinum
        .map_or_else(|| "—".to_owned(), |p| format!("{p}p"));
    let fraction_text = format!("{}/{}", mastery.held, mastery.uses);
    let fact_m = s.measure("UNMASTERED", &fact);
    let fraction_m = s.measure(&fraction_text, &fraction);
    let marked_m = s.measure(&marked_price, &price);
    let plain_m = s.measure(&plain_price, &price);
    let mark_h = s.len(STRIP_MARK);
    let mark_w = mark_h * icon::aspect(&Icon::Platinum);
    let (pad_x, gap) = (s.len(PAD_X), s.len(STRIP_GAP));

    let clearance = if mastery.held >= 10 {
        BADGE_CLEARANCE_TWO_DIGITS_1080
    } else {
        BADGE_CLEARANCE_1080
    };
    let max_w = (tile_width - s.len(f64::from(clearance))).max(0.0);
    let width_of = |with_fraction: bool, with_mark: bool| {
        let mut items = vec![
            fact_m.advance,
            if with_mark {
                marked_m.advance
            } else {
                plain_m.advance
            },
        ];
        if with_fraction {
            items.push(fraction_m.advance);
        }
        if with_mark {
            items.push(mark_w);
        }
        2.0 * pad_x + items.iter().sum::<f32>() + gap * (items.len() - 1) as f32
    };
    let can_fraction = mastery.uses >= 2;
    let (with_fraction, with_mark) = [(can_fraction, true), (can_fraction, false), (false, false)]
        .into_iter()
        .find(|&(f, m)| width_of(f, m) <= max_w)
        .unwrap_or((false, false));
    let width = width_of(with_fraction, with_mark);
    let (price_text, price_m) = if with_mark {
        (&marked_price, marked_m)
    } else {
        (&plain_price, plain_m)
    };

    // Baseline-aligned: the tallest ascent above the line, the deepest descent below.
    let ascent = fact_m
        .ascent
        .max(fraction_m.ascent)
        .max(price_m.ascent)
        .max(if with_mark { mark_h } else { 0.0 });
    let descent = fact_m.descent.max(fraction_m.descent).max(price_m.descent);
    let height = 2.0 * s.len(PAD_Y) + ascent + descent;
    let plate = chip_plate(
        s,
        anchor_rect(
            PxSize::new(width.min(max_w), height),
            at,
            HAlign::End,
            VAlign::Top,
        ),
    );
    let baseline = plate.y + s.len(PAD_Y) + ascent;
    let clipped = width > max_w;
    if clipped {
        s.list.push(DrawOp::PushLayer {
            clip: Some(plate),
            opacity: 1.0,
        });
    }
    let mut x = plate.x + pad_x;
    shadowed_text(
        s,
        "UNMASTERED",
        &fact,
        PxPoint::new(x, baseline),
        HAlign::Start,
        VAlign::Baseline,
    );
    x += fact_m.advance + gap;
    if with_fraction {
        shadowed_text(
            s,
            &fraction_text,
            &fraction,
            PxPoint::new(x, baseline),
            HAlign::Start,
            VAlign::Baseline,
        );
        x += fraction_m.advance + gap;
    }
    if with_mark {
        s.list.push(DrawOp::Icon {
            icon: Icon::Platinum,
            rect: snap_rect(PxRect::new(x, baseline - mark_h, mark_w, mark_h)),
            color: CHIP_INK,
        });
        x += mark_w + gap;
    }
    shadowed_text(
        s,
        price_text,
        &price,
        PxPoint::new(x, baseline),
        HAlign::Start,
        VAlign::Baseline,
    );
    if clipped {
        s.list.push(DrawOp::PopLayer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CosmicText;
    use crate::text::FixedMeasure;
    use crate::view::BasketChip;

    #[test]
    fn measured_grid_anchors_in_game_pixels_even_beyond_six_columns() {
        use hud_geometry::kiosk::{Axis, Grid};
        let grid = Grid::new(
            3840,
            1080,
            Axis {
                first: 470,
                last: 2670,
                extent: 177,
                count: 12,
            },
            Axis {
                first: 259,
                last: 679,
                extent: 177,
                count: 3,
            },
        )
        .unwrap();
        let mut view = KioskView {
            grid: Some(grid),
            session: 1,
            epoch: 1,
            cells: vec![KioskCell {
                col: 11,
                row: 2,
                name: "part".into(),
                platinum: Some(12),
                mastery: None,
            }],
            basket: vec![],
            total_platinum: None,
            scroll_dy: 0.0,
            mastery: KioskMasteryStatus::Off,
        };
        assert!(view.validate().is_ok());
        let hud = HudFrame::new(PxPoint::new(17.5, 9.0), PxSize::new(2880.0, 810.0));
        let list = kiosk_scene(
            BufferSize::new(3200, 900),
            &hud,
            &view,
            KioskFrame::settled(&view),
            &mut FixedMeasure::default(),
        );
        let plate = list
            .ops()
            .iter()
            .find_map(|op| match op {
                DrawOp::Rect {
                    rect,
                    fill: Some(CHIP_PLATE),
                    ..
                } => Some(rect),
                _ => None,
            })
            .unwrap();
        assert!((plate.right() - (17.5 + 2846.0 * 0.75)).abs() <= 0.5);
        assert!((plate.y - (9.0 + 679.0 * 0.75)).abs() <= 0.5);
        view.cells[0].col = 12;
        assert!(view.validate().is_err());
    }

    #[test]
    fn total_identifies_matched_rows_and_keeps_the_game_anchor() {
        for (width, height, x, y, hud_width, hud_height) in [
            (1920, 1080, 0.0, 0.0, 1920.0, 1080.0),
            (2560, 1440, 0.0, 0.0, 2560.0, 1440.0),
            (2559, 1440, 55.5, 31.5, 2250.0, 1266.0),
        ] {
            let size = BufferSize { width, height };
            let hud = HudFrame::new(PxPoint::new(x, y), PxSize::new(hud_width, hud_height));
            let mut view = KioskView {
                grid: None,
                session: 1,
                epoch: 1,
                cells: vec![],
                basket: vec![BasketChip {
                    index: 0,
                    name: "part".into(),
                    platinum: Some(12),
                }],
                total_platinum: Some(12),
                scroll_dy: 0.0,
                mastery: KioskMasteryStatus::Off,
            };
            let render = |view: &KioskView| {
                kiosk_scene(
                    size,
                    &hud,
                    view,
                    KioskFrame::settled(view),
                    &mut FixedMeasure::default(),
                )
            };
            let list = render(&view);
            let texts: Vec<_> = list
                .ops()
                .iter()
                .filter_map(|op| match op {
                    DrawOp::Text(run) if run.style.color == CHIP_INK => Some(run.text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(texts, ["12", TOTAL_SCOPE, "12"]);
            let plates: Vec<_> = list
                .ops()
                .iter()
                .filter_map(|op| match op {
                    DrawOp::Rect {
                        rect,
                        fill: Some(CHIP_PLATE),
                        ..
                    } => Some(*rect),
                    _ => None,
                })
                .collect();
            let (right, baseline) = total_row_pair(1920, 1080);
            let total = plates[1];
            assert!((total.x + total.width - hud.x_from_centre(f64::from(right))).abs() <= 1.0);
            assert!(
                total.x > hud.x_from_centre(1455.0),
                "label must clear the game's TOTAL text"
            );
            assert!(
                (total.y + total.height - (hud.y(f64::from(baseline)) + hud.len(PAIR_DESCENT)))
                    .abs()
                    <= 1.0
            );
            view.basket[0].platinum = None;
            view.total_platinum = None;
            let unknown = render(&view);
            let texts: Vec<_> = unknown
                .ops()
                .iter()
                .filter_map(|op| match op {
                    DrawOp::Text(run) if run.style.color == CHIP_INK => Some(run.text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(texts, ["—", TOTAL_SCOPE, "—"]);
            view.basket.clear();
            assert!(render(&view).is_blank());
        }
    }

    #[test]
    fn total_label_and_large_prices_fit_the_capture_mask() {
        for (width, height) in [(1920, 1080), (2560, 1440), (3840, 2160)] {
            let size = BufferSize { width, height };
            let hud = HudFrame::new(
                PxPoint::new(0.0, 0.0),
                PxSize::new(width as f32, height as f32),
            );
            let mask = hud_geometry::kiosk::total_chip_mask(width, height);
            for amount in [None, Some(488), Some(u32::MAX)] {
                let view = KioskView {
                    grid: None,
                    session: 1,
                    epoch: 1,
                    cells: vec![],
                    basket: vec![BasketChip {
                        index: 0,
                        name: "part".into(),
                        platinum: amount,
                    }],
                    total_platinum: amount,
                    scroll_dy: 0.0,
                    mastery: KioskMasteryStatus::Off,
                };
                let list = kiosk_scene(
                    size,
                    &hud,
                    &view,
                    KioskFrame::settled(&view),
                    &mut CosmicText::new(),
                );
                let plates: Vec<_> = list
                    .ops()
                    .iter()
                    .filter_map(|op| match op {
                        DrawOp::Rect {
                            rect,
                            fill: Some(CHIP_PLATE),
                            ..
                        } => Some(*rect),
                        _ => None,
                    })
                    .collect();
                let total = plates[1];
                assert!(
                    total.x >= mask.x as f32 && total.right() <= (mask.x + mask.width) as f32,
                    "{width}x{height} {amount:?}: {total:?} vs {mask:?}"
                );
            }
        }
    }

    #[test]
    fn unavailable_note_has_a_plate_above_the_grid() {
        let size = BufferSize {
            width: 1920,
            height: 1080,
        };
        let hud = HudFrame::new(PxPoint::new(0.0, 0.0), PxSize::new(1920.0, 1080.0));
        let mut view = KioskView {
            grid: None,
            session: 1,
            epoch: 1,
            cells: vec![],
            basket: vec![],
            total_platinum: None,
            scroll_dy: 0.0,
            mastery: KioskMasteryStatus::Unavailable,
        };
        let list = kiosk_scene(
            size,
            &hud,
            &view,
            KioskFrame::settled(&view),
            &mut CosmicText::new(),
        );
        let plate = list
            .ops()
            .iter()
            .find_map(|op| match op {
                DrawOp::Rect {
                    rect,
                    fill: Some(CHIP_PLATE),
                    ..
                } => Some(*rect),
                _ => None,
            })
            .expect("the note needs a contrasting plate");
        assert!(plate.x >= 133.0 && plate.y > 145.0 && plate.bottom() < 193.0);
        assert!(
            list.ops().iter().any(
                |op| matches!(op, DrawOp::Text(run) if run.text == "MASTERY: NO LIVE INVENTORY")
            )
        );
        view.mastery = KioskMasteryStatus::Off;
        assert!(
            kiosk_scene(
                size,
                &hud,
                &view,
                KioskFrame::settled(&view),
                &mut CosmicText::new()
            )
            .is_blank()
        );
    }
}
