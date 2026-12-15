//! Row evidence for one printed cycle card. The card's physical text rows come from pixel ink
//! bands; each stat row (with the wrapped label lines under it) is either locked, because it was
//! read with high confidence as a plausible, exported, non-duplicate stat, or pending with its
//! best text so far. A later frame of the same card rereads only the pending rows.

use super::cycle_fingerprint::CardInk;
use super::*;
use crate::ocr_text::line_text;
use recognize::riven::RowBand;

#[path = "riven_cycle_rows_view.rs"]
mod view;

/// Context shared by every locking decision of one frame.
#[derive(Clone, Copy)]
pub(super) struct Ctx<'a> {
    pub export: Option<&'a RivenExport>,
    pub catalog: Option<&'a warframe_acquisition::CatalogIndex>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// The weapon name and affix lines above the first stat.
    Title,
    /// A signed stat or multiplier row.
    Head,
    /// A label line wrapped under a stat head.
    Wrap,
    /// A printed row whose role cannot be proven yet; the roll shape is unknown while one exists.
    Unknown,
}

#[derive(Clone, Debug)]
pub(super) struct LockedStat {
    pub stat: riven::cycle::PrintedStat,
    pub tag: Option<String>,
    pub curse: Option<bool>,
}

#[derive(Clone, Debug)]
pub(super) struct Row {
    pub band: RowBand,
    pub kind: Kind,
    pub text: String,
    pub confidence: f32,
    pub locked: bool,
    /// The capture generation whose read produced `text`.
    pub read_epoch: u32,
    /// A head's candidate stat: its normalised text and the capture generation that read it. A
    /// second agreeing read from another capture locks the stat.
    pub candidate: Option<(String, u32)>,
    /// Present on a locked head: the stat its unit proved.
    pub stat: Option<LockedStat>,
}

/// Row evidence of one card in one slot while its pixels stay the same card.
#[derive(Clone)]
pub(super) struct RowSession {
    pub slot: usize,
    pub ink: CardInk,
    pub scan_top: u32,
    pub rows: Vec<Row>,
    /// Count of distinct captures of this card read so far; the block read is 0.
    pub epoch: u32,
    /// Hash of the card pixels of the latest capture, so identical pixels are not a new capture.
    pub frame: u64,
    /// The first block read accounted for every printed row at high confidence.
    pub strict: bool,
}

pub(super) enum Refresh {
    Card(recognize::riven::Current),
    /// The layout changed or a read contradicted a locked row: read the card afresh.
    Replace,
    Cancelled,
}

fn signed(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with(['+', '-'])
        || text.strip_prefix(['x', 'X']).is_some_and(|rest| {
            rest.trim_start()
                .starts_with(|c: char| c.is_ascii_digit() || c == '.')
        })
}

fn label_text(text: &str) -> bool {
    text.starts_with('(')
        || (text.chars().any(char::is_alphabetic)
            && text
                .chars()
                .all(|c| c.is_alphabetic() || c.is_whitespace() || matches!(c, '-' | '\'' | '’')))
}

fn canonical(name: &str) -> String {
    riven::cycle::canonical_stat_name(name).to_ascii_lowercase()
}

/// Whether some rank and shape can display this printed value for the stat.
fn plausible(stat: &riven::cycle::PrintedStat, tag: &str, base: &riven::Base) -> bool {
    let Some(curse) = riven::cycle::is_curse(stat, tag, base) else {
        return false;
    };
    (0..=riven::formula::MAX_RANK).any(|rank| {
        (1..=3).any(|buffs| {
            let shape = riven::Shape {
                disposition: riven::formula::DEFAULT_DISPOSITION,
                rank,
                buffs,
                curses: usize::from(curse),
            };
            riven::cycle::valid_roll_band(stat, tag, base, &shape).is_some()
        })
    })
}

fn crop_hash(crop: &ImageView<'_>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for y in 0..crop.height() {
        crop.row(y).hash(&mut hasher);
    }
    hasher.finish()
}

