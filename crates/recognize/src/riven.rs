//! OCR for Full-interface Riven cycle screens calibrated at 2560x1440. A comparison requires two
//! readable stat blocks; other layouts and aspect ratios remain unsupported until measured.

#[path = "riven_rereads.rs"]
mod rereads;

use crate::{Charset, ImageView, Interface, Layout, OcrEngine, OcrError, OcrRequest, PixelRect};

/// Text as OCR read it. The left and right sides are the old and new rolls, regardless of which
/// is selected. OCR may leave individual values unread; callers must preserve that uncertainty.
#[derive(Clone, Debug, PartialEq)]
pub struct Comparison {
    pub old: String,
    pub new: String,
    /// Only the fully illuminated eight-pip rank is calibrated; otherwise rank is unknown.
    pub rank: Option<u8>,
    /// Independent colour-row coverage and OCR confidence; required before deriving roll shape.
    pub old_complete: bool,
    pub new_complete: bool,
}

/// The centered, selected card when no comparison card is visible.
#[derive(Clone, Debug, PartialEq)]
pub struct Current {
    pub text: String,
    pub rank: Option<u8>,
    pub complete: bool,
}

/// The original per-slot OCR lines and their calibrated pixel coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct SlotObservation {
    pub output: crate::OcrOutput,
    pub region: PixelRect,
    pub rank: Option<u8>,
    pub complete: bool,
}

/// A recognized cycle screen, with its current card or its two distinct rolls.
#[derive(Clone, Debug, PartialEq)]
pub enum Screen {
    Current(Current),
    Comparison(Comparison),
}

/// A screen together with the card regions supporting its classification.
#[derive(Clone, Debug, PartialEq)]
pub struct LocatedScreen {
    pub screen: Screen,
    pub occupied: [bool; 3],
    /// Original OCR evidence, ordered by calibrated slot.
    pub observations: [SlotObservation; 3],
}

/// Calibrated sampled rectangles, in left, centre, right order.
pub fn regions(width: u32, height: u32, interface: Interface) -> Option<[PixelRect; 3]> {
    if interface != Interface::Full
        || width < 1280
        || u64::from(width) * 9 != u64::from(height) * 16
    {
        return None;
    }
    let scaled = |x: u32, y: u32, w: u32, h: u32| {
        let s = |n: u32| (u64::from(n) * u64::from(width) / 2560) as u32;
        PixelRect {
            x: s(x),
            y: s(y),
            width: s(w),
            height: s(h),
        }
    };
    Some([
        scaled(620, 825, 380, 275),
        scaled(1050, 825, 450, 275),
        scaled(1560, 825, 420, 275),
    ])
}

/// Recognize a comparison; returns no view unless the middle and exactly one side have stat lines.
pub fn read(
    engine: &mut dyn OcrEngine,
    frame: ImageView<'_>,
    interface: Interface,
) -> Result<Option<Comparison>, OcrError> {
    read_unless(engine, frame, interface, || false)
}

/// Stop between card regions when the capture session is no longer permitted.
pub fn read_unless(
    engine: &mut dyn OcrEngine,
    frame: ImageView<'_>,
    interface: Interface,
    cancelled: impl Fn() -> bool,
) -> Result<Option<Comparison>, OcrError> {
    Ok(
        match read_screen_unless(engine, frame, interface, cancelled)? {
            Some(Screen::Comparison(comparison)) => Some(comparison),
            Some(Screen::Current(_)) | None => None,
        },
    )
}

/// Recognize a measured selected card or comparison, stopping promptly on cancellation.
pub fn read_screen_unless(
    engine: &mut dyn OcrEngine,
    frame: ImageView<'_>,
    interface: Interface,
    cancelled: impl Fn() -> bool,
) -> Result<Option<Screen>, OcrError> {
    Ok(read_located_unless(engine, frame, interface, cancelled)?.map(|read| read.screen))
}

