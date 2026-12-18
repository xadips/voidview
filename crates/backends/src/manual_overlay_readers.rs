//! Shared readers for one explicit screen scan.

use super::*;

fn validate_picker(
    era: crate::overlay_host::relic_picker_ocr::Era,
    feed: &OverlayFeed,
    run: &CaptureRun,
) -> Result<Option<Read>, OverlayScanStatus> {
    let latest = feed.snapshot().slices;
    if !latest.setup.preferences.relic_overlay || !run.permitted(feed) {
        return Ok(None);
    }
    if !latest.setup.mode.policy().acquire_inventory {
        return Err(OverlayScanStatus::RelicPickerNeedsFull);
    }
    if latest.collection.overlay_data.prices.is_none()
        || latest.collection.relic_catalog.is_none()
        || (latest.collection.relic_holdings.is_none()
            && latest.collection.saved_relic_holdings.is_none())
    {
        return Err(OverlayScanStatus::RelicPickerNeedsData);
    }
    Ok(Some(Read::Picker(era)))
}

pub(super) struct Readers {
    pub(super) index: Option<Arc<warframe_acquisition::RelicRewardIndex>>,
    entries: Vec<RewardEntry>,
    kiosk: Option<crate::kiosk_poller::ManualPoll>,
    kiosk_attempted: bool,
    cached: Option<CachedRead>,
    riven_cache: RivenCache,
    sheet: Option<Arc<Sheet>>,
    pub(super) preview_cache: crate::riven_chat_preview::Cache,
    pub(super) preview_seen: bool,
    pub(super) preview_retrying: bool,
    kiosk_read: Option<KioskRead>,
    reward_options: ReadOptions,
}

#[cfg(test)]
#[path = "manual_overlay_stability_tests.rs"]
mod stability_tests;
#[cfg(test)]
#[path = "manual_overlay_readers_tests.rs"]
mod tests;
#[cfg(test)]
pub(crate) use tests::fixture as test_manual_feed;