impl RowSession {
    /// Account for the printed rows of a freshly block-read card. `None` when the pixels give no
    /// measurable layout.
    pub(super) fn from_read(
        ink: CardInk,
        slot: usize,
        crop: &ImageView<'_>,
        output: &recognize::OcrOutput,
        strict: bool,
        ctx: Ctx<'_>,
    ) -> Option<Self> {
        let scan_top = recognize::riven::scan_top(output)?;
        let bands = recognize::riven::row_bands(crop, slot, scan_top)?;
        let owners = recognize::riven::band_lines(&bands, output);
        // Every body line must own a printed row; otherwise the block read does not line up with
        // the pixels and the legacy whole-card handling is the only safe reading.
        let body = recognize::riven::body_lines(crop, slot, output)?;
        if !body.into_iter().all(|line| owners.contains(&Some(line))) {
            return None;
        }
        let rows = bands
            .into_iter()
            .zip(owners)
            .map(|(band, owner)| {
                let line = owner.map(|index| &output.lines[index]);
                Row {
                    band,
                    kind: Kind::Unknown,
                    text: line.map(line_text).unwrap_or_default(),
                    confidence: line.map_or(0.0, |line| line.confidence),
                    locked: false,
                    read_epoch: 0,
                    candidate: None,
                    stat: None,
                }
            })
            .collect();
        let mut session = Self {
            slot,
            ink,
            scan_top,
            rows,
            epoch: 0,
            frame: crop_hash(crop),
            strict,
        };
        session.classify();
        // A contradiction cannot arise before anything is locked.
        let _ = session.lock(ctx);
        Some(session)
    }

    /// Assign each row its role. Only pixels (band count and order) and the visible text shape
    /// are used; an unreadable row is `Unknown` unless a hyphen proves a wrapped title line.
    pub(super) fn classify(&mut self) {
        let mut seen_head = false;
        let hyphenated = self
            .rows
            .first()
            .is_some_and(|row| row.text.trim_end().ends_with('-'));
        for index in 0..self.rows.len() {
            let text = recognize::riven::without_stray_glyphs(&self.rows[index].text);
            self.rows[index].kind = if signed(&text) {
                seen_head = true;
                Kind::Head
            } else if !seen_head {
                if index == 0 || (index <= 2 && label_text(&text)) || (index == 1 && hyphenated) {
                    Kind::Title
                } else {
                    Kind::Unknown
                }
            } else if label_text(&text) {
                Kind::Wrap
            } else {
                Kind::Unknown
            };
        }
    }

    /// The head and end (exclusive) of each stat: a head and the wraps right under it.
    pub(super) fn units(&self) -> Vec<(usize, usize)> {
        let mut units: Vec<(usize, usize)> = Vec::new();
        for (index, row) in self.rows.iter().enumerate() {
            match row.kind {
                Kind::Head => units.push((index, index + 1)),
                Kind::Wrap => {
                    if let Some(last) = units.last_mut()
                        && last.1 == index
                    {
                        last.1 = index + 1;
                    }
                }
                _ => {}
            }
        }
        units
    }

    pub(super) fn has_unknown(&self) -> bool {
        self.rows.iter().any(|row| row.kind == Kind::Unknown)
    }

    fn title_text(&self) -> String {
        self.rows
            .iter()
            .filter(|row| row.kind == Kind::Title)
            .map(|row| row.text.trim())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn weapon<'a>(
        &self,
        ctx: Ctx<'a>,
    ) -> Option<(&'a riven::Weapon, riven::RivenClass)> {
        ctx.export
            .and_then(|export| find_weapon(export, &self.title_text(), ctx.catalog))
    }

