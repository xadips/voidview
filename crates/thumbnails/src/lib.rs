#![forbid(unsafe_code)]
//! Off-thread, disk-first artwork loading for collection cards. Requests never wait for disk,
//! network or decoding. Cloned loaders share bounded work; retain tickets while cards need them
//! and retry visible cards after queue saturation.

use std::{
    collections::{HashMap, VecDeque},
    fs::{self, File},
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock, Weak,
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use atomicwrites::{AtomicFile, OverwriteBehavior};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use image::{ImageReader, imageops::FilterType};
use sha2::{Digest, Sha256};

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
const CACHE_BUDGET: u64 = 512 * 1024 * 1024;
const CACHE_RESCAN_WRITES: usize = 128;
const CACHE_MAGIC: &[u8; 8] = b"VVTHMB01";
const CACHE_COMPRESSED_MAGIC: &[u8; 8] = b"VVTHMB02";
const CACHE_HEADER: usize = 8 + 4 + 4 + 32;
const MAX_CACHE: u64 = CACHE_HEADER as u64 + THUMBNAIL_SIDE as u64 * THUMBNAIL_SIDE as u64 * 4;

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
        let shared = Arc::new(Shared {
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
            cache_lock: cache_lock(&directory),
            cache_init: OnceLock::new(),
            #[cfg(test)]
            stopped_hook: Mutex::new(None),
            #[cfg(test)]
            before_persist_hook: Mutex::new(None),
        });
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

fn cache_path(directory: &Path, url: &str) -> PathBuf {
    let digest = Sha256::digest(url.as_bytes());
    directory.join(format!("v1-{digest:x}.rgba"))
}

fn read_limited(reader: impl Read, limit: u64) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Network)?;
    if bytes.len() as u64 > limit {
        return Err(Error::TooLarge);
    }
    Ok(bytes)
}

fn read_cache(path: &Path) -> Option<Thumbnail> {
    if !fs::symlink_metadata(path).ok()?.file_type().is_file() {
        return None;
    }
    let bytes = read_limited(File::open(path).ok()?, MAX_CACHE).ok()?;
    if bytes.len() < CACHE_HEADER {
        return None;
    }
    let width = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    let height = u32::from_le_bytes(bytes[12..16].try_into().ok()?);
    if width == 0 || height == 0 || width > THUMBNAIL_SIDE || height > THUMBNAIL_SIDE {
        return None;
    }
    let expected = width as usize * height as usize * 4;
    let payload = &bytes[CACHE_HEADER..];
    let rgba = if &bytes[..8] == CACHE_MAGIC {
        payload.to_vec()
    } else if &bytes[..8] == CACHE_COMPRESSED_MAGIC {
        let mut decoder = ZlibDecoder::new(payload);
        let rgba = read_limited(&mut decoder, expected as u64).ok()?;
        if decoder.total_in() != payload.len() as u64 {
            return None;
        }
        rgba
    } else {
        return None;
    };
    if rgba.len() != expected || cache_digest(width, height, &rgba).as_slice() != &bytes[16..48] {
        return None;
    }
    Some(Thumbnail {
        width,
        height,
        rgba,
    })
}

fn cache_digest(width: u32, height: u32, rgba: &[u8]) -> sha2::digest::Output<Sha256> {
    let mut hash = Sha256::new();
    hash.update(width.to_le_bytes());
    hash.update(height.to_le_bytes());
    hash.update(rgba);
    hash.finalize()
}

fn persist(path: &Path, thumbnail: &Thumbnail) -> io::Result<u64> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no cache directory"))?;
    fs::create_dir_all(parent)?;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(&thumbnail.rgba)?;
    let compressed = encoder.finish()?;
    let (magic, payload) = if compressed.len() < thumbnail.rgba.len() {
        (CACHE_COMPRESSED_MAGIC, compressed.as_slice())
    } else {
        (CACHE_MAGIC, thumbnail.rgba.as_slice())
    };
    AtomicFile::new(path, OverwriteBehavior::AllowOverwrite)
        .write(|file| {
            file.write_all(magic)?;
            file.write_all(&thumbnail.width.to_le_bytes())?;
            file.write_all(&thumbnail.height.to_le_bytes())?;
            file.write_all(&cache_digest(
                thumbnail.width,
                thumbnail.height,
                &thumbnail.rgba,
            ))?;
            file.write_all(payload)?;
            file.sync_all()
        })
        .map_err(io::Error::other)?;
    Ok(CACHE_HEADER as u64 + payload.len() as u64)
}

