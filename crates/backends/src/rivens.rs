//! Fetch and cache DE's public export and community sheet. Every sheet tab must succeed; cached
//! validated data remains available on failure. Requests and decoded bodies are size/time bounded,
//! redirects are restricted, and cancellation abandons requests bounded by their timeout. Sources
//! are cached locally, not vendored.

use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use atomicwrites::{AtomicFile, OverwriteBehavior};
use reqwest::redirect::Policy;
use riven::export::{UPGRADES_EXPORT, WEAPONS_EXPORT};
use riven::{RivenExport, Sheet, SheetTab, manifest_name};
use serde::{Deserialize, Serialize};

use runtime::CancelToken;
use runtime::rivens::{RivenData, Stamped};
use runtime::{BackendError, BackendIssue};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(20);
/// How often a waiting worker looks at its cancel token.
const CANCEL_CHECK: Duration = Duration::from_millis(100);

/// The compressed index is about 500 bytes; its text is under 1 KiB.
pub const INDEX_MAX_COMPRESSED: usize = 64 * 1024;
pub const INDEX_MAX_DECODED: usize = 256 * 1024;
/// `ExportUpgrades_en.json` is about 3 MB and `ExportWeapons_en.json` about 0.6 MB.
pub const UPGRADES_MAX_BYTES: usize = 24 * 1024 * 1024;
pub const WEAPONS_MAX_BYTES: usize = 8 * 1024 * 1024;
/// A sheet tab is under 20 KB.
pub const SHEET_TAB_MAX_BYTES: usize = 1024 * 1024;
/// The largest cache file read back.
const CACHE_MAX_BYTES: u64 = 16 * 1024 * 1024;
const CACHE_VERSION: u32 = 1;

/// Where the data comes from. The default is the real servers; tests point it at a loopback one.
#[derive(Clone, Debug)]
pub struct Endpoints {
    /// The LZMA-compressed export index.
    pub index: String,
    /// What a manifest name is appended to; ends with `/`.
    pub manifest: String,
    /// The CSV export of each sheet tab.
    pub sheet: Vec<(SheetTab, String)>,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            index: "https://origin.warframe.com/PublicExport/index_en.txt.lzma".to_owned(),
            manifest: "https://content.warframe.com/PublicExport/Manifest/".to_owned(),
            sheet: SheetTab::ALL
                .into_iter()
                .map(|tab| (tab, tab.csv_url()))
                .collect(),
        }
    }
}

#[derive(Debug)]
pub(crate) enum FetchError {
    Cancelled,
    Unreachable,
    Status(u16),
    TooLarge(usize),
    Malformed(&'static str),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("riven data fetch failed")
    }
}
impl std::error::Error for FetchError {}

impl FetchError {
    pub(crate) fn into_backend(self) -> BackendError {
        let message = match &self {
            Self::Cancelled => return BackendError::Cancelled,
            Self::Unreachable => "the server could not be reached".to_owned(),
            Self::Status(code) => format!("the server answered HTTP {code}"),
            Self::TooLarge(limit) => format!("the response is larger than {limit} bytes"),
            Self::Malformed(what) => format!("{what} is not as expected"),
        };
        BackendError::Unavailable(BackendIssue::with_source(message, self))
    }
}

