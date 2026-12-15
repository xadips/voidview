//! Riven comparison orchestration for the application-hosted overlay.

use overlay::{RivenStatView, RivenView};
#[cfg(test)]
use riven::Shape;
use riven::{Base, RivenClass, RivenExport, Sheet, cycle, stat_name};

#[path = "riven_details.rs"]
pub(crate) mod riven_details;
use std::sync::Arc;
/// Convert OCR output to a view. Unknown or partially read cards are still visible, but no shape
/// is inferred from a subset of their lines. Existing export data is the only grading source.
#[cfg(test)]
pub(crate) fn view(
    read: &recognize::riven::Comparison,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> RivenView {
    view_with_identity(read, export, catalog, None).0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComparisonIdentity {
    ConsistentOrUnknown,
    Conflict,
}

fn view_with_identity(
    read: &recognize::riven::Comparison,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    sheet: Option<&Sheet>,
) -> (RivenView, ComparisonIdentity) {
    // Each roll must identify its own weapon. A pair of conflicting known titles is ambiguous.
    let identity = if titles_conflict(&read.old, &read.new, export, catalog) {
        ComparisonIdentity::Conflict
    } else {
        ComparisonIdentity::ConsistentOrUnknown
    };
    let (old_weapon, new_weapon) = if identity == ComparisonIdentity::Conflict {
        (None, None)
    } else {
        (
            export.and_then(|data| find_weapon(data, &read.old, catalog)),
            export.and_then(|data| find_weapon(data, &read.new, catalog)),
        )
    };
    let export = (identity != ComparisonIdentity::Conflict)
        .then_some(export)
        .flatten();
    let (old, mut old_details, old_complete) = riven_details::project(
        &read.old,
        read.old_complete,
        read.rank,
        old_weapon,
        export,
        sheet,
    );
    let (new, mut new_details, new_complete) = riven_details::project(
        &read.new,
        read.new_complete,
        read.rank,
        new_weapon,
        export,
        sheet,
    );
    // Rank is measured only on the centered physical card. The located-screen cache
    // assigns the badge to that roll and may retain a previously verified other badge.
    old_details.rank = None;
    new_details.rank = None;
    (
        RivenView {
            single: false,
            old,
            new,
            old_complete,
            new_complete,
            old_details: Box::new(old_details),
            new_details: Box::new(new_details),
        },
        identity,
    )
}

#[cfg(test)]
pub(crate) fn current_view(
    card: &recognize::riven::Current,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> RivenView {
    current_view_with_sheet(card, export, catalog, None)
}

fn current_view_with_sheet(
    card: &recognize::riven::Current,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
    sheet: Option<&Sheet>,
) -> RivenView {
    let weapon = export.and_then(|data| find_weapon(data, &card.text, catalog));
    let (old, old_details, old_complete) =
        riven_details::project(&card.text, card.complete, card.rank, weapon, export, sheet);
    RivenView {
        single: true,
        old,
        new: Vec::new(),
        old_complete,
        new_complete: false,
        old_details: Box::new(old_details),
        new_details: Default::default(),
    }
}

pub(super) fn find_weapon<'a>(
    data: &'a RivenExport,
    text: &str,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> Option<(&'a riven::Weapon, RivenClass)> {
    let (path, weapon) = identified_weapon(data, text)?;
    let class = match weapon.category.as_str() {
        "LongGuns" => {
            use warframe_acquisition::PrimaryWeaponSubtype;
            let catalog = catalog?;
            let item = catalog.resolve(path)?;
            if !item.name().eq_ignore_ascii_case(&weapon.name) {
                return None;
            }
            match catalog.primary_weapon_subtype(path)? {
                PrimaryWeaponSubtype::Rifle | PrimaryWeaponSubtype::Bow => RivenClass::Rifle,
                PrimaryWeaponSubtype::Shotgun => RivenClass::Shotgun,
            }
        }
        category => fixed_class(category)?,
    };
    Some((weapon, class))
}

fn fixed_class(category: &str) -> Option<RivenClass> {
    Some(match category {
        "Melee" => RivenClass::Melee,
        "Pistols" => RivenClass::Pistol,
        "SpaceGuns" => RivenClass::Archgun,
        _ => return None,
    })
}

pub(super) fn identified_weapon<'a>(
    data: &'a RivenExport,
    text: &str,
) -> Option<(&'a str, &'a riven::Weapon)> {
    identify_weapon_prefix(data, text).map(|(path, weapon, _)| (path, weapon))
}

// Duplicate export paths may denote the same printed weapon. Only collapse
// them when all grading inputs and the class implied by the category agree.
fn equivalent_exact<'a>(
    mut candidates: impl Iterator<Item = (&'a String, &'a riven::Weapon)>,
) -> Option<(&'a str, &'a riven::Weapon)> {
    let (path, weapon) = candidates.next()?;
    if path.to_ascii_lowercase().contains("modular") {
        return None;
    }
    for (other_path, other) in candidates {
        if other_path.to_ascii_lowercase().contains("modular")
            || fixed_class(&weapon.category).is_none()
            || !weapon.name.eq_ignore_ascii_case(&other.name)
            || weapon.category != other.category
            || !weapon
                .attenuation
                .is_some_and(|value| value.is_finite() && value > 0.0)
            || weapon.attenuation != other.attenuation
        {
            return None;
        }
    }
    Some((path, weapon))
}

pub(super) fn exact_named_weapon<'a>(
    data: &'a RivenExport,
    name: &str,
) -> Option<(&'a str, &'a riven::Weapon)> {
    equivalent_exact(
        data.weapons
            .iter()
            .filter(|(_, weapon)| weapon.name.eq_ignore_ascii_case(name)),
    )
}

