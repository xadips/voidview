//! Projection of already located and OCR-read chat-link Riven cards.
//!
//! The detector owns pixel identity and the caller owns its fingerprint. This module only
//! projects one observation; it does not merge readings from different cards.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use overlay::RivenStatView;
use recognize::{ImageView, Interface, OcrEngine, OcrError, riven_preview};
use riven::{RivenExport, Unit, cycle, stat_name};

#[path = "riven_preview_identity.rs"]
mod identity;
use identity::{
    exact_side_weapon, find_with_side, joined_title_boundaries, recover_ambiguous_title,
    side_agrees,
};

#[path = "riven_preview_digit_retry.rs"]
mod digit_retry;
#[path = "riven_preview_normalize.rs"]
mod normalize;
use normalize::normalize_body;
#[path = "riven_preview_retry.rs"]
mod retry;
#[path = "riven_preview_side.rs"]
mod side;
#[path = "riven_preview_tight_title.rs"]
mod tight_title;
#[path = "riven_preview_title_retry.rs"]
mod title_retry;

#[path = "riven_preview_tracking.rs"]
mod tracking;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Preview {
    pub(crate) title: String,
    pub(crate) rank: Option<u8>,
    pub(crate) stats: Vec<RivenStatView>,
    pub(crate) complete: bool,
    pub(crate) verdict: Option<String>,
}