/// Follows the sheet export's hop to Google's content host and nothing else.
fn redirect_policy() -> Policy {
    Policy::custom(|attempt| {
        let google = attempt.url().scheme() == "https"
            && attempt.url().host_str().is_some_and(|host| {
                host == "google.com"
                    || host.ends_with(".google.com")
                    || host.ends_with(".googleusercontent.com")
            });
        if attempt.previous().len() < 3 && google {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

#[derive(Clone)]
pub(crate) struct Http {
    client: reqwest::blocking::Client,
}

impl Http {
    pub(crate) fn new() -> Option<Self> {
        net::client_builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TOTAL_TIMEOUT)
            .redirect(redirect_policy())
            .build()
            .ok()
            .map(|client| Self { client })
    }

    /// Public exports use a fixed origin and do not follow redirects.
    pub(crate) fn export_only() -> Option<Self> {
        Self::export_only_with_timeout(TOTAL_TIMEOUT)
    }

    pub(crate) fn export_only_with_timeout(timeout: Duration) -> Option<Self> {
        net::client_builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(timeout)
            .redirect(Policy::none())
            .build()
            .ok()
            .map(|client| Self { client })
    }

    /// One GET on a helper thread the worker abandons when cancelled; the helper ends with the
    /// request's own timeout and touches no shared state.
    pub(crate) fn get(
        &self,
        url: &str,
        limit: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>, FetchError> {
        self.get_with_modified(url, limit, cancel)
            .map(|(body, _)| body)
    }

    pub(crate) fn get_with_modified(
        &self,
        url: &str,
        limit: usize,
        cancel: &CancelToken,
    ) -> Result<(Vec<u8>, Option<u64>), FetchError> {
        let (send, receive) = mpsc::channel();
        let client = self.client.clone();
        let url = url.to_owned();
        thread::Builder::new()
            .name("voidview-riven-fetch".into())
            .spawn(move || {
                let _ = send.send(get_bounded(&client, &url, limit));
            })
            .map_err(|_| FetchError::Unreachable)?;
        loop {
            match receive.recv_timeout(CANCEL_CHECK) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout) if cancel.is_cancelled() => {
                    return Err(FetchError::Cancelled);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(FetchError::Unreachable),
            }
        }
    }
}

fn get_bounded(
    client: &reqwest::blocking::Client,
    url: &str,
    limit: usize,
) -> Result<(Vec<u8>, Option<u64>), FetchError> {
    let response = client
        .get(url)
        .send()
        .map_err(|_| FetchError::Unreachable)?;
    let status = response.status();
    if !status.is_success() {
        return Err(FetchError::Status(status.as_u16()));
    }
    let modified = response
        .headers()
        .get(reqwest::header::LAST_MODIFIED)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| httpdate::parse_http_date(value).ok())
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs());
    let mut body = Vec::new();
    response
        .take(limit as u64 + 1)
        .read_to_end(&mut body)
        .map_err(|_| FetchError::Unreachable)?;
    if body.len() > limit {
        return Err(FetchError::TooLarge(limit));
    }
    Ok((body, modified))
}

/// A writer that refuses to hold more than `limit` bytes, so a hostile LZMA stream cannot grow
/// without bound.
struct Capped {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for Capped {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.bytes.len() + buf.len() > self.limit {
            return Err(io::Error::other("decoded size over the cap"));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Decodes an LZMA "alone" stream, refusing to produce more than `limit` bytes.
pub fn decode_lzma(compressed: &[u8], limit: usize) -> Result<Vec<u8>, io::Error> {
    let mut out = Capped {
        bytes: Vec::new(),
        limit,
    };
    // The decoder retains a dictionary until it can flush to the capped writer. Limit that
    // buffer too, regardless of the dictionary size advertised by the input header.
    let options = lzma_rs::decompress::Options {
        memlimit: Some(limit),
        ..Default::default()
    };
    lzma_rs::lzma_decompress_with_options(&mut io::BufReader::new(compressed), &mut out, &options)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    Ok(out.bytes)
}

#[derive(Serialize, Deserialize)]
struct ExportFile {
    version: u32,
    fetched_unix: u64,
    #[serde(default)]
    export_modified_unix: [Option<u64>; 2],
    export: RivenExport,
}

#[derive(Serialize, Deserialize)]
struct SheetFile {
    version: u32,
    fetched_unix: u64,
    tabs: Vec<(SheetTab, String)>,
}

pub struct LiveRivenData {
    directory: PathBuf,
    endpoints: Endpoints,
    /// `None` is an offline backend (or a client that could not be built): every fetch is
    /// unavailable and only the cache is read.
    http: Option<Http>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl LiveRivenData {
    /// Serves the real servers, caching under `directory`.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self::with_http(directory.into(), Http::new())
    }

    fn with_http(directory: PathBuf, http: Option<Http>) -> Self {
        Self {
            directory,
            endpoints: Endpoints::default(),
            http,
            clock: Arc::new(|| platform::unix_now().unwrap_or(0)),
        }
    }

    /// Only the cache: no fetch ever leaves the process. For a run that must stay offline.
    pub fn offline(directory: impl Into<PathBuf>) -> Self {
        Self::with_http(directory.into(), None)
    }

    /// The same cache over other servers; for tests, which only talk to loopback.
    #[must_use]
    pub fn with_endpoints(mut self, endpoints: Endpoints) -> Self {
        self.endpoints = endpoints;
        self
    }

    /// Overrides the clock used for attempt and completion timestamps.
    #[must_use]
    pub fn with_clock(mut self, clock: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    fn http(&self) -> Result<&Http, BackendError> {
        self.http
            .as_ref()
            .ok_or_else(|| BackendError::Unavailable("this run is offline".into()))
    }

    fn export_path(&self) -> PathBuf {
        self.directory.join("export.json")
    }

    fn sheet_path(&self) -> PathBuf {
        self.directory.join("sheet.json")
    }

    fn read<T: for<'de> Deserialize<'de>>(&self, path: PathBuf) -> Option<T> {
        let file = crate::regular_file::open(&path)?;
        if file.metadata().ok()?.len() > CACHE_MAX_BYTES {
            return None;
        }
        serde_json::from_reader(io::BufReader::new(file.take(CACHE_MAX_BYTES))).ok()
    }

    /// A failed save costs the next start a refetch, not this run its data.
    fn save(&self, path: PathBuf, bytes: &[u8]) {
        let saved = fs::create_dir_all(&self.directory).is_ok()
            && AtomicFile::new(path, OverwriteBehavior::AllowOverwrite)
                .write(|file| file.write_all(bytes).and_then(|()| file.sync_all()))
                .is_ok();
        if !saved {
            tracing::warn!("the riven data cache could not be written");
        }
    }

    fn check(cancel: &CancelToken) -> Result<(), FetchError> {
        if cancel.is_cancelled() {
            Err(FetchError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn download_export(
        &self,
        cancel: &CancelToken,
    ) -> Result<(RivenExport, [Option<u64>; 2]), FetchError> {
        let http = self.http().map_err(|_| FetchError::Unreachable)?;
        let compressed = http.get(&self.endpoints.index, INDEX_MAX_COMPRESSED, cancel)?;
        let index = decode_lzma(&compressed, INDEX_MAX_DECODED)
            .map_err(|_| FetchError::Malformed("the export index"))?;
        let index = String::from_utf8_lossy(&index);
        let fetch = |name: &str, limit: usize| {
            let manifest =
                manifest_name(&index, name).ok_or(FetchError::Malformed("the export index"))?;
            Self::check(cancel)?;
            http.get_with_modified(
                &format!("{}{manifest}", self.endpoints.manifest),
                limit,
                cancel,
            )
        };
        let (upgrades, upgrades_modified) = fetch(UPGRADES_EXPORT, UPGRADES_MAX_BYTES)?;
        let (weapons, weapons_modified) = fetch(WEAPONS_EXPORT, WEAPONS_MAX_BYTES)?;
        let export = RivenExport::parse(&upgrades, &weapons)
            .map_err(|_| FetchError::Malformed("the riven export"))?;
        if export.is_usable() {
            Ok((export, [upgrades_modified, weapons_modified]))
        } else {
            Err(FetchError::Malformed("the riven export"))
        }
    }

    fn download_sheet(&self, cancel: &CancelToken) -> Result<Vec<(SheetTab, String)>, FetchError> {
        let http = self.http().map_err(|_| FetchError::Unreachable)?;
        let mut tabs = Vec::new();
        for (tab, url) in &self.endpoints.sheet {
            Self::check(cancel)?;
            let bytes = http.get(url, SHEET_TAB_MAX_BYTES, cancel)?;
            let csv = String::from_utf8_lossy(&bytes).into_owned();
            // A tab that is a login page or an error page must not pass for an empty tab: its
            // weapons would read as missing from the sheet for a week.
            if parse_sheet(&[(*tab, csv.clone())]).is_none() {
                return Err(FetchError::Malformed("the good-roll sheet"));
            }
            tabs.push((*tab, csv));
        }
        Ok(tabs)
    }
}

fn parse_sheet(tabs: &[(SheetTab, String)]) -> Option<Sheet> {
    Sheet::parse(tabs.iter().map(|(tab, csv)| (*tab, csv.as_str()))).ok()
}

fn riven_attempt_name(source: runtime::rivens::Source) -> &'static str {
    match source {
        runtime::rivens::Source::Export => "export",
        runtime::rivens::Source::Sheet => "sheet",
    }
}

impl RivenData for LiveRivenData {
    fn now_unix(&self) -> u64 {
        (self.clock)()
    }

    fn network_available(&self) -> bool {
        self.http.is_some()
    }

    fn cached_attempt(
        &self,
        source: runtime::rivens::Source,
    ) -> Option<runtime::collection::DatasetAttempt> {
        crate::dataset_freshness::load(&self.directory, riven_attempt_name(source))
    }

    fn save_attempt(
        &self,
        source: runtime::rivens::Source,
        attempt: runtime::collection::DatasetAttempt,
    ) {
        crate::dataset_freshness::save(&self.directory, riven_attempt_name(source), attempt);
    }

    fn cached_export(&self) -> Option<Stamped<RivenExport>> {
        let file: ExportFile = self.read(self.export_path())?;
        (file.version == CACHE_VERSION && file.export.is_usable()).then(|| Stamped {
            data: Arc::new(file.export),
            fetched_unix: file.fetched_unix,
            export_modified_unix: file.export_modified_unix,
        })
    }

    fn cached_sheet(&self) -> Option<Stamped<Sheet>> {
        let file: SheetFile = self.read(self.sheet_path())?;
        if file.version != CACHE_VERSION {
            return None;
        }
        Some(Stamped {
            data: Arc::new(parse_sheet(&file.tabs)?),
            fetched_unix: file.fetched_unix,
            export_modified_unix: [None; 2],
        })
    }

    fn fetch_export(
        &self,
        _now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<Stamped<RivenExport>, BackendError> {
        Self::check(cancel).map_err(FetchError::into_backend)?;
        self.http()?;
        let (export, export_modified_unix) = self
            .download_export(cancel)
            .map_err(FetchError::into_backend)?;
        Self::check(cancel).map_err(FetchError::into_backend)?;
        let now_unix = self.now_unix();
        let file = ExportFile {
            version: CACHE_VERSION,
            fetched_unix: now_unix,
            export_modified_unix,
            export,
        };
        if let Ok(bytes) = serde_json::to_vec(&file) {
            self.save(self.export_path(), &bytes);
        }
        Ok(Stamped {
            data: Arc::new(file.export),
            fetched_unix: now_unix,
            export_modified_unix,
        })
    }

    fn fetch_sheet(
        &self,
        _now_unix: u64,
        cancel: &CancelToken,
    ) -> Result<Stamped<Sheet>, BackendError> {
        Self::check(cancel).map_err(FetchError::into_backend)?;
        self.http()?;
        let tabs = self
            .download_sheet(cancel)
            .map_err(FetchError::into_backend)?;
        let sheet = parse_sheet(&tabs)
            .ok_or_else(|| FetchError::Malformed("the good-roll sheet").into_backend())?;
        Self::check(cancel).map_err(FetchError::into_backend)?;
        let now_unix = self.now_unix();
        let file = SheetFile {
            version: CACHE_VERSION,
            fetched_unix: now_unix,
            tabs,
        };
        if let Ok(bytes) = serde_json::to_vec(&file) {
            self.save(self.sheet_path(), &bytes);
        }
        Ok(Stamped {
            data: Arc::new(sheet),
            fetched_unix: now_unix,
            export_modified_unix: [None; 2],
        })
    }
}
