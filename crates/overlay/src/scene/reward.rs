//! The reward strip: one slip under each reward card.
//!
//! The strip's rectangle uses the card block's width and left edge for the card count, starting
//! below the squad vote names, 180 design pixels tall, one column per card with a 0.207 % gap.
//! Every length below is design pixels (`rem` = 16) until it passes through
//! [`HudFrame::len`](crate::layout::HudFrame::len).

use capture::BufferSize;
use hud_geometry::reward::{card_block_bottom, card_block_left, card_block_width};

use crate::draw::{DrawList, DrawOp, Icon, Stroke};
use crate::icon;
use crate::layout::{HAlign, HudFrame, VAlign, anchor_rect, snap_rect};
use crate::scene::theme::{
    GOLD, GOLD_DIM, OXBLOOD, OXBLOOD_WASH, PLATE, PLATINUM, PLATINUM_DEEP, PLATINUM_DIM, RAISED,
    RULE, SLIP_FRAME, TOUCHSTONE, part_icon,
};
use crate::scene::{Scene, wrap_balanced, wrap_opacity};
use crate::text::{FontRole, TextMeasure, TextStyle, Weight, wrap_words};
use crate::units::{PxPoint, PxRect, PxSize, Rgba8};
use crate::view::{MasteryMark, RewardCardView, RewardView, SetPart};

/// The strip's height, `OVERLAY_HEIGHT` in `overlay_window.rs` (180 of 1080).
pub const STRIP_HEIGHT: f64 = 180.0;
/// `gap: 0.207%` of the strip's width: the game's own 2px-in-242 card spacing.
const COLUMN_GAP: f64 = 0.00207;

const PAD_X: f64 = 11.2;
const PAD_Y: f64 = 8.8;
/// The name reserves two lines (`min-height: 2.08em` at 13.12 px).
const NAME_SIZE: f64 = 13.12;
const NAME_LINE: f64 = NAME_SIZE * 1.12;
const NAME_BLOCK: f64 = NAME_SIZE * 2.08;
const ROW_GAP: f64 = 4.8;
const METALS_PAD_TOP: f64 = 5.6;
const METALS_GAP: f64 = 8.0;
const FIGURE_SIZE: f64 = 28.0;
const FIGURE_LINE: f64 = FIGURE_SIZE * 0.82;
const MARK_HEIGHT: f64 = 23.2;
const LABEL_SIZE: f64 = 8.0;
const LABEL_GAP: f64 = 6.72;
const TOP_BADGE_MARGIN: f64 = 2.4;

const HALLMARK_SIZE: f64 = 7.68;
const HALLMARK_GAP: f64 = 4.0;
const LEDGER_SIZE: f64 = 8.96;
const LEDGER_PAD_BOTTOM: f64 = 4.0;
const SET_GAP: f64 = 3.04;

/// Letter spacing in em (`.1em`, `.12em`, `-.02em`, `-.03em` in the stylesheet).
const TRACK_REGISTER: f32 = 0.1;
const TRACK_LABEL: f32 = 0.12;
const TRACK_NAME: f32 = -0.02;
const TRACK_FIGURE: f32 = -0.03;

// The card block bottom already clears the first player name. Reserve 30 design pixels
// per additional possible vote and 12 pixels of clearance, independent of actual votes.
// A scrubbed reference vote mask ends near design y=621 for a full squad.
fn strip_top(cards: usize) -> f64 {
    f64::from(card_block_bottom(1080)) + 30.0 * (cards - 1) as f64 + 12.0
}

