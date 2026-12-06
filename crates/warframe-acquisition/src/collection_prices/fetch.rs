use std::fs;
#[cfg(feature = "live")]
use std::io::Read;
use std::io::Write;
use std::path::PathBuf;
#[cfg(feature = "live")]
use std::time::Duration;

use atomicwrites::{AtomicFile, OverwriteBehavior};
#[cfg(feature = "live")]
use reqwest::blocking::Client;

use super::parse::{CACHE_SCHEMA, PriceDumpError, PriceTable};

pub const RELICS_RUN_HISTORY_URL: &str = "https://relics.run/history/";
pub const MAX_DUMP_BYTES: usize = 32 * 1024 * 1024;
pub const DUMP_LOOKBACK_DAYS: u64 = 5;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PriceFetch {
    /// No dump was published for that date. Expected, and the reason the walk-back exists.
    Missing,
    Unavailable,
    TooLarge,
}

pub trait CollectionPriceSource {
    fn fetch(&self, date: &str) -> Result<Vec<u8>, PriceFetch>;
}

/// The civil date at a unix time, as `YYYY-MM-DD`.
pub fn civil_date(unix_seconds: u64) -> String {
    let Ok(seconds) = i64::try_from(unix_seconds) else {
        return "invalid-time".into();
    };
    let Ok(date) = time::OffsetDateTime::from_unix_timestamp(seconds) else {
        return "invalid-time".into();
    };
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

/// Today's or yesterday's dump is as fresh as this lagging feed can publish.
pub fn dump_is_current(dump_date: &str, now_unix: u64) -> bool {
    [0, 86_400]
        .iter()
        .any(|back| civil_date(now_unix.saturating_sub(*back)) == dump_date)
}

/// The newest dump on offer, starting at today and walking back.
pub fn latest_dump(
    source: &dyn CollectionPriceSource,
    now_unix: u64,
) -> Result<PriceTable, PriceDumpError> {
    for day in 0..=DUMP_LOOKBACK_DAYS {
        let date = civil_date(now_unix.saturating_sub(day * 86_400));
        let Ok(bytes) = source.fetch(&date) else {
            continue;
        };
        let Ok(table) = PriceTable::from_dump_json(&bytes, &date) else {
            continue;
        };
        // A dump that parses to nothing is a bad dump, not an account where nothing has value.
        if !table.is_empty() {
            return Ok(table);
        }
    }
    Err(PriceDumpError::Malformed)
}

#[cfg(feature = "live")]
pub struct RelicsRunHttp {
    client: Client,
}

#[cfg(feature = "live")]
impl RelicsRunHttp {
    pub fn new() -> Option<Self> {
        net::client_builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(60))
            .build()
            .ok()
            .map(|client| Self { client })
    }
}

#[cfg(feature = "live")]
impl CollectionPriceSource for RelicsRunHttp {
    fn fetch(&self, date: &str) -> Result<Vec<u8>, PriceFetch> {
        let url = format!("{RELICS_RUN_HISTORY_URL}price_history_{date}.json");
        self.fetch_url(&url)
    }
}

#[cfg(feature = "live")]
impl RelicsRunHttp {
    fn fetch_url(&self, url: &str) -> Result<Vec<u8>, PriceFetch> {
        let response = self
            .client
            .get(url)
            .send()
            .map_err(|_| PriceFetch::Unavailable)?;
        if response.status().is_redirection() {
            return Err(PriceFetch::Unavailable);
        }
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(PriceFetch::Missing);
        }
        let response = response
            .error_for_status()
            .map_err(|_| PriceFetch::Unavailable)?;
        let mut body = Vec::new();
        response
            .take((MAX_DUMP_BYTES + 1) as u64)
            .read_to_end(&mut body)
            .map_err(|_| PriceFetch::Unavailable)?;
        if body.len() > MAX_DUMP_BYTES {
            return Err(PriceFetch::TooLarge);
        }
        Ok(body)
    }
}

/// Load the parsed table for offline startup.
pub struct CollectionPriceCache {
    directory: PathBuf,
}

impl CollectionPriceCache {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    fn path(&self) -> PathBuf {
        self.directory.join("collection-prices.json")
    }

    /// Reject tables produced by an obsolete parser schema.
    pub fn load_cached(&self) -> Option<PriceTable> {
        let bytes = fs::read(self.path()).ok()?;
        let table: PriceTable = serde_json::from_slice(&bytes).ok()?;
        ((3..=CACHE_SCHEMA).contains(&table.schema) && !table.is_empty()).then_some(table)
    }

    /// Store a parsed table. Adoption and storage must use the current table under the runtime lock.
    pub fn store_table(&self, table: &PriceTable) -> Result<(), PriceDumpError> {
        self.store(table)
    }

    fn store(&self, table: &PriceTable) -> Result<(), PriceDumpError> {
        fs::create_dir_all(&self.directory).map_err(|_| PriceDumpError::CacheWrite)?;
        let bytes = serde_json::to_vec(table).map_err(|_| PriceDumpError::CacheWrite)?;
        AtomicFile::new(self.path(), OverwriteBehavior::AllowOverwrite)
            .write(|file| file.write_all(&bytes).and_then(|_| file.sync_all()))
            .map_err(|_| PriceDumpError::CacheWrite)
    }
}

#[cfg(test)]
mod http_tests {
    #[test]
    #[cfg(feature = "live")]
    fn price_dump_client_sends_identity_and_refuses_redirects() {
        let dump = super::RelicsRunHttp {
            client: net::client_builder().no_proxy().build().unwrap(),
        };
        assert_eq!(
            crate::test_http::assert_defaults(|url| dump.fetch_url(url)),
            Err(super::PriceFetch::Unavailable)
        );
    }
}
