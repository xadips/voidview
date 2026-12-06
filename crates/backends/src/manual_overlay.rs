//! A bounded manual visit over the matched game window. Each look is shared by all readers.

use super::*;
use recognize::reward::{CardCandidates, ReadOptions, RewardEntry, RewardObservation};
use runtime::kiosk_poller::KioskRead;

#[path = "manual_overlay_ink.rs"]
mod ink;
use ink::card_may_have_ink;
#[path = "manual_overlay_cycle.rs"]
mod cycle_read;
use cycle_read::*;
#[path = "manual_overlay_cycle_rows.rs"]
mod row_reads;
use row_reads::*;
#[path = "manual_overlay_cycle_snapshot.rs"]
mod cycle_snapshot;
use cycle_snapshot::*;
#[path = "manual_overlay_cycle_continuity.rs"]
mod cycle_continuity;

#[derive(Clone)]
pub(crate) enum Read {
    Riven(RivenView),
    Preview(crate::riven_chat_preview::Preview),
    Reward(Vec<RewardObservation>, Interface),
    Kiosk(KioskRead),
}

struct CachedRead {
    hash: u64,
    reward: Option<Read>,
}

#[derive(Clone, PartialEq, Eq)]
struct CardFingerprint {
    cards: [Option<u64>; 3],
    rank: Vec<u8>,
}

fn card_fingerprint(image: &ImageView<'_>, occupied: [bool; 3]) -> Option<CardFingerprint> {
    let rects = recognize::riven::regions(image.width(), image.height(), Interface::Full)?;
    let mut cards = [None; 3];
    for (slot, rect) in rects.into_iter().enumerate() {
        if occupied[slot] {
            // The measured text inset excludes the animated outer frame. Keep the title, body,
            // and footer in full; their vertical positions vary with card focus.
            let scale = |n: u32| (u64::from(n) * u64::from(image.width()) / 2560) as u32;
            // Row-detection insets are narrower than some title/value glyphs, so retain a wider
            // margin of the card interior when fingerprinting actual text.
            let inset = scale([35, 40, 55][slot]);
            let top = scale(20);
            let inner = recognize::PixelRect {
                x: rect.x + inset,
                y: rect.y + top,
                width: rect.width.checked_sub(inset * 2)?,
                height: rect.height.checked_sub(top)?,
            };
            cards[slot] = Some(image.crop(inner).ok()?.pixel_hash(slot as u64));
        } else if slot != 1 && !recognize::riven::empty_side_background(image, slot) {
            // An unproven empty side can still be reused while its full crop is exactly stable.
            // Any new side content forces another recognition before reuse.
            cards[slot] = Some(image.crop(rect).ok()?.pixel_hash(slot as u64));
        }
    }
    let scale = |n: u32| (u64::from(n) * u64::from(image.width()) / 2560) as usize;
    let bpp = image.format().bytes_per_pixel();
    let row = image.row(scale(1184) as u32);
    let mut rank = Vec::with_capacity(45);
    for i in 0..15 {
        let x = scale(if i < 8 {
            1210 + i * 21
        } else {
            1220 + (i - 8) * 21
        }) * bpp;
        rank.extend_from_slice(&row[x..x + bpp.min(3)]);
    }
    Some(CardFingerprint { cards, rank })
}

struct RivenRead {
    fingerprint: CardFingerprint,
    occupied: [bool; 3],
    best: RivenView,
    screen: recognize::riven::Screen,
    identity: ComparisonIdentity,
    catalog: Option<Arc<warframe_acquisition::CatalogIndex>>,
    attempts: u8,
    next_attempt: Instant,
}

pub(crate) type RivenSnapshot = (
    recognize::riven::Current,
    super::cycle_fingerprint::CardInk,
    Option<(recognize::riven::Current, super::cycle_fingerprint::CardInk)>,
);

#[derive(Default)]
pub(super) struct RivenCache {
    sheet: Option<Arc<Sheet>>,
    sheet_dirty: bool,
    current: Option<RivenRead>,
    negative_hash: Option<u64>,
    deferred: bool,
    anchor_validated: bool,
    conflict_anchor: Option<recognize::riven::Screen>,
    fast_probe_after: Option<Instant>,
    retained_selected: Option<RivenSnapshot>,
    comparison_locks: [Option<(
        recognize::riven::Current,
        super::cycle_fingerprint::CardInk,
        Option<u8>,
    )>; 2],
    snapshot_invalidated: bool,
    ambiguous_until: Option<Instant>,
    /// Row locks of the cards on screen; forgotten when a card leaves or the visit ends.
    row_sessions: super::cycle_rows::RowSessions,
}

impl RivenCache {
    pub(super) fn take_snapshot_invalidated(&mut self) -> bool {
        std::mem::take(&mut self.snapshot_invalidated)
    }

    pub(super) fn snapshot(&self) -> Option<RivenSnapshot> {
        self.retained_selected.clone()
    }

    pub(super) fn seed_snapshot(&mut self, snapshot: Option<RivenSnapshot>) {
        self.retained_selected = snapshot;
    }