/// Lays out the reward strip for `view` on a surface of `size` buffer pixels, with the game
/// rectangle `hud`; `opacity` fades the whole strip (a fade layer below 1, a blank list at 0).
pub fn reward_scene<M: TextMeasure + ?Sized>(
    size: BufferSize,
    hud: &HudFrame,
    view: &RewardView,
    opacity: f32,
    measure: &mut M,
) -> DrawList {
    let mut s = Scene::new(size, *hud, measure);
    let n = usize::from(view.cards_on_screen.clamp(1, 4));
    let block_w = f64::from(card_block_width(n, 1080));
    let block_left = f64::from(card_block_left(n, 1920, 1080));
    let top = strip_top(n);
    if view.cards.is_empty() {
        empty_panel(&mut s, block_left, block_w, top);
    } else {
        let gap = block_w * COLUMN_GAP;
        let column = (block_w - gap * (n as f64 - 1.0)) / n as f64;
        for (i, card) in view.cards.iter().enumerate().take(n) {
            let left = block_left + i as f64 * (column + gap);
            let rect = snap_rect(PxRect::new(
                s.hud.x_from_centre(left),
                s.hud.y(top),
                s.hud.x_from_centre(left + column) - s.hud.x_from_centre(left),
                s.hud.y(top + STRIP_HEIGHT) - s.hud.y(top),
            ));
            draw_card(&mut s, rect, column, view, i, card);
        }
    }
    wrap_opacity(s.list, opacity)
}

/// The strip's bounding rectangle in surface pixels for `cards` on screen (the window
/// `reward_overlay_geometry` would have opened).
pub fn strip_rect(hud: &HudFrame, cards_on_screen: u8) -> PxRect {
    let n = usize::from(cards_on_screen.clamp(1, 4));
    let w = f64::from(card_block_width(n, 1080));
    let left = f64::from(card_block_left(n, 1920, 1080));
    let top = strip_top(n);
    PxRect::new(
        hud.x_from_centre(left),
        hud.y(top),
        hud.len(w),
        hud.len(STRIP_HEIGHT),
    )
}

/// `.overlay-empty`: "No reward choices detected".
fn empty_panel<M: TextMeasure + ?Sized>(s: &mut Scene<'_, M>, left: f64, width: f64, top: f64) {
    let rect = snap_rect(PxRect::new(
        s.hud.x_from_centre(left),
        s.hud.y(top),
        s.len(width),
        s.len(STRIP_HEIGHT),
    ));
    plate_with_frame(s, rect, SLIP_FRAME);
    let strong = s.style(
        FontRole::Caps,
        Weight::Bold,
        10.88,
        PLATINUM_DIM,
        TRACK_LABEL,
    );
    let quiet = s.style(
        FontRole::Caps,
        Weight::Regular,
        9.6,
        PLATINUM_DEEP,
        TRACK_LABEL,
    );
    let (h1, h2) = (
        s.measure("NO REWARD CHOICES DETECTED", &strong).height(),
        s.measure("WATCHING THE ACTIVE WARFRAME DISPLAY.", &quiet)
            .height(),
    );
    let gap = s.len(4.8);
    let mut y = rect.y + (rect.height - (h1 + gap + h2)) / 2.0;
    let cx = rect.x + rect.width / 2.0;
    s.text(
        "NO REWARD CHOICES DETECTED",
        &strong,
        PxPoint::new(cx, y),
        HAlign::Centre,
        VAlign::Top,
    );
    y += h1 + gap;
    s.text(
        "WATCHING THE ACTIVE WARFRAME DISPLAY.",
        &quiet,
        PxPoint::new(cx, y),
        HAlign::Centre,
        VAlign::Top,
    );
}

fn plate_with_frame<M: TextMeasure + ?Sized>(s: &mut Scene<'_, M>, rect: PxRect, frame: Rgba8) {
    s.list.push(DrawOp::Rect {
        rect,
        radius: 0.0,
        fill: Some(TOUCHSTONE),
        stroke: None,
    });
    inset_frame(s, rect, 0.0, 1.0, frame);
}

/// A frame of `thickness` design pixels (at least one pixel) whose outer edge is `inset` design
/// pixels inside `rect`: `box-shadow: inset 0 0 0 Npx`.
fn inset_frame<M: TextMeasure + ?Sized>(
    s: &mut Scene<'_, M>,
    rect: PxRect,
    inset: f64,
    thickness: f64,
    color: Rgba8,
) {
    let t = s.hairline(thickness);
    let off = if inset > 0.0 {
        s.len(inset).round()
    } else {
        0.0
    } + t / 2.0;
    let r = rect.inflate(-off);
    if r.is_empty() {
        return;
    }
    s.list.push(DrawOp::Rect {
        rect: r,
        radius: 0.0,
        fill: None,
        stroke: Some(Stroke { color, width: t }),
    });
}