impl Readers {
    pub(super) fn new(
        index: Option<Arc<warframe_acquisition::RelicRewardIndex>>,
        reward_options: ReadOptions,
    ) -> Self {
        let entries = index
            .as_ref()
            .map(|index| {
                index
                    .reward_names()
                    .map(|name| RewardEntry::new(name, 0))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            index,
            entries,
            kiosk: None,
            kiosk_attempted: false,
            cached: None,
            riven_cache: RivenCache::default(),
            sheet: None,
            preview_cache: crate::riven_chat_preview::Cache::default(),
            preview_seen: false,
            preview_retrying: false,
            kiosk_read: None,
            reward_options,
        }
    }

    pub(super) fn seed_riven_snapshot(&mut self, snapshot: Option<RivenSnapshot>) {
        self.riven_cache.seed_snapshot(snapshot);
    }

    pub(super) fn take_riven_snapshot_invalidated(&mut self) -> bool {
        self.riven_cache.take_snapshot_invalidated()
    }

    pub(super) fn riven_snapshot(&self) -> Option<RivenSnapshot> {
        self.riven_cache.snapshot()
    }

    pub(super) fn set_sheet(&mut self, sheet: Option<Arc<Sheet>>) {
        self.preview_cache.set_sheet(sheet.clone());
        self.sheet = sheet;
    }

    pub(super) fn read(
        &mut self,
        image: &ImageView<'_>,
        config: &Config,
        feed: &OverlayFeed,
        run: &CaptureRun,
        engine: &mut dyn recognize::OcrEngine,
        export: Option<&RivenExport>,
    ) -> Result<Option<Read>, OverlayScanStatus> {
        let snapshot = feed.snapshot();
        let sheet = overlay_sheet(&snapshot, self.sheet.as_ref());
        self.preview_cache.set_sheet(sheet.clone());
        let slices = &snapshot.slices;
        let preferences = slices.setup.preferences;
        self.preview_seen = false;
        self.preview_retrying = false;
        if preferences.relic_overlay
            && let Some(era) = crate::overlay_host::relic_picker_ocr::read_picker(engine, image)
        {
            return validate_picker(era, feed, run);
        }
        let mut reader_error = None;
        let mut preview_pending = false;
        let riven = if preferences.riven_overlay
            && config.screen.riven_interface() == Some(Interface::Full)
        {
            let (previous, defer_withdrawal) =
                preview_withdrawal(&mut self.preview_cache, image, run);
            let sequence = slices.overlay_scan.sequence;
            let catalog = slices.collection.overlay_data.catalog.as_ref();
            let preview = self.preview_cache.read(image, engine, export, catalog, || {
                let snapshot = feed.snapshot();
                !run.permitted(feed)
                    || !snapshot.slices.setup.preferences.riven_overlay
                    || snapshot.slices.overlay_scan.sequence != sequence
                    || snapshot.slices.overlay_scan.generation != feed.generation()
                    || snapshot.slices.overlay_scan.requested_at.is_none()
            });
            finish_preview_withdrawal(
                feed,
                run,
                sequence,
                previous.as_ref(),
                defer_withdrawal,
                &preview,
            );
            match preview {
                Ok(crate::riven_chat_preview::Look::Present(result)) => {
                    self.riven_cache = RivenCache::default();
                    self.preview_seen = true;
                    preview_pending = result.is_none();
                    self.preview_retrying = preview_pending && self.preview_cache.retry_remaining();
                    result.map(Read::Preview)
                }
                Ok(crate::riven_chat_preview::Look::Cancelled) => {
                    self.riven_cache = RivenCache::default();
                    let current = feed.snapshot();
                    if !request_is_current(
                        run.permitted(feed),
                        &current.slices.overlay_scan,
                        sequence,
                        feed.generation(),
                    ) {
                        return Err(OverlayScanStatus::Idle);
                    }
                    None
                }
                Err(_) => {
                    self.preview_seen = true;
                    self.preview_retrying = self.preview_cache.retry_remaining();
                    reader_error = Some(OverlayScanStatus::ModelUnavailable);
                    None
                }
                Ok(crate::riven_chat_preview::Look::Absent) => {
                    let catalog = slices.collection.overlay_data.catalog.as_ref();
                    if self.riven_cache.current.as_ref().is_some_and(|cached| {
                        card_fingerprint(image, cached.occupied).as_ref()
                            != Some(&cached.fingerprint)
                    }) && !self.riven_cache.comparison_inks_match(image)
                    {
                        manual_status(
                            run,
                            OverlayScanStatus::Scanning,
                            ManualEvidence::NoValidatedLoss,
                        );
                    }
                    self.riven_cache.set_sheet(sheet);
                    match self
                        .riven_cache
                        .read(image, engine, export, catalog, || !run.permitted(feed))
                    {
                        Ok(read) => read.map(Read::Riven),
                        Err(_) => {
                            reader_error = Some(OverlayScanStatus::ModelUnavailable);
                            None
                        }
                    }
                }
            }
        } else {
            self.riven_cache = RivenCache::default();
            self.preview_cache.reset();
            None
        };
        // A feature can be disabled while OCR is in flight. Other readers use the latest toggles.
        let preferences = feed.snapshot().slices.setup.preferences;
        let reward = self.read_reward(image, engine, preferences, &mut reader_error);
        let kiosk = self.read_kiosk(image, config, preferences, &mut reader_error);
        let result = with_pending_riven(
            unique([riven, reward, kiosk], reader_error),
            self.riven_cache.deferred(),
        );
        if preview_pending {
            match result {
                Ok(None) => Err(if self.preview_retrying {
                    OverlayScanStatus::Scanning
                } else {
                    OverlayScanStatus::RivenIncomplete
                }),
                Ok(Some(_)) => Err(OverlayScanStatus::Ambiguous),
                Err(status) => Err(status),
            }
        } else {
            result
        }
    }
    fn read_reward(
        &mut self,
        image: &ImageView<'_>,
        engine: &mut dyn recognize::OcrEngine,
        preferences: runtime::access::Preferences,
        reader_error: &mut Option<OverlayScanStatus>,
    ) -> Option<Read> {
        let hash = image.pixel_hash(0);
        if let Some(cached) = &self.cached
            && cached.hash == hash
        {
            cached.reward.clone()
        } else {
            let reward = if preferences.relic_overlay && !self.entries.is_empty() {
                match reward_read(engine, image, &self.entries, self.reward_options) {
                    Ok(read) => read,
                    Err(status) => {
                        *reader_error = Some(status);
                        None
                    }
                }
            } else {
                None
            };
            self.cached = reader_error.is_none().then(|| CachedRead {
                hash,
                reward: reward.clone(),
            });
            reward
        }
    }

    fn read_kiosk(
        &mut self,
        image: &ImageView<'_>,
        config: &Config,
        preferences: runtime::access::Preferences,
        reader_error: &mut Option<OverlayScanStatus>,
    ) -> Option<Read> {
        if preferences.kiosk_overlay {
            if self.kiosk.is_none() && !self.kiosk_attempted {
                self.kiosk_attempted = true;
                self.kiosk = self.index.as_ref().and_then(|index| {
                    crate::kiosk_poller::ManualPoll::new(
                        Arc::clone(&config.screen),
                        &config.models,
                        index,
                    )
                    .ok()
                });
            }
            if let Some(poll) = &mut self.kiosk {
                let looked = match poll.look(image) {
                    Ok(looked) => Some(looked),
                    Err(_) => {
                        *reader_error = Some(OverlayScanStatus::ModelUnavailable);
                        self.kiosk_read = None;
                        None
                    }
                };
                if let Some(looked) = looked {
                    if looked.moved || looked.grid_absent {
                        self.kiosk_read = None;
                    }
                    if looked.interface != "full" {
                        self.kiosk_read = None;
                        if !preferences.riven_overlay && !preferences.relic_overlay {
                            *reader_error = Some(OverlayScanStatus::InterfaceUnavailable);
                        }
                    } else if let Some(read) = looked.read {
                        self.kiosk_read =
                            (!read.cells.is_empty() || !read.basket.is_empty()).then_some(read);
                    } else if !looked.revalidated {
                        self.kiosk_read = None;
                    }
                    if looked.revalidated || self.kiosk_read.is_some() {
                        self.kiosk_read.clone().map(Read::Kiosk)
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                if self.index.is_some() {
                    *reader_error = Some(OverlayScanStatus::ModelUnavailable);
                }
                None
            }
        } else {
            None
        }
    }
}

fn preview_withdrawal(
    cache: &mut crate::riven_chat_preview::Cache,
    image: &ImageView<'_>,
    run: &CaptureRun,
) -> (Option<crate::riven_chat_preview::Preview>, bool) {
    let previous = cache.complete_preview();
    let changed = cache.changed(image);
    // A located replacement may still be the same card with animated ink.
    // Let one OCR finish before withdrawing a complete published preview.
    let defer = changed
        && previous.is_some()
        && recognize::riven_preview::locate(image, Interface::Full).is_some();
    if changed && !defer {
        manual_status(
            run,
            OverlayScanStatus::RivenIncomplete,
            ManualEvidence::PreviewChanged,
        );
    }
    (previous, defer)
}

fn finish_preview_withdrawal(
    feed: &OverlayFeed,
    run: &CaptureRun,
    sequence: u64,
    previous: Option<&crate::riven_chat_preview::Preview>,
    defer: bool,
    preview: &Result<crate::riven_chat_preview::Look, recognize::OcrError>,
) {
    let current = feed.snapshot();
    if defer
        && !same_complete_preview(previous, preview)
        && current.slices.setup.preferences.riven_overlay
        && request_is_current(
            run.permitted(feed),
            &current.slices.overlay_scan,
            sequence,
            feed.generation(),
        )
    {
        manual_status(
            run,
            OverlayScanStatus::RivenIncomplete,
            ManualEvidence::PreviewChanged,
        );
    }
}

fn same_complete_preview(
    previous: Option<&crate::riven_chat_preview::Preview>,
    observation: &Result<crate::riven_chat_preview::Look, recognize::OcrError>,
) -> bool {
    let (Some(previous), Ok(crate::riven_chat_preview::Look::Present(Some(current)))) =
        (previous, observation)
    else {
        return false;
    };
    previous.complete
        && current.complete
        && previous.title == current.title
        && previous.rank == current.rank
        && previous
            .stats
            .iter()
            .map(|stat| &stat.text)
            .eq(current.stats.iter().map(|stat| &stat.text))
}

fn request_is_current(
    permitted: bool,
    request: &runtime::overlay::OverlayScanRequest,
    sequence: u64,
    generation: u64,
) -> bool {
    permitted
        && request.sequence == sequence
        && request.generation == generation
        && request.requested_at.is_some()
}
