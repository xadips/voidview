#![forbid(unsafe_code)]
//! Off-thread, disk-first artwork loading for collection cards. Requests never wait for disk,
//! network or decoding. Cloned loaders share bounded work; retain tickets while cards need them
//! and retry visible cards after queue saturation.

use std::{
    collections::{HashMap, VecDeque},
    fs::{self},
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock, Weak,
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use image::{ImageReader, imageops::FilterType};

/// Must match the canonical directory used by `CollectionRow::image_url()`.
pub const ARTWORK_BASE_URL: &str =
    "https://raw.githubusercontent.com/WFCD/warframe-items/master/data/img/";
/// Maximum size in each dimension of a card image, preserving aspect ratio.
pub const THUMBNAIL_SIDE: u32 = 192;
const WORKERS: usize = 4;
const MAX_BACKGROUND_NETWORK: usize = 2;
const QUEUE_CAPACITY: usize = 128;
const WAITERS_PER_IMAGE: usize = 32;
const MAX_BODY: u64 = 8 * 1024 * 1024;
const MAX_SOURCE_SIDE: u32 = 4096;
const FETCH_BUDGET: Duration = Duration::from_secs(15);
// Blocking reqwest applies this to each read; the monotonic budget below limits their sum.
const IO_TIMEOUT: Duration = Duration::from_secs(2);

/// Read a previously cached thumbnail without contacting the network. Call off the UI thread.
pub fn read_cached(directory: &Path, url: &str) -> Option<Thumbnail> {
    validate_url(url).ok()?;
    record::read_cache(&record::cache_path(directory, url))
}

/// A ready-to-display, unpremultiplied RGBA8 image, with tightly packed rows.
#[derive(Debug, PartialEq, Eq)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Failure is per image. Retry a full queue or a transient fetch on a later grid update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidUrl,
    Busy,
    Stopped,
    Network,
    HttpStatus(u16),
    TooLarge,
    InvalidImage,
}

pub type Outcome = Result<Arc<Thumbnail>, Error>;

/// One independent observer of a request. Dropping it abandons work no longer visible.
pub struct Ticket {
    receiver: Receiver<Outcome>,
    token: Arc<()>,
    shared: Weak<Shared>,
    url: String,
}

impl Ticket {
    /// Returns `None` while the image is pending; never blocks the UI thread.
    pub fn try_result(&self) -> Option<Outcome> {
        match self.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(Error::Stopped)),
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let Ok(mut state) = shared.state.lock() else {
            return;
        };
        if let Some(job) = state.pending.get_mut(&self.url) {
            let token = Arc::downgrade(&self.token);
            job.waiters.retain(|waiter| {
                !Weak::ptr_eq(&waiter.token, &token) && waiter.token.strong_count() != 0
            });
            if job.waiters.is_empty() && !job.stage.running() {
                state.remove_queued(&self.url);
            }
        }
    }
}

struct Waiter {
    token: Weak<()>,
    sender: SyncSender<Outcome>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    CacheQueued,
    CacheRunning,
    NetworkQueued,
    NetworkRunning,
}

impl Stage {
    fn running(self) -> bool {
        matches!(self, Self::CacheRunning | Self::NetworkRunning)
    }
}

struct Job {
    waiters: Vec<Waiter>,
    stage: Stage,
    foreground: bool,
}
struct State {
    cache_foreground: VecDeque<String>,
    cache_background: VecDeque<String>,
    network_foreground: VecDeque<String>,
    network_background: VecDeque<String>,
    pending: HashMap<String, Job>,
    loaders: usize,
    shutdown: bool,
}
impl State {
    fn queued_count(&self) -> usize {
        self.cache_foreground.len()
            + self.cache_background.len()
            + self.network_foreground.len()
            + self.network_background.len()
            + self
                .pending
                .values()
                .filter(|job| job.stage == Stage::CacheRunning)
                .count()
    }

    fn remove_queued(&mut self, url: &str) {
        self.pending.remove(url);
        self.cache_foreground.retain(|item| item != url);
        self.cache_background.retain(|item| item != url);
        self.network_foreground.retain(|item| item != url);
        self.network_background.retain(|item| item != url);
    }