/// Recognize a screen and retain which calibrated regions supplied its card evidence.
pub fn read_located_unless(
    engine: &mut dyn OcrEngine,
    frame: ImageView<'_>,
    interface: Interface,
    cancelled: impl Fn() -> bool,
) -> Result<Option<LocatedScreen>, OcrError> {
    let Some(rects) = regions(frame.width(), frame.height(), interface) else {
        return Ok(None);
    };
    let mut reads = Vec::with_capacity(3);
    for index in 0..rects.len() {
        if cancelled() {
            return Ok(None);
        }
        let Some(card) = observe_slot_unless(engine, frame, interface, index, &cancelled)? else {
            return Ok(None);
        };
        reads.push(card);
    }
    let observations: [SlotObservation; 3] = reads.try_into().expect("three regions");
    let [left, centre, right] = observations.each_ref().map(|card| card.output.text());
    let [left_complete, centre_complete, right_complete] =
        observations.each_ref().map(|card| card.complete);
    let rank = maximum_rank(&frame);
    // Pixel-confirmed geometry can preserve a partially readable comparison. A completely
    // unreadable pair still supplies no Riven text evidence.
    if let Some(occupied) = comparison_occupancy(&frame, interface) {
        let (old, new, old_complete, new_complete) = match occupied {
            [true, true, false] => (&left, &centre, left_complete, centre_complete),
            [false, true, true] => (&centre, &right, centre_complete, right_complete),
            _ => unreachable!("comparison occupancy contains two slots"),
        };
        if stat_block(old) || stat_block(new) {
            return Ok(Some(LocatedScreen {
                occupied,
                observations,
                screen: Screen::Comparison(Comparison {
                    old: old.clone(),
                    new: new.clone(),
                    rank,
                    old_complete,
                    new_complete,
                }),
            }));
        }
    }
    if !stat_block(&centre) {
        return Ok(None);
    }
    match (stat_block(&left), stat_block(&right)) {
        (true, false) => Ok(Some(LocatedScreen {
            occupied: [true, true, false],
            observations,
            screen: Screen::Comparison(Comparison {
                old: left,
                new: centre,
                rank,
                old_complete: left_complete,
                new_complete: centre_complete,
            }),
        })),
        (false, true) => Ok(Some(LocatedScreen {
            occupied: [false, true, true],
            observations,
            screen: Screen::Comparison(Comparison {
                old: centre,
                new: right,
                rank,
                old_complete: centre_complete,
                new_complete: right_complete,
            }),
        })),
        (false, false) if single_card_background(&frame) => Ok(Some(LocatedScreen {
            occupied: [false, true, false],
            observations,
            screen: Screen::Current(Current {
                text: centre,
                rank,
                complete: centre_complete,
            }),
        })),
        _ => Ok(None),
    }
}

/// Read one calibrated card slot, without requesting OCR for the other slots.
/// The caller must independently establish which slot belongs to the active card.
pub fn read_slot_unless(
    engine: &mut dyn OcrEngine,
    frame: ImageView<'_>,
    interface: Interface,
    slot: usize,
    cancelled: impl Fn() -> bool,
) -> Result<Option<Current>, OcrError> {
    Ok(
        observe_slot_unless(engine, frame, interface, slot, cancelled)?.map(|observation| {
            Current {
                text: observation.output.text(),
                rank: observation.rank,
                complete: observation.complete,
            }
        }),
    )
}

