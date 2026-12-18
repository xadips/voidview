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
    Picker(crate::overlay_host::relic_picker_ocr::Era),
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
            let scale = |n: u32| hud_geometry::scale_2560(n, image.width());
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
    let scale = |n: u32| hud_geometry::scale_2560(n, image.width()) as usize;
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

#[cfg_attr(test, derive(Clone))]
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

#[cfg_attr(test, derive(Clone))]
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
        self.sheet_dirty |= !crate::same_arc(&self.sheet, &sheet);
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
    include!("manual_overlay_tests.rs");
}

#[cfg(test)]
#[path = "manual_overlay_extra_tests.rs"]
mod extra_tests;

#[cfg(test)]
#[path = "manual_overlay_reward_tests.rs"]
pub(crate) mod reward_tests;

#[cfg(test)]
#[path = "manual_overlay_cycle_tests.rs"]
mod cycle_tests;

#[cfg(test)]
#[path = "manual_overlay_cycle_ocr_tests.rs"]
mod cycle_ocr_tests;

#[cfg(test)]
#[path = "manual_overlay_cycle_rows_tests.rs"]
mod cycle_rows_tests;