/// What a mastery mark asks of the slip around it.
struct Ledger<'a> {
    rule: Rule,
    loud: bool,
    inverted: bool,
    parts: &'a [SetPart],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rule {
    None,
    Single,
    Double,
}

fn ledger_state(mark: &MasteryMark, uncertain: bool) -> Ledger<'_> {
    let trusted = !uncertain;
    let (missing, completes, parts): (bool, bool, &[SetPart]) = match mark {
        MasteryMark::Unmastered {
            parts,
            missing,
            completes,
            ..
        } => {
            let missing = trusted && *missing;
            (
                missing,
                missing && *completes,
                if trusted { parts.as_slice() } else { &[] },
            )
        }
        _ => (false, false, &[]),
    };
    Ledger {
        rule: if completes {
            Rule::Double
        } else if missing {
            Rule::Single
        } else {
            Rule::None
        },
        loud: missing,
        inverted: completes,
        parts,
    }
}

/// The ledger describes only the set state supported by the trusted read.
fn ledger_word(mark: &MasteryMark, state: &Ledger<'_>) -> String {
    let word = match mark {
        MasteryMark::Unknown => "—".to_owned(),
        MasteryMark::Mastered => "Mastered".to_owned(),
        MasteryMark::Built { rank, max_rank } => format!("Built\u{a0}· R{rank}/{max_rank}"),
        MasteryMark::InFoundry => "In foundry".to_owned(),
        MasteryMark::Unmastered { subject, .. } => {
            if state.inverted {
                "Completes set".to_owned()
            } else if state.loud {
                subject.as_ref().map_or_else(
                    || "Needed part".to_owned(),
                    |subject| format!("Needed for {subject}"),
                )
            } else if let Some(subject) = subject {
                format!("Unmastered {subject}")
            } else {
                "Unmastered".to_owned()
            }
        }
    };
    word.to_uppercase()
}

#[derive(Clone, Copy)]
struct Hallmark {
    size: f64,
    /// Top, right, bottom and left padding in design pixels.
    pad: (f64, f64, f64, f64),
    fg: Rgba8,
    bg: Rgba8,
    /// The 1px dark lip along the top edge (`linear-gradient(rgb(0 0 0 / N%) 0 1px, ...)`).
    lip: u8,
}

fn mark_hallmark(fg: Rgba8, bg: Rgba8) -> Hallmark {
    Hallmark {
        size: HALLMARK_SIZE,
        pad: (3.2, 6.08, 6.72, 6.08),
        fg,
        bg,
        lip: 107,
    }
}

fn doubt_hallmark() -> Hallmark {
    Hallmark {
        size: 9.6,
        pad: (3.2, 4.0, 6.72, 4.0),
        ..mark_hallmark(OXBLOOD, OXBLOOD_WASH)
    }
}

fn metal_hallmark(bg: Rgba8) -> Hallmark {
    Hallmark {
        size: 7.36,
        pad: (2.88, 5.44, 6.08, 5.44),
        fg: TOUCHSTONE,
        bg,
        lip: 61,
    }
}

/// Draws a cartouche with `text` at `left`, its top (or its bottom when `from_bottom`) at `y`;
/// returns the snapped plate.
fn hallmark<M: TextMeasure + ?Sized>(
    s: &mut Scene<'_, M>,
    spec: &Hallmark,
    text: &str,
    left: f32,
    y: f32,
    from_bottom: bool,
) -> PxRect {
    let style = s.style(
        FontRole::Caps,
        Weight::Bold,
        spec.size,
        spec.fg,
        TRACK_REGISTER,
    );
    let m = s.measure(text, &style);
    let (pt, pr, pb, pl) = spec.pad;
    let w = s.len(pl + pr) + m.advance;
    let h = s.len(pt + pb) + m.height();
    let rect = snap_rect(PxRect::new(left, if from_bottom { y - h } else { y }, w, h));
    s.list.push(DrawOp::Icon {
        icon: Icon::Cartouche,
        rect,
        color: spec.bg,
    });
    let lip = s.hairline(1.0);
    s.list.push(DrawOp::Line {
        from: PxPoint::new(rect.x, rect.y + lip / 2.0),
        to: PxPoint::new(rect.right(), rect.y + lip / 2.0),
        stroke: Stroke {
            color: Rgba8::new(0, 0, 0, spec.lip),
            width: lip,
        },
    });
    s.text(
        text,
        &style,
        PxPoint::new(rect.x + s.len(pl), rect.y + s.len(pt) + m.height() / 2.0),
        HAlign::Start,
        VAlign::Centre,
    );
    rect
}