/// Retain OCR boxes for bounded evidence-based cycle repairs.
pub fn observe_slot_unless(
    engine: &mut dyn OcrEngine,
    frame: ImageView<'_>,
    interface: Interface,
    slot: usize,
    cancelled: impl Fn() -> bool,
) -> Result<Option<SlotObservation>, OcrError> {
    let Some(rect) = regions(frame.width(), frame.height(), interface)
        .and_then(|rects| rects.get(slot).copied())
    else {
        return Ok(None);
    };
    if cancelled() {
        return Ok(None);
    }
    let crop = frame.crop(rect)?;
    let mut output = engine.recognize_text(&OcrRequest {
        image: crop,
        layout: Layout::Block,
        charset: Charset::Any,
        max_choices: 0,
    })?;
    if cancelled() {
        return Ok(None);
    }
    let mut retries_work =
        retry_uncertain_continuations(engine, &crop, &mut output, slot, &cancelled).is_ok();
    if cancelled() {
        return Ok(None);
    }
    if stat_block(&output.text()) {
        retries_work &=
            retry_border_artifacts(engine, &crop, &mut output, slot, &cancelled).is_ok();
    }
    if cancelled() {
        return Ok(None);
    }
    // An engine error in an optional retry ends the optional retries for this slot.
    if retries_work {
        let _ = rereads::retry_ornaments_and_floor(engine, &crop, &mut output, slot, &cancelled);
    }
    if cancelled() {
        return Ok(None);
    }
    Ok(Some(SlotObservation {
        complete: complete_card(&crop, &output, slot),
        output,
        region: rect,
        rank: (slot == 1).then(|| maximum_rank(&frame)).flatten(),
    }))
}

/// Determine comparison occupancy from calibrated card pixels before requesting text OCR.
/// Unrecognized backgrounds or transitions return no geometry.
pub fn comparison_occupancy(frame: &ImageView<'_>, interface: Interface) -> Option<[bool; 3]> {
    regions(frame.width(), frame.height(), interface)?;
    let bpp = match frame.format() {
        crate::PixelFormat::Rgb8 => 3,
        crate::PixelFormat::Rgba8 => 4,
        crate::PixelFormat::Gray8 => return None,
    };
    let measure = |x: u32, width: u32| {
        let mut neutral = 0usize;
        let mut bright = 0usize;
        for sy in 0..90 {
            let y = (870 + sy * 2) * frame.height() / 1440;
            let row = frame.row(y);
            for sx in 0..120 {
                let x = (x + sx * width / 120) * frame.width() / 2560;
                let at = x as usize * bpp;
                let (r, g, b) = (row[at], row[at + 1], row[at + 2]);
                neutral += usize::from(r < 100 && r.abs_diff(g) < 15 && b.abs_diff(g) < 15);
                bright +=
                    usize::from(r > 140 && r.saturating_sub(g) > 30 && b.saturating_sub(g) > 60);
            }
        }
        (neutral, bright)
    };
    let (centre_neutral, centre_bright) = measure(1100, 350);
    if centre_neutral <= 120 * 90 / 5 || centre_bright <= 120 * 90 / 50 {
        return None;
    }
    let left = measure(690, 240).0 > 120 * 90 / 10;
    let right = measure(1650, 240).0 > 120 * 90 / 10;
    match (left, right) {
        (true, false) if empty_side_background(frame, 2) => Some([true, true, false]),
        (false, true) if empty_side_background(frame, 0) => Some([false, true, true]),
        _ => None,
    }
}

// A dim side card's border can be mistaken for a final digit on a wrapped stat name. Re-read
// that physical row within the independently measured text inset. A retry is accepted only when
// it has high confidence and exactly agrees with the original alphabetic continuation.
fn retry_uncertain_continuations(
    engine: &mut dyn OcrEngine,
    crop: &ImageView<'_>,
    output: &mut crate::OcrOutput,
    slot: usize,
    cancelled: &impl Fn() -> bool,
) -> Result<(), OcrError> {
    let scale = crop.width() as f64 / [380.0, 450.0, 420.0][slot];
    let inset = ([70.0, 50.0, 90.0][slot] * scale).round() as u32;
    if crop.width() <= inset.saturating_mul(2) {
        return Ok(());
    }
    let mut seen_stat = false;
    for line in &mut output.lines {
        let original = line
            .words
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if original.to_ascii_lowercase().contains("mr")
            && original.chars().any(|c| c.is_ascii_digit())
        {
            break;
        }
        if original.starts_with(['+', '-', 'x', 'X']) {
            seen_stat = true;
            continue;
        }
        if !seen_stat
            || line.confidence >= 0.90
            || !original.chars().next().is_some_and(char::is_alphabetic)
        {
            continue;
        }
        let Some(expected) = original.strip_suffix('1') else {
            continue;
        };
        if expected
            .chars()
            .any(|c| !c.is_alphabetic() && !c.is_whitespace())
            || cancelled()
        {
            continue;
        }
        let y = line.bbox.y.saturating_sub(1);
        let height = line
            .bbox
            .height
            .saturating_add(2)
            .min(crop.height().saturating_sub(y));
        if height == 0 {
            continue;
        }
        let row = crop.crop(PixelRect {
            x: inset,
            y,
            width: crop.width() - inset * 2,
            height,
        })?;
        let retry = engine.recognize_text(&OcrRequest {
            image: row,
            layout: Layout::SingleLine,
            charset: Charset::Any,
            max_choices: 0,
        })?;
        if cancelled() {
            return Ok(());
        }
        if let [replacement] = retry.lines.as_slice()
            && replacement.confidence >= 0.90
            && replacement
                .words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
                .eq_ignore_ascii_case(expected)
        {
            line.words = replacement.words.clone();
            line.confidence = replacement.confidence;
        }
    }
    Ok(())
}