    fn promote(&mut self, url: &str) {
        let Some(job) = self.pending.get_mut(url) else {
            return;
        };
        if job.foreground {
            return;
        }
        job.foreground = true;
        match job.stage {
            Stage::CacheQueued => {
                self.cache_background.retain(|item| item != url);
                self.cache_foreground.push_back(url.to_owned());
            }
            Stage::NetworkQueued => {
                self.network_background.retain(|item| item != url);
                self.network_foreground.push_back(url.to_owned());
            }
            Stage::CacheRunning | Stage::NetworkRunning => {}
        }
    }

    fn next(&mut self, cache: bool) -> Option<String> {
        loop {
            if !cache
                && self.network_foreground.is_empty()
                && self
                    .pending
                    .values()
                    .filter(|job| job.stage == Stage::NetworkRunning && !job.foreground)
                    .count()
                    >= MAX_BACKGROUND_NETWORK
            {
                return None;
            }
            let url = if cache {
                self.cache_foreground
                    .pop_front()
                    .or_else(|| self.cache_background.pop_front())
            } else {
                self.network_foreground
                    .pop_front()
                    .or_else(|| self.network_background.pop_front())
            }?;
            if let Some(job) = self.pending.get_mut(&url) {
                job.waiters.retain(|w| w.token.strong_count() != 0);
                if !job.waiters.is_empty() {
                    job.stage = if cache {
                        Stage::CacheRunning
                    } else {
                        Stage::NetworkRunning
                    };
                    return Some(url);
                }
            }
            self.pending.remove(&url);
        }
    }
}

struct Shared {
    state: Mutex<State>,
    ready: Condvar,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    cache_lock: Arc<Mutex<CacheBudget>>,
    cache_init: OnceLock<()>,
    directory: PathBuf,
    /// Longest `Retry-After` the server sent since the last `take_retry_after`.
    retry_after: Mutex<Option<Duration>>,
    #[cfg(test)]
    stopped_hook: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    #[cfg(test)]
    before_persist_hook: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}

// One lock per directory prevents independently constructed loaders in this process from
// racing their writes and evictions. Dead directories are pruned when a loader is created.
fn cache_lock(directory: &Path) -> Arc<Mutex<CacheBudget>> {
    type CacheLocks = HashMap<PathBuf, Weak<Mutex<CacheBudget>>>;
    static LOCKS: OnceLock<Mutex<CacheLocks>> = OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    locks.retain(|_, lock| lock.strong_count() != 0);
    if let Some(lock) = locks.get(directory).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(CacheBudget::default()));
    locks.insert(directory.to_owned(), Arc::downgrade(&lock));
    lock
}

impl Shared {
    fn new(
        directory: PathBuf,
        cache_lock: Arc<Mutex<CacheBudget>>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        Self {
            state: Mutex::new(State {
                cache_foreground: VecDeque::new(),
                cache_background: VecDeque::new(),
                network_foreground: VecDeque::new(),
                network_background: VecDeque::new(),
                pending: HashMap::new(),
                loaders: 1,
                shutdown: false,
            }),
            ready: Condvar::new(),
            wake,
            cache_lock,
            cache_init: OnceLock::new(),
            directory,
            retry_after: Mutex::new(None),
            #[cfg(test)]
            stopped_hook: Mutex::new(None),
            #[cfg(test)]
            before_persist_hook: Mutex::new(None),
        }
    }

    fn wanted(&self, url: &str) -> bool {
        self.state.lock().is_ok_and(|state| {
            !state.shutdown
                && state
                    .pending
                    .get(url)
                    .is_some_and(|job| job.waiters.iter().any(|w| w.token.strong_count() != 0))
        })
    }
    // Decide while holding the same lock used by request(): a new observer attached after
    // cancellation must receive a fresh attempt, not the abandoned attempt's Stopped result.
    fn complete(&self, url: &str, result: Outcome) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if matches!(result, Err(Error::Stopped))
            && !state.shutdown
            && state
                .pending
                .get(url)
                .is_some_and(|job| job.waiters.iter().any(|w| w.token.strong_count() != 0))
        {
            return true;
        }
        let mut delivered = false;
        if let Some(job) = state.pending.remove(url) {
            for waiter in job.waiters {
                delivered |= waiter.sender.try_send(result.clone()).is_ok();
            }
        }
        self.ready.notify_all();
        drop(state);
        if delivered && let Some(wake) = &self.wake {
            wake();
        }
        false
    }
}

/// A bounded worker pool. Clones share requests; dropping the last loader abandons the queue.
pub struct Loader {
    shared: Arc<Shared>,
}

