use super::relic_picker_ocr::{Era, Worker};
use super::*;
use capture::FrameGeometry;
use overlay::{RelicPickerRow, RelicPickerView};
use placement::TrackedWindow;
use runtime::collection::CollectionSlice;

const START_WINDOW: Duration = Duration::from_secs(5);
const RESUME_WINDOW: Duration = Duration::from_secs(30);
const MISSION_WINDOW: Duration = Duration::from_secs(25);

impl OverlayHost {
    /// Enable recommendations while the mission relic picker is on screen.
    pub fn with_relic_picker(
        mut self,
        paths: &platform::paths::Paths,
        options: &crate::Options,
    ) -> Self {
        self.relic_picker = Some(Arc::new(relic_picker_ocr::Config::new(paths, options)));
        #[cfg(target_os = "linux")]
        {
            self.portal = options.desktop_portal.clone();
        }
        self
    }
}

struct Read {
    sequence: u64,
    window: TrackedWindow,
    allowed: Arc<AtomicBool>,
    worker: Worker,
}

impl Drop for Read {
    fn drop(&mut self) {
        self.allowed.store(false, Ordering::Release);
    }
}

pub(super) struct Panel {
    pub(super) view: RelicPickerView,
    pub(super) geometry: FrameGeometry,
    pub(super) era: Era,
    presented: Arc<AtomicBool>,
}

#[derive(Default)]
pub(super) struct Picker {
    sequence: u64,
    attempted: bool,
    confirmed: bool,
    resume_until: Option<Instant>,
    read: Option<Read>,
    evidence: Option<(Era, FrameGeometry)>,
    pub(super) panel: Option<Panel>,
    projection: Option<(Era, Arc<CollectionSlice>)>,
    presented: Arc<AtomicBool>,
}

impl Picker {
    pub(super) fn step(
        &mut self,
        host: &OverlayHost,
        slices: &Slices,
        tracked: Option<&TrackedWindow>,
        cancel: &CancelToken,
        now: Instant,
    ) {
        let cue = &slices.relic_picker;
        if self.sequence != cue.sequence {
            self.sequence = cue.sequence;
            self.presented = Arc::new(AtomicBool::new(false));
            self.attempted = false;
            self.confirmed = false;
            self.resume_until = None;
            self.withdraw();
            if cue.observed_at.is_some() {
                tracing::info!(mission_hint = cue.mission_era.is_some(), log_source = ?cue.source, "relic picker cue opened");
                if let Some(observer) = &host.observer {
                    observer.relic_picker_opened(cue.source);
                }
            }
        }
        let hint = cue.mission_era.map(mission_era);
        if hint.is_some() && !mission_visit_active(cue.observed_at, now) {
            if self.read.take().is_some() {
                tracing::info!("relic picker mission cue closed or expired");
            }
            self.withdraw();
            return;
        }
        #[cfg(target_os = "linux")]
        let tracked = tracked.filter(|_| {
            host.portal
                .as_ref()
                .is_none_or(|portal| !portal.manual_only())
        });
        let window = tracked.filter(|_| {
            cue.observed_at.is_some()
                && slices.setup.preferences.relic_overlay
                && slices.setup.mode.policy().acquire_inventory
        });
        if let Some(read) = &self.read {
            if Some(&read.window) != window || read.sequence != self.sequence {
                if read.allowed.swap(false, Ordering::AcqRel) {
                    self.resume_until = self.confirmed.then_some(now + RESUME_WINDOW);
                }
                self.attempted = false;
            }
            if read.worker.finished() {
                if read.allowed.load(Ordering::Acquire) {
                    self.resume_until = None;
                    self.confirmed = false;
                }
                tracing::info!("relic picker capture worker ended");
                self.read = None;
                self.withdraw();
            }
        }
        let (Some(window), Some(config)) = (window, &host.relic_picker) else {
            self.withdraw();
            return;
        };
        if self.read.is_none()
            && !self.attempted
            && (hint.is_some() || may_start(cue.observed_at, self.resume_until, now))
        {
            self.attempted = true;
            let allowed = Arc::new(AtomicBool::new(true));
            let permit = Arc::clone(&allowed);
            let stop = cancel.clone();
            if let Ok(worker) = Worker::start(Arc::clone(config), hint, move || {
                permit.load(Ordering::Acquire) && !stop.is_cancelled()
            }) {
                tracing::info!(
                    source = if hint.is_some() { "mission" } else { "heading" },
                    "relic picker capture started"
                );
                self.read = Some(Read {
                    sequence: self.sequence,
                    window: window.clone(),
                    allowed,
                    worker,
                });
            }
        }
        let Some(read) = self
            .read
            .as_ref()
            .filter(|read| read.allowed.load(Ordering::Acquire))
        else {
            self.withdraw();
            return;
        };
        let mut read_result = None;
        while let Some(result) = read.worker.poll() {
            read_result = Some(result);
        }
        if let Some(result) = read_result {
            self.evidence = result.filter(|(_, geometry)| matches_window(host, geometry, window));
            if self.evidence.is_some() {
                if !self.confirmed {
                    tracing::info!(
                        source = if hint.is_some() { "mission" } else { "heading" },
                        "relic picker frame confirmed"
                    );
                }
                self.confirmed = true;
                self.resume_until = None;
            }
        }
        if self
            .evidence
            .as_ref()
            .is_some_and(|(_, geometry)| !matches_window(host, geometry, window))
        {
            self.withdraw();
            return;
        }
        let Some((era, geometry)) = &self.evidence else {
            self.withdraw();
            return;
        };
        self.update_projection(*era, geometry.clone(), &slices.collection, &cue.spends);
    }