// Only this exact namespace belongs to the thumbnail cache. Do not follow symlinks.
fn owned_cache_name(name: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let Some(hash) = name
        .strip_prefix("v1-")
        .and_then(|s| s.strip_suffix(".rgba"))
    else {
        return false;
    };
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Default)]
struct CacheBudget {
    directory_modified: Option<SystemTime>,
    bytes: u64,
    writes: usize,
}

impl CacheBudget {
    fn reconcile(&mut self, directory: &Path, budget: u64, protected: Option<&Path>) {
        let bytes = evict(directory, budget, protected);
        self.directory_modified = bytes.and_then(|_| directory_modified(directory));
        self.bytes = bytes.unwrap_or_default();
        self.writes = 0;
    }

    fn write(
        &mut self,
        directory: &Path,
        path: &Path,
        image: &Thumbnail,
        budget: u64,
    ) -> io::Result<()> {
        // Appending a new entry allows accounting for exactly the bytes that persist writes.
        // Overwrites and changes to the directory may have invalidated the previous total.
        let unchanged = self.directory_modified.is_some()
            && self.directory_modified == directory_modified(directory);
        let new_entry =
            fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
        let written = persist(path, image)?;
        self.bytes = self.bytes.saturating_add(written);
        self.writes += 1;

        // Directory mtimes may be coarse and do not track in-place file edits. Recheck
        // periodically as well, and always take a fresh inventory before evicting.
        if !unchanged || !new_entry || self.bytes > budget || self.writes >= CACHE_RESCAN_WRITES {
            self.reconcile(directory, budget, Some(path));
        } else {
            self.directory_modified = directory_modified(directory);
        }
        Ok(())
    }
}

fn directory_modified(directory: &Path) -> Option<SystemTime> {
    fs::metadata(directory).ok()?.modified().ok()
}

fn evict(directory: &Path, budget: u64, protected: Option<&Path>) -> Option<u64> {
    let entries = fs::read_dir(directory).ok()?;
    let mut files = Vec::new();
    let mut total = 0u64;
    let mut complete = true;
    for entry in entries {
        let Ok(entry) = entry else {
            complete = false;
            continue;
        };
        if !owned_cache_name(&entry.file_name()) {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
            complete = false;
            continue;
        };
        if !metadata.file_type().is_file() {
            continue;
        }
        // A valid cache record must contain at least one RGBA pixel and fit the card size.
        // Remove impossible records before accounting: a recent oversized corrupt file must
        // never cause older, valid thumbnails to be evicted.
        if !(CACHE_HEADER as u64 + 4..=MAX_CACHE).contains(&metadata.len()) {
            let _ = fs::remove_file(entry.path());
            continue;
        }
        total = total.saturating_add(metadata.len());
        files.push((metadata.modified().ok(), entry.path(), metadata.len()));
    }
    if total > budget {
        files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        for (_, path, size) in files {
            if total <= budget {
                break;
            }
            if protected == Some(path.as_path()) {
                continue;
            }
            if fs::remove_file(path).is_ok() {
                total = total.saturating_sub(size);
            }
        }
    }
    complete.then_some(total)
}