impl Clone for Loader {
    fn clone(&self) -> Self {
        if let Ok(mut state) = self.shared.state.lock() {
            state.loaders += 1;
        }
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        let mut last = false;
        if let Ok(mut state) = self.shared.state.lock() {
            state.loaders -= 1;
            if state.loaders == 0 {
                last = true;
                state.shutdown = true;
                state.cache_foreground.clear();
                state.cache_background.clear();
                state.network_foreground.clear();
                state.network_background.clear();
                state.pending.retain(|_, job| job.stage.running());
                self.shared.ready.notify_all();
            }
        }
        if last {
            // A writer checks shutdown under this lock. Wait for an earlier writer to finish.
            drop(self.shared.cache_lock.lock());
        }
    }
}

impl Loader {
    /// Use the directory returned by `platform::Paths::thumbnails_dir()`.
    pub fn new(directory: impl Into<PathBuf>) -> Result<Self, Error> {
        Self::new_inner(directory.into(), None)
    }

    /// Wake the consumer after completed results have been delivered to their tickets.
    pub fn new_with_wake(
        directory: impl Into<PathBuf>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, Error> {
        Self::new_inner(directory.into(), Some(wake))
    }

    fn new_inner(
        directory: PathBuf,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, Error> {
        let client = net::client_builder()
            .connect_timeout(IO_TIMEOUT)
            .timeout(IO_TIMEOUT)
            .build()
            .map_err(|_| Error::Network)?;
        Self::start_with_wake(directory, client, None, FETCH_BUDGET, wake)
    }

    #[cfg(test)]
    fn start(
        directory: PathBuf,
        client: reqwest::blocking::Client,
        override_base: Option<String>,
        budget: Duration,
    ) -> Result<Self, Error> {
        Self::start_with_wake(directory, client, override_base, budget, None)
    }

    fn start_with_wake(
        directory: PathBuf,
        client: reqwest::blocking::Client,
        override_base: Option<String>,
        budget: Duration,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, Error> {
        let shared = Arc::new(Shared::new(directory.clone(), cache_lock(&directory), wake));
        // Cache reads have their own lane so slow HTTP cannot hold up already-cached art.
        let worker_shared = Arc::clone(&shared);
        let cache_directory = directory.clone();
        if thread::Builder::new()
            .name("thumbnail-cache".into())
            .spawn(move || cache_worker(&cache_directory, &worker_shared))
            .is_err()
        {
            return Err(Error::Stopped);
        }
        for index in 0..WORKERS {
            let worker_shared = Arc::clone(&shared);
            let directory = directory.clone();
            let client = client.clone();
            let override_base = override_base.clone();
            if thread::Builder::new()
                .name(format!("thumbnail-{index}"))
                .spawn(move || {
                    network_worker(
                        &directory,
                        &client,
                        override_base.as_deref(),
                        &worker_shared,
                        budget,
                    )
                })
                .is_err()
            {
                if let Ok(mut state) = shared.state.lock() {
                    state.shutdown = true;
                    shared.ready.notify_all();
                }
                return Err(Error::Stopped);
            }
        }
        Ok(Self { shared })
    }

    /// Queue a canonical WFCD artwork URL. Duplicate in-flight requests share one fetch/decode.
    /// The queue and each image's observer count are bounded; `Busy` means retry later.
    pub fn request(&self, url: &str) -> Result<Ticket, Error> {
        self.enqueue(url, true)
    }

    /// Queue a speculative request behind visible requests. Foreground requests promote it.
    pub fn prefetch(&self, url: &str) -> Result<Ticket, Error> {
        self.enqueue(url, false)
    }

    /// Whether a record for this URL is already on disk. Cheap: it does not read or decode.
    pub fn is_cached(&self, url: &str) -> bool {
        validate_url(url).is_ok()
            && fs::symlink_metadata(cache_path(&self.shared.directory, url)).is_ok_and(|meta| {
                meta.file_type().is_file()
                    && (CACHE_HEADER as u64 + 4..=MAX_CACHE).contains(&meta.len())
            })
    }

    /// Whether any foreground request is queued or in flight.
    pub fn foreground_busy(&self) -> bool {
        self.shared
            .state
            .lock()
            .is_ok_and(|state| state.pending.values().any(|job| job.foreground))
    }

    /// The `Retry-After` the server sent with a 429 or 503 since the last call, if any.
    pub fn take_retry_after(&self) -> Option<Duration> {
        self.shared.retry_after.lock().ok()?.take()
    }

    fn enqueue(&self, url: &str, foreground: bool) -> Result<Ticket, Error> {
        validate_url(url)?;
        let (sender, receiver) = mpsc::sync_channel(1);
        let token = Arc::new(());
        let mut state = self.shared.state.lock().map_err(|_| Error::Stopped)?;
        if state.shutdown {
            return Err(Error::Stopped);
        }
        if foreground {
            state.promote(url);
            self.shared.ready.notify_all();
        }
        if let Some(job) = state.pending.get_mut(url) {
            job.waiters.retain(|w| w.token.strong_count() != 0);
            if job.waiters.len() >= WAITERS_PER_IMAGE {
                return Err(Error::Busy);
            }
            job.waiters.push(Waiter {
                token: Arc::downgrade(&token),
                sender,
            });
        } else {
            if state.queued_count() >= QUEUE_CAPACITY {
                return Err(Error::Busy);
            }
            state.pending.insert(
                url.to_owned(),
                Job {
                    waiters: vec![Waiter {
                        token: Arc::downgrade(&token),
                        sender,
                    }],
                    stage: Stage::CacheQueued,
                    foreground,
                },
            );
            if foreground {
                state.cache_foreground.push_back(url.to_owned());
            } else {
                state.cache_background.push_back(url.to_owned());
            }
            self.shared.ready.notify_all();
        }
        drop(state);
        Ok(Ticket {
            receiver,
            token,
            shared: Arc::downgrade(&self.shared),
            url: url.to_owned(),
        })
    }
}

fn next_job(shared: &Shared, cache: bool) -> Option<String> {
    let mut state = shared.state.lock().ok()?;
    loop {
        if state.shutdown {
            return None;
        }
        if let Some(url) = state.next(cache) {
            return Some(url);
        }
        state = shared.ready.wait(state).ok()?;
    }
}

fn cache_worker(directory: &Path, shared: &Shared) {
    shared.cache_init.get_or_init(|| {
        if let Ok(mut cache) = shared.cache_lock.lock() {
            cache.reconcile(directory, CACHE_BUDGET, None);
        }
    });
    while let Some(url) = next_job(shared, true) {
        if let Some(image) = read_cache(&cache_path(directory, &url)) {
            shared.complete(&url, Ok(Arc::new(image)));
            continue;
        }
        let Ok(mut state) = shared.state.lock() else {
            return;
        };
        if state.shutdown {
            return;
        }
        let Some(job) = state.pending.get_mut(&url) else {
            continue;
        };
        job.waiters
            .retain(|waiter| waiter.token.strong_count() != 0);
        if job.waiters.is_empty() {
            state.pending.remove(&url);
            continue;
        }
        job.stage = Stage::NetworkQueued;
        if job.foreground {
            state.network_foreground.push_back(url);
        } else {
            state.network_background.push_back(url);
        }
        shared.ready.notify_all();
    }
}

fn network_worker(
    directory: &Path,
    client: &reqwest::blocking::Client,
    override_base: Option<&str>,
    shared: &Shared,
    budget: Duration,
) {
    while let Some(url) = next_job(shared, false) {
        loop {
            let result = load(directory, client, &url, override_base, shared, budget).map(Arc::new);
            if let Ok(image) = &result {
                #[cfg(test)]
                if let Some((ready, resume)) = shared.before_persist_hook.lock().unwrap().take() {
                    let _ = ready.send(());
                    let _ = resume.recv_timeout(Duration::from_secs(5));
                }
                let path = cache_path(directory, &url);
                if let Ok(mut cache) = shared.cache_lock.lock()
                    && shared.wanted(&url)
                {
                    let _ = cache.write(directory, &path, image, CACHE_BUDGET);
                }
            }
            #[cfg(test)]
            if matches!(result, Err(Error::Stopped)) {
                let hook = shared.stopped_hook.lock().unwrap().take();
                if let Some((ready, resume)) = hook {
                    let _ = ready.send(());
                    let _ = resume.recv_timeout(Duration::from_secs(5));
                }
            }
            if !shared.complete(&url, result) {
                break;
            }
        }
    }
}

fn validate_url(url: &str) -> Result<&str, Error> {
    const OFFICIAL: &str = "https://content.warframe.com/PublicExport/Lotus/";
    if let Some(path) = url.strip_prefix(OFFICIAL) {
        let Some((file, revision)) = path
            .rsplit_once(".png!")
            .or_else(|| path.rsplit_once(".jpg!"))
        else {
            return Err(Error::InvalidUrl);
        };
        if url.len() > 560
            || revision.is_empty()
            || revision.len() > 128
            || !revision
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+' | b'='))
            || !file.split('/').all(|part| {
                !part.is_empty()
                    && part != "."
                    && part != ".."
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            })
        {
            return Err(Error::InvalidUrl);
        }
        return Ok(url);
    }
    let name = url
        .strip_prefix(ARTWORK_BASE_URL)
        .ok_or(Error::InvalidUrl)?;
    // The catalogue names a single file, not a URL. Forbid escapes and URL delimiters before
    // reqwest parses it, including encoded path separators, query parameters and fragments.
    if name.trim().is_empty()
        || name.len() > 256
        || name == "."
        || name == ".."
        || !name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b' ' | b'\'')
        })
    {
        return Err(Error::InvalidUrl);
    }
    Ok(name)
}