    fn update_projection(
        &mut self,
        era: Era,
        geometry: FrameGeometry,
        collection: &Arc<CollectionSlice>,
        spends: &Arc<[runtime::RelicPickerSpend]>,
    ) {
        if self
            .projection
            .as_ref()
            .is_none_or(|(previous, cached)| *previous != era || !Arc::ptr_eq(cached, collection))
        {
            self.projection = Some((era, Arc::clone(collection)));
            self.panel = project(
                era,
                geometry.clone(),
                collection,
                spends,
                Arc::clone(&self.presented),
            );
            if self.panel.is_none() {
                tracing::info!("relic picker has no eligible panel data");
            }
        } else if let Some(panel) = &mut self.panel {
            panel.geometry.clone_from(&geometry);
        }
    }

    fn withdraw(&mut self) {
        self.evidence = None;
        self.panel = None;
        self.projection = None;
    }
}

fn mission_era(era: runtime::FissureEra) -> Era {
    match era {
        runtime::FissureEra::Lith => Era::Lith,
        runtime::FissureEra::Meso => Era::Meso,
        runtime::FissureEra::Neo => Era::Neo,
        runtime::FissureEra::Axi => Era::Axi,
        runtime::FissureEra::Requiem => Era::Requiem,
        runtime::FissureEra::Omnia => Era::Omnia,
        runtime::FissureEra::Vanguard => Era::Vanguard,
    }
}

fn mission_visit_active(opened: Option<Instant>, now: Instant) -> bool {
    opened.is_some_and(|at| now.saturating_duration_since(at) < MISSION_WINDOW)
}

fn may_start(opened: Option<Instant>, resume_until: Option<Instant>, now: Instant) -> bool {
    opened.is_some_and(|at| now.saturating_duration_since(at) <= START_WINDOW)
        || opened.is_some() && resume_until.is_some_and(|deadline| now <= deadline)
}

fn matches_window(host: &OverlayHost, geometry: &FrameGeometry, window: &TrackedWindow) -> bool {
    if !geometry.has_placement() {
        return false;
    }
    #[cfg(target_os = "linux")]
    if let Some(portal) = &host.portal {
        return portal.matches(geometry)
            && geometry.window_logical_rect() == window.logical_rect
            && geometry.output() == &window.output;
    }
    let _ = host;
    riven::frame_matches_window(geometry, window)
}