    fn weapon_path<'a>(&self, ctx: Ctx<'a>) -> Option<&'a str> {
        ctx.export
            .and_then(|export| identified_weapon(export, &self.title_text()))
            .map(|(path, _)| path)
    }

    /// Lock every title row and stat unit that now satisfies the locking rules. An error means a
    /// pending read contradicts a locked row, so the card must be read afresh.
    pub(super) fn lock(&mut self, ctx: Ctx<'_>) -> Result<(), ()> {
        let identified = ctx.export.is_none() || self.weapon_path(ctx).is_some();
        for row in &mut self.rows {
            if row.kind == Kind::Title
                && !row.locked
                && identified
                && row.confidence >= 0.90
                && !row.text.trim().is_empty()
            {
                row.locked = true;
            }
        }
        let class = self.weapon(ctx).map(|(_, class)| class);
        let units = self.units();
        let locked_names: Vec<String> = units
            .iter()
            .filter_map(|&(head, _)| self.rows[head].stat.as_ref())
            .map(|locked| canonical(&locked.stat.name))
            .collect();
        let mut candidates: Vec<(usize, usize, LockedStat)> = Vec::new();
        for &(head, end) in &units {
            if self.rows[head].locked {
                continue;
            }
            let next_unknown = self
                .rows
                .get(end)
                .is_some_and(|row| row.kind == Kind::Unknown);
            let rows = &self.rows[head..end];
            if next_unknown
                || rows
                    .iter()
                    .any(|row| row.confidence < 0.90 || row.text.trim().is_empty())
            {
                continue;
            }
            // A stray icon glyph beside the text is tolerated for a candidate: a second read
            // must still agree. A first read taken as complete keeps the strict reading.
            let strict = self.strict;
            let text = rows
                .iter()
                .map(|row| {
                    if strict {
                        row.text.trim().to_owned()
                    } else {
                        recognize::riven::without_stray_glyphs(row.text.trim())
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            let stats = riven::cycle::parse_stats(&text);
            let [stat] = stats.as_slice() else { continue };
            if riven::cycle::has_unread_stat(&text) {
                continue;
            }
            let mut locked = LockedStat {
                stat: stat.clone(),
                tag: None,
                curse: None,
            };
            if let Some(export) = ctx.export {
                let Some(class) = class else { continue };
                let Some((tag, base)) = stat_base(export, class, &stat.name) else {
                    continue;
                };
                if stat.unit != base.unit || !plausible(stat, tag, base) {
                    continue;
                }
                locked.tag = Some(tag.to_owned());
                locked.curse = riven::cycle::is_curse(stat, tag, base);
            }
            candidates.push((head, end, locked));
        }
        // A card whose first read was complete and whose every stat is ready was accounted for by
        // the ink bands already; anything less needs a second agreeing capture per stat.
        let verified = self.strict && candidates.len() == units.len();
        let names: Vec<String> = candidates
            .iter()
            .map(|(_, _, locked)| canonical(&locked.stat.name))
            .collect();
        if names.iter().any(|name| locked_names.contains(name)) {
            return Err(());
        }
        for (index, (head, end, locked)) in candidates.into_iter().enumerate() {
            // Two readings of one stat cannot both be right; keep neither.
            if names.iter().filter(|name| **name == names[index]).count() > 1 {
                continue;
            }
            // A complete first read is already accounted for by the ink bands; any other stat
            // needs a second agreeing confident read from a different capture.
            if !verified && !self.confirm(head, end, &locked.stat) {
                continue;
            }
            self.rows[head].stat = Some(locked);
            for row in &mut self.rows[head..end] {
                row.locked = true;
            }
        }
        Ok(())
    }

    /// Record this capture's read of the unit as its candidate and report whether an earlier
    /// capture read the same normalised text.
    fn confirm(&mut self, head: usize, end: usize, stat: &riven::cycle::PrintedStat) -> bool {
        let epoch = self.rows[head..end]
            .iter()
            .map(|row| row.read_epoch)
            .max()
            .unwrap_or(0);
        // Sign, digits, unit and label; the OCR noise between them does not matter.
        let key = format!(
            "{:+.4}|{:?}|{}",
            stat.value,
            stat.unit,
            canonical(&stat.name)
        );
        match &self.rows[head].candidate {
            Some((known, seen)) if *known == key && *seen < epoch => true,
            Some((known, seen)) if *known == key && *seen == epoch => false,
            _ => {
                if epoch == self.epoch {
                    self.rows[head].candidate = Some((key, epoch));
                }
                false
            }
        }
    }

    /// Recheck a visibly complete row when its unit or near label conflicts with an exported stat.
    /// A near label is used only to select a reread, never to supply the replacement text.
    pub(super) fn repair_malformed_rows(
        &mut self,
        engine: &mut dyn recognize::OcrEngine,
        crop: &ImageView<'_>,
        ctx: Ctx<'_>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<bool, recognize::OcrError> {
        if !self.strict {
            return Ok(false);
        }
        let Some(export) = ctx.export else {
            return Ok(false);
        };
        let Some((_, class)) = self.weapon(ctx) else {
            return Ok(false);
        };
        let mut changed = false;
        for (head, end) in self.units() {
            if end != head + 1 {
                continue;
            }
            let text = &self.rows[head].text;
            let parsed = riven::cycle::parse_stats(text);
            let [old] = parsed.as_slice() else { continue };
            let exact = stat_base(export, class, &old.name);
            if exact.is_some_and(|(_, base)| old.unit == base.unit) {
                continue;
            }
            let first = old
                .name
                .chars()
                .next()
                .filter(char::is_ascii_alphabetic)
                .and_then(|_| old.name.char_indices().nth(1))
                .map(|(i, _)| old.name[i..].trim());
            let last = old
                .name
                .char_indices()
                .last()
                .filter(|(_, c)| c.is_ascii_alphabetic())
                .map(|(i, _)| old.name[..i].trim());
            let near = [first, last]
                .into_iter()
                .flatten()
                .filter_map(|name| stat_base(export, class, name))
                .collect::<Vec<_>>();
            let candidate = match exact {
                Some((tag, base)) if old.unit != base.unit => Some(tag),
                None if !near.is_empty() && near.iter().all(|(tag, _)| *tag == near[0].0) => {
                    Some(near[0].0)
                }
                _ => None,
            };
            let Some(candidate) = candidate else { continue };
            if old.text.matches('%').count() > 1 {
                continue;
            }
            let number = |s: &str| {
                s.trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'x' | 'X'))
                    .collect::<String>()
            };
            let old = old.clone();
            let Some(line) = recognize::riven::read_band(
                engine,
                crop,
                self.slot,
                self.rows[head].band,
                cancelled,
            )?
            else {
                self.strict = false;
                continue;
            };
            let text = line_text(&line);
            let stats = riven::cycle::parse_stats(&text);
            let verified = if let [new] = stats.as_slice() {
                line.confidence >= 0.90
                    && line.words.iter().all(|word| word.confidence >= 0.90)
                    && !riven::cycle::has_unread_stat(&text)
                    && number(&new.text) == number(&old.text)
                    && new.value == old.value
                    && new.half_step == old.half_step
                    && new.text.matches('%').count() <= 1
                    && stat_base(export, class, &new.name).is_some_and(|(tag, base)| {
                        tag == candidate && new.unit == base.unit && plausible(new, tag, base)
                    })
            } else {
                false
            };
            if verified {
                self.rows[head].text = text;
                self.rows[head].confidence = line.confidence;
                changed = true;
            } else {
                self.strict = false;
            }
        }
        if changed || !self.strict {
            self.classify();
            let _ = self.lock(ctx);
        }
        Ok(changed)
    }

    /// Rows that still need a reread; nothing when the first read was already complete.
    pub(super) fn pending(&self) -> Vec<usize> {
        if self.strict {
            return Vec::new();
        }
        let units = self.units();
        self.rows
            .iter()
            .enumerate()
            .filter(|(index, row)| {
                !row.locked
                    && match row.kind {
                        Kind::Wrap => units.iter().any(|&(head, end)| {
                            (head..end).contains(index) && !self.rows[head].locked
                        }),
                        _ => true,
                    }
            })
            .map(|(index, _)| index)
            .collect()
    }

    pub(super) fn complete(&self, ctx: Ctx<'_>) -> bool {
        if self.strict {
            return true;
        }
        let units = self.units();
        let titles: Vec<_> = self
            .rows
            .iter()
            .filter(|row| row.kind == Kind::Title)
            .collect();
        let title_ok = if ctx.export.is_some() {
            self.weapon_path(ctx).is_some()
        } else {
            !titles.is_empty() && titles.iter().all(|row| row.locked)
        };
        !self.has_unknown()
            && (2..=4).contains(&units.len())
            && units.iter().all(|&(head, _)| self.rows[head].locked)
            && title_ok
    }

    /// The card text as the rows read so far spell it.
    /// A title row is the best text available with stray icon glyphs removed, so an unreadable
    /// suffix cannot pass for an unread stat.
    pub(super) fn text(&self) -> String {
        self.rows
            .iter()
            .enumerate()
            .map(|(index, row)| match row.kind {
                Kind::Title => {
                    let text = recognize::riven::without_stray_glyphs(row.text.trim());
                    // A digit glued to the front of a wrapped suffix is an icon misread.
                    let digitless = text.trim_start_matches(|c: char| c.is_ascii_digit());
                    if index > 0 && digitless.starts_with(char::is_alphabetic) {
                        digitless.to_owned()
                    } else {
                        text
                    }
                }
                _ => row.text.trim().to_owned(),
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Reread only the pending rows. A fresh high-confidence stat that repeats a locked stat, or
    /// a title that now names another weapon, contradicts the card.
    pub(super) fn reread(
        &mut self,
        engine: &mut dyn recognize::OcrEngine,
        crop: &ImageView<'_>,
        ctx: Ctx<'_>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Refresh, recognize::OcrError> {
        let weapon = self.weapon_path(ctx).map(str::to_owned);
        let epoch = self.epoch;
        for index in self.pending() {
            if cancelled() {
                return Ok(Refresh::Cancelled);
            }
            let band = self.rows[index].band;
            let line = recognize::riven::read_band(engine, crop, self.slot, band, cancelled)?;
            if cancelled() {
                return Ok(Refresh::Cancelled);
            }
            let Some(line) = line else { continue };
            let text = line_text(&line);
            let row = &mut self.rows[index];
            let clean = |text: &str, confidence: f32| {
                confidence >= 0.90
                    && !text.starts_with(|c: char| c.is_ascii_digit())
                    && recognize::riven::without_stray_glyphs(text) == text.trim()
            };
            if (clean(&text, line.confidence), line.confidence)
                >= (clean(&row.text, row.confidence), row.confidence)
            {
                row.text = text;
                row.confidence = line.confidence;
                row.read_epoch = epoch;
            }
        }
        self.classify();
        if self.lock(ctx).is_err() {
            return Ok(Refresh::Replace);
        }
        if let Some(locked) = weapon
            && self.weapon_path(ctx).is_some_and(|now| now != locked)
        {
            return Ok(Refresh::Replace);
        }
        Ok(Refresh::Card(self.card(ctx)))
    }

    fn card(&self, ctx: Ctx<'_>) -> recognize::riven::Current {
        recognize::riven::Current {
            text: self.text(),
            rank: None,
            complete: self.complete(ctx),
        }
    }

    /// Reuse the session for a later frame of the same card: reread only pending rows when the
    /// pixel layout is unchanged, otherwise report that the card must be read afresh.
    pub(super) fn refresh(
        &mut self,
        image: &ImageView<'_>,
        engine: &mut dyn recognize::OcrEngine,
        ctx: Ctx<'_>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Refresh, recognize::OcrError> {
        let Some(rect) = recognize::riven::regions(image.width(), image.height(), Interface::Full)
            .and_then(|rects| rects.get(self.slot).copied())
        else {
            return Ok(Refresh::Replace);
        };
        let crop = image.crop(rect)?;
        let Some(bands) = recognize::riven::row_bands(&crop, self.slot, self.scan_top) else {
            return Ok(Refresh::Replace);
        };
        let known: Vec<RowBand> = self.rows.iter().map(|row| row.band).collect();
        if !recognize::riven::same_layout(&known, &bands, crop.width()) {
            return Ok(Refresh::Replace);
        }
        for (row, band) in self.rows.iter_mut().zip(bands) {
            row.band = band;
        }
        let frame = crop_hash(&crop);
        let outcome = if frame == self.frame {
            // The same pixels cannot confirm or contradict anything.
            Refresh::Card(self.card(ctx))
        } else {
            self.frame = frame;
            self.epoch += 1;
            self.reread(engine, &crop, ctx, cancelled)?
        };
        Ok(match outcome {
            Refresh::Card(mut card) => {
                card.rank = (self.slot == 1)
                    .then(|| recognize::riven::focused_rank(image, Interface::Full))
                    .flatten();
                Refresh::Card(card)
            }
            other => other,
        })
    }
}

/// The row sessions of the cards currently on screen, by slot.
#[cfg_attr(test, derive(Clone))]
#[derive(Default)]
pub(super) struct RowSessions {
    slots: [Option<RowSession>; 3],
}

impl RowSessions {
    pub(super) fn clear(&mut self) {
        self.slots = [None, None, None];
    }

    /// The session of the same printed card in `slot`; a session of another card is dropped.
    pub(super) fn take(&mut self, slot: usize, ink: &CardInk) -> Option<RowSession> {
        let session = self.slots.get_mut(slot)?.take()?;
        session.ink.same_card(ink).then_some(session)
    }

    /// Whether `slot` holds the session of this same printed card.
    pub(super) fn matches(&self, slot: usize, ink: &CardInk) -> bool {
        self.get(slot)
            .is_some_and(|session| session.ink.same_card(ink))
    }

    pub(super) fn put(&mut self, session: RowSession) {
        let slot = session.slot;
        self.slots[slot] = Some(session);
    }

    pub(super) fn get(&self, slot: usize) -> Option<&RowSession> {
        self.slots.get(slot)?.as_ref()
    }

    /// Forget cards that left the screen.
    pub(super) fn retain_occupied(&mut self, occupied: [bool; 3]) {
        for (slot, keep) in self.slots.iter_mut().zip(occupied) {
            if !keep {
                *slot = None;
            }
        }
    }
}