fn draw_card<M: TextMeasure + ?Sized>(
    s: &mut Scene<'_, M>,
    rect: PxRect,
    column: f64,
    view: &RewardView,
    index: usize,
    card: &RewardCardView,
) {
    let uncertain = card.is_uncertain();
    let top_plat = view.is_best_platinum(index);
    let top_ducat = view.is_best_ducats(index);
    let ledger = card
        .mastery
        .as_ref()
        .map(|m| (m, ledger_state(m, uncertain)));

    // The slip and its frame: the faint hairline, or the rule a missing part earns.
    s.list.push(DrawOp::Rect {
        rect,
        radius: 0.0,
        fill: Some(TOUCHSTONE),
        stroke: None,
    });
    match ledger.as_ref().map_or(Rule::None, |(_, l)| l.rule) {
        Rule::None => inset_frame(s, rect, 0.0, 1.0, SLIP_FRAME),
        Rule::Single => inset_frame(s, rect, 0.0, 1.0, PLATINUM),
        Rule::Double => {
            // inset 1px platinum, 3px touchstone, 4px platinum: rings 0-1 and 3-4, ground between.
            inset_frame(s, rect, 0.0, 1.0, PLATINUM);
            inset_frame(s, rect, 1.0, 2.0, TOUCHSTONE);
            inset_frame(s, rect, 3.0, 1.0, PLATINUM);
        }
    }

    let ax = |s: &Scene<'_, M>, dx: f64| rect.x + s.len(dx);
    let ay = |s: &Scene<'_, M>, dy: f64| rect.y + s.len(dy);
    let inner_w = column - 2.0 * PAD_X;
    let inner_px = s.len(inner_w);

    // Name: up to two lines, balanced, uppercase.
    let name_style = s.style(FontRole::Ui, Weight::Bold, NAME_SIZE, PLATINUM, TRACK_NAME);
    let name = card.name.to_uppercase();
    for (k, line) in wrap_balanced(&mut *s.measure, &name, &name_style, inner_px, 2)
        .iter()
        .enumerate()
    {
        let centre = PAD_Y + k as f64 * NAME_LINE + NAME_LINE / 2.0;
        let anchor = PxPoint::new(ax(s, PAD_X), ay(s, centre));
        s.text(line, &name_style, anchor, HAlign::Start, VAlign::Centre);
    }

    draw_metals(s, rect, inner_w, card, top_plat, top_ducat);

    // The foot of the slip: a mastery ledger, or the ownership marks.
    let confidence = format!("UNCERTAIN · {}%", (card.confidence * 100.0).round() as i32);
    match ledger {
        Some((mark, state)) => {
            let foot = ay(s, STRIP_HEIGHT - PAD_Y - LEDGER_PAD_BOTTOM);
            draw_ledger(
                s,
                rect,
                (PAD_X, inner_w),
                foot,
                mark,
                &state,
                uncertain.then_some(confidence.as_str()),
            );
        }
        None => {
            let clip = PxRect::new(
                ax(s, PAD_X),
                ay(s, STRIP_HEIGHT - PAD_Y - 55.0),
                inner_px,
                s.len(55.0 + PAD_Y),
            );
            let bottom = ay(s, STRIP_HEIGHT - PAD_Y);
            let mut items: Vec<(String, Hallmark)> = Vec::new();
            let doubt = doubt_hallmark();
            if !(view.ownership_verified || card.ownership_verified) {
                items.push(("OWNERSHIP UNKNOWN".to_owned(), doubt));
            }
            if uncertain {
                items.push((confidence.clone(), doubt));
            }
            if view.ownership_verified || card.ownership_verified {
                items.push(if card.owned > 0 {
                    (
                        format!("OWNED ×{}", card.owned),
                        mark_hallmark(PLATINUM, RAISED),
                    )
                } else {
                    ("NOT OWNED".to_owned(), mark_hallmark(PLATINUM_DEEP, PLATE))
                });
            }
            // Wrap status marks rather than clipping the uncertainty or ownership status.
            s.list.push(DrawOp::PushLayer {
                clip: Some(clip),
                opacity: 1.0,
            });
            let mut x = ax(s, PAD_X);
            let mut row_bottom = bottom;
            let mut row_height: f32 = 0.0;
            for (text, spec) in &items {
                let style = s.style(
                    FontRole::Caps,
                    Weight::Bold,
                    spec.size,
                    spec.fg,
                    TRACK_REGISTER,
                );
                let metrics = s.measure(text, &style);
                let width = s.len(spec.pad.1 + spec.pad.3) + metrics.advance;
                if x > ax(s, PAD_X) && x + width > ax(s, PAD_X) + inner_px {
                    x = ax(s, PAD_X);
                    row_bottom -= row_height + s.len(HALLMARK_GAP);
                    row_height = 0.0;
                }
                let plate = hallmark(s, spec, text, x, row_bottom, true);
                row_height = row_height.max(plate.height);
                x = plate.right() + s.len(HALLMARK_GAP);
            }
            s.list.push(DrawOp::PopLayer);
        }
    }
}

