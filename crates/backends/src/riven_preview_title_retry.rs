//! Bounded same-frame reread of a missing title, backed by measured body rows.
use super::identity;
use recognize::{Charset, ImageView, Layout, OcrEngine, OcrOutput, OcrRequest, riven_preview};
use riven::RivenExport;

pub(super) fn repair_unless(
    frame: &ImageView<'_>,
    located: &riven_preview::Located,
    output: OcrOutput,
    engine: &mut dyn OcrEngine,
    export: Option<&RivenExport>,
    context: (
        &riven_preview::SideLabels,
        Option<&warframe_acquisition::CatalogIndex>,
    ),
    cancelled: impl Fn() -> bool,
) -> Option<OcrOutput> {
    let (side, catalog) = context;
    if cancelled() {
        return None;
    }
    let Some(data) = export.filter(|data| data.is_usable()) else {
        return Some(output);
    };
    let Some((rect, prefix)) = riven_preview::missing_title_band(frame, located, &output) else {
        return Some(output);
    };
    let Ok(crop) = frame.crop(rect) else {
        return Some(output);
    };
    let read = engine.recognize_text(&OcrRequest {
        image: crop,
        layout: Layout::SingleLine,
        charset: Charset::Any,
        max_choices: 0,
    });
    if cancelled() {
        return None;
    }
    let Ok(read) = read else { return Some(output) };
    let mut lines = read.lines.into_iter();
    let Some(mut line) = lines.next() else {
        return Some(output);
    };
    if lines.next().is_some() {
        return Some(output);
    }
    if !(0.90..=1.0).contains(&line.confidence)
        || line.words.is_empty()
        || line
            .words
            .iter()
            .any(|w| !(0.90..=1.0).contains(&w.confidence))
    {
        return Some(output);
    }
    let title = line
        .words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if !identity::side_agrees(data, &title, side)
        || (side.fits_in.is_some() && identity::exact_side_weapon(data, side).is_none())
    {
        return Some(output);
    }
    let Some((_, weapon, weapon_words)) =
        super::super::riven_overlay::identify_weapon_prefix(data, &title)
    else {
        return Some(output);
    };
    let weapon_prefix = title
        .split_whitespace()
        .take(weapon_words)
        .collect::<Vec<_>>()
        .join(" ");
    if !weapon_prefix.eq_ignore_ascii_case(&weapon.name) {
        return Some(output);
    }
    if identity::find_with_side(data, &title, catalog, side).is_none() {
        return Some(output);
    }
    let suffix = line
        .words
        .iter()
        .skip(weapon_words)
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if !suffix.is_empty() && !identity::known_affix(data, &suffix, &weapon.category) {
        line.words.truncate(weapon_words);
    }
    let dy = rect.y - located.regions.text.y;
    line.bbox.y += dy;
    for word in &mut line.words {
        word.bbox.y += dy;
    }
    let mut candidate = output.clone();
    candidate.lines.splice(..prefix, [line]);
    if riven_preview::complete_card(frame, located, &candidate) {
        Some(candidate)
    } else {
        Some(output)
    }
}