/// Resolve only the weapon-name tokens, never the Riven affix or the stat rows.
/// Exact export names win; otherwise an edit is allowed only for one export family.
pub(super) fn identify_weapon_prefix<'a>(
    data: &'a RivenExport,
    text: &str,
) -> Option<(&'a str, &'a riven::Weapon, usize)> {
    let lines: Vec<String> = text
        .lines()
        .map(str::trim)
        .take_while(|line| {
            !(line.starts_with(['+', '-', 'x', 'X']) && line.chars().any(|c| c.is_ascii_digit()))
        })
        .map(str::to_lowercase)
        .collect();
    let candidates = data.weapons.iter().filter(|(_, weapon)| {
        let name = weapon.name.to_lowercase();
        !name.is_empty()
            && lines
                .iter()
                .any(|line| line == &name || line.starts_with(&format!("{name} ")))
    });
    let longest = candidates
        .clone()
        .map(|(_, weapon)| weapon.name.len())
        .max();
    if let Some(longest) = longest {
        let (path, weapon) =
            equivalent_exact(candidates.filter(|(_, weapon)| weapon.name.len() == longest))?;
        return Some((path, weapon, weapon.name.split_whitespace().count()));
    }
    let mut fuzzy = Vec::new();
    for (path, weapon) in &data.weapons {
        if path.to_ascii_lowercase().contains("modular") {
            continue;
        }
        let name = riven::sheet::normalize_name(&weapon.name);
        // The prefix is taken from raw OCR words; normalization splits punctuation such
        // as the hyphen in MK1-Braton and must not change how many words we consume.
        let count = weapon.name.split_whitespace().count();
        if name.chars().filter(|c| c.is_alphanumeric()).count() < 4 || count == 0 {
            continue;
        }
        let matches = lines.iter().any(|line| {
            let prefix = line.split_whitespace().take(count).collect::<Vec<_>>();
            prefix.len() == count
                && prefix.iter().all(|word| {
                    word.chars().any(char::is_alphabetic)
                        && word
                            .chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '\''))
                })
                && recognize::matching::edit_distance(
                    &riven::sheet::normalize_name(&prefix.join(" ")),
                    &name,
                ) == 1
        });
        if matches {
            let family = weapon_family(data, weapon);
            fuzzy.push((path.as_str(), weapon, count, family));
        }
    }
    let family = &fuzzy.first()?.3;
    if fuzzy.iter().any(|candidate| &candidate.3 != family) {
        return None;
    }
    if fuzzy.len() == 1 {
        let (path, weapon, count, _) = fuzzy.pop()?;
        return Some((path, weapon, count));
    }
    // Distinct variants in the same family do not establish which variant was printed.
    // A unique verified base is the only safe shared identity.
    let mut bases = data.weapons.iter().filter(|(path, weapon)| {
        !path.to_ascii_lowercase().contains("modular")
            && riven::sheet::normalize_name(&weapon.name) == *family
    });
    let (path, weapon) = bases.next()?;
    if bases.next().is_some() {
        return None;
    }
    let count = fuzzy.first()?.2;
    fuzzy
        .iter()
        .all(|candidate| candidate.2 == count)
        .then_some((path, weapon, count))
}

pub(super) fn weapon_family(data: &RivenExport, weapon: &riven::Weapon) -> String {
    let name = riven::sheet::normalize_name(&weapon.name);
    riven::sheet::strip_variants(&name)
        .into_iter()
        .filter(|candidate| {
            candidate != &name
                && data
                    .weapons
                    .iter()
                    .filter(|(base_path, base)| {
                        !base_path.to_ascii_lowercase().contains("modular")
                            && base.category == weapon.category
                            && riven::sheet::normalize_name(&base.name) == *candidate
                    })
                    .count()
                    == 1
        })
        .min_by_key(|candidate| candidate.len())
        .unwrap_or(name)
}

pub(super) fn exact_weapon_prefix(data: &RivenExport, text: &str) -> bool {
    let Some((_, weapon, count)) = identify_weapon_prefix(data, text) else {
        return false;
    };
    text.lines()
        .take_while(|line| {
            !(line.trim().starts_with(['+', '-', 'x', 'X'])
                && line.chars().any(|c| c.is_ascii_digit()))
        })
        .any(|line| {
            let prefix = line
                .split_whitespace()
                .take(count)
                .collect::<Vec<_>>()
                .join(" ");
            prefix.eq_ignore_ascii_case(&weapon.name)
        })
}

fn titles_conflict(
    left: &str,
    right: &str,
    export: Option<&RivenExport>,
    catalog: Option<&warframe_acquisition::CatalogIndex>,
) -> bool {
    export.is_some_and(|data| {
        match (
            identified_weapon(data, left),
            identified_weapon(data, right),
        ) {
            (Some((left_path, left_weapon)), Some((right_path, right_weapon))) => {
                if left_path == right_path {
                    return false;
                }
                let same_family = left_weapon.category == right_weapon.category
                    && weapon_family(data, left_weapon) == weapon_family(data, right_weapon);
                let same_class = find_weapon(data, left, catalog)
                    .zip(find_weapon(data, right, catalog))
                    .is_some_and(|((_, left), (_, right))| left == right);
                !(same_family && same_class)
            }
            _ => false,
        }
    })
}

fn same_slot_conflict(
    best: &recognize::riven::Screen,
    candidate: &recognize::riven::Screen,
    export: Option<&RivenExport>,
    catalog: Option<&Arc<warframe_acquisition::CatalogIndex>>,
) -> bool {
    use recognize::riven::Screen;
    let catalog = catalog.map(Arc::as_ref);
    match (best, candidate) {
        (Screen::Current(best), Screen::Current(candidate)) => {
            titles_conflict(&best.text, &candidate.text, export, catalog)
        }
        (Screen::Comparison(best), Screen::Comparison(candidate)) => {
            titles_conflict(&best.old, &candidate.old, export, catalog)
                || titles_conflict(&best.new, &candidate.new, export, catalog)
        }
        _ => false,
    }
}

pub(super) fn stat_base<'a>(
    export: &'a RivenExport,
    class: RivenClass,
    name: &str,
) -> Option<(&'a str, &'a Base)> {
    let exact = |candidate: &str| candidate.eq_ignore_ascii_case(cycle::canonical_stat_name(name));
    let mut matches = export.classes.get(&class)?.iter().filter(|(tag, _)| {
        let candidate = stat_name(tag, class.is_melee());
        exact(&candidate)
    });
    let (tag, base) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some((tag, base))
}

#[cfg(test)]
pub(super) fn roll(
    text: &str,
    complete: bool,
    rank: Option<u8>,
    weapon: Option<(&riven::Weapon, RivenClass)>,
    export: Option<&RivenExport>,
) -> Vec<RivenStatView> {
    riven_details::project_preview(text, complete, rank, weapon, export).0
}

use crate::{Options, rivens::LiveRivenData, screen::Screen};
use capture::{BufferRect, CaptureError, FrameGeometry};
use platform::paths::Paths;
use recognize::{ImageView, Interface, PixelFormat};
use runtime::CancelToken;
use runtime::overlay::{OverlayFeed, OverlayScanStatus};
use runtime::rivens::RivenData;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[path = "riven_capture_deadline.rs"]
mod capture_deadline;
#[path = "riven_cycle_fingerprint.rs"]
mod cycle_fingerprint;
#[path = "riven_cycle_rows.rs"]
mod cycle_rows;
use capture_deadline::CaptureDeadline;
#[path = "manual_overlay.rs"]
pub(super) mod manual_overlay;
pub(crate) use manual_overlay::Read as ManualRead;
pub(super) use manual_overlay::same_catalog;
#[cfg(test)]
pub(crate) use manual_overlay::test_manual_feed;

const RETRY: Duration = Duration::from_millis(500);
const VALIDATE: Duration = Duration::from_secs(1);
const LIFETIME: Duration = Duration::from_secs(45);

