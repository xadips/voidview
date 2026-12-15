//! Estimated closed-order turnover from seven complete UTC daily dumps.
use super::{CollectionPriceSource, MAX_DUMP_BYTES, PriceDumpError, civil_date};
use atomicwrites::{AtomicFile, OverwriteBehavior};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{Read, Write},
    path::PathBuf,
};

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct TurnoverKey {
    pub item_id: String,
    pub mod_rank: Option<u32>,
    pub subtype: Option<String>,
    pub amber_stars: Option<u32>,
    pub cyan_stars: Option<u32>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TurnoverEntry {
    pub key: TurnoverKey,
    pub name: String,
    pub volume: u64,
    pub value: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TurnoverDay {
    pub date: String,
    pub entries: Vec<TurnoverEntry>,
}
#[derive(Deserialize)]
struct Record {
    order_type: String,
    datetime: String,
    item_id: String,
    volume: u64,
    wa_price: f64,
    mod_rank: Option<u32>,
    subtype: Option<String>,
    amber_stars: Option<u32>,
    cyan_stars: Option<u32>,
}
impl TurnoverDay {
    pub fn parse(bytes: &[u8], date: &str) -> Result<Self, PriceDumpError> {
        if bytes.len() > MAX_DUMP_BYTES {
            return Err(PriceDumpError::Malformed);
        }
        let raw: HashMap<String, Vec<serde_json::Value>> =
            serde_json::from_slice(bytes).map_err(|_| PriceDumpError::Malformed)?;
        let mut entries: HashMap<TurnoverKey, TurnoverEntry> = HashMap::new();
        let mut verified = false;
        for (name, records) in raw {
            for raw in records {
                // Ignore records that cannot establish both the requested UTC day and order type.
                let Ok(r) = serde_json::from_value::<Record>(raw) else {
                    continue;
                };
                if r.datetime != format!("{date}T00:00:00.000+00:00") {
                    continue;
                }
                verified = true;
                if r.order_type != "closed"
                    || r.item_id.is_empty()
                    || r.volume == 0
                    || !r.wa_price.is_finite()
                    || !(0.0..=1_000_000.0).contains(&r.wa_price)
                {
                    continue;
                }
                let key = TurnoverKey {
                    item_id: r.item_id,
                    mod_rank: r.mod_rank,
                    subtype: r.subtype,
                    amber_stars: r.amber_stars,
                    cyan_stars: r.cyan_stars,
                };
                entries.entry(key.clone()).or_insert_with(|| TurnoverEntry {
                    key,
                    name: name.clone(),
                    volume: r.volume,
                    value: r.wa_price * r.volume as f64,
                });
            }
        }
        if !verified || entries.is_empty() {
            return Err(PriceDumpError::Malformed);
        }
        Ok(Self {
            date: date.into(),
            entries: entries.into_values().collect(),
        })
    }
}
#[derive(Clone, Debug)]
pub struct TurnoverRanking {
    pub key: TurnoverKey,
    pub name: String,
    pub volume: u64,
    pub value: f64,
    pub observed_days: usize,
}
#[derive(Clone, Debug)]
pub struct TurnoverSnapshot {
    pub dates: Vec<String>,
    pub missing: Vec<String>,
    pub rankings: Vec<TurnoverRanking>,
}
impl TurnoverSnapshot {
    pub fn from_days(now: u64, days: Vec<TurnoverDay>) -> Self {
        let dates: Vec<_> = (1..=7)
            .rev()
            .map(|d| civil_date(now.saturating_sub(d * 86_400)))
            .collect();
        let mut by_date = BTreeMap::new();
        for day in days {
            if dates.contains(&day.date) {
                by_date.insert(day.date.clone(), day);
            }
        }
        let missing = dates
            .iter()
            .filter(|d| !by_date.contains_key(*d))
            .cloned()
            .collect();
        let mut ranks: HashMap<TurnoverKey, TurnoverRanking> = HashMap::new();
        for day in by_date.values() {
            for entry in &day.entries {
                let rank = ranks
                    .entry(entry.key.clone())
                    .or_insert_with(|| TurnoverRanking {
                        key: entry.key.clone(),
                        name: entry.name.clone(),
                        volume: 0,
                        value: 0.0,
                        observed_days: 0,
                    });
                rank.volume = rank.volume.saturating_add(entry.volume);
                rank.value += entry.value;
                rank.observed_days += 1;
            }
        }
        let mut rankings: Vec<_> = ranks.into_values().collect();
        rankings.sort_by(|a, b| {
            b.value
                .total_cmp(&a.value)
                .then_with(|| a.name.cmp(&b.name))
        });
        Self {
            dates,
            missing,
            rankings,
        }
    }
}
/// One bounded compact file per day; only the rolling seven days are retained.
pub struct TurnoverCache {
    directory: PathBuf,
}
impl TurnoverCache {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }
    fn read_day(&self, date: &str) -> Option<TurnoverDay> {
        let file = fs::File::open(self.directory.join(format!("{date}.json"))).ok()?;
        let mut bytes = Vec::new();
        file.take(MAX_DUMP_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > MAX_DUMP_BYTES {
            return None;
        }
        let day: TurnoverDay = serde_json::from_slice(&bytes).ok()?;
        let mut keys = std::collections::HashSet::new();
        (day.date == date
            && !day.entries.is_empty()
            && day.entries.iter().all(|e| {
                !e.key.item_id.is_empty()
                    && e.volume > 0
                    && e.value.is_finite()
                    && e.value >= 0.0
                    && keys.insert(&e.key)
            }))
        .then_some(day)
    }
    pub fn load(&self, now: u64) -> TurnoverSnapshot {
        let days = (1..=7)
            .filter_map(|d| self.read_day(&civil_date(now.saturating_sub(d * 86_400))))
            .collect();
        TurnoverSnapshot::from_days(now, days)
    }
    pub fn refresh(&self, source: &dyn CollectionPriceSource, now: u64) -> TurnoverSnapshot {
        let _ = fs::create_dir_all(&self.directory);
        let mut days = Vec::new();
        for d in 1..=7 {
            let date = civil_date(now.saturating_sub(d * 86_400));
            let cached = self.read_day(&date);
            if let Ok(bytes) = source.fetch(&date)
                && let Ok(day) = TurnoverDay::parse(&bytes, &date)
            {
                if let Ok(bytes) = serde_json::to_vec(&day) {
                    let _ = AtomicFile::new(
                        self.directory.join(format!("{date}.json")),
                        OverwriteBehavior::AllowOverwrite,
                    )
                    .write(|f| f.write_all(&bytes));
                }
                days.push(day);
            } else if let Some(day) = cached {
                days.push(day);
            }
        }
        if let Ok(files) = fs::read_dir(&self.directory) {
            let keep: Vec<_> = (1..=7)
                .map(|d| format!("{}.json", civil_date(now.saturating_sub(d * 86_400))))
                .collect();
            for f in files.flatten() {
                let n = f.file_name().to_string_lossy().into_owned();
                let date = n.strip_suffix(".json").unwrap_or("");
                let valid = date.len() == 10
                    && date.bytes().enumerate().all(|(i, b)| {
                        if i == 4 || i == 7 {
                            b == b'-'
                        } else {
                            b.is_ascii_digit()
                        }
                    });
                if valid && !keep.contains(&n) {
                    let _ = fs::remove_file(f.path());
                }
            }
        }
        TurnoverSnapshot::from_days(now, days)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closed_exact_variants_and_missing_days() {
        let json=br#"{"Mod":[{"datetime":"2026-12-14T00:00:00.000+00:00","order_type":"closed","item_id":"a","mod_rank":0,"volume":2,"wa_price":3.0},{"datetime":"2026-12-14T00:00:00.000+00:00","order_type":"closed","item_id":"a","mod_rank":1,"volume":3,"wa_price":4.0},{"datetime":"2026-12-14T00:00:00.000+00:00","order_type":"sell","item_id":"a","volume":99,"wa_price":99.0}]}"#;
        let day = TurnoverDay::parse(json, "2026-12-14").unwrap();
        assert_eq!(day.entries.len(), 2);
        let s = TurnoverSnapshot::from_days(1797292800, vec![day]);
        assert_eq!(s.missing.len(), 6);
        assert_eq!(s.rankings[0].value, 12.0);
    }
    #[test]
    fn corrupt_cache_is_replaced_and_failed_writes_still_return_data() {
        struct Source;
        impl CollectionPriceSource for Source {
            fn fetch(&self, date: &str) -> Result<Vec<u8>, super::super::PriceFetch> {
                if date != "2026-12-14" {
                    return Err(super::super::PriceFetch::Missing);
                }
                Ok(format!(r#"{{"Item":[{{"datetime":"{date}T00:00:00.000+00:00","order_type":"closed","item_id":"a","volume":2,"wa_price":3.0}}]}}"#).into_bytes())
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let cache = TurnoverCache::new(temp.path());
        fs::write(temp.path().join("2026-12-14.json"), b"corrupt").unwrap();
        fs::write(temp.path().join("unrelated.json"), b"keep").unwrap();
        let result = cache.refresh(&Source, 1797292800);
        assert_eq!(result.rankings[0].value, 6.0);
        assert_eq!(cache.load(1797292800).rankings.len(), 1);
        assert!(temp.path().join("unrelated.json").exists());
        let blocked = temp.path().join("file");
        fs::write(&blocked, b"x").unwrap();
        assert_eq!(
            TurnoverCache::new(blocked)
                .refresh(&Source, 1797292800)
                .rankings
                .len(),
            1
        );
    }
}