fn request_target(name: &str, override_base: Option<&str>) -> Result<reqwest::Url, Error> {
    if name.starts_with("https://content.warframe.com/PublicExport/Lotus/") {
        if let Some(base) = override_base {
            let mut target = reqwest::Url::parse(base).map_err(|_| Error::Network)?;
            target.set_path(
                name.strip_prefix("https://content.warframe.com")
                    .ok_or(Error::InvalidUrl)?,
            );
            return Ok(target);
        }
        return reqwest::Url::parse(name).map_err(|_| Error::InvalidUrl);
    }
    let mut target = reqwest::Url::parse(override_base.unwrap_or(ARTWORK_BASE_URL))
        .map_err(|_| Error::Network)?;
    target
        .path_segments_mut()
        .map_err(|_| Error::Network)?
        .pop_if_empty()
        .push(name);
    // Apostrophes are valid filename bytes, but encode them explicitly in the request path.
    if name.contains('\'') {
        target = reqwest::Url::parse(&target.as_str().replace('\'', "%27"))
            .map_err(|_| Error::Network)?;
    }
    Ok(target)
}

fn load(
    directory: &Path,
    client: &reqwest::blocking::Client,
    url: &str,
    override_base: Option<&str>,
    shared: &Shared,
    budget: Duration,
) -> Result<Thumbnail, Error> {
    let name = validate_url(url)?;
    shared.cache_init.get_or_init(|| {
        if let Ok(mut cache) = shared.cache_lock.lock() {
            cache.reconcile(directory, CACHE_BUDGET, None);
        }
    });
    if !shared.wanted(url) {
        return Err(Error::Stopped);
    }
    let target = request_target(name, override_base)?;
    let started = Instant::now();
    let mut response = client.get(target).send().map_err(|_| Error::Network)?;
    if started.elapsed() >= budget {
        return Err(Error::Network);
    }
    if !response.status().is_success() {
        let status = response.status().as_u16();
        if matches!(status, 429 | 503)
            && let Some(wait) = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse::<u64>().ok())
            && let Ok(mut retry) = shared.retry_after.lock()
        {
            let wait = Duration::from_secs(wait);
            *retry = Some(retry.map_or(wait, |old| old.max(wait)));
        }
        return Err(Error::HttpStatus(status));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_BODY)
    {
        return Err(Error::TooLarge);
    }
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        if !shared.wanted(url) {
            return Err(Error::Stopped);
        }
        if started.elapsed() >= budget {
            return Err(Error::Network);
        }
        let n = response.read(&mut buffer).map_err(|_| Error::Network)?;
        if started.elapsed() >= budget {
            return Err(Error::Network);
        }
        if n == 0 {
            break;
        }
        if bytes.len() as u64 + n as u64 > MAX_BODY {
            return Err(Error::TooLarge);
        }
        bytes.extend_from_slice(&buffer[..n]);
    }
    if !shared.wanted(url) {
        return Err(Error::Stopped);
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| Error::InvalidImage)?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| Error::InvalidImage)?;
    let image = image
        .resize(THUMBNAIL_SIDE, THUMBNAIL_SIDE, FilterType::Triangle)
        .to_rgba8();
    let thumbnail = Thumbnail {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    };
    Ok(thumbnail)
}

mod archive;
mod record;
pub use archive::{Archive, ArchiveConfig, ArchiveProgress, ArchiveStatus};
use record::{CACHE_BUDGET, CACHE_HEADER, CacheBudget, MAX_CACHE, cache_path, read_cache};

#[cfg(test)]
mod dispatch_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod cache_tests;