fn draw_metals<M: TextMeasure + ?Sized>(
    s: &mut Scene<'_, M>,
    rect: PxRect,
    inner_w: f64,
    card: &RewardCardView,
    top_plat: bool,
    top_ducat: bool,
) {
    let ax = |s: &Scene<'_, M>, dx: f64| rect.x + s.len(dx);
    let ay = |s: &Scene<'_, M>, dy: f64| rect.y + s.len(dy);
    // The rule over the metals.
    let metals_top = PAD_Y + NAME_BLOCK + ROW_GAP;
    let lw = s.hairline(1.0);
    let (x0, x1, y) = (ax(s, PAD_X), ax(s, PAD_X + inner_w), ay(s, metals_top));
    s.bar(x0, x1, y, lw, RULE);

    // The two metals, at equal weight.
    let metal_w = (inner_w - METALS_GAP) / 2.0;
    let figure_top = metals_top + 1.0 + METALS_PAD_TOP;
    let label_top = figure_top + FIGURE_LINE + ROW_GAP;
    let badge_top = label_top + MARK_HEIGHT + ROW_GAP + TOP_BADGE_MARGIN;
    for (k, ducat) in [false, true].into_iter().enumerate() {
        let col_x = ax(s, PAD_X + k as f64 * (metal_w + METALS_GAP));
        let (figure, figure_color) = match (ducat, card.platinum, card.ducats) {
            (false, Some(p), _) if p > 0 => (p.to_string(), PLATINUM),
            (true, _, Some(d)) => (d.to_string(), GOLD),
            _ => ("—".to_owned(), PLATINUM_DEEP),
        };
        let style = s.style(
            FontRole::Figure,
            Weight::Bold,
            FIGURE_SIZE,
            figure_color,
            TRACK_FIGURE,
        );
        let anchor = PxPoint::new(col_x, ay(s, figure_top + FIGURE_LINE / 2.0));
        s.text(&figure, &style, anchor, HAlign::Start, VAlign::Centre);

        // The mark, then the label beside it.
        let metal_icon = if ducat { Icon::Ducat } else { Icon::Platinum };
        let mark_h = s.len(MARK_HEIGHT);
        let mark_w = mark_h * icon::aspect(&metal_icon);
        let mid = ay(s, label_top + MARK_HEIGHT / 2.0);
        let mark = anchor_rect(
            PxSize::new(mark_w, mark_h),
            PxPoint::new(col_x, mid),
            HAlign::Start,
            VAlign::Centre,
        );
        s.list.push(DrawOp::Icon {
            icon: metal_icon,
            rect: snap_rect(mark),
            color: if ducat { GOLD } else { PLATINUM_DIM },
        });
        let label_style = s.style(
            FontRole::Caps,
            Weight::Semibold,
            LABEL_SIZE,
            if ducat { GOLD_DIM } else { PLATINUM_DEEP },
            TRACK_LABEL,
        );
        let anchor = PxPoint::new(mark.right() + s.len(LABEL_GAP), mid);
        s.text(
            if ducat { "DUCATS" } else { "PLAT" },
            &label_style,
            anchor,
            HAlign::Start,
            VAlign::Centre,
        );

        // The winner is marked in the metal it won.
        if (!ducat && top_plat) || (ducat && top_ducat) {
            let spec = metal_hallmark(if ducat { GOLD } else { PLATINUM });
            let text = if ducat { "TOP DUCATS" } else { "TOP PLAT" };
            let y = ay(s, badge_top);
            hallmark(s, &spec, text, col_x, y, false);
        }
    }
}