/// Lazy: construction does not connect to Wayland or read private game state.
pub(crate) struct Config {
    screen: Arc<Screen>,
    models: recognize::choice::Locations,
    export: LiveRivenData,
    lifetime: Duration,
}
impl Config {
    #[cfg(all(test, target_os = "linux", feature = "live-checks"))]
    pub(crate) fn fixture(
        screen: Screen,
        models: recognize::choice::Locations,
        cache: &std::path::Path,
        lifetime: Duration,
    ) -> Self {
        Self {
            screen: Arc::new(screen),
            models,
            export: LiveRivenData::offline(cache),
            lifetime,
        }
    }

    pub fn new(paths: &Paths, options: &Options) -> Self {
        let monitor = crate::monitor_config(options.home.clone());
        Self {
            screen: Arc::new(
                options
                    .screen(true)
                    .with_ee_cfg(crate::ee_cfg_resolver(monitor)),
            ),
            models: crate::ocr_locations(paths),
            export: LiveRivenData::offline(paths.cache.join("rivens")),
            lifetime: LIFETIME,
        }
    }
}

pub(crate) enum Message {
    Shown(RivenView, FrameGeometry),
    Snapshot(Option<manual_overlay::RivenSnapshot>, FrameGeometry),
    Manual(ManualRead, FrameGeometry),
    ManualStatus(OverlayScanStatus, ManualEvidence),
    Hidden,
    Expired,
    Status(OverlayScanStatus),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ManualEvidence {
    NoValidatedLoss,
    ValidatedLoss,
    PreviewChanged,
    PreviewPending,
}

/// The host can invalidate immediately and reap asynchronously; dropping it cancels and joins.
pub(crate) struct Worker {
    cancel: CancelToken,
    handle: Option<JoinHandle<()>>,
    receive: Receiver<Message>,
    deadline: Arc<CaptureDeadline>,
    retired: bool,
}
impl Worker {
    #[cfg(test)]
    pub(super) fn pending_for_test() -> (Self, mpsc::Sender<Message>) {
        let (send, receive) = mpsc::channel();
        let cancel = CancelToken::new();
        let worker_cancel = cancel.clone();
        let handle = thread::spawn(move || {
            worker_cancel.sleep(Duration::from_secs(30));
        });
        (
            Self {
                cancel,
                handle: Some(handle),
                receive,
                deadline: CaptureDeadline::new(Instant::now() + LIFETIME),
                retired: false,
            },
            send,
        )
    }
    #[cfg(test)]
    pub(super) fn finished_for_test() -> (Self, mpsc::Sender<Message>) {
        let (send, receive) = mpsc::channel();
        (
            Self {
                cancel: CancelToken::new(),
                handle: None,
                receive,
                deadline: CaptureDeadline::new(Instant::now() + LIFETIME),
                retired: false,
            },
            send,
        )
    }
    pub fn start(
        config: Arc<Config>,
        feed: OverlayFeed,
        outer: CancelToken,
        allowed: Arc<AtomicBool>,
        mode: WorkerMode,
        snapshot: Option<manual_overlay::RivenSnapshot>,
    ) -> Option<Self> {
        let deadline = CaptureDeadline::new(Instant::now() + config.lifetime);
        let capture_deadline = Arc::clone(&deadline);
        let cancel = CancelToken::new();
        let worker_cancel = cancel.clone();
        let (send, receive) = mpsc::channel();
        let handle = thread::Builder::new()
            .name("voidview-riven-capture".into())
            .spawn(move || {
                run_capture(
                    config,
                    feed,
                    CaptureRun {
                        outer,
                        worker_cancel,
                        allowed,
                        send,
                        deadline: capture_deadline,
                        manual_request: match mode {
                            WorkerMode::Manual(sequence) => Some(sequence),
                            _ => None,
                        },
                        snapshot,
                        chat: match mode {
                            WorkerMode::Chat(sequence) => Some(sequence),
                            _ => None,
                        },
                    },
                )
            })
            .ok()?;
        Some(Self {
            cancel,
            handle: Some(handle),
            receive,
            deadline,
            retired: false,
        })
    }
    pub fn retire(&mut self) {
        self.retired = true;
        self.cancel.cancel();
    }
    pub fn poll(&mut self) -> Option<Message> {
        if self.retired {
            return None;
        }
        // Drain in order before expiring: a later status must not erase evidence that a
        // previously validated screen disappeared, even when the host is momentarily busy.
        if let Ok(message) = self.receive.try_recv() {
            return Some(message);
        }
        if self.deadline.expired(Instant::now()) {
            self.retire();
            return Some(Message::Expired);
        }
        None
    }
    pub fn finished(&self) -> bool {
        self.handle.as_ref().is_none_or(JoinHandle::is_finished)
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkerMode {
    Cycle,
    Manual(u64),
    Chat(u64),
}

#[derive(Clone)]
struct CaptureRun {
    outer: CancelToken,
    worker_cancel: CancelToken,
    allowed: Arc<AtomicBool>,
    send: mpsc::Sender<Message>,
    deadline: Arc<CaptureDeadline>,
    manual_request: Option<u64>,
    snapshot: Option<manual_overlay::RivenSnapshot>,
    chat: Option<u64>,
}

impl CaptureRun {
    fn invalidate_snapshot(&self, geometry: FrameGeometry) {
        let _ = self.send.send(Message::Snapshot(None, geometry));
    }

    fn scan_permission(&self, feed: &OverlayFeed) -> crate::screen::ScanPermit {
        let run = self.clone();
        let feed = feed.clone();
        Arc::new(move || {
            let snapshot = feed.snapshot();
            run.permitted(&feed)
                && Some(snapshot.slices.overlay_scan.sequence) == run.manual_request
                && snapshot.slices.overlay_scan.generation == feed.generation()
                && snapshot.slices.overlay_scan.requested_at.is_some()
        })
    }

    fn permitted(&self, feed: &OverlayFeed) -> bool {
        if self.outer.is_cancelled()
            || self.worker_cancel.is_cancelled()
            || self.deadline.expired(Instant::now())
            || !self.allowed.load(Ordering::Acquire)
        {
            return false;
        }
        let slices = feed.snapshot().slices;
        (slices.setup.preferences.riven_overlay
            || (self.manual_request.is_some()
                && (slices.setup.preferences.relic_overlay
                    || slices.setup.preferences.kiosk_overlay)))
            && slices.setup.mode.policy().capture_screen
            && slices.health.game_running
            && (self.manual_request.is_some()
                || !slices.setup.preferences.relic_overlay
                || matches!(
                    slices.reward.phase,
                    runtime::reward_session::RewardPhase::Idle
                        | runtime::reward_session::RewardPhase::Armed
                ))
            && (self.manual_request.is_some()
                || !slices.setup.preferences.kiosk_overlay
                || slices.kiosk.state == runtime::kiosk_poller::KioskState::Closed)
    }
}

fn run_capture(config: Arc<Config>, feed: OverlayFeed, run: CaptureRun) {
    let _release = Release(Arc::clone(&config.screen));
    if !run.permitted(&feed) {
        return;
    }
    if run.manual_request.is_none() && config.screen.riven_interface() != Some(Interface::Full) {
        let _ = run
            .send
            .send(Message::Status(OverlayScanStatus::InterfaceUnavailable));
        return;
    }
    let Ok(chosen) = recognize::choice::reward(&config.models) else {
        let _ = run
            .send
            .send(Message::Status(OverlayScanStatus::ModelUnavailable));
        return;
    };
    let Ok(mut engine) = chosen.factory.create() else {
        let _ = run
            .send
            .send(Message::Status(OverlayScanStatus::ModelUnavailable));
        return;
    };
    let export = config.export.cached_export().map(|stamp| stamp.data);
    let sheet = config.export.cached_sheet().map(|stamp| stamp.data);
    if run.chat.is_some() {
        manual_overlay::run_chat(
            &config,
            &feed,
            &run,
            engine.as_mut(),
            export.as_deref(),
            sheet.clone(),
        );
    } else if run.manual_request.is_some() {
        manual_overlay::run(
            &config,
            &feed,
            &run,
            engine.as_mut(),
            export.as_deref(),
            sheet.clone(),
            chosen.read,
        );
    } else {
        capture_loop(
            &config,
            &feed,
            &run,
            engine.as_mut(),
            export.as_deref(),
            sheet.as_ref(),
        );
    }
}

// The runtime retains public data across access modes and failed refreshes. Prefer its
// published Arc when available, retaining the initial local cache during startup.
fn overlay_sheet(
    snapshot: &runtime::Snapshot,
    fallback: Option<&Arc<Sheet>>,
) -> Option<Arc<Sheet>> {
    snapshot
        .slices
        .rivens
        .public_sheet
        .clone()
        .or_else(|| fallback.cloned())
}

fn capture_loop(
    config: &Config,
    feed: &OverlayFeed,
    run: &CaptureRun,
    engine: &mut dyn recognize::OcrEngine,
    export: Option<&RivenExport>,
    sheet: Option<&Arc<Sheet>>,
) {
    let send = &run.send;
    let allowed = || run.permitted(feed);
    let mut pixels = Vec::new();
    let mut previous: Option<Vec<u8>> = None;
    let mut cache = manual_overlay::RivenCache::default();
    cache.seed_snapshot(run.snapshot.clone());
    let mut last_view: Option<RivenView> = None;
    let mut visible = false;
    let mut departure_deadline: Option<Instant> = None;
    let mut timeouts = 0;
    while allowed() {
        if departure_deadline.is_some_and(|until| Instant::now() >= until) {
            break;
        }
        if config.screen.riven_interface() != Some(Interface::Full) {
            let _ = send.send(Message::Status(OverlayScanStatus::InterfaceUnavailable));
            return;
        }
        let captured = config
            .screen
            .grab_unless(crate::screen::GRAB_TIMEOUT, || !allowed());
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
                let _ = send.send(Message::Status(OverlayScanStatus::CaptureUnavailable));
                return;
            }
            None => break,
        };
        if !allowed() {
            break;
        }
        let geometry = frame.geometry().clone();
        let size = geometry.buffer_px();
        let Ok(size) = frame.rgba8(BufferRect::new(0, 0, size.width, size.height), &mut pixels)
        else {
            let _ = send.send(Message::Status(OverlayScanStatus::CaptureUnavailable));
            return;
        };
        let Ok(image) = ImageView::new(
            size.width,
            size.height,
            size.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        ) else {
            let _ = send.send(Message::Status(OverlayScanStatus::CaptureUnavailable));
            return;
        };
        let Some(signature) = fingerprint(&image) else {
            let _ = send.send(Message::Status(OverlayScanStatus::UnsupportedLayout));
            return;
        };
        let changed = previous
            .as_ref()
            .is_none_or(|old| !same_picture(old, &signature));
        let snapshot = feed.snapshot();
        cache.set_sheet(overlay_sheet(&snapshot, sheet));
        let catalog = snapshot.slices.collection.overlay_data.catalog.as_ref();
        let pending_before = cache.has_pending();
        let (read, validated) = if !changed && !visible && !cache.has_pending() {
            (Ok(None), false)
        } else {
            let read = cache.read(&image, engine, export, catalog, || !allowed());
            (read, cache.anchor_validated())
        };
        if !allowed() || !config.screen.frame_current(&geometry) {
            break;
        }
        let Ok(read) = read else {
            let _ = send.send(Message::Status(OverlayScanStatus::ModelUnavailable));
            return;
        };
        remember_validated_picture(&mut previous, signature, validated);
        if cache.take_snapshot_invalidated() {
            run.invalidate_snapshot(geometry.clone());
        }
        if let Some(result) = read {
            if !run.deadline.confirm(true, &frame) {
                break;
            }
            publish_snapshot(send, cache.snapshot(), &geometry);
            let newly_visible = !visible;
            visible = true;
            departure_deadline = None;
            if newly_visible || changed || last_view.as_ref() != Some(&result) {
                last_view = Some(result.clone());
                let _ = send.send(Message::Shown(result, geometry));
            }
        } else if !cache.deferred()
            && (changed || visible || (pending_before && !cache.has_pending()))
        {
            let was_visible = visible;
            if was_visible {
                visible = false;
                let _ = send.send(Message::Hidden);
            }
            let _ = send.send(Message::Status(OverlayScanStatus::NoSupportedScreen));
            if was_visible && !cache.has_pending() {
                mark_departure(&mut departure_deadline, Instant::now());
            }
        }
        let wait = if visible { VALIDATE } else { RETRY };
        if !CancelToken::sleep_any(&[&run.outer, &run.worker_cancel], wait) {
            break;
        }
    }
    if visible {
        let _ = send.send(Message::Hidden);
    }
}

fn publish_snapshot(
    send: &mpsc::Sender<Message>,
    snapshot: Option<manual_overlay::RivenSnapshot>,
    geometry: &FrameGeometry,
) {
    if let Some(snapshot) = snapshot {
        let _ = send.send(Message::Snapshot(Some(snapshot), geometry.clone()));
    }
}

fn remember_validated_picture(previous: &mut Option<Vec<u8>>, signature: Vec<u8>, validated: bool) {
    if validated {
        *previous = Some(signature);
    }
}

fn mark_departure(deadline: &mut Option<Instant>, now: Instant) {
    deadline.get_or_insert(now + Duration::from_secs(2));
}

struct Release(Arc<Screen>);
impl Drop for Release {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// A small fixed sample of only the calibrated card regions. It is held in memory for a single
/// visit and is never logged; unchanged frames cost no OCR.
fn fingerprint(image: &ImageView<'_>) -> Option<Vec<u8>> {
    let rects = recognize::riven::regions(image.width(), image.height(), Interface::Full)?;
    let bpp = image.format().bytes_per_pixel();
    let mut result = Vec::with_capacity(3600);
    for rect in rects {
        let crop = image.crop(rect).ok()?;
        let step = ((image.width() as usize * 2) / 2560).max(1);
        for y in (0..crop.height() as usize).step_by(step) {
            let row = crop.row(y as u32);
            for x in (0..crop.width() as usize).step_by(step) {
                let at = x * bpp;
                result.push(row[at]);
                if bpp > 1 {
                    result.push(row[at + 1]);
                    result.push(row[at + 2]);
                }
            }
        }
    }
    // Rank sits below the OCR rectangles and must invalidate grades if it changes.
    let scale = |n: u32| hud_geometry::scale_2560(n, image.width()) as usize;
    let row = image.row(scale(1184) as u32);
    for i in 0..15 {
        let at = scale(if i < 8 {
            1210 + i * 21
        } else {
            1220 + (i - 8) * 21
        }) * bpp;
        result.extend_from_slice(&row[at..at + bpp.min(3)]);
    }
    Some(result)
}
fn same_picture(a: &[u8], b: &[u8]) -> bool {
    // A few changed glyph pixels matter even when the rest of a large card is identical.
    a.len() == b.len()
        && a.len() >= 45
        && a[a.len() - 45..]
            .iter()
            .zip(&b[b.len() - 45..])
            .all(|(x, y)| x.abs_diff(*y) <= 12)
        && a.iter()
            .zip(b)
            .filter(|(x, y)| x.abs_diff(**y) > 12)
            .take(4)
            .count()
            < 4
}

#[cfg(all(test, target_os = "linux", feature = "live-checks"))]
pub(crate) use tests::export;

#[cfg(test)]
mod tests {
    use super::*;
    use riven::{Unit, Weapon, formula};
    use std::collections::BTreeMap;