    pub(super) fn set_sheet(&mut self, sheet: Option<Arc<Sheet>>) {
        self.sheet_dirty |= match (&self.sheet, &sheet) {
            (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
            (None, None) => false,
            _ => true,
        };
        self.sheet = sheet;
    }

    pub(super) fn has_pending(&self) -> bool {
        self.current.is_some()
    }

    pub(super) fn deferred(&self) -> bool {
        self.deferred
    }

    pub(super) fn anchor_validated(&self) -> bool {
        self.anchor_validated
    }

    pub(super) fn read(
        &mut self,
        image: &ImageView<'_>,
        engine: &mut dyn recognize::OcrEngine,
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Option<RivenView>, recognize::OcrError> {
        let result = self.read_frame(image, engine, export, catalog, &cancelled);
        if cancelled() || result.is_err() {
            self.row_sessions.clear();
        }
        let mut view = result?;
        if let Some(view) = &mut view {
            self.with_row_evidence(image, view, export, catalog);
        }
        Ok(view)
    }

    fn read_frame(
        &mut self,
        image: &ImageView<'_>,
        engine: &mut dyn recognize::OcrEngine,
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Option<RivenView>, recognize::OcrError> {
        self.deferred = false;
        self.anchor_validated = false;
        let (same, inks_match) = self.comparison_frame_match(image);
        let previous = if same { None } else { self.current.take() };
        if previous
            .as_ref()
            .is_some_and(|previous| Instant::now() < previous.next_attempt)
            && !inks_match
            && !self.allow_fast_probe(image)
        {
            self.current = previous;
            self.deferred = true;
            return Ok(None);
        }
        if previous.is_none()
            && self.current.is_none()
            && self
                .fast_probe_after
                .is_some_and(|after| Instant::now() < after)
            && !card_may_have_ink(image)
        {
            self.deferred = true;
            return Ok(None);
        }
        let projection_changed = self.current.as_ref().is_some_and(|cached| {
            self.sheet_dirty || !same_catalog(cached.catalog.as_ref(), catalog)
        });
        self.refresh_projection(export, catalog);
        if let Some(mut view) = self.settled_projection() {
            if projection_changed {
                self.update_cached_lock(image, &mut view, export, catalog);
            }
            return Ok(Some(view));
        }
        if self.expected_transition(image) {
            self.current = previous;
            self.deferred = true;
            return Ok(None);
        }
        let image_hash = image.pixel_hash(0);
        if self.negative_hash == Some(image_hash) {
            return Ok(None);
        }
        if cancelled() {
            return Ok(None);
        }

        let mut sessions = std::mem::take(&mut self.row_sessions);
        let found = self.observe_with_continuity(
            image,
            engine,
            (export, catalog),
            &cancelled,
            previous.as_ref().or(self.current.as_ref()),
            &mut sessions,
        );
        if let Ok(Some((_, occupied))) = &found {
            sessions.retain_occupied(*occupied);
        } else {
            sessions.clear();
        }
        self.row_sessions = sessions;
        if cancelled() {
            return Ok(None);
        }
        if same {
            let mut result = self.reconcile_same(image, found, export, catalog);
            if self.anchor_validated
                && let Some(view) = &mut result
            {
                self.update_cached_lock(image, view, export, catalog);
            }
            return Ok(result);
        }
        let Some((screen, occupied)) = found? else {
            // A supported comparison can momentarily lose all OCR during its focus animation.
            // Keep the last published view only briefly, and never use this as card identity.
            if self.comparison_locks.iter().any(Option::is_some)
                && (recognize::riven::comparison_occupancy(image, Interface::Full).is_some()
                    || card_may_have_ink(image))
                && self.within_ambiguity_grace()
            {
                self.current = previous;
                self.deferred = true;
                return Ok(None);
            }
            self.ambiguous_until = None;
            if !cancelled() {
                self.snapshot_invalidated |= self.retained_selected.take().is_some();
                self.comparison_locks = [None, None];
                self.row_sessions.clear();
                self.negative_hash = Some(image_hash);
                self.anchor_validated = true;
                // OCR no-match alone cannot prove that a conflicted comparison was replaced.
                // Retain its evidence until the visit ends or a replacement is proven.
            }
            return Ok(None);
        };
        if self.defer_partial_comparison(
            image,
            previous.as_ref(),
            &screen,
            occupied,
            export,
            catalog,
        ) {
            self.current = previous;
            self.deferred = true;
            return Ok(None);
        }
        if matches!(screen, recognize::riven::Screen::Comparison(_)) {
            self.promote_previous_choice(image, occupied);
        }
        Ok(Some(self.accept_changed_read(
            image,
            screen,
            occupied,
            previous,
            (export, catalog),
        )))
    }

    fn update_cached_lock(
        &mut self,
        image: &ImageView<'_>,
        view: &mut RivenView,
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
    ) {
        if let Some(cached) = &self.current {
            let screen = cached.screen.clone();
            let occupied = cached.occupied;
            let identity = cached.identity;
            self.lock_comparison(image, &screen, occupied, view, identity, (export, catalog));
            if let Some(cached) = &mut self.current {
                cached.best = view.clone();
            }
        }
    }

    fn comparison_frame_match(&mut self, image: &ImageView<'_>) -> (bool, bool) {
        let exact = self.current.as_ref().is_some_and(|cached| {
            card_fingerprint(image, cached.occupied).as_ref() == Some(&cached.fingerprint)
        });
        let inks_match = !exact && self.comparison_inks_match(image);
        let same = exact || (inks_match && self.same_comparison_focus(image));
        if same {
            self.ambiguous_until = None;
            if !exact
                && let Some(cached) = &mut self.current
                && let Some(fingerprint) = card_fingerprint(image, cached.occupied)
            {
                cached.fingerprint = fingerprint;
            }
        }
        (same, inks_match)
    }

    fn accept_changed_read(
        &mut self,
        image: &ImageView<'_>,
        mut screen: recognize::riven::Screen,
        occupied: [bool; 3],
        previous: Option<RivenRead>,
        data: (
            Option<&RivenExport>,
            Option<&Arc<warframe_acquisition::CatalogIndex>>,
        ),
    ) -> RivenView {
        let (export, catalog) = data;
        self.anchor_validated = match &screen {
            recognize::riven::Screen::Comparison(cards) => {
                !cards.old.trim().is_empty() && !cards.new.trim().is_empty()
            }
            _ => true,
        };
        self.negative_hash = None;
        self.ambiguous_until = None;
        let (mut result, identity) =
            self.reconcile_read(&mut screen, occupied, previous, export, catalog);
        if matches!(screen, recognize::riven::Screen::Comparison(_))
            && let Some((card, ink, _)) = &mut self.retained_selected
        {
            let old_slot = if occupied[0] { 0 } else { 1 };
            if super::cycle_fingerprint::CardInk::measure(image, old_slot)
                .is_some_and(|seen| ink.same_card(&seen))
                && identity == ComparisonIdentity::ConsistentOrUnknown
            {
                if old_slot == 1
                    && let Some(rank) = recognize::riven::focused_rank(image, Interface::Full)
                {
                    card.rank = Some(rank);
                }
                let projected = current_view_with_sheet(
                    card,
                    export,
                    catalog.map(Arc::as_ref),
                    self.sheet.as_deref(),
                );
                result.old = projected.old;
                result.old_details = projected.old_details;
                result.old_complete = projected.old_complete;
            }
        }
        self.lock_comparison(
            image,
            &screen,
            occupied,
            &mut result,
            identity,
            (export, catalog),
        );
        self.update_snapshot(image, &screen, occupied, &result, identity);
        self.cache_screen(image, screen, occupied, &result, identity, catalog);
        result
    }

    fn within_ambiguity_grace(&mut self) -> bool {
        let until = *self
            .ambiguous_until
            .get_or_insert_with(|| Instant::now() + Duration::from_secs(2));
        Instant::now() < until
    }

    fn update_snapshot(
        &mut self,
        image: &ImageView<'_>,
        screen: &recognize::riven::Screen,
        occupied: [bool; 3],
        result: &RivenView,
        identity: ComparisonIdentity,
    ) {
        if let recognize::riven::Screen::Current(card) = screen {
            let had_snapshot = self.retained_selected.is_some();
            self.retained_selected = if card.complete
                && result.old_complete
                && result.old_details.weapon.is_some()
                && identity == ComparisonIdentity::ConsistentOrUnknown
            {
                super::cycle_fingerprint::CardInk::measure(image, 1)
                    .map(|ink| (card.clone(), ink, None))
            } else {
                None
            };
            self.snapshot_invalidated |= had_snapshot && self.retained_selected.is_none();
        }
        if matches!(screen, recognize::riven::Screen::Comparison(_)) {
            let updated = refresh_comparison_snapshot(
                image,
                screen,
                occupied,
                result,
                identity,
                self.retained_selected.as_ref(),
            );
            self.snapshot_invalidated |= self.retained_selected.is_some() && updated.is_none();
            self.retained_selected = updated;
        }
    }

    fn expected_transition(&self, image: &ImageView<'_>) -> bool {
        self.retained_selected
            .as_ref()
            .is_some_and(|(_, ink, new)| {
                ink.dimmed_continuation(image)
                    || new
                        .as_ref()
                        .is_some_and(|(_, ink)| ink.dimmed_continuation(image))
            })
    }

    fn cache_screen(
        &mut self,
        image: &ImageView<'_>,
        screen: recognize::riven::Screen,
        occupied: [bool; 3],
        result: &RivenView,
        identity: ComparisonIdentity,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
    ) {
        self.sheet_dirty = false;
        if let Some(fingerprint) = card_fingerprint(image, occupied) {
            self.current = Some(RivenRead {
                fingerprint,
                occupied,
                best: result.clone(),
                screen,
                identity,
                catalog: catalog.cloned(),
                attempts: 1,
                next_attempt: Instant::now() + Duration::from_secs(2),
            });
        }
    }

    fn reconcile_same(
        &mut self,
        image: &ImageView<'_>,
        found: Result<Option<(recognize::riven::Screen, [bool; 3])>, recognize::OcrError>,
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
    ) -> Option<RivenView> {
        let cached = self.current.as_mut().expect("same implies a cached read");
        cached.attempts += 1;
        cached.next_attempt = Instant::now() + Duration::from_secs(2);
        if let Ok(Some((screen, occupied))) = found
            && occupied == cached.occupied
        {
            let (mut candidate, identity) = riven_view_with_sheet(
                &screen,
                export,
                catalog.map(Arc::as_ref),
                self.sheet.as_deref(),
            );
            let conflict = identity == ComparisonIdentity::Conflict
                || same_slot_conflict(&cached.screen, &screen, export, catalog);
            if conflict {
                cached.identity = ComparisonIdentity::Conflict;
            } else if !matches!(&screen, recognize::riven::Screen::Comparison(cards)
                if cards.old.trim().is_empty() || cards.new.trim().is_empty())
            {
                self.anchor_validated = true;
            }
            if cached.identity == ComparisonIdentity::Conflict {
                self.conflict_anchor
                    .get_or_insert_with(|| cached.screen.clone());
                clear_grades(&mut cached.best);
                clear_grades(&mut candidate);
            } else if merge_better_screen(&mut cached.screen, &cached.best, &screen, &candidate) {
                let (mut merged, identity) = riven_view_with_sheet(
                    &cached.screen,
                    export,
                    catalog.map(Arc::as_ref),
                    self.sheet.as_deref(),
                );
                apply_rank_badges(
                    &mut merged,
                    &cached.screen,
                    cached.occupied,
                    Some(&cached.best),
                );
                if identity == ComparisonIdentity::Conflict {
                    cached.identity = identity;
                }
                if cached.identity == ComparisonIdentity::Conflict {
                    clear_grades(&mut merged);
                }
                cached.best = merged;
            }
        }
        let screen = cached.screen.clone();
        let occupied = cached.occupied;
        let best = cached.best.clone();
        let identity = cached.identity;
        self.update_snapshot(image, &screen, occupied, &best, identity);
        Some(best)
    }

    fn settled_projection(&self) -> Option<RivenView> {
        self.current.as_ref().and_then(|cached| {
            (cached.attempts >= 3 || Instant::now() < cached.next_attempt || complete(&cached.best))
                .then(|| cached.best.clone())
        })
    }

    fn refresh_projection(
        &mut self,
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
    ) {
        if let Some(cached) = &mut self.current
            && (self.sheet_dirty || !same_catalog(cached.catalog.as_ref(), catalog))
        {
            let (mut refreshed, identity) = riven_view_with_sheet(
                &cached.screen,
                export,
                catalog.map(Arc::as_ref),
                self.sheet.as_deref(),
            );
            apply_rank_badges(
                &mut refreshed,
                &cached.screen,
                cached.occupied,
                Some(&cached.best),
            );
            if identity == ComparisonIdentity::Conflict {
                cached.identity = identity;
            }
            if cached.identity == ComparisonIdentity::Conflict {
                clear_grades(&mut refreshed);
            }
            cached.best = refreshed;
            cached.catalog = catalog.cloned();
            self.sheet_dirty = false;
        }
    }

    fn allow_fast_probe(&mut self, image: &ImageView<'_>) -> bool {
        let now = Instant::now();
        if self.fast_probe_after.is_some_and(|after| now < after) || card_may_have_ink(image) {
            return false;
        }
        self.fast_probe_after = Some(now + Duration::from_secs(2));
        true
    }

    fn reconcile_read(
        &mut self,
        screen: &mut recognize::riven::Screen,
        occupied: [bool; 3],
        previous: Option<RivenRead>,
        export: Option<&RivenExport>,
        catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
    ) -> (RivenView, ComparisonIdentity) {
        let (mut result, mut identity) = riven_view_with_sheet(
            screen,
            export,
            catalog.map(Arc::as_ref),
            self.sheet.as_deref(),
        );
        let prior_badges = previous
            .as_ref()
            .filter(|prior| {
                prior.identity == ComparisonIdentity::ConsistentOrUnknown
                    && same_comparison(&prior.screen, screen)
            })
            .map(|prior| prior.best.clone());
        if let Some(previous) = &previous
            && previous.identity == ComparisonIdentity::Conflict
        {
            self.conflict_anchor
                .get_or_insert_with(|| previous.screen.clone());
        }
        if let Some(anchor) = &self.conflict_anchor {
            if identity == ComparisonIdentity::ConsistentOrUnknown
                && proven_replacement(anchor, screen, &result, export)
            {
                self.conflict_anchor = None;
            } else {
                identity = ComparisonIdentity::Conflict;
                clear_grades(&mut result);
            }
        }
        if identity == ComparisonIdentity::Conflict {
            self.conflict_anchor.get_or_insert_with(|| screen.clone());
        } else if let Some(previous) = previous
            && previous.identity == ComparisonIdentity::ConsistentOrUnknown
            && same_comparison(&previous.screen, screen)
            && merge_better_screen(screen, &result, &previous.screen, &previous.best)
        {
            result = riven_view_with_sheet(
                screen,
                export,
                catalog.map(Arc::as_ref),
                self.sheet.as_deref(),
            )
            .0;
        }
        if identity == ComparisonIdentity::ConsistentOrUnknown {
            apply_rank_badges(&mut result, screen, occupied, prior_badges.as_ref());
        }
        (result, identity)
    }
}

pub(crate) use cycle_read::same_catalog;

#[path = "manual_overlay_readers.rs"]
mod readers;
use readers::Readers;
#[cfg(test)]
pub(crate) use readers::test_manual_feed;

fn with_pending_riven(
    result: Result<Option<Read>, OverlayScanStatus>,
    pending: bool,
) -> Result<Option<Read>, OverlayScanStatus> {
    if !pending {
        return result;
    }
    match result {
        Ok(None) => Err(OverlayScanStatus::Scanning),
        Ok(Some(_)) => Err(OverlayScanStatus::Ambiguous),
        Err(status) => Err(status),
    }
}

fn unique(
    candidates: [Option<Read>; 3],
    error: Option<OverlayScanStatus>,
) -> Result<Option<Read>, OverlayScanStatus> {
    let mut matches = candidates.into_iter().flatten();
    let first = matches.next();
    if matches.next().is_some() {
        Err(OverlayScanStatus::Ambiguous)
    } else {
        match (first, error) {
            (None, Some(error)) => Err(error),
            (read, _) => Ok(read),
        }
    }
}

#[path = "manual_overlay_reward.rs"]
mod reward;
#[cfg(test)]
use reward::reward_failure;
use reward::reward_read;

#[derive(Default)]
struct ManualPresence {
    matched: bool,
}

impl ManualPresence {
    fn observe(&mut self, read: &Result<Option<Read>, OverlayScanStatus>) -> ManualEvidence {
        match read {
            Ok(Some(_)) => self.matched = true,
            Ok(None) if std::mem::take(&mut self.matched) => return ManualEvidence::ValidatedLoss,
            _ => {}
        }
        ManualEvidence::NoValidatedLoss
    }
}

fn missing_status(config: &Config, feed: &OverlayFeed, readers: &Readers) -> OverlayScanStatus {
    let prefs = feed.snapshot().slices.setup.preferences;
    if prefs.riven_overlay
        && !prefs.relic_overlay
        && !prefs.kiosk_overlay
        && config.screen.riven_interface() != Some(Interface::Full)
    {
        OverlayScanStatus::InterfaceUnavailable
    } else if readers.index.is_none() && !prefs.riven_overlay {
        OverlayScanStatus::CatalogueUnavailable
    } else {
        OverlayScanStatus::NoSupportedScreen
    }
}

pub(super) fn run(
    config: &Config,
    feed: &OverlayFeed,
    run: &CaptureRun,
    engine: &mut dyn recognize::OcrEngine,
    export: Option<&RivenExport>,
    sheet: Option<Arc<Sheet>>,
    reward_options: ReadOptions,
) {
    let permitted = run.scan_permission(feed);
    let index = feed
        .snapshot()
        .slices
        .collection
        .relic_catalog
        .as_ref()
        .map(|read| Arc::clone(&read.index));
    let mut readers = Readers::new(index, reward_options);
    readers.seed_riven_snapshot(run.snapshot.clone());
    readers.set_sheet(sheet);
    let mut pixels = Vec::new();
    let mut presence = ManualPresence::default();
    let mut missing_since = None;
    let mut timeouts = 0;
    while permitted() {
        let captured = config.screen.grab_for_scan_unless(
            crate::screen::GRAB_TIMEOUT,
            Some(&permitted),
            || !permitted(),
        );
        let frame = match captured {
            Some(Ok(frame)) => {
                timeouts = 0;
                frame
            }
            Some(Err(CaptureError::Timeout)) if timeouts < 2 => {
                timeouts += 1;
                if !CancelToken::sleep_any(&[&run.outer, &run.worker_cancel], RETRY) {
                    break;
                }
                continue;
            }
            Some(Err(_)) => {
                manual_status(
                    run,
                    OverlayScanStatus::CaptureUnavailable,
                    ManualEvidence::NoValidatedLoss,
                );
                return;
            }
            None => break,
        };
        if !permitted() {
            break;
        }
        let geometry = frame.geometry().clone();
        let size = geometry.buffer_px();
        let Ok(size) = frame.rgba8(BufferRect::new(0, 0, size.width, size.height), &mut pixels)
        else {
            manual_status(
                run,
                OverlayScanStatus::CaptureUnavailable,
                ManualEvidence::NoValidatedLoss,
            );
            return;
        };
        let Ok(image) = ImageView::new(
            size.width,
            size.height,
            size.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        ) else {
            manual_status(
                run,
                OverlayScanStatus::CaptureUnavailable,
                ManualEvidence::NoValidatedLoss,
            );
            return;
        };
        if !permitted() {
            break;
        }
        let read = readers.read(&image, config, feed, run, engine, export);
        if !permitted() || !config.screen.frame_current(&geometry) {
            break;
        }
        if readers.take_riven_snapshot_invalidated() {
            run.invalidate_snapshot(geometry.clone());
        }
        let evidence = if readers.preview_seen && read.is_err() {
            ManualEvidence::PreviewPending
        } else {
            presence.observe(&read)
        };
        match read {
            Ok(Some(read)) => {
                if !run.deadline.confirm(matches!(read, Read::Riven(_)), &frame) {
                    break;
                }
                missing_since = None;
                publish_manual_snapshot(run, &readers, &read, &geometry);
                let _ = run.send.send(Message::Manual(read, geometry));
            }
            Ok(None) => {
                let status = missing_status(config, feed, &readers);
                manual_status(run, status, evidence);
                if missing_since.is_none() {
                    missing_since = Some(Instant::now());
                }
            }
            Err(status) => {
                manual_status(run, status, evidence);
                update_missing(
                    &mut missing_since,
                    status,
                    readers.preview_retrying,
                    Instant::now(),
                );
            }
        }
        if missing_since.is_some_and(|at: Instant| at.elapsed() >= Duration::from_secs(4)) {
            break;
        }
        if !CancelToken::sleep_any(&[&run.outer, &run.worker_cancel], RETRY) {
            break;
        }
    }
}

#[path = "manual_overlay_chat.rs"]
mod chat;
pub(super) use chat::run as run_chat;

fn publish_manual_snapshot(
    run: &CaptureRun,
    readers: &Readers,
    read: &Read,
    geometry: &FrameGeometry,
) {
    if matches!(read, Read::Riven(_))
        && let Some(snapshot) = readers.riven_snapshot()
    {
        let _ = run
            .send
            .send(Message::Snapshot(Some(snapshot), geometry.clone()));
    }
}

fn update_missing(
    missing_since: &mut Option<Instant>,
    status: OverlayScanStatus,
    preview_retrying: bool,
    now: Instant,
) {
    if preview_retrying {
        *missing_since = None;
    } else if status != OverlayScanStatus::Scanning && missing_since.is_none() {
        *missing_since = Some(now);
    }
}

fn manual_status(run: &CaptureRun, status: OverlayScanStatus, evidence: ManualEvidence) {
    let _ = run.send.send(Message::ManualStatus(status, evidence));
}

#[cfg(test)]
mod tests {
    use super::*;
    use recognize::engine::{OcrLine, OcrOutput, OcrWord};
    use recognize::fake::{FakeEngine, FakeScript};
    use recognize::image::PixelRect;

    #[test]
    fn equally_complete_conflicting_reread_never_replaces_known_values() {
        let old = overlay::RivenStatView {
            text: "+9.2s Combo Duration".into(),
            grade: None,
            ..Default::default()
        };
        let better = RivenView {
            single: true,
            old: vec![old],
            new: vec![],
            old_complete: false,
            new_complete: false,
            ..Default::default()
        };
        let mut conflicting = better.clone();
        conflicting.old[0].text = "+9.3s Combo Duration".into();
        assert!(!slot_improves(
            &conflicting.old,
            conflicting.old_complete,
            &better.old,
            better.old_complete
        ));
        conflicting.old_complete = true;
        assert!(!slot_improves(
            &conflicting.old,
            conflicting.old_complete,
            &better.old,
            better.old_complete
        ));
        conflicting.old[0].text = better.old[0].text.clone();
        assert!(slot_improves(
            &conflicting.old,
            conflicting.old_complete,
            &better.old,
            better.old_complete
        ));
        conflicting.old.clear();
        assert!(!slot_improves(
            &conflicting.old,
            conflicting.old_complete,
            &better.old,
            better.old_complete
        ));
    }

    #[test]
    fn a_partial_stat_may_gain_a_wrapped_continuation_without_changing_its_value() {
        let stat = |text: &str| overlay::RivenStatView {
            text: text.into(),
            grade: None,
            ..Default::default()
        };
        let partial = vec![stat("-96.6% Chance to Gain")];
        let complete = vec![stat("-96.6% Chance to Gain Combo Count")];
        let changed = vec![stat("-96.5% Chance to Gain Combo Count")];
        assert!(slot_improves(&complete, true, &partial, false));
        assert!(!slot_improves(&changed, true, &partial, false));
        assert!(!slot_improves(&complete, true, &partial, true));
    }

    #[test]
    fn improving_one_roll_keeps_the_other_rolls_verified_values() {
        let old = "Ether Daggers\n+9.2s Combo Duration";
        let new = "Ether Daggers\n+135.8% Heat\nx1.7 Damage to Grineer";
        let original = recognize::riven::Comparison {
            old: old.into(),
            new: new.into(),
            rank: Some(8),
            old_complete: true,
            new_complete: false,
        };
        let candidate = recognize::riven::Comparison {
            old: old.replace("9.2", "9.3"),
            new: new.into(),
            rank: Some(8),
            old_complete: true,
            new_complete: true,
        };
        let mut best_screen = recognize::riven::Screen::Comparison(original.clone());
        let best = view(&original, None, None);
        let improved = view(&candidate, None, None);
        assert!(merge_better_screen(
            &mut best_screen,
            &best,
            &recognize::riven::Screen::Comparison(candidate),
            &improved
        ));
        let recognize::riven::Screen::Comparison(result) = best_screen else {
            panic!("comparison expected")
        };
        assert_eq!(result.old, old);
        assert!(result.new_complete);
    }

    pub(super) fn fixture_block(text: &str) -> OcrOutput {
        let lines = text
            .lines()
            .enumerate()
            .map(|(i, text)| {
                let bbox = PixelRect {
                    x: 50,
                    y: 20 + i as u32 * 30,
                    width: 200,
                    height: 20,
                };
                OcrLine {
                    words: vec![OcrWord {
                        text: text.into(),
                        confidence: 0.99,
                        bbox,
                        symbols: vec![],
                    }],
                    bbox,
                    confidence: 0.99,
                }
            })
            .collect();
        OcrOutput {
            lines,
            elapsed: Duration::ZERO,
        }
    }

    #[test]
    fn focus_continuity_requires_distinct_titles_and_multiple_matching_values() {
        let old = "Efv-5 Jupiter Scides\n+109.2% Status Duration\n+144.7% Slash";
        let new = "Efv-5 Jupiter Satido\n+122.2% Cold\n+135.4% Multishot\n-70.1% Critical Damage";
        let pair = |old: &str, new: &str, rank| {
            recognize::riven::Screen::Comparison(recognize::riven::Comparison {
                old: old.into(),
                new: new.into(),
                rank,
                old_complete: false,
                new_complete: false,
            })
        };
        let initial = pair(old, new, Some(8));
        let focus = pair(
            "Efv-5 Jupiter Scides\n+109.2% Status Duration",
            "Efv-5 Jupiter Satido\n+122.2%*Cold\n+135.4% Multishot",
            Some(8),
        );
        assert!(same_comparison(&initial, &focus));
        assert!(!same_comparison(&initial, &pair(old, new, None)));
        assert!(!same_comparison(
            &initial,
            &pair(old, &new.replace("135.4", "135.5"), Some(8))
        ));
        assert!(!same_comparison(
            &initial,
            &pair(old, &new.replace("Satido", "Different"), Some(8))
        ));
        assert!(!same_comparison(
            &initial,
            &pair(old, "Efv-5 Jupiter Satido\n+135.4% Multishot", Some(8))
        ));
        assert!(!same_comparison(
            &initial,
            &pair("Efv-5 Jupiter Scides\n+1% Heat", new, Some(8))
        ));
        assert!(!same_comparison(&initial, &pair(old, old, Some(8))));
    }

    #[test]
    fn inner_card_fingerprint_ignores_outer_pixels_but_checks_text_rank_and_occupancy() {
        let decoded = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/comparison2.png"
        ))
        .unwrap();
        let mut pixels = decoded.rgba().unwrap();
        let fingerprint = |pixels: &[u8]| {
            let image = ImageView::new(
                decoded.width,
                decoded.height,
                decoded.width as usize * 4,
                PixelFormat::Rgba8,
                pixels,
            )
            .unwrap();
            card_fingerprint(&image, [true, true, false])
        };
        let original = fingerprint(&pixels).unwrap();
        let at = |x: usize, y: usize| (y * decoded.width as usize + x) * 4;
        for (x, y) in [(622, 950), (1052, 950), (1060, 830)] {
            pixels[at(x, y)] ^= 0xff;
        }
        assert!(fingerprint(&pixels) == Some(original.clone()));
        pixels[at(665, 865)] ^= 0xff; // The first glyph of the left title.
        assert!(fingerprint(&pixels) != Some(original.clone()));
        pixels[at(665, 865)] ^= 0xff;
        pixels[at(1100, 950)] ^= 0xff; // The focused card's stat area.
        assert!(fingerprint(&pixels) != Some(original.clone()));
        pixels[at(1100, 950)] ^= 0xff;
        pixels[at(1210, 1184)] ^= 0xff;
        assert!(fingerprint(&pixels) != Some(original.clone()));
        pixels[at(1210, 1184)] ^= 0xff;
        for y in 870..1050 {
            for x in 1650..1890 {
                pixels[at(x, y)..at(x, y) + 3].fill(0);
            }
        }
        let uncertain = fingerprint(&pixels).unwrap();
        assert!(
            uncertain != original,
            "a new side must invalidate the known-empty state"
        );
        pixels[at(1700, 900)] ^= 0xff;
        assert!(
            fingerprint(&pixels) != Some(uncertain),
            "new content invalidates an uncertain side"
        );
    }

    #[test]
    fn stationary_uncertain_side_is_cached_and_new_side_content_invalidates_it() {
        let decoded = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/comparison.png"
        ))
        .unwrap();
        let mut pixels = decoded.rgba().unwrap();
        let at = |x: usize, y: usize| (y * decoded.width as usize + x) * 4;
        for y in 870..1050 {
            for x in 690..930 {
                pixels[at(x, y)..at(x, y) + 3].fill(0);
            }
        }
        let script = FakeScript::new();
        for _ in 0..3 {
            for text in [
                "",
                "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage\n+9.2s Combo Duration\n-96.6% Chance to Gain Combo Count",
                "Ether Daggers Argi\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested",
            ] {
                script.push(Ok(fixture_block(text)));
            }
        }
        let mut engine = FakeEngine::with_script(script.clone());
        let mut cache = RivenCache::default();
        for _ in 0..10 {
            if let Some(cached) = &mut cache.current {
                cached.next_attempt = Instant::now();
            }
            let image = ImageView::new(
                decoded.width,
                decoded.height,
                decoded.width as usize * 4,
                PixelFormat::Rgba8,
                &pixels,
            )
            .unwrap();
            assert!(
                cache
                    .read(&image, &mut engine, None, None, || false)
                    .unwrap()
                    .is_some()
            );
            assert!(
                cache.current.is_some(),
                "a stationary uncertain side still permits an exact cache"
            );
        }
        let requests = script.requests().len();
        assert!(requests <= 9, "stable frames must not restart OCR retries");
        pixels[at(700, 900)] = 200;
        cache.current.as_mut().unwrap().next_attempt = Instant::now();
        for _ in 0..3 {
            script.push(Ok(fixture_block("")));
        }
        let changed = ImageView::new(
            decoded.width,
            decoded.height,
            decoded.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        assert!(
            cache
                .read(&changed, &mut engine, None, None, || false)
                .unwrap()
                .is_none()
        );
        assert!(script.requests().len() > requests);
    }

