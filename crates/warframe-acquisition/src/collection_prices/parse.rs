use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, Eq, PartialEq)]
pub enum PriceDumpError {
    #[error("the price dump could not be read")]
    Malformed,
    #[error("collection price cache could not be written")]
    CacheWrite,
}

const REFINEMENTS: [&str; 4] = [" Intact", " Exceptional", " Flawless", " Radiant"];

#[derive(Deserialize)]
struct DumpRecord {
    order_type: String,
    #[serde(default)]
    median: Option<f64>,
    #[serde(default)]
    mod_rank: Option<u32>,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default)]
    volume: Option<f64>,
}

const MIN_CLOSED_VOLUME: f64 = 3.0;

fn daily_trade_count(records: &[DumpRecord], subtype: Option<&str>) -> Option<f64> {
    let daily: f64 = records
        .iter()
        .filter(|record| record.order_type == "closed")
        .filter(|record| subtype.is_none() || record.subtype.as_deref() == subtype)
        .filter_map(|record| record.volume)
        .filter(|volume| volume.is_finite() && *volume > 0.0)
        .sum();
    (daily > 0.0).then_some(daily)
}

const MONTH_DAYS: u32 = 30;

const DAY_WEIGHT: f64 = 1.0 / MONTH_DAYS as f64;

/// Relic sell prices can quote an entire lot, so only completed trades price a single relic.
fn quotes(records: &[DumpRecord], trust_asks: bool) -> HashMap<(Option<String>, Option<u32>), u32> {
    let mut groups: HashMap<(Option<String>, Option<u32>), f64> = HashMap::new();
    for record in records {
        let Some(median) = record
            .median
            .filter(|median| median.is_finite() && *median >= 0.0)
        else {
            continue;
        };
        let quoted = match record.order_type.as_str() {
            "closed" => record.volume.unwrap_or(0.0) >= MIN_CLOSED_VOLUME,
            "sell" => trust_asks,
            _ => false,
        };
        if !quoted {
            continue;
        }
        groups
            .entry((record.subtype.clone(), record.mod_rank))
            .and_modify(|seen| *seen = seen.min(median))
            .or_insert(median);
    }
    groups
        .into_iter()
        .map(|(group, median)| (group, (median.round() as u32).max(1)))
        .collect()
}

fn relic_tier_name(name: &str, subtype: Option<&str>) -> Option<String> {
    let Some(subtype) = subtype else {
        return Some(name.to_owned());
    };
    let tier = REFINEMENTS
        .iter()
        .map(|suffix| suffix.trim_start())
        .find(|tier| tier.eq_ignore_ascii_case(subtype))?;
    Some(match tier {
        "Intact" => name.to_owned(),
        other => format!("{name} ({other})"),
    })
}

const RELIC_SUFFIX: &str = " Relic";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RankedPrice {
    pub platinum: Option<u32>,
    pub ceiling: Option<u32>,
}