    #[test]
    fn capture_loop_revalidates_placed_riven_after_scan_deadline_and_observes_departure() {
        use capture::{
            BackendKind, BufferSize, Frame, FrameGeometry, GameWindow, LogicalRect, OutputInfo,
            PixelLayout, Scale120, SourceKind, Transform, WindowHandle,
        };

        let selected = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/before2.png"
        ))
        .unwrap();
        let selected_pixels = selected.rgba().unwrap();
        let image = ImageView::new(
            selected.width,
            selected.height,
            selected.width as usize * 4,
            PixelFormat::Rgba8,
            &selected_pixels,
        )
        .unwrap();
        let ink = cycle_fingerprint::CardInk::measure(&image, 1).unwrap();
        let card = recognize::riven::Current {
            text: "Ether Daggers Acri-tempiata\n+104.5% Critical Damage\n+178.8% Melee Damage"
                .into(),
            rank: Some(8),
            complete: true,
        };
        let rect = LogicalRect::new(0, 0, selected.width, selected.height);
        let output = OutputInfo {
            name: "DP-1".into(),
            logical_rect: rect,
            scale: Scale120::ONE,
        };
        let geometry = FrameGeometry::new(
            BufferSize::new(selected.width, selected.height),
            rect,
            output.clone(),
            Scale120::ONE,
            Transform::Normal,
            SourceKind::Window,
        )
        .unwrap();
        let frame = |pixels: Vec<u8>, sequence| {
            Frame::new(
                geometry.clone(),
                PixelLayout::Abgr8888,
                selected.width * 4,
                pixels.into(),
                sequence,
                Instant::now(),
                BackendKind::Fake,
            )
            .unwrap()
        };
        let departure = corpus_test_data::decode_png(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/mods.png"
        ))
        .unwrap();
        let mut capture = capture::fake::FakeBackend::new();
        capture.push_frame(frame(selected_pixels, 1));
        capture.push_frame(frame(departure.rgba().unwrap(), 2));
        let window = GameWindow {
            handle: WindowHandle::Fake(1),
            app_id: "warframe.x64.exe".into(),
            title: "Warframe".into(),
            pid: None,
            logical_rect: rect,
            output,
            fullscreen: true,
        };
        let temp = tempfile::tempdir().unwrap();
        let cfg = temp.path().join("EE.cfg");
        std::fs::write(&cfg, "Unrelated=1\n").unwrap();
        let screen = Screen::new(
            Box::new(capture),
            Box::new(capture::fake::FakeWindowSource::fixed(window)),
        )
        .with_ee_cfg(move || Some(cfg.clone()));
        let config = Config {
            screen: Arc::new(screen),
            models: recognize::choice::Locations::with_models(temp.path()),
            export: LiveRivenData::offline(temp.path()),
            lifetime: LIFETIME,
        };
        let (runtime, feed) = test_manual_feed();
        runtime.dispatch(runtime::access::AccessIntent::SetRelicOverlay(false));
        let until = Instant::now() + Duration::from_secs(30);
        while feed.snapshot().slices.setup.preferences.relic_overlay {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        let (worker, _) = Worker::pending_past_deadline_for_test();
        worker.set_riven_placed(true);
        let deadline = Arc::clone(&worker.deadline);
        // The probe is past the seeded grace period but inside a fresh one.
        let probe = Instant::now() + Duration::from_secs(7);
        assert!(
            deadline.expired(probe),
            "old validation must not reach the probe"
        );
        let (send, receive) = mpsc::channel();
        let run = CaptureRun {
            outer: CancelToken::new(),
            worker_cancel: CancelToken::new(),
            allowed: Arc::new(AtomicBool::new(true)),
            send,
            deadline: Arc::clone(&deadline),
            manual_request: None,
            snapshot: Some((card, ink, None)),
            chat: None,
        };
        let mut engine = recognize::FakeEngine::always(Ok(recognize::OcrOutput {
            lines: vec![],
            elapsed: Duration::ZERO,
        }));
        capture_loop(&config, &feed, &run, &mut engine, None, None);
        let messages: Vec<_> = receive.try_iter().collect();
        assert!(
            messages
                .iter()
                .any(|message| matches!(message, Message::Shown(_, _))),
            "Riven was not shown"
        );
        assert!(
            messages.windows(2).any(|pair| matches!(
                pair,
                [
                    Message::Hidden,
                    Message::Status(OverlayScanStatus::NoSupportedScreen)
                ]
            )),
            "departure must withdraw the Riven as an unsupported screen"
        );
        assert!(
            !deadline.expired(probe),
            "the post-cutoff read must refresh validation"
        );
        drop(worker);
        assert!(runtime.shutdown_within(Duration::from_secs(5)));
    }