    #[test]
    fn unrecognized_retries_do_not_move_the_automatic_anchor() {
        let decoded = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/comparison.png"
        ))
        .unwrap();
        let mut pixels = decoded.rgba().unwrap();
        let at = |x: usize, y: usize| (y * decoded.width as usize + x) * 4;
        for x in [1050, 1052, 1054, 1056] {
            pixels[at(x, 845)..at(x, 845) + 3].fill(100);
        }
        fn image(pixels: &[u8], width: u32, height: u32) -> ImageView<'_> {
            ImageView::new(
                width,
                height,
                width as usize * 4,
                PixelFormat::Rgba8,
                pixels,
            )
            .unwrap()
        }
        let screen = recognize::riven::Screen::Comparison(recognize::riven::Comparison {
            old: "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage".into(),
            new: "Ether Daggers Argi\n+135.8% Heat\nx1.7 Damage to Grineer".into(),
            rank: Some(8),
            old_complete: true,
            new_complete: false,
        });
        let export = super::super::tests::export();
        let (mut best, identity) = riven_view(&screen, Some(&export), None);
        apply_rank_badges(&mut best, &screen, [false, true, true], None);
        let mut cache = RivenCache {
            current: Some(RivenRead {
                fingerprint: card_fingerprint(
                    &image(&pixels, decoded.width, decoded.height),
                    [false, true, true],
                )
                .unwrap(),
                occupied: [false, true, true],
                best: best.clone(),
                screen,
                identity,
                catalog: None,
                attempts: 1,
                next_attempt: Instant::now(),
            }),
            ..RivenCache::default()
        };
        let mut anchor = Some(
            super::super::fingerprint(&image(&pixels, decoded.width, decoded.height)).unwrap(),
        );
        let script = FakeScript::new();
        for _ in 0..9 {
            script.push(Ok(fixture_block("")));
        }
        let mut engine = FakeEngine::with_script(script);
        for value in [103, 106, 109, 112, 115] {
            for x in [1050, 1052, 1054, 1056] {
                pixels[at(x, 845)..at(x, 845) + 3].fill(value);
            }
            cache.current.as_mut().unwrap().next_attempt = Instant::now();
            let frame = image(&pixels, decoded.width, decoded.height);
            assert_eq!(
                cache
                    .read(&frame, &mut engine, Some(&export), None, || false)
                    .unwrap(),
                Some(best.clone())
            );
            assert!(!cache.anchor_validated());
            super::super::remember_validated_picture(
                &mut anchor,
                super::super::fingerprint(&frame).unwrap(),
                cache.anchor_validated(),
            );
        }
        assert!(!super::super::same_picture(
            anchor.as_ref().unwrap(),
            &super::super::fingerprint(&image(&pixels, decoded.width, decoded.height)).unwrap()
        ));
        assert_eq!(
            engine.requests().len(),
            3,
            "ambient motion must not renew the retry budget"
        );
        pixels[at(1100, 950)] ^= 0xff;
        cache.current.as_mut().unwrap().next_attempt = Instant::now();
        let partial = cache
            .read(
                &image(&pixels, decoded.width, decoded.height),
                &mut engine,
                Some(&export),
                None,
                || false,
            )
            .unwrap()
            .unwrap();
        assert_eq!(partial.old, best.old);
        assert!(!partial.new_complete);
        assert!(!cache.anchor_validated());
        assert!(cache.current.is_some());
        pixels[at(1750, 1000)] ^= 0xff;
        cache.current.as_mut().unwrap().next_attempt = Instant::now();
        assert!(
            cache
                .read(
                    &image(&pixels, decoded.width, decoded.height),
                    &mut engine,
                    Some(&export),
                    None,
                    || false
                )
                .unwrap()
                .is_some()
        );
        assert_eq!(cache.current.as_ref().unwrap().attempts, 1);
    }

    #[test]
    fn animated_non_card_frames_do_not_exhaust_a_later_comparison() {
        let decoded = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/comparison.png"
        ))
        .unwrap();
        let mut pixels = decoded.rgba().unwrap();
        let script = FakeScript::new();
        for _ in 0..13 * 2 {
            script.push(Ok(fixture_block("")));
        }
        script.push(Ok(fixture_block(
            "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage",
        )));
        script.push(Ok(fixture_block(
            "Ether Daggers Argi\n+135.8% Heat\nx1.7 Damage to Grineer",
        )));
        let mut engine = FakeEngine::with_script(script.clone());
        let mut cache = RivenCache::default();
        for step in 0..13 {
            pixels[0] = step;
            let image = ImageView::new(
                decoded.width,
                decoded.height,
                decoded.width as usize * 4,
                PixelFormat::Rgba8,
                &pixels,
            )
            .unwrap();
            assert!(
                cache
                    .read(&image, &mut engine, None, None, || false)
                    .unwrap()
                    .is_none()
            );
        }
        pixels[0] = 40;
        let image = ImageView::new(
            decoded.width,
            decoded.height,
            decoded.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        assert!(
            cache
                .read(&image, &mut engine, None, None, || false)
                .unwrap()
                .is_some()
        );
        assert_eq!(script.requests().len(), 28);
    }

    #[test]
    fn verified_focus_swap_keeps_the_stronger_old_roll() {
        struct FocusEngine {
            metadata: FakeEngine,
            old: String,
            new: String,
            old_focused: bool,
            calls: usize,
        }
        impl recognize::OcrEngine for FocusEngine {
            fn info(&self) -> &recognize::EngineInfo {
                self.metadata.info()
            }
            fn recognize(
                &mut self,
                request: &recognize::OcrRequest<'_>,
            ) -> Result<OcrOutput, recognize::OcrError> {
                self.calls += 1;
                let text = match (
                    request.layout,
                    request.image.width(),
                    request.image.height(),
                ) {
                    (recognize::Layout::Block, 380, 275) => &self.old,
                    (recognize::Layout::Block, 420, 275) => &self.new,
                    (recognize::Layout::Block, 450, 275) if self.old_focused => &self.old,
                    (recognize::Layout::Block, 450, 275) => &self.new,
                    _ => return Ok(fixture_block("")),
                };
                Ok(fixture_block(text))
            }
        }
        let old_frame = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/comparison2.png"
        ))
        .unwrap();
        let old_pixels = old_frame.rgba().unwrap();
        let old_image = ImageView::new(
            old_frame.width,
            old_frame.height,
            old_frame.width as usize * 4,
            PixelFormat::Rgba8,
            &old_pixels,
        )
        .unwrap();
        let new_frame = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/comparison.png"
        ))
        .unwrap();
        let new_pixels = new_frame.rgba().unwrap();
        let new_image = ImageView::new(
            new_frame.width,
            new_frame.height,
            new_frame.width as usize * 4,
            PixelFormat::Rgba8,
            &new_pixels,
        )
        .unwrap();
        let old = "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage\n+9.2s Combo Duration\n-96.6% Chance to Gain Combo Count";
        let new =
            "Ether Daggers Argi\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested";
        let screen = recognize::riven::Screen::Comparison(recognize::riven::Comparison {
            old: old.into(),
            new: new.into(),
            rank: Some(8),
            old_complete: true,
            new_complete: true,
        });
        let export = super::super::tests::export();
        let (mut best, identity) = riven_view(&screen, Some(&export), None);
        apply_rank_badges(&mut best, &screen, [true, true, false], None);
        assert_eq!(best.old_details.rank, None);
        assert_eq!(best.new_details.rank, Some(8));
        let mut cache = RivenCache {
            current: Some(RivenRead {
                fingerprint: card_fingerprint(&old_image, [true, true, false]).unwrap(),
                occupied: [true, true, false],
                best: best.clone(),
                screen,
                identity,
                catalog: None,
                attempts: 1,
                next_attempt: Instant::now(),
            }),
            negative_hash: None,
            ..RivenCache::default()
        };
        let mut engine = FocusEngine {
            metadata: FakeEngine::new(),
            old: "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage".into(),
            new: new.into(),
            old_focused: true,
            calls: 0,
        };
        let result = cache
            .read(&new_image, &mut engine, Some(&export), None, || false)
            .unwrap()
            .unwrap();
        assert_eq!(
            result.old.iter().map(|stat| &stat.text).collect::<Vec<_>>(),
            best.old.iter().map(|stat| &stat.text).collect::<Vec<_>>()
        );
        assert_eq!(
            result.new.iter().map(|stat| &stat.text).collect::<Vec<_>>(),
            best.new.iter().map(|stat| &stat.text).collect::<Vec<_>>()
        );
        assert_eq!(result.old_details.rank, Some(8));
        assert_eq!(result.new_details.rank, Some(8));
        let best = result;
        assert!(best.old_complete);
        let requests = engine.calls;
        assert_eq!(
            cache
                .read(&new_image, &mut engine, Some(&export), None, || false)
                .unwrap(),
            Some(best.clone()),
            "an unchanged card must not trigger OCR"
        );
        assert_eq!(engine.calls, requests);
        assert_eq!(
            cache.current.as_ref().unwrap().occupied,
            [false, true, true]
        );
        for index in 0..10 {
            cache.current.as_mut().unwrap().next_attempt = Instant::now();
            let old_focused = index % 2 == 0;
            engine.old = old.into();
            engine.new = new.into();
            engine.old_focused = !old_focused;
            let image = if old_focused { &old_image } else { &new_image };
            let result = cache
                .read(image, &mut engine, Some(&export), None, || false)
                .unwrap()
                .unwrap();
            assert_eq!(
                result.old.iter().map(|stat| &stat.text).collect::<Vec<_>>(),
                best.old.iter().map(|stat| &stat.text).collect::<Vec<_>>()
            );
            assert_eq!(
                result.new.iter().map(|stat| &stat.text).collect::<Vec<_>>(),
                best.new.iter().map(|stat| &stat.text).collect::<Vec<_>>()
            );
        }
        let mut presence = ManualPresence::default();
        assert_eq!(
            presence.observe(&Ok(Some(Read::Riven(best.clone())))),
            ManualEvidence::NoValidatedLoss
        );
        let requests = engine.calls;
        let focused = cache
            .read(&old_image, &mut engine, Some(&export), None, || false)
            .unwrap()
            .unwrap();
        assert_eq!(focused.old, best.old);
        assert_eq!(focused.new, best.new);
        assert!(!cache.deferred());
        assert_eq!(engine.calls, requests);
        let returned = cache
            .read(&new_image, &mut engine, Some(&export), None, || false)
            .unwrap()
            .unwrap();
        assert_eq!(returned.old, best.old);
        assert_eq!(returned.new, best.new);
        assert!(!cache.deferred());
        assert_eq!(engine.calls, requests);
        cache.current.as_mut().unwrap().next_attempt = Instant::now();
        engine.old_focused = true;
        engine.new = "Ether Daggers Nova\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71".into();
        let mut replacement_pixels = new_pixels.clone();
        for y in 915..935usize {
            for x in 1690..1710usize {
                let offset = (y * new_frame.width as usize + x) * 4;
                replacement_pixels[offset..offset + 3].fill(0);
            }
        }
        let replacement_image = ImageView::new(
            new_frame.width,
            new_frame.height,
            new_frame.width as usize * 4,
            PixelFormat::Rgba8,
            &replacement_pixels,
        )
        .unwrap();
        let replacement = cache
            .read(&replacement_image, &mut engine, Some(&export), None, || {
                false
            })
            .unwrap()
            .unwrap();
        assert!(!replacement.new_complete);
        assert_eq!(cache.current.as_ref().unwrap().attempts, 1);
        cache.current.as_mut().unwrap().next_attempt = Instant::now();
        engine.new =
            "Ether Daggers Nova\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested"
                .into();
        let retried = cache
            .read(&replacement_image, &mut engine, Some(&export), None, || {
                false
            })
            .unwrap()
            .unwrap();
        assert_eq!(retried.new.len(), replacement.new.len() + 1);
        assert_eq!(cache.current.as_ref().unwrap().attempts, 2);
        let restored = cache
            .read(&old_image, &mut engine, Some(&export), None, || false)
            .unwrap()
            .unwrap();
        assert_eq!(restored.old, best.old);
        assert_eq!(restored.new, best.new);
        cache.current.as_mut().unwrap().next_attempt = Instant::now();
        engine.old_focused = false;
        engine.old.clear();
        engine.new.clear();
        let departed = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/mods.png"
        ))
        .unwrap();
        let departed_pixels = departed.rgba().unwrap();
        let departed_image = ImageView::new(
            departed.width,
            departed.height,
            departed.width as usize * 4,
            PixelFormat::Rgba8,
            &departed_pixels,
        )
        .unwrap();
        assert!(
            cache
                .read(&departed_image, &mut engine, Some(&export), None, || false)
                .unwrap()
                .is_none()
        );
        assert!(
            cache.current.is_none(),
            "a confirmed departure withdraws the cached pair"
        );
        let departure = with_pending_riven(Ok(None), cache.deferred());
        assert_eq!(presence.observe(&departure), ManualEvidence::ValidatedLoss);
    }

    #[test]
    fn catalogue_arrival_regrades_cached_rifle_and_shotgun_without_ocr() {
        let decoded = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/before2.png"
        ))
        .unwrap();
        let pixels = decoded.rgba().unwrap();
        let image = ImageView::new(
            decoded.width,
            decoded.height,
            decoded.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        let catalog = Arc::new(
            warframe_acquisition::CatalogIndex::from_wfcd_json(
                br#"[
            {"uniqueName":"/Lotus/Weapons/Test/rifle","name":"Test Rifle","type":"Rifle","category":"Primary"},
            {"uniqueName":"/Lotus/Weapons/Test/shotgun","name":"Test Shotgun","type":"Shotgun","category":"Primary"}
        ]"#,
            )
            .unwrap(),
        );
        for (path, name, class) in [
            ("/Lotus/Weapons/Test/rifle", "Test Rifle", RivenClass::Rifle),
            (
                "/Lotus/Weapons/Test/shotgun",
                "Test Shotgun",
                RivenClass::Shotgun,
            ),
        ] {
            let mut export = super::super::tests::export();
            let bases = export.classes.remove(&RivenClass::Melee).unwrap();
            let shape = Shape {
                disposition: 1.2,
                rank: 8,
                buffs: 2,
                curses: 0,
            };
            let first = riven::formula::display(
                "WeaponCritDamageMod",
                &bases["WeaponCritDamageMod"],
                0.5,
                false,
                &shape,
            );
            let second = riven::formula::display(
                "WeaponMeleeDamageMod",
                &bases["WeaponMeleeDamageMod"],
                0.5,
                false,
                &shape,
            );
            export.classes.insert(class, bases);
            export.weapons.clear();
            export.weapons.insert(
                path.into(),
                riven::Weapon {
                    name: name.into(),
                    attenuation: Some(1.2),
                    category: "LongGuns".into(),
                },
            );
            assert!(find_weapon(&export, name, Some(&catalog)).is_some());
            let screen = recognize::riven::Screen::Current(recognize::riven::Current {
                text: format!(
                    "{name}\n+{:.1}% Critical Damage\n+{:.1}% Melee Damage",
                    first.value, second.value
                ),
                rank: Some(8),
                complete: true,
            });
            let (best, identity) = riven_view(&screen, Some(&export), None);
            assert!(best.old.iter().all(|stat| stat.grade.is_none()));
            let mut cache = RivenCache {
                sheet: None,
                current: Some(RivenRead {
                    fingerprint: card_fingerprint(&image, [false, true, false]).unwrap(),
                    occupied: [false, true, false],
                    best,
                    screen,
                    identity,
                    catalog: None,
                    attempts: 1,
                    next_attempt: Instant::now(),
                }),
                negative_hash: None,
                ..RivenCache::default()
            };
            let mut engine =
                FakeEngine::always(Err(recognize::OcrError::Engine("must not reread")));
            let refreshed = cache
                .read(&image, &mut engine, Some(&export), Some(&catalog), || false)
                .unwrap()
                .unwrap();
            assert!(
                refreshed.old.iter().any(|stat| stat.grade.is_some()),
                "{name}: {refreshed:?}"
            );
            assert!(engine.requests().is_empty());
            let unavailable = cache
                .read(&image, &mut engine, Some(&export), None, || false)
                .unwrap()
                .unwrap();
            assert!(unavailable.old.iter().all(|stat| stat.grade.is_none()));
            assert!(engine.requests().is_empty());
        }
    }

    #[test]
    fn cached_sheet_changes_reproject_without_discarding_the_card() {
        let decoded = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/comparison.png"
        ))
        .unwrap();
        let pixels = decoded.rgba().unwrap();
        let image = ImageView::new(
            decoded.width,
            decoded.height,
            decoded.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        let screen = recognize::riven::Screen::Current(recognize::riven::Current {
            text: "Ether Daggers Argi-vex\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested".into(),
            rank: Some(8), complete: true,
        });
        let export = super::super::tests::export();
        let (best, identity) = riven_view(&screen, Some(&export), None);
        let mut cache = RivenCache {
            current: Some(RivenRead {
                fingerprint: card_fingerprint(&image, [false, true, false]).unwrap(),
                occupied: [false, true, false],
                best,
                screen,
                identity,
                catalog: None,
                attempts: 1,
                next_attempt: Instant::now(),
            }),
            ..RivenCache::default()
        };
        let sheet = Sheet::parse([(
            riven::SheetTab::Melee,
            "WEAPON,POSITIVE,NEGATIVE\nEther Daggers,HEAT DTG,DTI/REC\n",
        )])
        .unwrap();
        let mut engine = FakeEngine::always(Err(recognize::OcrError::Engine("must not reread")));
        cache.set_sheet(Some(Arc::new(sheet)));
        let with = cache
            .read(&image, &mut engine, Some(&export), None, || false)
            .unwrap()
            .unwrap();
        assert_eq!(with.old_details.verdict.as_deref(), Some("Excellent"));
        cache.set_sheet(None);
        let without = cache
            .read(&image, &mut engine, Some(&export), None, || false)
            .unwrap()
            .unwrap();
        assert!(!without.old_details.advice_available);
        assert_eq!(without.old, with.old);
        assert!(engine.requests().is_empty());
    }

    #[test]
    fn riven_cache_retains_values_and_recovers_grades_on_the_same_cards() {
        struct SlotEngine {
            metadata: FakeEngine,
            batches: Vec<Vec<OcrOutput>>,
            pass: usize,
            requests: Vec<(recognize::Layout, u32, u32)>,
        }
        impl recognize::OcrEngine for SlotEngine {
            fn info(&self) -> &recognize::EngineInfo {
                self.metadata.info()
            }
            fn recognize(
                &mut self,
                request: &recognize::OcrRequest<'_>,
            ) -> Result<OcrOutput, recognize::OcrError> {
                let size = (request.image.width(), request.image.height());
                self.requests.push((request.layout, size.0, size.1));
                // A single-line reread only ever targets the pending combo row of the centre card;
                // answer it from the current pass like the block read would.
                if request.layout == recognize::Layout::SingleLine {
                    let mut line = self
                        .batches
                        .get(self.pass)
                        .and_then(|batch| {
                            batch[1]
                                .lines
                                .iter()
                                .find(|line| line.words.iter().any(|w| w.text.contains("9.2s")))
                        })
                        .cloned();
                    if let Some(line) = &mut line {
                        line.bbox = PixelRect {
                            x: 0,
                            y: 0,
                            width: size.0,
                            height: size.1,
                        };
                    }
                    return Ok(OcrOutput {
                        lines: line.into_iter().collect(),
                        elapsed: Duration::ZERO,
                    });
                }
                let slot = match (request.layout, size) {
                    (recognize::Layout::Block, (380, 275)) => Some(0),
                    (recognize::Layout::Block, (450, 275)) => Some(1),
                    (recognize::Layout::Block, (420, 275)) => Some(2),
                    _ => None,
                };
                Ok(slot
                    .and_then(|slot| self.batches.get(self.pass).map(|batch| batch[slot].clone()))
                    .unwrap_or_else(|| OcrOutput {
                        lines: Vec::new(),
                        elapsed: Duration::ZERO,
                    }))
            }
        }
        fn block(width: u32, rows: &[(&str, u32, u32, f32)]) -> OcrOutput {
            OcrOutput {
                lines: rows
                    .iter()
                    .map(|&(text, y, height, confidence)| {
                        let bbox = PixelRect {
                            x: 0,
                            y,
                            width,
                            height,
                        };
                        OcrLine {
                            words: vec![OcrWord {
                                text: text.into(),
                                confidence,
                                bbox,
                                symbols: vec![],
                            }],
                            bbox,
                            confidence,
                        }
                    })
                    .collect(),
                elapsed: Duration::ZERO,
            }
        }

        let export = super::super::tests::export();
        for (bytes, single) in [
            (
                include_bytes!("../../recognize/tests/fixtures/riven-cycle/before2.png").as_slice(),
                true,
            ),
            (
                include_bytes!("../../recognize/tests/fixtures/riven-cycle/comparison.png")
                    .as_slice(),
                false,
            ),
        ] {
            let decoded = corpus_test_data::decode_png(bytes).unwrap();
            let mut pixels = decoded.rgba().unwrap();
            let image = ImageView::new(
                decoded.width,
                decoded.height,
                decoded.width as usize * 4,
                PixelFormat::Rgba8,
                &pixels,
            )
            .unwrap();
            // Representative block reads from the two screenshots. The real ink is
            // still checked against each line's vertical bounds and confidence.
            let center = if single {
                block(
                    450,
                    &[
                        ("m", 0, 20, 0.73),
                        ("Ether Daggers Acri-", 31, 41, 0.98),
                        ("tempiata", 68, 41, 0.98),
                        ("+104.5% Critical Damage", 105, 35, 0.99),
                        ("+178.8% Melee Damage", 136, 36, 0.99),
                        ("+9.2s Combo Duration", 168, 30, 0.98),
                        ("-96.6% Chance to Gain", 193, 45, 0.98),
                        ("Combo Count", 234, 41, 0.97),
                    ],
                )
            } else {
                block(
                    450,
                    &[
                        ("Ether Daggers Acri-", 22, 50, 0.99),
                        ("tempiata", 68, 32, 0.99),
                        ("+104.5% Critical Damage", 96, 45, 0.99),
                        ("+178.8% Melee Damage", 137, 35, 0.99),
                        ("+9.2s Combo Duration", 168, 30, 0.99),
                        ("-96.6% Chance to Gain", 193, 42, 0.99),
                        ("Combo Count", 231, 44, 0.98),
                    ],
                )
            };
            let right = if single {
                block(420, &[])
            } else {
                block(
                    420,
                    &[
                        ("Ether Daggers", 83, 37, 0.99),
                        ("Argipha", 116, 36, 0.92),
                        ("+135.8%sHeat", 148, 26, 0.94),
                        ("x1.7 Damage to Grineer", 170, 33, 0.99),
                        ("x0.71 Damage to Infested", 199, 32, 0.94),
                        ("aMR 1001", 227, 35, 0.82),
                    ],
                )
            };
            let full = vec![block(380, &[]), center, right];
            let mut partial = full.clone();
            let line = partial[1]
                .lines
                .iter_mut()
                .find(|line| line.words.iter().any(|word| word.text.contains("9.2s")))
                .expect("fixture has a combo stat");
            line.confidence = 0.89;
            let mut worse = partial.clone();
            worse[1]
                .lines
                .retain(|line| !line.words.iter().any(|word| word.text.contains("9.2s")));

            let mut fake = SlotEngine {
                metadata: FakeEngine::new(),
                batches: vec![partial, worse, full],
                pass: 0,
                requests: Vec::new(),
            };
            let mut cache = RivenCache::default();
            let first = cache
                .read(&image, &mut fake, Some(&export), None, || false)
                .unwrap()
                .unwrap();
            assert!(!first.old_complete);
            assert_eq!(
                first.old.len(),
                4,
                "all values remain visible in the partial read: {first:?}, requests {:?}, center {:?}",
                fake.requests,
                fake.batches[0][1].text()
            );
            assert_eq!(first.single, single);
            if !single {
                assert!(
                    fake.requests
                        .iter()
                        .any(|(layout, _, _)| *layout == recognize::Layout::SingleLine),
                    "the comparison exercises separate line retries"
                );
            }

            // A frame change outside both card regions does not repeat OCR or discard a value.
            let calls_before = fake.requests.len();
            pixels[0] ^= 0xff;
            let image = ImageView::new(
                decoded.width,
                decoded.height,
                decoded.width as usize * 4,
                PixelFormat::Rgba8,
                &pixels,
            )
            .unwrap();
            assert_eq!(
                cache
                    .read(&image, &mut fake, Some(&export), None, || false)
                    .unwrap()
                    .unwrap(),
                first
            );
            assert_eq!(fake.requests.len(), calls_before);

            fake.pass = 1;
            cache.current.as_mut().unwrap().next_attempt = Instant::now();
            // These passes script whole-card block reads of identical pixels, which a second
            // capture of the card would not give.
            cache.row_sessions.clear();
            let kept = cache
                .read(&image, &mut fake, Some(&export), None, || false)
                .unwrap()
                .unwrap();
            assert_eq!(kept, first, "an inferior read cannot hide a value");
            fake.pass = 2;
            cache.current.as_mut().unwrap().next_attempt = Instant::now();
            cache.row_sessions.clear();
            let recovered = cache
                .read(&image, &mut fake, Some(&export), None, || false)
                .unwrap()
                .unwrap();
            assert!(recovered.old_complete);
            assert!(
                recovered.old.iter().any(|stat| stat.grade.is_some()),
                "verified reread produces grades"
            );
            // The partial center is retried; the verified right roll is read only once.
            let blocks = fake
                .requests
                .iter()
                .filter(|(layout, _, _)| *layout == recognize::Layout::Block)
                .collect::<Vec<_>>();
            assert_eq!(
                blocks.iter().filter(|(_, width, _)| *width == 450).count(),
                3
            );
            if !single {
                assert_eq!(
                    blocks.iter().filter(|(_, width, _)| *width == 420).count(),
                    1
                );
            }

            // A changed rank pixel with the same recognized rank keeps a verified pair quiet.
            let at = (1184 * decoded.width as usize + 1210) * 4;
            pixels[at..at + 3].fill(0);
            let image = ImageView::new(
                decoded.width,
                decoded.height,
                decoded.width as usize * 4,
                PixelFormat::Rgba8,
                &pixels,
            )
            .unwrap();
            fake.pass = 3;
            let read = cache
                .read(&image, &mut fake, Some(&export), None, || false)
                .unwrap();
            if single {
                assert!(read.is_none());
            } else {
                assert!(read.is_some());
            }
        }
    }
}

#[cfg(test)]
#[path = "manual_overlay_extra_tests.rs"]
mod extra_tests;

#[cfg(test)]
#[path = "manual_overlay_cycle_tests.rs"]
mod cycle_tests;

#[cfg(test)]
#[path = "manual_overlay_cycle_ocr_tests.rs"]
mod cycle_ocr_tests;

#[cfg(test)]
#[path = "manual_overlay_cycle_rows_tests.rs"]
mod cycle_rows_tests;