// A card's illuminated edge can bleed into block OCR. When that produces a character before
// a printed sign, retry the affected line and title inside the measured panel. Only two matching
// high-confidence reads of the same physical row can remove the extra edge characters.
fn retry_border_artifacts(
    engine: &mut dyn OcrEngine,
    crop: &ImageView<'_>,
    output: &mut crate::OcrOutput,
    slot: usize,
    cancelled: &impl Fn() -> bool,
) -> Result<(), OcrError> {
    let text = |line: &crate::OcrLine| {
        line.words
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let has_border_artifact = output.lines.iter().any(|line| {
        let line = text(line);
        !line.starts_with(['+', '-'])
            && line.find(['+', '-']).is_some_and(|at| at > 0)
            && line.chars().any(|c| c.is_ascii_digit())
    });
    if !has_border_artifact {
        return Ok(());
    }
    let scale = crop.width() as f64 / [380.0, 450.0, 420.0][slot];
    let inset = ([70.0, 50.0, 90.0][slot] * scale).round() as u32;
    if crop.width() <= inset.saturating_mul(2) {
        return Ok(());
    }
    let mut title_seen = false;
    let mut seen_stat = false;
    for line in &mut output.lines {
        let original = text(line);
        if original.to_ascii_lowercase().contains("mr")
            && original.chars().any(|c| c.is_ascii_digit())
        {
            break;
        }
        let title = !title_seen && !seen_stat && original.split_whitespace().count() >= 2;
        title_seen |= title;
        let signed =
            original.starts_with(['+', '-']) || original.find(['+', '-']).is_some_and(|at| at > 0);
        seen_stat |= signed;
        let prefix = original.chars().next().is_some_and(|c| c.is_ascii_digit());
        if !(title || prefix || (signed && !original.starts_with(['+', '-']))) || cancelled() {
            continue;
        }
        let y = line.bbox.y.saturating_sub(1);
        let height = line
            .bbox
            .height
            .saturating_add(2)
            .min(crop.height().saturating_sub(y));
        if height == 0 {
            continue;
        }
        let row = crop.crop(PixelRect {
            x: inset,
            y,
            width: crop.width() - inset * 2,
            height,
        })?;
        let raw = engine.recognize_text(&OcrRequest {
            image: row,
            layout: Layout::SingleLine,
            charset: Charset::Any,
            max_choices: 0,
        })?;
        let [replacement] = raw.lines.as_slice() else {
            continue;
        };
        let candidate = text(replacement);
        if replacement.confidence < 0.90 || !safe_border_replacement(&original, &candidate, signed)
        {
            continue;
        }
        let prepared = crate::image::prep::prepare_view(&row);
        if cancelled() {
            return Ok(());
        }
        let check = engine.recognize_text(&OcrRequest {
            image: prepared.view(),
            layout: Layout::SingleLine,
            charset: Charset::Any,
            max_choices: 0,
        })?;
        if let [confirmed] = check.lines.as_slice()
            && confirmed.confidence >= 0.90
            && text(confirmed) == candidate
        {
            line.words = replacement.words.clone();
            line.confidence = replacement.confidence;
        }
    }
    Ok(())
}

fn signed_number(value: &str) -> Option<String> {
    let start = value.find(['+', '-'])?;
    Some(
        value[start..]
            .chars()
            .take_while(|c| matches!(c, '+' | '-' | '.' | '0'..='9'))
            .collect(),
    )
}

fn safe_border_replacement(original: &str, candidate: &str, signed: bool) -> bool {
    !candidate.is_empty()
        && candidate != original
        && original.contains(candidate)
        && original.len().saturating_sub(candidate.len()) <= 4
        && (!signed || signed_number(original) == signed_number(candidate))
}

// The calibrated centered card has a dark, neutral text panel with bright purple text. Both side
// regions must independently show the measured purple background, with no dark neutral card
// panel. An OCR miss on a dim comparison card therefore cannot turn it into a single card.
/// Establish the calibrated selected-card layout from pixels.
pub fn selected_geometry(frame: &ImageView<'_>, interface: Interface) -> bool {
    regions(frame.width(), frame.height(), interface).is_some() && single_card_background(frame)
}

fn single_card_background(frame: &ImageView<'_>) -> bool {
    use crate::PixelFormat;
    let bpp = match frame.format() {
        PixelFormat::Rgb8 => 3,
        PixelFormat::Rgba8 => 4,
        PixelFormat::Gray8 => return false,
    };
    let measure = |x: u32, width: u32| {
        let mut neutral = 0usize;
        let mut purple = 0usize;
        let mut bright = 0usize;
        for sy in 0..90 {
            let y = (870 + sy * 2) * frame.height() / 1440;
            let row = frame.row(y);
            for sx in 0..120 {
                let x = (x + sx * width / 120) * frame.width() / 2560;
                let at = x as usize * bpp;
                let (r, g, b) = (row[at], row[at + 1], row[at + 2]);
                if r < 100 && r.abs_diff(g) < 15 && b.abs_diff(g) < 15 {
                    neutral += 1;
                }
                if r > 35 && b.saturating_sub(r) > 10 && b.saturating_sub(g) > 25 {
                    purple += 1;
                }
                if r > 140 && r.saturating_sub(g) > 30 && b.saturating_sub(g) > 60 {
                    bright += 1;
                }
            }
        }
        (neutral, purple, bright)
    };
    let (centre_neutral, _, centre_bright) = measure(1100, 350);
    let (left_neutral, left_purple, _) = measure(690, 240);
    let (right_neutral, right_purple, _) = measure(1650, 240);
    let samples = 120 * 90;
    centre_neutral > samples / 5
        && centre_bright > samples / 50
        && left_neutral < samples * 3 / 100
        && right_neutral < samples * 3 / 100
        && left_purple > samples / 5
        && right_purple > samples / 5
}

/// Confirm the empty comparison side still has the measured purple background and no card panel.
/// Unknown themes or backgrounds fail this proof and force a fresh OCR read.
pub fn empty_side_background(frame: &ImageView<'_>, slot: usize) -> bool {
    use crate::PixelFormat;
    let bpp = match frame.format() {
        PixelFormat::Rgb8 => 3,
        PixelFormat::Rgba8 => 4,
        PixelFormat::Gray8 => return false,
    };
    let x = match slot {
        0 => 690,
        2 => 1650,
        _ => return false,
    };
    let mut neutral = 0usize;
    let mut purple = 0usize;
    for sy in 0..90 {
        let y = (870 + sy * 2) * frame.height() / 1440;
        let row = frame.row(y);
        for sx in 0..120 {
            let x = (x + sx * 2) * frame.width() / 2560;
            let at = x as usize * bpp;
            let (r, g, b) = (row[at], row[at + 1], row[at + 2]);
            neutral += usize::from(r < 100 && r.abs_diff(g) < 15 && b.abs_diff(g) < 15);
            purple += usize::from(r > 35 && b.saturating_sub(r) > 10 && b.saturating_sub(g) > 25);
        }
    }
    let samples = 120 * 90;
    neutral < samples * 3 / 100 && purple > samples / 5
}

fn stat_block(text: &str) -> bool {
    text.lines()
        .filter(|line| {
            let line = line.trim();
            line.starts_with(['+', '-', 'x', 'X']) && line.chars().any(|c| c.is_ascii_digit())
        })
        .take(2)
        .count()
        == 2
}

/// The independently observed rank of the focused centre card.
pub fn focused_rank(frame: &ImageView<'_>, interface: Interface) -> Option<u8> {
    regions(frame.width(), frame.height(), interface)?;
    maximum_rank(frame)
}

// Eight bright cyan diamonds on the selected, centred card prove rank eight. Other ranks and
// colour/scale settings are deliberately unknown rather than inferred from a partial pattern.
fn maximum_rank(frame: &ImageView<'_>) -> Option<u8> {
    use crate::PixelFormat;
    let bpp = match frame.format() {
        PixelFormat::Rgb8 => 3,
        PixelFormat::Rgba8 => 4,
        PixelFormat::Gray8 => return None,
    };
    let scale = |n: u32| (u64::from(n) * u64::from(frame.width()) / 2560) as usize;
    let row = frame.row(scale(1184) as u32);
    for i in 0..8 {
        let x = scale(1210 + i * 21) * bpp;
        let (r, g, b) = (row[x], row[x + 1], row[x + 2]);
        if g < 170 || b < 200 || g.saturating_sub(r) < 20 || b.saturating_sub(g) < 15 {
            return None;
        }
    }
    for i in 0..7 {
        let centre = scale(1210 + i * 21) * bpp;
        let gap = scale(1220 + i * 21) * bpp;
        if row[centre + 1].saturating_sub(row[gap + 1]) < 35
            || row[centre + 2].saturating_sub(row[gap + 2]) < 30
        {
            return None;
        }
    }
    Some(8)
}

/// Check text rows independently of OCR's projection detector. The restricted purple colour and
/// geometry describe the measured Full interface; an unknown colour or ambiguous row is not
/// evidence of a complete shape. This is deliberately stricter than the comparison gate.
pub fn complete_card(crop: &ImageView<'_>, output: &crate::OcrOutput, slot: usize) -> bool {
    use crate::PixelFormat;
    let bpp = match crop.format() {
        PixelFormat::Rgb8 => 3,
        PixelFormat::Rgba8 => 4,
        PixelFormat::Gray8 => return false,
    };
    let scale = crop.width() as f64 / [380.0, 450.0, 420.0].get(slot).copied().unwrap_or(0.0);
    if !scale.is_finite() || !(0.5..=4.0).contains(&scale) {
        return false;
    }
    let line_text = |line: &crate::OcrLine| {
        line.words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let Some(first) = output.lines.iter().position(|line| {
        let text = line_text(line);
        let multiplier = text
            .strip_prefix(['x', 'X'])
            .and_then(|rest| rest.chars().next())
            .is_some_and(|character| character.is_ascii_digit() || character == '.');
        text.split_whitespace().count() >= 2
            && !text.starts_with(['+', '-'])
            && !multiplier
            && text.chars().any(char::is_alphabetic)
    }) else {
        return false;
    };
    let stop = if slot == 1 {
        crop.height()
    } else {
        (233.0 * scale).round() as u32
    }
    .min(crop.height());
    let lines: Vec<_> = output.lines[first..]
        .iter()
        .take_while(|line| {
            let text = line_text(line).to_ascii_lowercase();
            !(text.contains("mr") && text.chars().any(|c| c.is_ascii_digit())) && line.bbox.y < stop
        })
        .collect();
    if lines.len() < 3 || lines.iter().any(|line| line.confidence < 0.90) {
        return false;
    }
    let start = lines[0].bbox.y.min(stop);
    let inset = ([70.0, 50.0, 90.0][slot] * scale).round() as u32;
    if crop.width() <= inset.saturating_mul(2) {
        return false;
    }
    let (red, rg, bg) = if slot == 1 {
        (140, 30, 60)
    } else {
        (60, 15, 30)
    };
    let minimum = (8.0 * scale).round().max(4.0) as usize;
    let mut ink = Vec::new();
    for y in start..stop {
        let row = crop.row(y);
        let count = (inset..crop.width() - inset)
            .filter(|x| {
                let pos = *x as usize * bpp;
                let (r, g, b) = (row[pos], row[pos + 1], row[pos + 2]);
                r > red && r.saturating_sub(g) > rg && b.saturating_sub(g) > bg
            })
            .count();
        ink.push(count >= minimum);
    }
    // Close one-pixel antialias gaps without joining neighbouring text lines.
    for i in 1..ink.len().saturating_sub(1) {
        if !ink[i] && ink[i - 1] && ink[i + 1] {
            ink[i] = true;
        }
    }
    let min_height = (5.0 * scale).round().max(3.0) as usize;
    let mut groups = Vec::new();
    let mut begin = None;
    for i in 0..=ink.len() {
        let on = i < ink.len() && ink[i];
        if on && begin.is_none() {
            begin = Some(i);
        }
        if !on
            && let Some(a) = begin.take()
            && i - a >= min_height
        {
            groups.push((start + a as u32, start + i as u32));
        }
    }
    if !rereads::merge_descender_slivers(&mut groups, lines.len(), scale) {
        return false;
    }
    groups.len() == lines.len()
        && groups.iter().zip(lines).all(|(&(top, bottom), line)| {
            let mid = top + (bottom - top) / 2;
            mid >= line.bbox.y && mid <= line.bbox.y.saturating_add(line.bbox.height)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn optional_row_retry_failure_keeps_the_mandatory_block_read() {
        use crate::{OcrLine, OcrOutput, OcrWord, PixelFormat, fake::FakeEngine};
        use std::time::Duration;
        let block = |rows: &[(&str, f32)]| OcrOutput {
            lines: rows
                .iter()
                .enumerate()
                .map(|(i, (text, confidence))| {
                    let bbox = PixelRect {
                        x: 50,
                        y: 20 + i as u32 * 30,
                        width: 200,
                        height: 20,
                    };
                    OcrLine {
                        words: vec![OcrWord {
                            text: (*text).into(),
                            confidence: *confidence,
                            bbox,
                            symbols: vec![],
                        }],
                        bbox,
                        confidence: *confidence,
                    }
                })
                .collect(),
            elapsed: Duration::ZERO,
        };
        let pixels = vec![0; 2560 * 1440 * 3];
        let frame = ImageView::new(2560, 1440, 2560 * 3, PixelFormat::Rgb8, &pixels).unwrap();
        for uncertain in ["Combo Count1", "二+9.2s Combo Duration1"] {
            let mut fake = FakeEngine::new();
            let old = block(&[
                ("Test Weapon", 0.99),
                ("+100% Damage", 0.99),
                ("+200% Critical Damage", 0.99),
                (uncertain, 0.80),
            ]);
            let centre = block(&[
                ("Test Weapon", 0.99),
                ("+100% Damage", 0.99),
                ("+200% Critical Damage", 0.99),
            ]);
            fake.script()
                .push(Ok(old))
                .push(Err(OcrError::Engine("optional retry")))
                .push(Ok(centre))
                .push(Ok(block(&[])));
            let found = read_located_unless(&mut fake, frame, Interface::Full, || false)
                .unwrap()
                .unwrap();
            let Screen::Comparison(cards) = found.screen else {
                panic!("comparison expected")
            };
            assert!(cards.old.contains(uncertain));
            assert!(!cards.old_complete);
        }
        let mut fake = FakeEngine::always(Err(OcrError::Engine("mandatory block")));
        assert!(read_located_unless(&mut fake, frame, Interface::Full, || false).is_err());
    }
    #[test]
    fn border_retry_does_not_accept_a_clipped_numeric_token() {
        assert!(safe_border_replacement(
            "二+9.2s Combo Duration1",
            "+9.2s Combo Duration",
            true
        ));
        assert!(!safe_border_replacement("二+9.25% Damage", "+9.2", true));
        assert!(!safe_border_replacement(
            "二+9.25% Damage",
            "+9.2% Damage",
            true
        ));
    }
    #[test]
    fn two_stat_card_requires_every_visible_row_to_be_read() {
        let mut pixels = vec![0; 450 * 275 * 3];
        let ink = |pixels: &mut [u8], top: usize| {
            for y in top..top + 8 {
                for x in 60..80 {
                    let at = (y * 450 + x) * 3;
                    pixels[at..at + 3].copy_from_slice(&[200, 50, 200]);
                }
            }
        };
        for y in [10, 40, 70] {
            ink(&mut pixels, y);
        }
        let lines = [
            (10, "Ether Daggers"),
            (40, "+100% Heat"),
            (70, "+100% Damage"),
        ]
        .into_iter()
        .map(|(y, text)| {
            let bbox = PixelRect {
                x: 60,
                y,
                width: 20,
                height: 8,
            };
            crate::OcrLine {
                words: vec![crate::OcrWord {
                    text: text.into(),
                    confidence: 1.0,
                    bbox,
                    symbols: vec![],
                }],
                bbox,
                confidence: 1.0,
            }
        })
        .collect();
        let mut output = crate::OcrOutput {
            lines,
            elapsed: std::time::Duration::ZERO,
        };
        fn view(pixels: &[u8]) -> ImageView<'_> {
            ImageView::new(450, 275, 450 * 3, crate::PixelFormat::Rgb8, pixels).unwrap()
        }
        assert!(complete_card(&view(&pixels), &output, 1));
        output.lines[0].words[0].text = "Xoris Visi".into();
        assert!(complete_card(&view(&pixels), &output, 1));
        output.lines[0].words[0].text = "x1.7 Damage".into();
        assert!(!complete_card(&view(&pixels), &output, 1));
        output.lines[0].words[0].text = "Ether Daggers".into();
        ink(&mut pixels, 100);
        assert!(
            !complete_card(&view(&pixels), &output, 1),
            "an unread physical curse makes the shape unknown"
        );
    }
    #[test]
    fn cancelled_read_stops_before_the_next_region() {
        let pixels = vec![0; 1280 * 720 * 3];
        let image = ImageView::new(1280, 720, 1280 * 3, crate::PixelFormat::Rgb8, &pixels).unwrap();
        let mut engine = crate::fake::FakeEngine::always(Ok(crate::OcrOutput {
            lines: Vec::new(),
            elapsed: std::time::Duration::ZERO,
        }));
        let script = engine.script().clone();
        assert!(
            read_unless(&mut engine, image, Interface::Full, || {
                !script.requests().is_empty()
            })
            .unwrap()
            .is_none()
        );
        assert_eq!(script.requests().len(), 1);
    }
    #[test]
    fn rank_requires_eight_separate_lit_pips() {
        let mut pixels = vec![0; 2560 * 1440 * 3];
        let put = |pixels: &mut [u8], x: usize, rgb: [u8; 3]| {
            let at = (1184 * 2560 + x) * 3;
            pixels[at..at + 3].copy_from_slice(&rgb);
        };
        for i in 0..8 {
            put(&mut pixels, 1210 + i * 21, [158, 210, 243]);
        }
        for i in 0..7 {
            put(&mut pixels, 1220 + i * 21, [65, 120, 162]);
        }
        let read = |pixels: &[u8]| {
            maximum_rank(
                &ImageView::new(2560, 1440, 2560 * 3, crate::PixelFormat::Rgb8, pixels).unwrap(),
            )
        };
        assert_eq!(read(&pixels), Some(8));
        put(&mut pixels, 1210 + 7 * 21, [65, 120, 162]);
        assert_eq!(read(&pixels), None);
        put(&mut pixels, 1210 + 7 * 21, [158, 210, 243]);
        put(&mut pixels, 1220 + 3 * 21, [158, 210, 243]);
        assert_eq!(read(&pixels), None, "a cyan bar is not eight pips");
    }
}