    pub(crate) fn export() -> RivenExport {
        let old = Shape {
            disposition: 1.2,
            rank: 8,
            buffs: 3,
            curses: 1,
        };
        let new = Shape {
            disposition: 1.2,
            rank: 8,
            buffs: 2,
            curses: 1,
        };
        let buff = |value: f32, unit, shape: &Shape| Base {
            value: value / formula::buff_value(1.0, 0.5, shape),
            unit,
            reverse: false,
        };
        let curse = |value: f32, unit, shape: &Shape| Base {
            value: value / formula::curse_magnitude(1.0, 0.5, shape),
            unit,
            reverse: false,
        };
        let bases = BTreeMap::from([
            (
                "WeaponCritDamageMod".into(),
                buff(1.045, Unit::Percent, &old),
            ),
            (
                "WeaponMeleeDamageMod".into(),
                buff(1.788, Unit::Percent, &old),
            ),
            ("ComboDurationMod".into(), buff(9.2, Unit::Flat, &old)),
            (
                "WeaponMeleeComboPointsOnHitMod".into(),
                curse(0.966, Unit::Percent, &old),
            ),
            (
                "WeaponFireDamageMod".into(),
                buff(1.358, Unit::Percent, &new),
            ),
            (
                "WeaponMeleeFactionDamageGrineer".into(),
                buff(0.7, Unit::Multiplier, &new),
            ),
            (
                "WeaponMeleeFactionDamageInfested".into(),
                curse(0.29, Unit::Multiplier, &new),
            ),
        ]);
        RivenExport {
            affixes: BTreeMap::new(),
            classes: BTreeMap::from([(RivenClass::Melee, bases)]),
            weapons: BTreeMap::from([(
                "/Lotus/Weapons/Test/weapon".into(),
                Weapon {
                    name: "Ether Daggers".into(),
                    attenuation: Some(1.2),
                    category: "Melee".into(),
                },
            )]),
        }
    }