fn request_target(name: &str, override_base: Option<&str>) -> Result<reqwest::Url, Error> {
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
        return Err(Error::HttpStatus(response.status().as_u16()));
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

#[cfg(test)]
mod dispatch_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::{TcpListener, TcpStream},
        sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        time::Instant,
    };

    fn png() -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(384, 192, image::Rgba([42, 100, 200, 255]));
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn answer(mut stream: TcpStream, body: &[u8], status: &str, extra: &str) {
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
        }
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(body).unwrap();
    }

    fn client() -> reqwest::blocking::Client {
        net::client_builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(1))
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap()
    }

    fn mock_loader(dir: &Path, address: std::net::SocketAddr) -> Loader {
        Loader::start(
            dir.to_owned(),
            client(),
            Some(format!("http://{address}/")),
            Duration::from_secs(5),
        )
        .unwrap()
    }

    fn wait(ticket: &Ticket) -> Outcome {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(result) = ticket.try_result() {
                return result;
            }
            assert!(Instant::now() < deadline, "worker did not finish");
            thread::yield_now();
        }
    }

    fn url(name: &str) -> String {
        format!("{ARTWORK_BASE_URL}{name}")
    }

    #[test]
    fn compressed_cache_round_trips_and_rejects_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let path = cache_path(dir.path(), &url("compressed.png"));
        let image = Thumbnail {
            width: 192,
            height: 192,
            rgba: vec![42; 192 * 192 * 4],
        };
        persist(&path, &image).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!(&bytes[..8], CACHE_COMPRESSED_MAGIC);
        assert!(bytes.len() < image.rgba.len() / 10);
        assert_eq!(read_cache(&path).unwrap(), image);

        let mut corrupt = bytes.clone();
        corrupt[16] ^= 1;
        fs::write(&path, &corrupt).unwrap();
        assert!(read_cache(&path).is_none());

        let mut trailing = bytes.clone();
        trailing.push(0);
        fs::write(&path, &trailing).unwrap();
        assert!(read_cache(&path).is_none());

        let mut oversized = bytes.clone();
        oversized[8..12].copy_from_slice(&1u32.to_le_bytes());
        oversized[12..16].copy_from_slice(&1u32.to_le_bytes());
        fs::write(&path, &oversized).unwrap();
        assert!(read_cache(&path).is_none());

        fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
        assert!(read_cache(&path).is_none());
    }

    #[test]
    fn legacy_and_incompressible_records_remain_readable_and_share_eviction() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = cache_path(dir.path(), &url("legacy.png"));
        let compact = cache_path(dir.path(), &url("compact.png"));
        let raw = Thumbnail {
            width: 1,
            height: 1,
            rgba: vec![12, 34, 56, 255],
        };
        // The zlib header costs more than four pixels, so preserve raw v1 format.
        persist(&legacy, &raw).unwrap();
        assert_eq!(&fs::read(&legacy).unwrap()[..8], CACHE_MAGIC);
        assert_eq!(read_cache(&legacy).unwrap(), raw);
        let image = Thumbnail {
            width: 192,
            height: 192,
            rgba: vec![7; 192 * 192 * 4],
        };
        persist(&compact, &image).unwrap();
        assert_eq!(&fs::read(&compact).unwrap()[..8], CACHE_COMPRESSED_MAGIC);
        File::options()
            .write(true)
            .open(&legacy)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(std::time::SystemTime::UNIX_EPOCH))
            .unwrap();
        evict(dir.path(), fs::metadata(&compact).unwrap().len(), None);
        assert!(!legacy.exists());
        assert_eq!(read_cache(&compact).unwrap(), image);
    }

    #[test]
    fn wake_runs_after_result_is_delivered() {
        let dir = tempfile::tempdir().unwrap();
        let name = url("cached.png");
        let image = Thumbnail {
            width: 1,
            height: 1,
            rgba: vec![42, 100, 200, 255],
        };
        persist(&cache_path(dir.path(), &name), &image).unwrap();
        let (send, receive) = mpsc::channel();
        let loader = Loader::new_with_wake(
            dir.path(),
            Arc::new(move || {
                send.send(()).unwrap();
            }),
        )
        .unwrap();
        let ticket = loader.request(&name).unwrap();
        receive.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(*ticket.try_result().unwrap().unwrap(), image);
    }

    #[test]
    fn accepts_only_single_canonical_artwork_names() {
        assert_eq!(validate_url(&url("Lavos Prime.png")), Ok("Lavos Prime.png"));
        assert!(validate_url(&url(&"a".repeat(256))).is_ok());
        assert!(validate_url(&url("NewLokaAmaryn'sRetreat.png")).is_ok());
        assert!(
            request_target("NewLokaAmaryn'sRetreat.png", None)
                .unwrap()
                .as_str()
                .ends_with("NewLokaAmaryn%27sRetreat.png")
        );
        assert_eq!(
            request_target(" edge name ", None).unwrap().as_str(),
            format!("{ARTWORK_BASE_URL}%20edge%20name%20")
        );
        for invalid in [
            "http://raw.githubusercontent.com/WFCD/warframe-items/master/data/img/a.png".to_owned(),
            "https://raw.githubusercontent.com.evil/WFCD/warframe-items/master/data/img/a.png"
                .to_owned(),
            url(""),
            url(".."),
            url("../a.png"),
            url("a%2fb.png"),
            url("a.png?token=x"),
            url("a.png#fragment"),
            url("a\\b.png"),
            url("a\nb.png"),
            url(&"a".repeat(257)),
        ] {
            assert_eq!(
                validate_url(&invalid),
                Err(Error::InvalidUrl),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn fresh_loader_uses_cache_offline_and_repairs_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            answer(stream, &png(), "200 OK", "");
        });
        let image_url = url("Braton.png");
        let loader = mock_loader(dir.path(), addr);
        let first = wait(&loader.request(&image_url).unwrap()).unwrap();
        assert_eq!((first.width, first.height), (192, 96));
        server.join().unwrap();
        drop(loader);
        assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_err());
        // New pool and a now-closed listener: success proves no network request is needed.
        let offline = mock_loader(dir.path(), addr);
        assert_eq!(wait(&offline.request(&image_url).unwrap()).unwrap(), first);
        drop(offline);
        fs::write(cache_path(dir.path(), &image_url), b"broken").unwrap();
        let mut server = mockito::Server::new();
        let addr = server.socket_address();
        let response = server.mock("GET", "/Braton.png").with_body(png()).create();
        let repaired = mock_loader(dir.path(), addr);
        assert_eq!(wait(&repaired.request(&image_url).unwrap()).unwrap(), first);
        response.assert();
        let cache = cache_path(dir.path(), &image_url);
        let deadline = Instant::now() + Duration::from_secs(5);
        while read_cache(&cache).is_none() {
            assert!(Instant::now() < deadline, "thumbnail persistence timed out");
            thread::yield_now();
        }
        assert_eq!(read_cache(&cache).unwrap(), *first);
    }

    #[test]
    fn coalesces_independent_consumers_and_grid_updates_during_a_stall() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let requests = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&requests);
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            count.fetch_add(1, Ordering::SeqCst);
            started_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(4)).unwrap();
            answer(stream, &png(), "200 OK", "");
            listener.set_nonblocking(true).unwrap();
            let end = Instant::now() + Duration::from_millis(150);
            while Instant::now() < end {
                if let Ok((stream, _)) = listener.accept() {
                    count.fetch_add(1, Ordering::SeqCst);
                    answer(stream, &png(), "200 OK", "");
                }
                thread::yield_now();
            }
        });
        let loader = mock_loader(dir.path(), addr);
        let other = loader.clone();
        let image_url = url("Braton.png");
        let one = loader.request(&image_url).unwrap();
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let two = other.request(&image_url).unwrap();
        // A headless grid consumer processes scroll updates and polls the two cards while the
        // server deliberately never responds. This measures scheduling, not renderer frame rate.
        let start = Instant::now();
        let mut scroll = 0usize;
        for _ in 0..20_001 {
            scroll = (scroll + 17) % 10_000;
            assert!(one.try_result().is_none());
            assert!(two.try_result().is_none());
        }
        assert_ne!(scroll, 0);
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "grid updates blocked on IO"
        );
        release_tx.send(()).unwrap();
        let first = wait(&one).unwrap();
        let second = wait(&two).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        server.join().unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cache_hit_makes_no_request_to_an_online_server() {
        let dir = tempfile::tempdir().unwrap();
        let image_url = url("Cached.png");
        let image = Thumbnail {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 255],
        };
        persist(&cache_path(dir.path(), &image_url), &image).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let loader = mock_loader(dir.path(), addr);
        assert_eq!(*wait(&loader.request(&image_url).unwrap()).unwrap(), image);
        assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
        // A damaged metadata field must be detected even if the pixel length still matches.
        let path = cache_path(dir.path(), &image_url);
        let mut bytes = fs::read(&path).unwrap();
        bytes[12] = 2;
        fs::write(&path, bytes).unwrap();
        assert!(read_cache(&path).is_none());
    }

    #[test]
    fn bounded_queue_and_waiters_report_busy_without_blocking() {
        // No workers: test queue and observer capacity without scheduling races.
        let loader = Loader {
            shared: Arc::new(Shared {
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
                wake: None,
                cache_lock: Arc::new(Mutex::new(CacheBudget::default())),
                cache_init: OnceLock::new(),
                stopped_hook: Mutex::new(None),
                #[cfg(test)]
                before_persist_hook: Mutex::new(None),
            }),
        };
        let name = url("same.png");
        let mut tickets = Vec::new();
        for _ in 0..WAITERS_PER_IMAGE {
            tickets.push(loader.request(&name).unwrap());
        }
        assert!(matches!(loader.request(&name), Err(Error::Busy)));
        drop(tickets.pop());
        tickets.push(loader.request(&name).unwrap());
        for i in 1..QUEUE_CAPACITY {
            tickets.push(loader.request(&url(&format!("{i}.png"))).unwrap());
        }
        assert!(matches!(loader.request(&url("full.png")), Err(Error::Busy)));
        drop(tickets.pop());
        tickets.push(loader.request(&url("full.png")).unwrap());
        assert_eq!(tickets.len(), WAITERS_PER_IMAGE + QUEUE_CAPACITY - 1);
    }

    #[test]
    fn rejects_images_above_the_decoder_dimension_limit() {
        let image =
            image::RgbaImage::from_pixel(MAX_SOURCE_SIDE + 1, 1, image::Rgba([0, 0, 0, 255]));
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut server = mockito::Server::new();
        let addr = server.socket_address();
        let response = server
            .mock("GET", "/huge.png")
            .with_body(bytes.into_inner())
            .create();
        assert_eq!(
            wait(
                &mock_loader(dir.path(), addr)
                    .request(&url("huge.png"))
                    .unwrap()
            ),
            Err(Error::InvalidImage)
        );
        response.assert();
    }

    #[test]
    fn dropping_last_loader_abandons_buffered_requests() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let mut streams = Vec::new();
            for _ in 0..WORKERS {
                let (stream, _) = listener.accept().unwrap();
                streams.push(stream);
                started_tx.send(()).unwrap();
            }
            release_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            for stream in streams {
                let _ = std::panic::catch_unwind(|| answer(stream, &png(), "200 OK", ""));
            }
            listener.set_nonblocking(true).unwrap();
            let deadline = Instant::now() + Duration::from_millis(250);
            while Instant::now() < deadline {
                assert!(
                    matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
                    "a queued fetch started after drop"
                );
                thread::yield_now();
            }
        });
        let loader = mock_loader(dir.path(), addr);
        let mut tickets = Vec::new();
        for i in 0..WORKERS {
            tickets.push(loader.request(&url(&format!("active{i}.png"))).unwrap());
        }
        for _ in 0..WORKERS {
            started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        let mut queued = Vec::new();
        for i in 0..20 {
            queued.push(loader.request(&url(&format!("queued{i}.png"))).unwrap());
        }
        drop(loader);
        release_tx.send(()).unwrap();
        server.join().unwrap();
        for ticket in queued {
            assert_eq!(wait(&ticket), Err(Error::Stopped));
        }
        for ticket in tickets {
            assert!(matches!(wait(&ticket), Ok(_) | Err(Error::Stopped)));
        }
    }

    #[test]
    fn dropping_loader_prevents_a_decoded_image_recreating_cache() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("cache");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            answer(stream, &png(), "200 OK", "");
        });
        let loader = mock_loader(&directory, address);
        let (ready_tx, ready_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        *loader.shared.before_persist_hook.lock().unwrap() = Some((ready_tx, resume_rx));
        let ticket = loader.request(&url("late.png")).unwrap();
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(loader);
        if directory.exists() {
            fs::remove_dir_all(&directory).unwrap();
        }
        resume_tx.send(()).unwrap();
        let _ = wait(&ticket);
        assert!(!directory.exists());
        server.join().unwrap();
    }

    #[test]
    fn reattached_observer_retries_a_cancelled_active_request() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (advance_tx, advance_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut first, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(first.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            first
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n")
                .unwrap();
            started_tx.send(()).unwrap();
            advance_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            // Wake a worker already reading, or harmlessly fail if it has already cancelled.
            let _ = first.write_all(b"x");
            let (second, _) = listener.accept().unwrap();
            answer(second, &png(), "200 OK", "");
        });
        let loader = mock_loader(dir.path(), addr);
        let (cancelled_tx, cancelled_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        *loader.shared.stopped_hook.lock().unwrap() = Some((cancelled_tx, resume_rx));
        let image_url = url("again.png");
        let abandoned = loader.request(&image_url).unwrap();
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(abandoned);
        advance_tx.send(()).unwrap();
        // The actual worker has returned Stopped and is paused before taking the state lock.
        cancelled_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let fresh = loader.request(&image_url).unwrap();
        {
            let state = loader.shared.state.lock().unwrap();
            assert_eq!(state.queued_count(), 0);
            assert_eq!(state.pending[&image_url].stage, Stage::NetworkRunning);
        }
        resume_tx.send(()).unwrap();
        assert!(wait(&fresh).is_ok());
        server.join().unwrap();
    }

    #[test]
    fn slow_progress_cannot_extend_the_total_fetch_budget() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let body = png();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                let chunk_size = body.len().div_ceil(20);
                for chunk in body.chunks(chunk_size) {
                    if stream.write_all(chunk).is_err() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(30));
                }
            }
        });
        let short = Loader::start(
            dir.path().to_owned(),
            client(),
            Some(format!("http://{addr}/")),
            Duration::from_millis(300),
        )
        .unwrap();
        let start = Instant::now();
        assert_eq!(
            wait(&short.request(&url("slow.png")).unwrap()),
            Err(Error::Network)
        );
        assert!(start.elapsed() < Duration::from_secs(5));
        // The identical complete stream must decode with a longer budget; otherwise an invalid
        // payload or a prematurely closed server could make the deadline test pass spuriously.
        let long = Loader::start(
            dir.path().to_owned(),
            client(),
            Some(format!("http://{addr}/")),
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(wait(&long.request(&url("control.png")).unwrap()).is_ok());
        server.join().unwrap();
    }

    #[test]
    fn visible_window_turnover_cancels_stale_work_and_accepts_new_cards() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let mut held = Vec::new();
            for _ in 0..WORKERS {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n",
                    )
                    .unwrap();
                held.push(stream);
                started_tx.send(()).unwrap();
            }
            release_rx.recv_timeout(Duration::from_secs(4)).unwrap();
            for mut stream in held {
                let _ = stream.write_all(b"x");
            }
            for _ in 0..WORKERS {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                assert!(
                    first.starts_with("GET /visible"),
                    "stale request reached server: {first}"
                );
                // Read the remaining request headers before replying.
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let mut stream = stream;
                let body = png();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(&body).unwrap();
            }
        });
        let loader = mock_loader(dir.path(), addr);
        let mut active = Vec::new();
        for i in 0..WORKERS {
            active.push(loader.request(&url(&format!("active{i}.png"))).unwrap());
        }
        for _ in 0..WORKERS {
            started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        let mut queued = Vec::new();
        for i in 0..QUEUE_CAPACITY {
            queued.push(loader.request(&url(&format!("stale{i}.png"))).unwrap());
        }
        assert!(matches!(loader.request(&url("full.png")), Err(Error::Busy)));
        // Cancel the queue while the active tickets still occupy every worker.
        drop(queued);
        drop(active);
        let visible: Vec<_> = (0..WORKERS)
            .map(|i| loader.request(&url(&format!("visible{i}.png"))).unwrap())
            .collect();
        release_tx.send(()).unwrap();
        for ticket in visible {
            assert!(wait(&ticket).is_ok());
        }
        server.join().unwrap();
    }

    #[test]
    fn cache_evicts_oldest_owned_files_and_retains_an_offline_entry() {
        let dir = tempfile::tempdir().unwrap();
        let old = cache_path(dir.path(), &url("old.png"));
        let new = cache_path(dir.path(), &url("new.png"));
        let image = Thumbnail {
            width: 4,
            height: 4,
            rgba: vec![7; 64],
        };
        persist(&old, &image).unwrap();
        File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_times(
                fs::FileTimes::new()
                    .set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1)),
            )
            .unwrap();
        persist(&new, &image).unwrap();
        let unrelated = dir.path().join("other.rgba");
        fs::write(&unrelated, b"untouched").unwrap();
        evict(dir.path(), fs::metadata(&new).unwrap().len(), None);
        assert!(!old.exists());
        assert!(new.exists() && unrelated.exists());
        // A fresh loader also enforces the budget before an offline cache hit.
        let oversized = File::create(&old).unwrap();
        oversized.set_len(CACHE_BUDGET + 1).unwrap();
        let undersized = cache_path(dir.path(), &url("undersized.png"));
        fs::write(&undersized, b"bad").unwrap();
        oversized
            .set_times(fs::FileTimes::new().set_modified(
                std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(4_000_000_000),
            ))
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let loader = mock_loader(dir.path(), addr);
        assert_eq!(
            *wait(&loader.request(&url("new.png")).unwrap()).unwrap(),
            image
        );
        assert!(!old.exists());
        assert!(!undersized.exists());
    }

    #[test]
    fn cache_budget_accounts_for_both_formats_and_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path();
        let raw_path = cache_path(directory, &url("raw.png"));
        let compact_path = cache_path(directory, &url("compact.png"));
        let raw = Thumbnail {
            width: 1,
            height: 1,
            rgba: vec![12, 34, 56, 255],
        };
        let compact = Thumbnail {
            width: 192,
            height: 192,
            rgba: vec![7; 192 * 192 * 4],
        };
        let raw_size = persist(&raw_path, &raw).unwrap();
        let mut cache = CacheBudget::default();
        cache.reconcile(directory, CACHE_BUDGET, None);
        cache
            .write(directory, &compact_path, &compact, CACHE_BUDGET)
            .unwrap();
        let compact_size = fs::metadata(&compact_path).unwrap().len();
        assert_eq!(cache.bytes, raw_size + compact_size);
        assert_eq!(cache.writes, 1);

        // Independent loaders hold the same accounting lock. A same-path overwrite must
        // replace its old contribution and keep the newly written file protected.
        cache
            .write(directory, &compact_path, &raw, 2 * raw_size)
            .unwrap();
        assert_eq!(cache.bytes, 2 * raw_size);
        assert_eq!(read_cache(&raw_path).unwrap(), raw);
        assert_eq!(read_cache(&compact_path).unwrap(), raw);
        cache
            .write(directory, &compact_path, &compact, compact_size)
            .unwrap();
        assert_eq!(cache.bytes, compact_size);
        assert!(!raw_path.exists());
        assert_eq!(read_cache(&compact_path).unwrap(), compact);
    }

    #[test]
    fn cache_budget_rechecks_stale_totals_before_evicting_and_periodically() {
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path();
        let removed = cache_path(directory, &url("removed.png"));
        let changed = cache_path(directory, &url("changed.png"));
        let first = cache_path(directory, &url("first.png"));
        let second = cache_path(directory, &url("second.png"));
        let image = Thumbnail {
            width: 1,
            height: 1,
            rgba: vec![12, 34, 56, 255],
        };
        let size = persist(&removed, &image).unwrap();
        persist(&changed, &image).unwrap();
        let budget = 2 * size;
        let mut cache = CacheBudget::default();
        cache.reconcile(directory, budget, None);

        fs::remove_file(removed).unwrap();
        // Simulate a filesystem where the removal did not advance the directory mtime.
        cache.directory_modified = directory_modified(directory);
        cache.write(directory, &first, &image, budget).unwrap();
        assert!(first.exists() && changed.exists());
        assert_eq!(cache.bytes, 2 * size);

        // An in-place change leaves the parent directory's mtime alone.
        let changed_file = File::options().write(true).open(&changed).unwrap();
        changed_file.set_len(size + 1).unwrap();
        changed_file
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();
        drop(changed_file);
        let budget = 3 * size;
        cache.writes = CACHE_RESCAN_WRITES - 1;
        cache.write(directory, &second, &image, budget).unwrap();
        assert!(!changed.exists());
        assert!(first.exists() && second.exists());
        assert_eq!(cache.bytes, 2 * size);
    }

    #[cfg(unix)]
    #[test]
    fn cache_ignores_symlinks_and_directories_before_opening() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let link = cache_path(dir.path(), &url("link.png"));
        let target = dir.path().join("target");
        fs::write(&target, b"outside").unwrap();
        symlink(&target, &link).unwrap();
        let subdir = cache_path(dir.path(), &url("dir.png"));
        fs::create_dir(&subdir).unwrap();
        assert!(read_cache(&link).is_none());
        assert!(read_cache(&subdir).is_none());
        evict(dir.path(), 0, None);
        assert!(fs::symlink_metadata(&link).is_ok() && subdir.is_dir());
        assert_eq!(fs::read(target).unwrap(), b"outside");
    }

    #[test]
    fn headless_slint_grid_scrolls_and_renders_while_fetch_is_stalled() {
        use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
        use slint::ComponentHandle;
        slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        })))
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            started_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(20)).unwrap();
            answer(stream, &png(), "200 OK", "");
        });
        let loader = mock_loader(dir.path(), addr);
        let ticket = loader.request(&url("grid.png")).unwrap();
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let grid = thumbnail_grid_harness::ThumbnailGridHarness::new().unwrap();
        grid.show().unwrap();
        let started = Instant::now();
        let mut snapshots = Vec::new();
        let mut frame_times = Vec::new();
        for frame in 0..32 {
            let frame_start = Instant::now();
            grid.set_scroll((frame * 10) as f32);
            assert!(ticket.try_result().is_none());
            let rendered = grid.window().take_snapshot().unwrap();
            snapshots.push(rendered.as_slice()[0]);
            frame_times.push(frame_start.elapsed());
        }
        frame_times.sort();
        let elapsed = started.elapsed();
        assert!(
            snapshots.iter().any(|pixel| *pixel != snapshots[0]),
            "scroll changed rendered pixels"
        );
        println!(
            "32 software-rendered grid updates while fetch stalled: total {elapsed:?}, p95 {:?}, max {:?}",
            frame_times[30], frame_times[31]
        );
        release_tx.send(()).unwrap();
        let image = wait(&ticket).unwrap();
        let pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
            &image.rgba,
            image.width,
            image.height,
        );
        grid.set_artwork(slint::Image::from_rgba8(pixels));
        grid.set_scroll(0.0);
        let rendered = grid.window().take_snapshot().unwrap();
        let pixel = rendered.as_slice()[(12 * rendered.width() + 12) as usize];
        assert_eq!([pixel.r, pixel.g, pixel.b], [42, 100, 200]);
        server.join().unwrap();
    }

    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../net/tests/support/observed_redirects.rs"
    ));
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../net/tests/support/accept_loopback.rs"
    ));

    #[test]
    fn rejects_redirects_and_oversized_or_invalid_images() {
        for (status, extra, body, expected) in [
            ("302 Found", "", Vec::new(), Error::HttpStatus(302)),
            (
                "200 OK",
                "",
                vec![0; MAX_BODY as usize + 1],
                Error::TooLarge,
            ),
            ("200 OK", "", b"not an image".to_vec(), Error::InvalidImage),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let (finished, done) = mpsc::channel();
            let server = thread::spawn(move || {
                let stream = accept_loopback(&listener);
                if status == "302 Found" {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut headers = String::new();
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).unwrap();
                        if line == "\r\n" || line.is_empty() {
                            break;
                        }
                        headers.push_str(&line);
                    }
                    assert!(headers.to_ascii_lowercase().contains(&format!(
                        "user-agent: {}\r\n",
                        net::USER_AGENT.to_ascii_lowercase()
                    )));
                    drop(reader);
                    let mut stream = stream;
                    write!(stream, "HTTP/1.1 302 Found\r\nLocation: http://{addr}/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                    drop(stream);
                    observed_redirects(listener, done)
                } else {
                    // A size cap can make the client close before the body is written.
                    let _ = std::panic::catch_unwind(|| answer(stream, &body, status, extra));
                    0
                }
            });
            assert_eq!(
                wait(
                    &mock_loader(dir.path(), addr)
                        .request(&url("x.png"))
                        .unwrap()
                ),
                Err(expected)
            );
            let _ = finished.send(());
            assert_eq!(
                server.join().unwrap(),
                0,
                "the thumbnail client followed a redirect"
            );
        }
    }
}
