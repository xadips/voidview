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
const MAX_ENTRIES: usize = 25_000;
// Bound the number of containers, fields and elements allocated by serde_json,
// including rows that will later be discarded. Leave room for full-size dumps
// with many fields per entry; punctuation inside strings does not count.
const MAX_JSON_TOKENS: usize = 1_000_000;
const MAX_NAME: usize = 256;
const MAX_IDENTITY: usize = 128;

fn within_json_budget(bytes: &[u8]) -> bool {
    let mut in_string = false;
    let mut escaped = false;
    let mut tokens = 0;
    for &byte in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else if byte == b'"' {
            in_string = true;
        } else if matches!(byte, b'{' | b'}' | b'[' | b']' | b':' | b',') {
            tokens += 1;
            if tokens > MAX_JSON_TOKENS {
                return false;
            }
        }
    }
    true
}

fn valid_identity(name: &str, key: &TurnoverKey) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && !key.item_id.is_empty()
        && key.item_id.len() <= MAX_IDENTITY
        && key.subtype.as_ref().is_none_or(|s| s.len() <= MAX_IDENTITY)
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
        if bytes.len() > MAX_DUMP_BYTES || !within_json_budget(bytes) {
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
                if !valid_identity(&name, &key) {
                    continue;
                }
                if entries.len() >= MAX_ENTRIES && !entries.contains_key(&key) {
                    return Err(PriceDumpError::Malformed);
                }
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
            && day.entries.len() <= MAX_ENTRIES
            && day.entries.iter().all(|e| {
                valid_identity(&e.name, &e.key)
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
            if let Some(day) = self.read_day(&date) {
                days.push(day);
                continue;
            }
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
    fn bounds_dense_invalid_rows_and_empty_groups_before_parsing() {
        let rows = format!("{{\"Item\":[{}null]}}", "null,".repeat(MAX_JSON_TOKENS));
        assert!(rows.len() < MAX_DUMP_BYTES);
        assert!(!within_json_budget(rows.as_bytes()));
        assert!(TurnoverDay::parse(rows.as_bytes(), "2026-12-14").is_err());

        let groups = format!(
            "{{{}\"last\":[]}}",
            "\"empty\":[],".repeat(MAX_JSON_TOKENS / 4)
        );
        assert!(!within_json_budget(groups.as_bytes()));
        assert!(TurnoverDay::parse(groups.as_bytes(), "2026-12-14").is_err());
    }

    #[test]
    fn ignores_punctuation_in_strings_and_skips_invalid_rows() {
        let json = br#"{"Item":[null,{"datetime":"2026-12-14T00:00:00.000+00:00","order_type":"closed","item_id":"a","volume":1,"wa_price":1,"extra":"\\\"{}[]:,"}]}"#;
        assert!(within_json_budget(json));
        assert_eq!(
            TurnoverDay::parse(json, "2026-12-14")
                .unwrap()
                .entries
                .len(),
            1
        );
    }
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
    #[test]
    fn refresh_fetches_only_missing_or_corrupt_days_and_weights_prices() {
        struct Source(std::cell::RefCell<Vec<String>>);
        impl CollectionPriceSource for Source {
            fn fetch(&self, date: &str) -> Result<Vec<u8>, super::super::PriceFetch> {
                self.0.borrow_mut().push(date.to_owned());
                let (volume, price) = match date {
                    "2026-12-14" => (2, 3),
                    "2026-12-13" => (6, 5),
                    _ => return Err(super::super::PriceFetch::Missing),
                };
                Ok(format!(r#"{{"Item":[{{"datetime":"{date}T00:00:00.000+00:00","order_type":"closed","item_id":"a","volume":{volume},"wa_price":{price}}}]}}"#).into_bytes())
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let cache = TurnoverCache::new(temp.path());
        let source = Source(Default::default());
        let first = cache.refresh(&source, 1797292800);
        assert_eq!(first.rankings[0].volume, 8);
        assert_eq!(first.rankings[0].value, 36.0);
        assert_eq!(
            first.rankings[0].value / first.rankings[0].volume as f64,
            4.5
        );
        assert_eq!(first.rankings[0].observed_days, 2);
        source.0.borrow_mut().clear();
        fs::write(temp.path().join("2026-12-13.json"), b"corrupt").unwrap();
        let next = cache.refresh(&source, 1797292800);
        assert_eq!(next.rankings[0].value, 36.0);
        assert!(!source.0.borrow().iter().any(|d| d == "2026-12-14"));
        assert!(source.0.borrow().iter().any(|d| d == "2026-12-13"));
    }
    #[test]
    fn rejects_oversized_identities_in_dump_and_cache() {
        let huge = "x".repeat(MAX_NAME + 1);
        let json = format!(
            r#"{{"{huge}":[{{"datetime":"2026-12-14T00:00:00.000+00:00","order_type":"closed","item_id":"a","volume":1,"wa_price":1}}]}}"#
        );
        assert!(TurnoverDay::parse(json.as_bytes(), "2026-12-14").is_err());
        let temp = tempfile::tempdir().unwrap();
        let day = TurnoverDay {
            date: "2026-12-14".into(),
            entries: vec![TurnoverEntry {
                name: huge,
                key: TurnoverKey {
                    item_id: "a".into(),
                    mod_rank: None,
                    subtype: None,
                    amber_stars: None,
                    cyan_stars: None,
                },
                volume: 1,
                value: 1.0,
            }],
        };
        fs::write(
            temp.path().join("2026-12-14.json"),
            serde_json::to_vec(&day).unwrap(),
        )
        .unwrap();
        assert_eq!(
            TurnoverCache::new(temp.path())
                .load(1797292800)
                .missing
                .len(),
            7
        );
    }
}