fn draw_ledger<M: TextMeasure + ?Sized>(
    s: &mut Scene<'_, M>,
    card: PxRect,
    (pad_x, inner_w): (f64, f64),
    foot: f32,
    mark: &MasteryMark,
    state: &Ledger<'_>,
    doubt: Option<&str>,
) {
    let inner_left = card.x + s.len(pad_x);
    let inner_right = inner_left + s.len(inner_w);
    let mut x = inner_left;

    if let Some(text) = doubt {
        let plate = hallmark(s, &doubt_hallmark(), text, x, foot, true);
        x = plate.right() + s.len(HALLMARK_GAP);
    }

    // The word. Beside a set row it stacks one word to a line (`width: min-content`).
    let ink = if state.inverted {
        TOUCHSTONE
    } else if state.loud {
        PLATINUM
    } else {
        PLATINUM_DEEP
    };
    let word_size = if state.loud && !state.inverted {
        10.5
    } else {
        LEDGER_SIZE
    };
    let style = s.style(FontRole::Caps, Weight::Bold, word_size, ink, TRACK_REGISTER);
    let word = ledger_word(mark, state);
    let lines = if state.parts.is_empty() {
        wrap_words(&mut *s.measure, &word, &style, (inner_right - x).max(0.0))
    } else {
        wrap_words(&mut *s.measure, &word, &style, 0.0)
    };
    let widest = lines
        .iter()
        .map(|l| s.measure(l, &style).advance)
        .fold(0.0f32, f32::max);
    let line_h = s.len(word_size);
    let block_h = line_h * lines.len() as f32;
    let word_right = if state.inverted {
        let (pt, pr, pl) = (3.04, 5.12, 6.08);
        let plate = s.plate(
            PxRect::new(
                x,
                foot - block_h - s.len(2.0 * pt),
                widest + s.len(pl + pr),
                block_h + s.len(2.0 * pt),
            ),
            0.0,
            PLATINUM,
        );
        for (k, line) in lines.iter().enumerate() {
            let centre = plate.y + s.len(pt) + line_h * (k as f32 + 0.5);
            s.text(
                line,
                &style,
                PxPoint::new(plate.x + s.len(pl), centre),
                HAlign::Start,
                VAlign::Centre,
            );
        }
        plate.right()
    } else {
        for (k, line) in lines.iter().enumerate() {
            let from_bottom = (lines.len() - 1 - k) as f32;
            let centre = foot - from_bottom * line_h - line_h / 2.0;
            s.text(
                line,
                &style,
                PxPoint::new(x, centre),
                HAlign::Start,
                VAlign::Centre,
            );
        }
        x + widest
    };

    if !state.parts.is_empty() {
        let min_left = word_right + s.len(HALLMARK_GAP);
        draw_set_row(s, state.parts, (min_left, inner_right), foot);
    }
}

struct Slot {
    copies: u32,
    width: f32,
    count: Option<(String, f32)>,
}

struct SetLayout {
    glyph: f64,
    overlap: f64,
    slots: Vec<Slot>,
    total: f32,
    count_style: TextStyle,
}