fn project(
    era: Era,
    geometry: FrameGeometry,
    collection: &CollectionSlice,
    spends: &[runtime::RelicPickerSpend],
    presented: Arc<AtomicBool>,
) -> Option<Panel> {
    Some(Panel {
        view: project_view(era, collection, spends)?,
        geometry,
        era,
        presented,
    })
}

pub(super) fn project_view(
    era: Era,
    collection: &CollectionSlice,
    spends: &[runtime::RelicPickerSpend],
) -> Option<RelicPickerView> {
    let prices = collection.overlay_data.prices.as_deref()?;
    let index = &collection.relic_catalog.as_ref()?.index;
    let (holdings, saved) = if let Some(live) = &collection.relic_holdings {
        (live, false)
    } else {
        (collection.saved_relic_holdings.as_ref()?, true)
    };
    let snapshot_unix = collection
        .snapshot
        .as_ref()
        .and_then(|meta| u64::try_from(meta.observed_at().unix_seconds()).ok());
    let recommendations =
        runtime::relics::recommend(index, prices, holdings, era.label(), spends, snapshot_unix);
    if recommendations.rows.is_empty() && !recommendations.unpriced {
        return None;
    }
    let inventory_note = match (saved, holdings.absence_known) {
        (true, false) => Some("Saved inventory · partial counts"),
        (true, true) => Some("Saved inventory"),
        (false, false) => Some("Partial counts"),
        (false, true) => None,
    };
    let price_note = recommendations
        .unpriced
        .then_some(if recommendations.rows.is_empty() {
            "Prices unavailable"
        } else {
            "Some relics unpriced"
        });
    let note = match (inventory_note, price_note) {
        (Some(inventory), Some(price)) => Some(format!("{inventory} · {price}")),
        (Some(note), None) | (None, Some(note)) => Some(note.to_owned()),
        (None, None) => None,
    };
    let note = if recommendations.adjusted {
        Some(note.map_or_else(
            || "Mission inventory estimate".to_owned(),
            |note| format!("Mission inventory estimate · {note}"),
        ))
    } else {
        note
    };
    Some(RelicPickerView {
        era: era.label().into(),
        rows: recommendations
            .rows
            .into_iter()
            .map(|row| RelicPickerRow {
                name: row.name,
                refinement: row.refinement.map(str::to_owned),
                count: row.count,
                platinum: row.platinum,
            })
            .collect(),
        note,
    })
}

pub(super) fn append_scene(
    cfg: &overlay::SurfaceConfig,
    picker: Option<&Panel>,
    measure: &mut CosmicText,
    list: &mut DrawList,
) -> Option<&'static str> {
    let panel = picker?;
    let place = Placement::from_frame(cfg.logical, cfg.scale, &panel.geometry).ok()?;
    let part = overlay::relic_picker_scene(cfg.buffer_size(), place.hud(), &panel.view, measure);
    let era = (!part.is_blank()).then(|| panel.era.label());
    list.append(part);
    era
}

pub(super) fn mark_presented(panel: Option<&Panel>, era: Option<&str>, committed: bool) {
    if let (Some(panel), Some(era), true) = (panel, era, committed)
        && !panel.presented.swap(true, Ordering::Relaxed)
    {
        tracing::info!(era, "relic picker panel presented");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mission_hint_stays_active_without_ocr_until_close_or_deadline() {
        let opened = Instant::now();
        assert!(mission_visit_active(
            Some(opened),
            opened + Duration::from_secs(20)
        ));
        assert!(!mission_visit_active(Some(opened), opened + MISSION_WINDOW));
        assert!(!mission_visit_active(None, opened));
    }

    #[test]
    fn confirmed_interruption_has_a_bounded_resume_window() {
        let now = Instant::now();
        let old_open = now - Duration::from_secs(20);
        assert!(!may_start(Some(old_open), None, now));
        assert!(may_start(Some(old_open), Some(now + RESUME_WINDOW), now));
        assert!(!may_start(
            Some(old_open),
            Some(now - Duration::from_secs(1)),
            now
        ));
        assert!(!may_start(None, Some(now + RESUME_WINDOW), now));
    }
}