pub fn relic_base(market_name: &str) -> Option<&str> {
    let (base, refinement) = market_name.split_once(" (")?;
    (base.ends_with(RELIC_SUFFIX) && refinement.ends_with(')')).then_some(base)
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct PriceTable {
    prices: HashMap<String, u32>,
    #[serde(default)]
    exact_quotes: HashMap<String, Vec<ExactQuote>>,
    #[serde(default)]
    relic_names: std::collections::HashSet<String>,
    #[serde(default)]
    checked_prices: HashMap<String, u32>,
    #[serde(default)]
    checked_unpriced: std::collections::HashSet<String>,
    #[serde(default)]
    max_rank_prices: HashMap<String, u32>,
    #[serde(default)]
    carried_relic_prices: HashMap<String, (u32, String)>,
    // Historical bulk prices, kept separately for exact Mastery Helper component lookups.
    #[serde(default)]
    carried_mastery_prices: HashMap<String, (u32, String)>,
    // Mean trades per day, number of sampled dumps, and last dump date with a trade.
    #[serde(default)]
    trade_rate: HashMap<String, (f64, u32, String)>,
    dump_date: String,
    #[serde(default)]
    fetched_unix: Option<u64>,
    #[serde(default)]
    pub(super) schema: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct ExactQuote {
    subtype: Option<String>,
    rank: Option<u32>,
    platinum: u32,
}

/// Increment when the meaning of a cached price changes.
pub(super) const CACHE_SCHEMA: u32 = 4;

impl PriceTable {
    pub fn from_dump_json(bytes: &[u8], dump_date: &str) -> Result<Self, PriceDumpError> {
        let raw: HashMap<String, Vec<DumpRecord>> =
            serde_json::from_slice(bytes).map_err(|_| PriceDumpError::Malformed)?;
        let mut prices = HashMap::new();
        let mut max_rank_prices = HashMap::new();
        let mut exact_quotes = HashMap::new();
        let mut trade_rate = HashMap::new();
        let mut relic_names = std::collections::HashSet::new();
        for (name, records) in raw {
            let relic = name.ends_with(RELIC_SUFFIX);
            let groups = quotes(&records, !relic);
            exact_quotes.insert(
                name.clone(),
                groups
                    .iter()
                    .map(|((subtype, rank), platinum)| ExactQuote {
                        subtype: subtype.clone(),
                        rank: *rank,
                        platinum: *platinum,
                    })
                    .collect(),
            );
            if relic {
                for ((subtype, _), price) in &groups {
                    if let Some(tier) = relic_tier_name(&name, subtype.as_deref()) {
                        if let Some(traded) = daily_trade_count(&records, subtype.as_deref()) {
                            trade_rate.insert(tier.clone(), (traded, 1, dump_date.to_owned()));
                        }
                        prices.insert(tier, *price);
                    }
                }
                relic_names.insert(name);
                continue;
            }
            if let Some(traded) = daily_trade_count(&records, None) {
                trade_rate.insert(name.clone(), (traded, 1, dump_date.to_owned()));
            }
            if let Some(maxed) = max_rank_price(&groups) {
                max_rank_prices.insert(name.clone(), maxed);
            }
            if let Some(price) = groups
                .iter()
                .filter(|((_, rank), _)| rank.unwrap_or(0) == 0)
                .map(|(_, price)| *price)
                .min()
            {
                prices.insert(name, price);
            }
        }
        Ok(Self {
            prices,
            exact_quotes,
            relic_names,
            checked_prices: HashMap::new(),
            checked_unpriced: std::collections::HashSet::new(),
            max_rank_prices,
            carried_relic_prices: HashMap::new(),
            carried_mastery_prices: HashMap::new(),
            trade_rate,
            dump_date: dump_date.to_owned(),
            fetched_unix: None,
            schema: CACHE_SCHEMA,
        })
    }

    pub fn market_name(&self, name: &str) -> Option<String> {
        if let Some(key) = self.resolve(name) {
            return Some(key.to_owned());
        }
        if let Some(base) = relic_base(name)
            && self.relic_names.contains(base)
        {
            return Some(name.to_owned());
        }
        if let Some(base) = name.strip_suffix(" Blueprint")
            && let Some(key) = self.resolve(base)
        {
            return Some(key.to_owned());
        }
        let (base, refinement) = REFINEMENTS
            .iter()
            .find_map(|suffix| Some((name.strip_suffix(suffix)?, suffix.trim_start())))?;
        let relic = self.resolve(&format!("{base}{RELIC_SUFFIX}"))?;
        Some(match refinement {
            "Intact" => relic.to_owned(),
            other => format!("{relic} ({other})"),
        })
    }

    fn resolve(&self, name: &str) -> Option<&str> {
        if let Some((key, _)) = self.prices.get_key_value(name) {
            return Some(key);
        }
        if let Some((key, _)) = self.max_rank_prices.get_key_value(name) {
            return Some(key);
        }
        self.relic_names.get(name).map(String::as_str)
    }

    /// Prefer live quotes, today's dump, then carried relic prices.
    pub fn price_for(&self, name: &str) -> Option<u32> {
        let key = self.market_name(name)?;
        self.quoted(&key).or_else(|| self.quoted(relic_base(&key)?))
    }

    /// Price for this exact market identity, without blueprint or relic aliases.
    pub fn exact_price_for(&self, name: &str) -> Option<u32> {
        self.quoted(name)
    }

    /// Exact component identity for the Mastery Helper, including a recent bulk fallback.
    pub fn mastery_price_for(&self, name: &str) -> Option<u32> {
        if is_relic_key(name) {
            return None;
        }
        self.checked_prices
            .get(name)
            .or_else(|| self.prices.get(name))
            .copied()
            .or_else(|| {
                let (price, from) = self.carried_mastery_prices.get(name)?;
                let age = epoch_day(&self.dump_date)? - epoch_day(from)?;
                (0..=MASTERY_CARRY_DAYS).contains(&age).then_some(*price)
            })
    }

    pub fn monthly_trades(&self, name: &str) -> Option<u32> {
        let key = self.market_name(name)?;
        self.trade_rate
            .get(&key)
            .or_else(|| self.trade_rate.get(relic_base(&key)?))
            .map(|(rate, ..)| (rate * f64::from(MONTH_DAYS)).round() as u32)
    }

    fn quoted(&self, key: &str) -> Option<u32> {
        self.checked_prices
            .get(key)
            .or_else(|| self.prices.get(key))
            .copied()
            .or_else(|| self.carried_relic_prices.get(key).map(|(price, _)| *price))
    }

    pub fn ranked_price_for(
        &self,
        name: &str,
        rank: Option<u32>,
        at_max_rank: Option<bool>,
    ) -> RankedPrice {
        let unranked = self.price_for(name);
        if rank.unwrap_or(0) == 0 {
            return RankedPrice {
                platinum: unranked,
                ceiling: None,
            };
        }
        let maxed = self
            .market_name(name)
            .and_then(|key| self.max_rank_prices.get(&key).copied());
        match at_max_rank {
            Some(true) => RankedPrice {
                platinum: maxed.or(unranked),
                ceiling: None,
            },
            _ => RankedPrice {
                platinum: unranked,
                ceiling: maxed,
            },
        }
    }

    pub fn exact_rank_price(&self, name: &str, rank: u32) -> Option<u32> {
        self.exact_listing_price(name, None, Some(rank))
    }

    pub fn exact_listing_price(
        &self,
        name: &str,
        subtype: Option<&str>,
        rank: Option<u32>,
    ) -> Option<u32> {
        self.exact_quotes
            .get(name)?
            .iter()
            .find(|quote| quote.subtype.as_deref() == subtype && quote.rank == rank)
            .map(|quote| quote.platinum)
    }

    pub fn insert_checked(&mut self, market_name: &str, platinum: u32) {
        self.checked_unpriced.remove(market_name);
        self.checked_prices.insert(market_name.to_owned(), platinum);
    }

    pub fn mark_checked_unpriced(&mut self, market_name: &str) {
        if !self.checked_prices.contains_key(market_name) {
            self.checked_unpriced.insert(market_name.to_owned());
        }
    }

    pub fn has_checked_price(&self, market_name: &str) -> bool {
        self.checked_prices.contains_key(market_name)
            || (self.quoted(market_name).is_none()
                && relic_base(market_name)
                    .is_some_and(|base| self.checked_prices.contains_key(base)))
    }

    pub fn has_been_checked(&self, market_name: &str) -> bool {
        self.checked_prices.contains_key(market_name) || self.checked_unpriced.contains(market_name)
    }

    /// Carry recent bulk prices and same-day live checks into a new dump.
    pub fn adopt(&mut self, previous: &PriceTable) {
        let current_day = epoch_day(&self.dump_date);
        let recent_mastery = |from: &str| {
            matches!((epoch_day(from), current_day), (Some(from), Some(now))
                if (0..=MASTERY_CARRY_DAYS).contains(&(now - from)))
        };
        self.carried_mastery_prices
            .retain(|name, (_, from)| !self.prices.contains_key(name) && recent_mastery(from));
        let inherited_mastery = previous
            .carried_mastery_prices
            .iter()
            .map(|(name, (price, from))| (name, *price, from.as_str()))
            .chain(
                previous
                    .prices
                    .iter()
                    .map(|(name, price)| (name, *price, previous.dump_date.as_str())),
            );
        for (name, price, from) in inherited_mastery {
            if is_relic_key(name) || self.prices.contains_key(name) || !recent_mastery(from) {
                continue;
            }
            let held = self
                .carried_mastery_prices
                .entry(name.clone())
                .or_insert_with(|| (price, from.to_owned()));
            if held.1.as_str() < from {
                *held = (price, from.to_owned());
            }
        }
        let inherited = previous
            .carried_relic_prices
            .iter()
            .map(|(name, (platinum, from))| (name, *platinum, from.as_str()))
            .chain(
                previous
                    .prices
                    .iter()
                    .filter(|(name, _)| is_relic_key(name))
                    .map(|(name, platinum)| (name, *platinum, previous.dump_date.as_str())),
            );
        for (name, platinum, from) in inherited {
            if self.prices.contains_key(name) || self.expired(from) {
                continue;
            }
            let held = self
                .carried_relic_prices
                .entry(name.clone())
                .or_insert_with(|| (platinum, from.to_owned()));
            if held.1.as_str() < from {
                *held = (platinum, from.to_owned());
            }
            self.relic_names
                .insert(relic_base(name).unwrap_or(name).to_owned());
        }
        let same_dump_date = self.dump_date == previous.dump_date;
        for (name, (rate, days, seen)) in &previous.trade_rate {
            if self.expired(seen) {
                continue;
            }
            // Refreshing a published date does not add another day to the average.
            if same_dump_date {
                self.trade_rate
                    .insert(name.clone(), (*rate, *days, seen.clone()));
                continue;
            }
            let today = self.trade_rate.get(name);
            let observed = today.map_or(0.0, |(rate, ..)| *rate);
            let seen = today.map_or(seen, |(_, _, seen)| seen).clone();
            let weight = (1.0 / f64::from(days + 1)).max(DAY_WEIGHT);
            self.trade_rate.insert(
                name.clone(),
                (
                    observed * weight + rate * (1.0 - weight),
                    (days + 1).min(MONTH_DAYS),
                    seen,
                ),
            );
        }
        if !same_dump_date {
            return;
        }
        for (market_name, platinum) in &previous.checked_prices {
            self.checked_prices
                .entry(market_name.clone())
                .or_insert(*platinum);
        }
        for market_name in &previous.checked_unpriced {
            self.mark_checked_unpriced(market_name);
        }
    }

    fn expired(&self, from: &str) -> bool {
        match (epoch_day(from), epoch_day(&self.dump_date)) {
            (Some(from), Some(now)) => now - from > CARRY_DAYS,
            _ => true,
        }
    }

    pub fn fetched_unix(&self) -> Option<u64> {
        self.fetched_unix
    }

    pub fn set_fetched_unix(&mut self, fetched_unix: u64) {
        self.fetched_unix = Some(fetched_unix);
    }

    pub fn dump_date(&self) -> &str {
        &self.dump_date
    }

    pub fn is_older_than_coverage(&self, held: &str) -> bool {
        matches!((epoch_day(&self.dump_date), epoch_day(held)), (Some(candidate), Some(previous)) if candidate < previous)
    }

    pub fn needs_exact_refresh(&self) -> bool {
        self.schema < CACHE_SCHEMA
    }

    /// Count distinct items priced by dumps or live checks.
    pub fn len(&self) -> usize {
        self.prices.len()
            + self
                .checked_prices
                .keys()
                .filter(|name| !self.prices.contains_key(*name))
                .count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn max_rank_price(groups: &HashMap<(Option<String>, Option<u32>), u32>) -> Option<u32> {
    groups
        .iter()
        .filter_map(|((_, rank), price)| Some(((*rank)?, *price)))
        .filter(|(rank, _)| *rank > 0)
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, price)| price)
}

fn is_relic_key(name: &str) -> bool {
    name.ends_with(RELIC_SUFFIX) || relic_base(name).is_some()
}

const CARRY_DAYS: i64 = 30;
const MASTERY_CARRY_DAYS: i64 = 7;

fn epoch_day(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let year = parts.next()?.parse().ok()?;
    let month = time::Month::try_from(parts.next()?.parse::<u8>().ok()?).ok()?;
    let day = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let date = time::Date::from_calendar_date(year, month, day).ok()?;
    Some(i64::from(
        date.to_julian_day() - time::OffsetDateTime::UNIX_EPOCH.date().to_julian_day(),
    ))
}