/// The slots of a set row drawn with `glyph`-pixel shapes (design pixels): at most two copies of
/// a part (a third stops reading as a quantity), `x n` after a part used more than twice.
fn set_layout<M: TextMeasure + ?Sized>(
    s: &mut Scene<'_, M>,
    parts: &[SetPart],
    glyph: f64,
) -> SetLayout {
    // A pair overlaps by 18 of 28 (16 of 26 when crowded): 10 px apart either way.
    let overlap = glyph - 10.0;
    let step = s.len(glyph - overlap);
    let gs = s.len(glyph);
    let count_style = s.style(
        FontRole::Caps,
        Weight::Semibold,
        8.96,
        PLATINUM_DEEP,
        TRACK_REGISTER,
    );
    let slots: Vec<Slot> = parts
        .iter()
        .map(|p| {
            let copies = p.uses.min(2);
            let mut width = if copies > 0 {
                gs + step * (copies - 1) as f32
            } else {
                0.0
            };
            let count = (p.uses > 2).then(|| {
                let text = format!("×{}", p.uses);
                let adv = s.measure(&text, &count_style).advance;
                width += s.len(2.0) + adv;
                (text, adv)
            });
            Slot {
                copies,
                width,
                count,
            }
        })
        .collect();
    let total = slots.iter().map(|sl| sl.width).sum::<f32>()
        + s.len(SET_GAP) * slots.len().saturating_sub(1) as f32;
    SetLayout {
        glyph,
        overlap,
        slots,
        total,
        count_style,
    }
}