    #[test]
    fn duplicate_stats_invalidate_only_the_affected_roll() {
        let mut export = export();
        let bases = export.classes.get_mut(&RivenClass::Melee).unwrap();
        bases.insert(
            "SlideAttackCritChanceMod".into(),
            Base {
                value: 0.02,
                unit: Unit::Percent,
                reverse: false,
            },
        );
        let valid =
            "Ether Daggers Test\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested";
        let sheet = Sheet::parse([(
            riven::SheetTab::Melee,
            "WEAPON,POSITIVE,NEGATIVE\nEther Daggers,HEAT DTG,DTI/REC\n",
        )])
        .unwrap();
        for duplicate in [
            "Ether Daggers Test\n+135.8% Heat\n-100.0% Heat\nx1.7 Damage to Grineer",
            "Ether Daggers Test\n+100.0% Critical Chance for Slide Attack\n+100.0% Critical Chance on Slide Attack\n+135.8% Heat",
        ] {
            let read = recognize::riven::Comparison {
                old: duplicate.into(),
                new: valid.into(),
                rank: Some(8),
                old_complete: true,
                new_complete: true,
            };
            let (shown, _) = view_with_identity(&read, Some(&export), None, Some(&sheet));
            assert!(!shown.old_complete);
            assert!(shown.new_complete);
            assert_eq!(shown.old.len(), 3);
            assert!(
                shown
                    .old
                    .iter()
                    .all(|row| row.grade.is_none() && row.range.is_none())
            );
            assert!(shown.old_details.verdict.is_none());
            assert_eq!(shown.new_details.verdict.as_deref(), Some("Excellent"));
            assert!(shown.new.iter().any(|row| row.grade.is_some()));
        }
    }

    #[test]
    fn selected_card_uses_known_grades_and_preserves_unknown_rank() {
        let mut read = recognize::riven::Current {
            text: "Ether Daggers Acri-\ntempiata\n+104.5% Critical Damage\n+178.8% Melee Damage\n+9.2s Combo Duration\n-96.6% Chance to Gain\nCombo Count".to_owned(),
            rank: Some(8),
            complete: true,
        };
        let shown = current_view(&read, Some(&export()), None);
        assert!(shown.single);
        assert!(shown.old.iter().any(|stat| stat.grade.is_some()));
        assert!(shown.new.is_empty());
        read.rank = None;
        assert!(
            current_view(&read, Some(&export()), None)
                .old
                .iter()
                .all(|stat| stat.grade.is_none())
        );
    }

    #[test]
    fn partial_or_unknown_shape_never_invents_a_grade() {
        let old = "Ether Daggers Acri-\ntempiata\n+104.5% Critical Damage\n+178.8% Melee Damage\n+9.2s Combo Duration\n-96.6% Chance to Gain\nCombo Count".to_owned();
        let new =
            "Ether Daggers Argipha\n+135.8%wHeat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested"
                .to_owned();
        let mut read = recognize::riven::Comparison {
            old,
            new,
            rank: Some(8),
            old_complete: true,
            new_complete: true,
        };
        let complete = view(&read, Some(&export()), None);
        assert!(complete.old.iter().any(|stat| stat.grade.is_some()));
        assert!(complete.new.iter().any(|stat| stat.grade.is_some()));
        assert!(complete.new[1].grade.is_some() && complete.new[1].quality.is_some());
        read.old = read.old.replace("-96.6%", "96.6%");
        assert!(
            view(&read, Some(&export()), None)
                .old
                .iter()
                .all(|stat| stat.grade.is_none())
        );
        read.old = read.old.replace("96.6%", "-96.6%");
        read.old_complete = false;
        assert!(
            view(&read, Some(&export()), None)
                .old
                .iter()
                .all(|stat| stat.grade.is_none())
        );
        read.old = read
            .old
            .replace("-96.6% Chance to Gain\nCombo Count", "unread curse");
        assert!(
            view(&read, Some(&export()), None)
                .old
                .iter()
                .all(|stat| stat.grade.is_none())
        );
        assert!(
            view(&read, None, None)
                .new
                .iter()
                .all(|stat| stat.grade.is_none())
        );
        read.rank = None;
        assert!(
            view(&read, Some(&export()), None)
                .new
                .iter()
                .all(|stat| stat.grade.is_none())
        );
    }

    #[test]
    fn complete_two_positive_roll_receives_known_grades() {
        let data = export();
        let shape = Shape {
            disposition: 1.2,
            rank: 8,
            buffs: 2,
            curses: 0,
        };
        let bases = &data.classes[&RivenClass::Melee];
        let first = formula::display(
            "WeaponCritDamageMod",
            &bases["WeaponCritDamageMod"],
            0.5,
            false,
            &shape,
        );
        let second = formula::display(
            "WeaponMeleeDamageMod",
            &bases["WeaponMeleeDamageMod"],
            0.5,
            false,
            &shape,
        );
        let card = format!(
            "Ether Daggers Acri\n+{:.1}% Critical Damage\n+{:.1}% Melee Damage",
            first.value, second.value
        );
        let read = recognize::riven::Comparison {
            old: card.clone(),
            new: card,
            rank: Some(8),
            old_complete: true,
            new_complete: true,
        };
        let result = view(&read, Some(&data), None);
        assert_eq!(result.old.len(), 2);
        assert!(
            result
                .old
                .iter()
                .all(|stat| stat.grade.as_deref() == Some("B"))
        );
        assert!(
            result
                .new
                .iter()
                .all(|stat| stat.grade.as_deref() == Some("B"))
        );
    }