/// A preview requires a title and two distinct plausible stat rows. With export data present,
/// those rows must match an exported stat name and unit. Offline, they remain a partial read.
#[cfg(test)]
pub(crate) fn project(
    text: &str,
    rank: Option<u8>,
    covered: bool,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> Option<Preview> {
    project_with_side(text, rank, covered, export, catalog, &Default::default())
}

fn project_with_side(
    text: &str,
    rank: Option<u8>,
    covered: bool,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    side: &riven_preview::SideLabels,
) -> Option<Preview> {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = lines.next()?;
    let mut rows: Vec<_> = lines.collect();
    // Only a hyphenated title may continue onto the following alphabetic row.
    let has_wrapped_title = first.ends_with('-')
        && rows
            .first()
            .is_some_and(|row| !row.is_empty() && row.chars().all(|c| c.is_ascii_lowercase()));
    let mut title = if has_wrapped_title {
        format!("{}{}", first, rows.remove(0))
    } else {
        first.to_owned()
    };
    if let Some(data) = export {
        for boundary in joined_title_boundaries(data, &title, side)
            .into_iter()
            .rev()
        {
            title.insert(boundary, ' ');
        }
    }
    if !valid_title(&title) {
        return None;
    }
    if let Some(data) = export
        && side_agrees(data, &title, side)
        && let Some((_, weapon, count)) = super::riven_overlay::identify_weapon_prefix(data, &title)
    {
        let suffix = title
            .split_whitespace()
            .skip(count)
            .collect::<Vec<_>>()
            .join(" ");
        title = if suffix.is_empty()
            || (has_wrapped_title
                && !data.affixes.is_empty()
                && !identity::known_affix(data, &suffix, &weapon.category))
        {
            weapon.name.clone()
        } else {
            format!("{} {suffix}", weapon.name)
        };
    }
    let (body, qualifiers_verified) = normalize_body(&rows, export);
    let parsed = cycle::parse_stats(&body);
    let export = export.filter(|data| data.is_usable());
    let mut names = BTreeSet::new();
    let mut selected = Vec::new();
    for stat in &parsed {
        if plausible(stat)
            && export.is_none_or(|data| known(data, stat))
            && names.insert(cycle::canonical_stat_name(&stat.name).to_lowercase())
        {
            selected.push(RivenStatView {
                text: stat.text.clone(),
                ..Default::default()
            });
        }
    }
    if selected.len() < 2 {
        return None;
    }
    let complete = covered
        && qualifiers_verified
        && body
            .lines()
            .next()
            .is_some_and(|line| !cycle::parse_stats(line).is_empty())
        && export.is_some()
        && (2..=4).contains(&parsed.len())
        && selected.len() == parsed.len()
        && !cycle::has_unread_stat(&body);
    let rank = rank.filter(|rank| *rank <= riven::formula::MAX_RANK);
    if complete {
        let weapon = export.and_then(|data| find_with_side(data, &title, catalog, side));
        let graded = super::riven_overlay::roll(&body, true, rank, weapon, export);
        if graded.len() == selected.len() {
            selected = graded;
        }
    }
    selected.truncate(4);
    Some(Preview {
        title,
        rank,
        stats: selected,
        complete,
        verdict: None,
    })
}

pub(crate) fn expected_sheet_entry(
    weapon: &riven::Weapon,
    class: riven::RivenClass,
    entry: &riven::SheetEntry,
) -> bool {
    let expected = if weapon.category == "SentinelWeapons" {
        riven::SheetTab::Companion
    } else {
        riven::SheetTab::of_class(class)
    };
    entry.tab == expected && entry.weapon.eq_ignore_ascii_case(&weapon.name)
}

#[cfg(test)]
fn apply_verdict(
    preview: &mut Preview,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    sheet: Option<&riven::Sheet>,
) {
    apply_verdict_with_side(preview, export, catalog, sheet, &Default::default());
}

fn apply_verdict_with_side(
    preview: &mut Preview,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    sheet: Option<&riven::Sheet>,
    side: &riven_preview::SideLabels,
) {
    preview.verdict = None;
    if !preview.complete {
        return;
    }
    let Some((data, sheet)) = export.zip(sheet) else {
        return;
    };
    let Some((weapon, class)) = find_with_side(data, &preview.title, catalog, side) else {
        return;
    };
    let Some(entry) = sheet.lookup(&weapon.name, class, Some(&weapon.category)) else {
        return;
    };
    if !expected_sheet_entry(weapon, class, entry) {
        return;
    }
    let mut buffs = Vec::new();
    let mut curse = None;
    for displayed in &preview.stats {
        let mut parsed = cycle::parse_stats(&displayed.text);
        if parsed.len() != 1 {
            return;
        }
        let stat = parsed.remove(0);
        let Some((tag, base)) = super::riven_overlay::stat_base(data, class, &stat.name) else {
            return;
        };
        match cycle::is_curse(&stat, tag, base) {
            Some(false) => buffs.push(tag),
            Some(true) if curse.is_none() => curse = Some(tag),
            _ => return,
        }
    }
    if !(2..=3).contains(&buffs.len()) {
        return;
    }
    preview.verdict = riven::assess(entry, &buffs, curse).map(|v| v.rating.label().to_owned());
}

pub(crate) enum Look {
    Absent,
    Cancelled,
    Present(Option<Preview>),
}

#[derive(Default)]
pub(crate) struct Cache {
    fingerprint: Option<riven_preview::Fingerprint>,
    fingerprint_region: Option<recognize::PixelRect>,
    fingerprint_frame_size: Option<(u32, u32)>,
    title_offset: Option<usize>,
    best: Option<Preview>,
    best_text: Option<String>,
    best_covered: bool,
    uncertain_title: Option<PendingTitle>,
    side: riven_preview::SideLabels,
    catalog: Option<Arc<warframe_acquisition::CatalogIndex>>,
    sheet: Option<Arc<riven::Sheet>>,
    sheet_dirty: bool,
    affixes_ready: bool,
    digit_export_ready: bool,
    attempts: u8,
    retry_at: Option<Instant>,
    last_error: Option<OcrError>,
    rank_mismatches: u8,
    text_mismatches: u8,
    prepared_change: Option<bool>,
}

impl Cache {
    pub(crate) fn reset(&mut self) {
        let sheet = self.sheet.take();
        *self = Self {
            sheet,
            ..Self::default()
        };
    }

    pub(crate) fn set_sheet(&mut self, sheet: Option<Arc<riven::Sheet>>) {
        self.sheet_dirty |= match (&self.sheet, &sheet) {
            (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
            (None, None) => false,
            _ => true,
        };
        self.sheet = sheet;
    }

    pub(crate) fn retry_remaining(&self) -> bool {
        self.attempts < 3
    }

    fn refresh_evidence(
        &mut self,
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
    ) {
        if let (Some((output, title_rows)), Some(best)) = (&self.uncertain_title, &self.best)
            && !best.complete
            && let Some(text) =
                identity::recover_verified_wrapped_title(output, *title_rows, export, &self.side)
                    .or_else(|| recover_ambiguous_title(output, *title_rows, export, &self.side))
                    .or_else(|| recover_side_title(output, *title_rows, export, &self.side))
            && let Some(mut candidate) = project_with_side(
                &text,
                best.rank,
                true,
                export,
                catalog.map(Arc::as_ref),
                &self.side,
            )
            && candidate.complete
            && best.stats.iter().all(|old| {
                candidate
                    .stats
                    .iter()
                    .any(|stat| row_preserved(&old.text, &stat.text))
            })
        {
            apply_verdict_with_side(
                &mut candidate,
                export,
                catalog.map(Arc::as_ref),
                self.sheet.as_deref(),
                &self.side,
            );
            self.best = Some(candidate);
            self.best_text = Some(text);
            self.best_covered = true;
            self.uncertain_title = None;
        }
        if self.sheet_dirty || !super::riven_overlay::same_catalog(self.catalog.as_ref(), catalog) {
            if let (Some(text), Some(best)) = (&self.best_text, &self.best)
                && let Some(refreshed) = project_with_side(
                    text,
                    best.rank,
                    self.best_covered,
                    export,
                    catalog.map(Arc::as_ref),
                    &self.side,
                )
            {
                let mut refreshed = refreshed;
                apply_verdict_with_side(
                    &mut refreshed,
                    export,
                    catalog.map(Arc::as_ref),
                    self.sheet.as_deref(),
                    &self.side,
                );
                self.best = Some(refreshed);
            }
            self.catalog = catalog.cloned();
            self.sheet_dirty = false;
        }
    }

    fn refresh_retry_context(
        &mut self,
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
    ) {
        let digit_new_export =
            export.is_some_and(RivenExport::is_usable) && !self.digit_export_ready;
        let digit_new_catalog = catalog.is_some()
            && !super::riven_overlay::same_catalog(self.catalog.as_ref(), catalog);
        self.digit_export_ready |= digit_new_export;
        self.refresh_evidence(export, catalog);
        if self.attempts >= 3
            && (digit_new_export || digit_new_catalog)
            && self.best.as_ref().is_some_and(|best| !best.complete)
            && self
                .best_text
                .as_deref()
                .is_some_and(digit_retry::contains_candidate)
        {
            self.attempts = 2;
            self.retry_at = None;
        }
        let newly_ready = export.is_some_and(|data| data.is_usable() && !data.affixes.is_empty())
            && !self.affixes_ready;
        self.affixes_ready |= newly_ready;
        if newly_ready
            && self.attempts >= 3
            && let Some(data) = export
            && self
                .best
                .as_ref()
                .is_some_and(|best| tight_title::unresolved_affix(best, data, &self.side))
        {
            self.attempts = 2;
            self.retry_at = None;
        }
    }

    pub(crate) fn read(
        &mut self,
        image: &ImageView<'_>,
        engine: &mut dyn OcrEngine,
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Look, OcrError> {
        if cancelled() {
            self.reset();
            return Ok(Look::Cancelled);
        }
        let changed = match self.prepared_change.take() {
            Some(changed) => changed,
            None => {
                let changed = self.changed(image);
                self.prepared_change = None;
                changed
            }
        };
        let Some(located) = riven_preview::locate(image, Interface::Full) else {
            self.reset();
            return Ok(Look::Absent);
        };
        if self.fingerprint.is_none() || changed {
            *self = Self {
                fingerprint: Some(located.fingerprint),
                fingerprint_region: Some(located.regions.text),
                fingerprint_frame_size: Some((image.width(), image.height())),
                sheet: self.sheet.take(),
                ..Self::default()
            };
        }
        if !changed
            && self.text_mismatches > 0
            && let Some(best) = self.best.as_ref().filter(|best| best.complete)
        {
            return Ok(Look::Present(Some(best.clone())));
        }
        self.refresh_retry_context(export, catalog);
        if self.attempts >= 3 || self.retry_at.is_some_and(|at| Instant::now() < at) {
            if self.best.is_none()
                && let Some(error) = &self.last_error
            {
                return Err(error.clone());
            }
            return Ok(Look::Present(self.best.clone()));
        }
        if let Some(best) = self.best.as_ref().filter(|best| best.complete) {
            let unresolved_title = export.is_some_and(|data| {
                data.is_usable()
                    && data
                        .weapons
                        .values()
                        .any(|weapon| !weapon.name.trim().is_empty())
                    && !identity::exact_modular_title(
                        data,
                        self.best_text.as_deref().unwrap_or(&best.title),
                        &self.side,
                    )
                    && (super::riven_overlay::identified_weapon(data, &best.title).is_none()
                        || self.best_text.as_ref().is_some_and(|text| {
                            !super::riven_overlay::exact_weapon_prefix(data, text)
                        }))
            });
            let unresolved_side = export.is_some_and(|data| {
                identity::missing_companion_evidence(
                    data,
                    &best.title,
                    catalog.map(Arc::as_ref),
                    &self.side,
                )
            });
            let unresolved_affix =
                export.is_some_and(|data| tight_title::unresolved_affix(best, data, &self.side));
            if !unresolved_title && !unresolved_side && !unresolved_affix {
                // Recheck late export data at the same bounded cadence as OCR retries.
                self.retry_at = Some(Instant::now() + Duration::from_secs(2));
                return Ok(Look::Present(self.best.clone()));
            }
        }
        let observation =
            match riven_preview::read_unless(engine, *image, Interface::Full, &cancelled) {
                Ok(riven_preview::Observation::Cancelled) => {
                    self.reset();
                    return Ok(Look::Cancelled);
                }
                Ok(observation) => observation,
                Err(error) => {
                    self.attempts += 1;
                    self.retry_at = Some(Instant::now() + Duration::from_secs(2));
                    self.last_error = Some(error.clone());
                    return self
                        .best
                        .clone()
                        .map_or(Err(error), |best| Ok(Look::Present(Some(best))));
                }
            };
        match observation {
            riven_preview::Observation::Absent => {
                self.reset();
                Ok(Look::Absent)
            }
            riven_preview::Observation::Cancelled => {
                self.reset();
                Ok(Look::Cancelled)
            }
            riven_preview::Observation::Present { located, text } => {
                Ok(self.present(image, engine, export, catalog, &cancelled, (located, text)))
            }
        }
    }

    fn present(
        &mut self,
        image: &ImageView<'_>,
        engine: &mut dyn OcrEngine,
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
        cancelled: impl Fn() -> bool,
        (located, text): (riven_preview::Located, recognize::OcrOutput),
    ) -> Look {
        self.attempts += 1;
        self.retry_at = Some(Instant::now() + Duration::from_secs(2));
        self.last_error = None;
        let Some(side) = side::side_labels(image, engine, &cancelled) else {
            self.reset();
            return Look::Cancelled;
        };
        let Some(text) = retry::repair_unless(image, &located, text, engine, export, &cancelled)
        else {
            self.reset();
            return Look::Cancelled;
        };
        let text = riven_preview::remove_off_band_noise(image, &located, text);
        let Some(text) = title_retry::repair_unless(
            image,
            &located,
            text,
            engine,
            export,
            (&side, catalog.map(Arc::as_ref)),
            &cancelled,
        ) else {
            self.reset();
            return Look::Cancelled;
        };
        let title_before = text.lines.first().cloned();
        let Some(text) = tight_title::repair_unless(
            image,
            &located,
            text,
            engine,
            export,
            (&side, catalog.map(Arc::as_ref)),
            &cancelled,
        ) else {
            self.reset();
            return Look::Cancelled;
        };
        let title_repaired = text.lines.first() != title_before.as_ref();
        let Some(text) = digit_retry::repair_unless(
            image,
            &located,
            text,
            engine,
            export,
            (&side, catalog.map(Arc::as_ref)),
            &cancelled,
        ) else {
            self.reset();
            return Look::Cancelled;
        };
        let title_offset = riven_preview::fingerprint_title_start(image, &located, &text);
        let (text, covered, pending) = preview_text(image, &located, text, export, &side);
        let candidate = project_with_side(
            &text,
            located.rank,
            covered,
            export,
            catalog.map(Arc::as_ref),
            &side,
        );
        if let Some(mut candidate) = candidate
            && self.best.as_ref().is_none_or(|best| {
                accepts_candidate(best, &candidate, export)
                    || tight_title::improves_cached(
                        best,
                        &candidate,
                        export,
                        &side,
                        title_repaired,
                        catalog.map(Arc::as_ref),
                    )
                    || tight_title::improved_weapon_observation(
                        best,
                        &candidate,
                        self.best_text.as_deref(),
                        &text,
                        export,
                    )
                    || identity::improves_side_evidence(
                        best,
                        &candidate,
                        export,
                        catalog.map(Arc::as_ref),
                        &self.side,
                        &side,
                    )
            })
        {
            apply_verdict_with_side(
                &mut candidate,
                export,
                catalog.map(Arc::as_ref),
                self.sheet.as_deref(),
                &side,
            );
            self.title_offset = title_offset;
            self.best = Some(candidate);
            self.best_text = Some(text);
            self.best_covered = covered;
            self.uncertain_title = pending;
            self.side = side;
        }
        Look::Present(self.best.clone())
    }
}

type PendingTitle = (recognize::OcrOutput, usize);

fn preview_text(
    image: &ImageView<'_>,
    located: &riven_preview::Located,
    mut output: recognize::OcrOutput,
    export: Option<&RivenExport>,
    side: &riven_preview::SideLabels,
) -> (String, bool, Option<PendingTitle>) {
    identity::split_joined_ocr_title(&mut output, export, side);
    let title_words_confident = output.lines.first().is_some_and(|line| {
        line.words
            .iter()
            .all(|word| (0.90..=1.0).contains(&word.confidence))
    });
    let geometry_covered = riven_preview::complete_card(image, located, &output);
    if geometry_covered
        && !title_words_confident
        && let Some(data) = export
        && identity::discard_weak_inline_affix(data, side, &mut output.lines[0])
    {
        return (output.text(), true, None);
    }
    let covered = geometry_covered && title_words_confident;
    let wrapped = output.lines.first().is_some_and(|line| {
        line.words
            .last()
            .is_some_and(|word| word.text.ends_with('-'))
    });
    let readable_suffix = covered
        && output.lines.get(1).is_some_and(|line| {
            matches!(line.words.as_slice(), [word] if !word.text.is_empty()
            && word.text.chars().all(|c| c.is_ascii_lowercase()))
        });
    let title_rows = (!covered || (wrapped && !readable_suffix))
        .then(|| riven_preview::uncertain_title_rows(image, located, &output))
        .flatten();
    let recovered = title_rows
        .and_then(|rows| {
            identity::recover_verified_wrapped_title(&output, rows, export, side)
                .or_else(|| recover_ambiguous_title(&output, rows, export, side))
                .or_else(|| recover_side_title(&output, rows, export, side))
        })
        .or_else(|| {
            let standalone_affix = !wrapped
                && output.lines.get(1).is_some_and(|line| {
                    matches!(line.words.as_slice(), [word] if word.text.len() > 1
                    && word.text.starts_with(|c: char| c.is_ascii_uppercase())
                    && word.text.bytes().all(|c| c.is_ascii_alphabetic() || c == b'-'))
                });
            if covered && !standalone_affix {
                return None;
            }
            identity::recover_corroborated_title(image, located, &output, export, side)
                .or_else(|| identity::recover_separate_affix(image, located, &output, export, side))
        });
    let covered = covered && (!wrapped || readable_suffix);
    let pending = if recovered.is_none() {
        title_rows.map(|rows| (output.clone(), rows))
    } else {
        None
    };
    let (text, covered) = recovered.map_or_else(|| (output.text(), covered), |text| (text, true));
    (text, covered, pending)
}

// A duplicated physical title row may have a weak but exact weapon read. Requiring the
// independently measured FITS IN label corroborates that read without guessing the suffix.
fn recover_side_title(
    output: &recognize::OcrOutput,
    title_rows: usize,
    export: Option<&RivenExport>,
    side: &riven_preview::SideLabels,
) -> Option<String> {
    if title_rows != 2 || output.lines.first()?.words.last()?.text.ends_with('-') {
        return None;
    }
    let data = export.filter(|data| data.is_usable())?;
    exact_side_weapon(data, side)?;
    let alternate = output.lines.get(1)?;
    let read = alternate
        .words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if !super::riven_overlay::exact_weapon_prefix(data, &read) || !side_agrees(data, &read, side) {
        return None;
    }
    let (_, weapon, count) = super::riven_overlay::identify_weapon_prefix(data, &read)?;
    let first = output
        .lines
        .first()?
        .words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if let Some((_, first_weapon)) = super::riven_overlay::identified_weapon(data, &first)
        && (first_weapon.category != weapon.category
            || super::riven_overlay::weapon_family(data, first_weapon)
                != super::riven_overlay::weapon_family(data, weapon))
    {
        return None;
    }
    let mut consumed = 0;
    let prefix_len = read
        .split_whitespace()
        .take(count)
        .collect::<Vec<_>>()
        .join(" ")
        .len();
    for word in &alternate.words {
        if consumed < prefix_len && !(0.85..=1.0).contains(&word.confidence) {
            return None;
        }
        consumed += word.text.len() + 1;
    }
    if consumed <= prefix_len {
        return None;
    }
    let mut result = weapon.name.clone();
    for line in &output.lines[title_rows..] {
        result.push('\n');
        result.push_str(
            &line
                .words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    Some(result)
}

fn accepts_candidate(best: &Preview, candidate: &Preview, export: Option<&RivenExport>) -> bool {
    let improved_title = export.is_some_and(|data| {
        super::riven_overlay::identified_weapon(data, &best.title).is_none()
            && super::riven_overlay::identified_weapon(data, &candidate.title).is_some()
    });
    // A settled card may retry only its unidentified title. Keep the
    // original rank and every stat, including their order, unchanged.
    if best.complete {
        return improved_title
            && candidate.complete
            && best.rank == candidate.rank
            && best
                .stats
                .iter()
                .map(|stat| &stat.text)
                .eq(candidate.stats.iter().map(|stat| &stat.text));
    }
    let verified_weapon_only = candidate.complete
        && export.is_some_and(|data| {
            match (
                super::riven_overlay::identified_weapon(data, &best.title),
                super::riven_overlay::identified_weapon(data, &candidate.title),
            ) {
                (Some((old_path, _)), Some((new_path, weapon))) => {
                    old_path == new_path && candidate.title.eq_ignore_ascii_case(&weapon.name)
                }
                _ => false,
            }
        });
    let improved_qualifier = best.stats.iter().any(|old| {
        candidate
            .stats
            .iter()
            .any(|stat| stat.text != old.text && row_preserved(&old.text, &stat.text))
    });
    (
        candidate.complete,
        candidate.stats.len(),
        improved_title,
        improved_qualifier,
    ) > (best.complete, best.stats.len(), false, false)
        && (same_title_or_completion(&best.title, &candidate.title)
            || improved_title
            || verified_weapon_only)
        && (best.rank.is_none() || best.rank == candidate.rank)
        && best.stats.iter().all(|old| {
            candidate
                .stats
                .iter()
                .any(|stat| row_preserved(&old.text, &stat.text))
        })
}

// An incomplete read may recover a recognized explanatory qualifier, but must
// preserve the entire previously read value and stat name verbatim.
fn row_preserved(previous: &str, candidate: &str) -> bool {
    if previous == candidate {
        return true;
    }
    let Some(qualifier) = candidate
        .strip_prefix(previous)
        .and_then(|suffix| suffix.strip_prefix(' '))
    else {
        return false;
    };
    if previous.contains(" (") {
        return false;
    }
    let parsed = cycle::parse_stats(previous);
    matches!(parsed.as_slice(), [stat] if cycle::recognized_qualifier(&stat.name, qualifier))
}

// A same-card retry may finish a title cut off at its printed line break. Do not allow
// a changed weapon/name, an invented suffix on a complete title, or a non-alphabetic row.
fn same_title_or_completion(previous: &str, candidate: &str) -> bool {
    previous == candidate
        || (previous.ends_with('-')
            && candidate.strip_prefix(previous).is_some_and(|suffix| {
                !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_lowercase())
            }))
}

fn valid_title(title: &str) -> bool {
    let first = title.chars().next();
    let multiplier = matches!(first, Some('x' | 'X'))
        && title.chars().nth(1).is_some_and(|c| c.is_ascii_digit());
    !title.starts_with(['+', '-'])
        && !first.is_some_and(|c| c.is_ascii_digit())
        && !multiplier
        && title.chars().any(char::is_alphabetic)
}

fn plausible(stat: &cycle::PrintedStat) -> bool {
    let magnitude = stat.value.abs();
    magnitude > 0.0 && magnitude <= 10_000.0 && (stat.unit != Unit::Multiplier || stat.value < 10.0)
}

fn known(data: &RivenExport, stat: &cycle::PrintedStat) -> bool {
    data.classes.iter().any(|(class, bases)| {
        bases.iter().any(|(tag, base)| {
            base.unit == stat.unit
                && stat_name(tag, class.is_melee())
                    .eq_ignore_ascii_case(cycle::canonical_stat_name(&stat.name))
        })
    })
}

#[cfg(test)]
#[path = "riven_chat_preview_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "riven_chat_preview_tab_tests.rs"]
mod tab_tests;

#[path = "riven_cycle_repair.rs"]
mod cycle_repair;
pub(crate) use cycle_repair::repair_cycle_slot_output_unless;
#[cfg(test)]
pub(crate) use cycle_repair::repair_cycle_slot_unless;