/// `.set-row`: the set's parts as one-colour glyphs, right-aligned on the slip; solid is held,
/// faint is not, the tick marks the slot this reward fills.
fn draw_set_row<M: TextMeasure + ?Sized>(
    s: &mut Scene<'_, M>,
    parts: &[SetPart],
    (min_left, right): (f32, f32),
    foot: f32,
) {
    // Draw five-part sets 2 px smaller to fit; this goes on shrinking the shapes
    // (never below 22) while the row would run into the word beside it.
    let first = if parts.len() >= 5 { 26.0 } else { 28.0 };
    let mut glyph = first;
    let mut fit = None;
    while fit.is_none() {
        let layout = set_layout(s, parts, glyph);
        if layout.total <= right - min_left || glyph <= 22.0 {
            fit = Some(layout);
        } else {
            glyph -= 2.0;
        }
    }
    let Some(layout) = fit else {
        return;
    };
    let SetLayout {
        glyph,
        overlap,
        slots,
        total,
        count_style,
    } = layout;
    let step = s.len(glyph - overlap);
    let gs = s.len(glyph);
    let gap = s.len(SET_GAP);
    let mut x = right - total;
    let top = foot - gs;
    let inset = s.len(2.0);
    for (part, slot) in parts.iter().zip(&slots) {
        let icon = part_icon(part.image.as_deref());
        for copy in 0..slot.copies {
            let gx = x + step * copy as f32;
            let held = copy < part.held;
            s.list.push(DrawOp::Icon {
                icon: icon.clone(),
                rect: snap_rect(PxRect::new(
                    gx + inset,
                    top + inset,
                    gs - 2.0 * inset,
                    gs - 2.0 * inset,
                )),
                color: PLATINUM.with_alpha(if held { 255 } else { 102 }),
            });
        }
        if let Some((text, _)) = &slot.count {
            let glyph_w = if slot.copies > 0 {
                gs + step * (slot.copies - 1) as f32
            } else {
                0.0
            };
            // The count is a flex item stretched over the slot's height, so its text sits at the top.
            s.text(
                text,
                &count_style,
                PxPoint::new(x + glyph_w + s.len(2.0), top),
                HAlign::Start,
                VAlign::Top,
            );
        }
        if part.this {
            let tick = s.len(3.04);
            let (x0, x1) = (x + tick, x + slot.width - tick);
            let thickness = s.hairline(2.0);
            s.bar(x0, x1, foot + s.len(2.0), thickness, PLATINUM);
        }
        x += slot.width + gap;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fonts::CosmicText;

    #[test]
    fn strip_clears_the_longest_vote_stack_for_empty_and_populated_views() {
        use hud_geometry::Interface;

        for height in [1080.0, 1440.0, 1266.0] {
            for interface in [Interface::Full, Interface::Legacy, Interface::Custom(750)] {
                let hud = HudFrame::new(PxPoint::new(17.0, 23.0), PxSize::new(1920.0, height))
                    .with_interface(interface);
                for n in 1..=4 {
                    let vote_bottom = [530.0, 560.0, 590.0, 620.0][usize::from(n - 1)];
                    let strip = strip_rect(&hud, n);
                    assert!((strip.y - hud.y(vote_bottom + 12.0)).abs() < 0.001);
                    for populated in [false, true] {
                        let cards = if populated {
                            vec![RewardCardView {
                                name: "Example".into(),
                                platinum: Some(5),
                                ducats: Some(15),
                                owned: 0,
                                ownership_verified: false,
                                confidence: 1.0,
                                mastery: None,
                            }]
                        } else {
                            Vec::new()
                        };
                        let view = RewardView {
                            session: 1,
                            cards_on_screen: n,
                            cards,
                            best_platinum: None,
                            best_ducats: None,
                            ownership_verified: false,
                        };
                        let mut text = CosmicText::new();
                        let list =
                            reward_scene(BufferSize::new(2560, 1440), &hud, &view, 1.0, &mut text);
                        let top = match &list.ops()[0] {
                            DrawOp::Rect { rect, .. } => rect.y,
                            op => panic!("expected plate, got {op:?}"),
                        };
                        assert!((top - strip.y).abs() <= 0.5);
                        assert!(top > hud.y(vote_bottom));
                    }
                }
            }
        }
    }

    #[test]
    fn needed_and_completed_labels_require_a_trusted_read() {
        let mut mark = MasteryMark::Unmastered {
            subject: Some("Aklex".into()),
            parts: Vec::new(),
            missing: true,
            completes: false,
        };
        assert_eq!(
            ledger_word(&mark, &ledger_state(&mark, false)),
            "NEEDED FOR AKLEX"
        );
        assert_eq!(
            ledger_word(&mark, &ledger_state(&mark, true)),
            "UNMASTERED AKLEX"
        );
        if let MasteryMark::Unmastered { completes, .. } = &mut mark {
            *completes = true;
        }
        assert_eq!(
            ledger_word(&mark, &ledger_state(&mark, false)),
            "COMPLETES SET"
        );
        assert_eq!(
            ledger_word(&mark, &ledger_state(&mark, true)),
            "UNMASTERED AKLEX"
        );
    }

    #[test]
    fn unknown_ownership_and_uncertainty_fit_on_separate_rows() {
        let view = RewardView {
            session: 1,
            cards_on_screen: 4,
            cards: vec![RewardCardView {
                name: "Kronen Prime Handle".into(),
                platinum: Some(8),
                ducats: Some(15),
                owned: 0,
                ownership_verified: false,
                confidence: 0.5,
                mastery: None,
            }],
            best_platinum: None,
            best_ducats: None,
            ownership_verified: false,
        };
        for height in [1080.0, 1440.0, 1266.0] {
            let hud = HudFrame::new(PxPoint::new(0.0, 0.0), PxSize::new(1920.0, height));
            let mut text = CosmicText::new();
            let list = reward_scene(BufferSize::new(2560, 1440), &hud, &view, 1.0, &mut text);
            let clip = list
                .ops()
                .iter()
                .find_map(|op| match op {
                    DrawOp::PushLayer {
                        clip: Some(clip), ..
                    } => Some(*clip),
                    _ => None,
                })
                .unwrap();
            let bounds = |label: &str| {
                list.ops()
                    .iter()
                    .find_map(|op| match op {
                        DrawOp::Text(run) if run.text == label => Some(run.bounds()),
                        _ => None,
                    })
                    .unwrap()
            };
            let unknown = bounds("OWNERSHIP UNKNOWN");
            let uncertain = bounds("UNCERTAIN · 50%");
            for rect in [unknown, uncertain] {
                assert!(rect.x >= clip.x && rect.right() <= clip.right());
                assert!(rect.y >= clip.y && rect.bottom() <= clip.bottom());
            }
            assert!(uncertain.bottom() <= unknown.y);
        }
    }
}