    #[test]
    fn numbered_weapon_titles_preserve_complete_shape_and_grades() {
        let mut data = export();
        data.weapons.values_mut().next().unwrap().name = "Efv-5 Jupiter".into();
        let read = recognize::riven::Comparison {
            old: "Efv-5 Jupiter Acri\n+104.5% Critical Damage\n+178.8% Melee Damage\n+9.2s Combo Duration\n-96.6% Chance to Gain Combo Count".into(),
            new: "Efv-5 Jupiter Argi\n+135.8%wHeat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested".into(),
            rank: Some(8),
            old_complete: true,
            new_complete: true,
        };
        let shown = view(&read, Some(&data), None);
        assert!(shown.old_complete && shown.new_complete);
        assert!(shown.old.iter().any(|stat| stat.grade.is_some()));
        assert!(shown.new.iter().any(|stat| stat.grade.is_some()));
        let mixed_case_grade = shown.new[0].grade.clone();
        assert!(mixed_case_grade.is_some());
        let lowercase = recognize::riven::Comparison {
            new: read.new.replace("wHeat", "wheat"),
            ..read.clone()
        };
        let lowercase_view = view(&lowercase, Some(&data), None);
        assert!(lowercase_view.new_complete);
        assert_eq!(lowercase_view.new[0].text, "+135.8% Heat");
        assert_eq!(lowercase_view.new[0].grade, mixed_case_grade);
        let missing_sign = recognize::riven::Comparison {
            old: read.old.replace("+104.5%", "104.5%"),
            ..read
        };
        let shown = view(&missing_sign, Some(&data), None);
        assert!(!shown.old_complete);
        assert!(shown.old.iter().all(|stat| stat.grade.is_none()));
    }

    #[test]
    fn measured_inline_icons_grade_after_public_weapon_resolution() {
        let old_shape = Shape {
            disposition: formula::DEFAULT_DISPOSITION,
            rank: 8,
            buffs: 2,
            curses: 0,
        };
        let new_shape = Shape {
            curses: 1,
            ..old_shape
        };
        let base = |value: f32, shape: &Shape, curse| Base {
            value: value
                / if curse {
                    formula::curse_magnitude(1.0, 0.5, shape)
                } else {
                    formula::buff_value(1.0, 0.5, shape)
                },
            unit: Unit::Percent,
            reverse: false,
        };
        let path = "/Lotus/Weapons/Test/jupiter";
        let data = RivenExport {
            affixes: BTreeMap::new(),
            classes: BTreeMap::from([(
                RivenClass::Rifle,
                BTreeMap::from([
                    ("WeaponProcTimeMod".into(), base(1.092, &old_shape, false)),
                    (
                        "WeaponSlashDamageMod".into(),
                        base(1.447, &old_shape, false),
                    ),
                    (
                        "WeaponFreezeDamageMod".into(),
                        base(1.222, &new_shape, false),
                    ),
                    (
                        "WeaponFireIterationsMod".into(),
                        base(1.354, &new_shape, false),
                    ),
                    ("WeaponCritDamageMod".into(), base(0.701, &new_shape, true)),
                ]),
            )]),
            weapons: BTreeMap::from([(
                path.into(),
                Weapon {
                    name: "Efv-5 Jupiter".into(),
                    attenuation: Some(1.0),
                    category: "LongGuns".into(),
                },
            )]),
        };
        let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(
            br#"[{"uniqueName":"/Lotus/Weapons/Test/jupiter","name":"Efv-5 Jupiter","type":"Rifle","category":"Primary"}]"#,
        )
        .unwrap();
        let read = recognize::riven::Comparison {
            old: "Efv-5 Jupiter Scides\n+109.2% Status Duration\n+144.7%(Slash".into(),
            new: "Efv-5 Jupiter Satido\n+122.2%本Cold\n+135.4% Multishot\n-70.1% Critical Damage"
                .into(),
            rank: Some(8),
            old_complete: true,
            new_complete: true,
        };
        let shown = view(&read, Some(&data), Some(&catalog));
        assert!(shown.old_complete && shown.new_complete);
        assert_eq!(shown.old[1].text, "+144.7% Slash");
        assert_eq!(shown.new[0].text, "+122.2% Cold");
        assert!(shown.old.iter().any(|stat| stat.grade.is_some()));
        assert!(shown.new.iter().any(|stat| stat.grade.is_some()));
    }

    #[test]
    fn grading_needs_matching_titles_and_unambiguous_weapon_identity() {
        let old = "Ether Daggers Acri\n+104.5% Critical Damage\n+178.8% Melee Damage\n+9.2s Combo Duration\n-96.6% Chance to Gain Combo Count".to_owned();
        let new =
            "Ether Daggers Argi\n+135.8%wHeat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested"
                .to_owned();
        let mut read = recognize::riven::Comparison {
            old,
            new,
            rank: Some(8),
            old_complete: true,
            new_complete: true,
        };
        let mut data = export();
        assert!(
            view(&read, Some(&data), None)
                .old
                .iter()
                .any(|stat| stat.grade.is_some())
        );
        data.weapons.insert(
            "/Lotus/Weapons/Test/other".into(),
            Weapon {
                name: "Other Weapon".into(),
                attenuation: Some(1.2),
                category: "Melee".into(),
            },
        );
        read.new = read.new.replace("Ether Daggers", "Other Weapon");
        let conflict = view(&read, Some(&data), None);
        assert!(
            conflict
                .old
                .iter()
                .chain(&conflict.new)
                .all(|stat| stat.grade.is_none())
        );
        assert!(!conflict.old.is_empty() && !conflict.new.is_empty());
        read.new = read.new.replace("Other Weapon", "Ether Daggers");
        data.weapons.insert(
            "/Lotus/Weapons/Test/variant".into(),
            Weapon {
                name: "Ether Daggers Prime".into(),
                attenuation: Some(0.8),
                category: "Melee".into(),
            },
        );
        let base = view(&read, Some(&data), None);
        assert!(base.old.iter().any(|stat| stat.grade.is_some()));
        read.new = read.new.replace("Ether Daggers", "Ether Daggers Prime");
        let family = view(&read, Some(&data), None);
        assert!(family.new.iter().any(|stat| stat.grade.is_some()));
        assert_eq!(family.old_details.weapon.as_deref(), Some("Ether Daggers"));
        assert_eq!(
            family.new_details.weapon.as_deref(),
            Some("Ether Daggers Prime")
        );
        read.old = read.old.replace("Ether Daggers", "Ether Daggers Prime");
        let variant = view(&read, Some(&data), None);
        assert_eq!(
            variant.old, base.old,
            "stale variant disposition is ignored"
        );
        assert_eq!(variant.new, base.new);
    }

    #[test]
    fn primary_weapon_class_requires_exact_catalogue_subtype() {
        let mut data = RivenExport::default();
        for (path, name) in [
            ("/Lotus/Weapons/Test/rifle", "Test Rifle"),
            ("/Lotus/Weapons/Test/shotgun", "Test Shotgun"),
            ("/Lotus/Weapons/Test/unknown", "Unknown Gun"),
        ] {
            data.weapons.insert(
                path.into(),
                Weapon {
                    name: name.into(),
                    attenuation: Some(1.2),
                    category: "LongGuns".into(),
                },
            );
        }
        let catalog = warframe_acquisition::CatalogIndex::from_wfcd_json(br#"[
            {"uniqueName":"/Lotus/Weapons/Test/rifle","name":"Test Rifle","type":"Rifle","category":"Primary"},
            {"uniqueName":"/Lotus/Weapons/Test/shotgun","name":"Test Shotgun","type":"Shotgun","category":"Primary"},
            {"uniqueName":"/Lotus/Weapons/Test/unknown","name":"Unknown Gun","category":"Primary"}
        ]"#).unwrap();
        assert_eq!(
            find_weapon(&data, "Test Rifle Acri", Some(&catalog))
                .unwrap()
                .1,
            RivenClass::Rifle
        );
        assert_eq!(
            find_weapon(&data, "Test Shotgun Acri", Some(&catalog))
                .unwrap()
                .1,
            RivenClass::Shotgun
        );
        assert!(find_weapon(&data, "Unknown Gun Acri", Some(&catalog)).is_none());
        assert!(find_weapon(&data, "Test Rifle Acri", None).is_none());
        let mismatched = warframe_acquisition::CatalogIndex::from_wfcd_json(
            br#"[
            {"uniqueName":"/Lotus/Weapons/Test/rifle","name":"Different Gun","type":"Rifle","category":"Primary"}
        ]"#,
        )
        .unwrap();
        assert!(find_weapon(&data, "Test Rifle Acri", Some(&mismatched)).is_none());
    }

    #[test]
    fn variant_family_comparison_requires_matching_known_primary_classes() {
        let mut data = RivenExport::default();
        for (path, name) in [
            ("/Lotus/Weapons/Test/base", "Example"),
            ("/Lotus/Weapons/Test/prime", "Example Prime"),
        ] {
            data.weapons.insert(
                path.into(),
                Weapon {
                    name: name.into(),
                    attenuation: Some(1.2),
                    category: "LongGuns".into(),
                },
            );
        }
        let catalog = |prime_type: &str| {
            warframe_acquisition::CatalogIndex::from_wfcd_json(format!(r#"[
            {{"uniqueName":"/Lotus/Weapons/Test/base","name":"Example","type":"Rifle","category":"Primary"}},
            {{"uniqueName":"/Lotus/Weapons/Test/prime","name":"Example Prime","type":"{prime_type}","category":"Primary"}}
        ]"#).as_bytes()).unwrap()
        };
        assert!(titles_conflict(
            "Example Acri",
            "Example Prime Argi",
            Some(&data),
            None
        ));
        assert!(titles_conflict(
            "Example Acri",
            "Example Prime Argi",
            Some(&data),
            Some(&catalog("Shotgun"))
        ));
        assert!(!titles_conflict(
            "Example Acri",
            "Example Prime Argi",
            Some(&data),
            Some(&catalog("Rifle"))
        ));
        data.weapons.remove("/Lotus/Weapons/Test/base");
        assert!(identified_weapon(&data, "Example Acri").is_none());
    }

    #[test]
    fn expired_worker_drains_ordered_withdrawal_before_expiring() {
        let (send, receive) = mpsc::channel();
        send.send(Message::ManualStatus(
            OverlayScanStatus::NoSupportedScreen,
            ManualEvidence::ValidatedLoss,
        ))
        .unwrap();
        send.send(Message::ManualStatus(
            OverlayScanStatus::NoSupportedScreen,
            ManualEvidence::NoValidatedLoss,
        ))
        .unwrap();
        let cancel = CancelToken::new();
        let mut worker = Worker {
            cancel: cancel.clone(),
            handle: None,
            receive,
            deadline: CaptureDeadline::new(Instant::now()),
            retired: false,
        };
        assert!(matches!(
            worker.poll(),
            Some(Message::ManualStatus(_, ManualEvidence::ValidatedLoss))
        ));
        assert!(matches!(
            worker.poll(),
            Some(Message::ManualStatus(_, ManualEvidence::NoValidatedLoss))
        ));
        assert!(matches!(worker.poll(), Some(Message::Expired)));
        assert!(cancel.is_cancelled());
        assert!(worker.poll().is_none());
    }

    #[test]
    fn unscanned_frames_do_not_move_the_tolerant_signature() {
        let mut previous = Some(vec![0; 60]);
        for value in [3, 6, 9, 12] {
            let signature = vec![value; 60];
            assert!(same_picture(previous.as_ref().unwrap(), &signature));
            remember_validated_picture(&mut previous, signature, false);
        }
        let changed = vec![15; 60];
        assert!(!same_picture(previous.as_ref().unwrap(), &changed));
        remember_validated_picture(&mut previous, changed.clone(), false);
        assert!(!same_picture(previous.as_ref().unwrap(), &changed));
        remember_validated_picture(&mut previous, changed.clone(), true);
        assert!(same_picture(previous.as_ref().unwrap(), &changed));
    }

    #[test]
    fn changing_unsupported_frames_do_not_extend_departure() {
        let now = Instant::now();
        let mut deadline = None;
        mark_departure(&mut deadline, now);
        mark_departure(&mut deadline, now + Duration::from_secs(1));
        mark_departure(&mut deadline, now + Duration::from_secs(3));
        assert_eq!(deadline, Some(now + Duration::from_secs(2)));
    }

    #[test]
    fn frame_signature_changes_on_dismissal() {
        let load = |bytes: &[u8]| {
            let data = corpus_test_data::decode_png(bytes).unwrap();
            let rgba = data.rgba().unwrap();
            let frame = ImageView::new(
                data.width,
                data.height,
                data.width as usize * 4,
                PixelFormat::Rgba8,
                &rgba,
            )
            .unwrap();
            fingerprint(&frame).unwrap()
        };
        let comparison = load(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/comparison.png"
        ));
        let after = load(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/after.png"
        ));
        let second = load(include_bytes!(
            "../../recognize/tests/fixtures/riven-cycle/comparison2.png"
        ));
        assert!(same_picture(&comparison, &comparison));
        assert!(!same_picture(&comparison, &after));
        assert!(!same_picture(&comparison, &second));
        let noise: Vec<_> = comparison.iter().map(|v| v.saturating_add(3)).collect();
        assert!(same_picture(&comparison, &noise));
        let mut changed = comparison.clone();
        for value in changed.iter_mut().take(4) {
            *value = value.wrapping_add(30);
        }
        assert!(!same_picture(&comparison, &changed));
        let mut changed_rank = comparison.clone();
        let end = changed_rank.len();
        changed_rank[end - 3] = changed_rank[end - 3].wrapping_add(30);
        assert!(!same_picture(&comparison, &changed_rank));
    }
}
