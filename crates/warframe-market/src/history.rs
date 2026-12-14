//! Anonymous historical closed-order statistics.
use crate::{API_V1, MarketError, MarketRequest, MarketTransport, Method};
use serde::Deserialize;

#[derive(Clone, Debug, PartialEq)]
pub struct HistoryPoint {
    pub time: i64,
    pub median: f64,
    pub moving_avg: Option<f64>,
    pub low: f64,
    pub high: f64,
    pub volume: u32,
}
#[derive(Clone, Debug, Default)]
pub struct History {
    pub hours: Vec<HistoryPoint>,
    pub days: Vec<HistoryPoint>,
}
#[derive(Deserialize)]
struct Envelope {
    payload: Payload,
}
#[derive(Deserialize)]
struct Payload {
    statistics_closed: Windows,
}
#[derive(Deserialize)]
struct Windows {
    #[serde(rename = "48hours")]
    hours: Vec<Row>,
    #[serde(rename = "90days")]
    days: Vec<Row>,
}
#[derive(Deserialize)]
struct Row {
    datetime: String,
    median: f64,
    moving_avg: Option<f64>,
    min_price: f64,
    max_price: f64,
    donch_bot: Option<f64>,
    donch_top: Option<f64>,
    volume: u32,
    mod_rank: Option<u32>,
    subtype: Option<String>,
}
fn points(
    rows: Vec<Row>,
    rank: Option<u32>,
    subtype: Option<&str>,
    bucket_seconds: i64,
    buckets: usize,
) -> Vec<HistoryPoint> {
    let valid_price = |price: f64| {
        price.is_finite() && (1.0..=f64::from(crate::MAX_ORDER_PLATINUM)).contains(&price)
    };
    let mut result: Vec<_> = rows
        .into_iter()
        .filter(|r| r.mod_rank == rank && r.subtype.as_deref() == subtype)
        .filter_map(|r| {
            let time = local_store::SnapshotInstant::parse_rfc_3339(&format!(
                "{}Z",
                r.datetime
                    .strip_suffix("+00:00")
                    .or_else(|| r.datetime.strip_suffix('Z'))?
            ))
            .ok()?
            .unix_seconds();
            let low = r.donch_bot.unwrap_or(r.min_price);
            let high = r.donch_top.unwrap_or(r.max_price);
            if !valid_price(r.median) || !valid_price(low) || !valid_price(high) || low > high {
                return None;
            }
            Some(HistoryPoint {
                time,
                median: r.median,
                moving_avg: r.moving_avg.filter(|v| valid_price(*v)),
                low,
                high,
                volume: r.volume,
            })
        })
        .collect();
    result.sort_by_key(|r| r.time);
    let mut by_bucket = std::collections::BTreeMap::new();
    for point in result {
        by_bucket.insert(point.time.div_euclid(bucket_seconds), point);
    }
    let Some(&last) = by_bucket.keys().next_back() else {
        return Vec::new();
    };
    by_bucket
        .into_iter()
        .filter(|(bucket, _)| *bucket > last - buckets as i64)
        .map(|(_, point)| point)
        .collect()
}
pub fn public_history(
    transport: &dyn MarketTransport,
    slug: &str,
    rank: Option<u32>,
    subtype: Option<&str>,
) -> Result<History, MarketError> {
    if !crate::items::valid_public_slug(slug) {
        return Err(MarketError::Malformed);
    }
    let response = transport.send(MarketRequest {
        method: Method::Get,
        url: format!("{API_V1}/items/{slug}/statistics"),
        token: None,
        body: None,
    })?;
    match response.status {
        200..=299 if response.body.len() <= 2 * 1024 * 1024 => {
            let data: Envelope =
                serde_json::from_slice(&response.body).map_err(|_| MarketError::Malformed)?;
            Ok(History {
                hours: points(
                    data.payload.statistics_closed.hours,
                    rank,
                    subtype,
                    3600,
                    48,
                ),
                days: points(
                    data.payload.statistics_closed.days,
                    rank,
                    subtype,
                    86_400,
                    90,
                ),
            })
        }
        200..=299 => Err(MarketError::Malformed),
        429 => Err(MarketError::RateLimited),
        400..=499 => Err(MarketError::Rejected),
        _ => Err(MarketError::Unreachable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MarketResponse;
    use std::sync::Mutex;
    struct Transport {
        body: Vec<u8>,
        request: Mutex<Option<MarketRequest>>,
    }
    impl MarketTransport for Transport {
        fn send(&self, request: MarketRequest) -> Result<MarketResponse, MarketError> {
            *self.request.lock().unwrap() = Some(request);
            Ok(MarketResponse {
                status: 200,
                authorization: None,
                body: self.body.clone(),
            })
        }
    }
    #[test]
    fn statistics_are_anonymous_sorted_and_filtered_by_rank_and_subtype() {
        let t = Transport { request: Mutex::new(None), body: br#"{"payload":{"statistics_closed":{"48hours":[{"datetime":"2026-09-17T00:00:00.000+00:00","volume":2,"min_price":10,"max_price":15,"median":12,"mod_rank":2,"subtype":"intact","donch_bot":8,"donch_top":17},{"datetime":"2026-09-16T00:00:00Z","volume":1,"min_price":6,"max_price":10,"median":8,"mod_rank":2,"subtype":"intact"},{"datetime":"2026-09-16T00:00:00Z","volume":1,"min_price":6,"max_price":10,"median":8,"mod_rank":1,"subtype":"intact"}],"90days":[]}}}"#.to_vec() };
        let result = public_history(&t, "lith_a1_relic", Some(2), Some("intact")).unwrap();
        assert_eq!(result.hours.len(), 2);
        assert!(result.hours[0].time < result.hours[1].time);
        assert_eq!((result.hours[1].low, result.hours[1].high), (8.0, 17.0));
        let request = t.request.lock().unwrap();
        let request = request.as_ref().unwrap();
        assert!(request.token.is_none());
        assert_eq!(
            request.url,
            format!("{API_V1}/items/lith_a1_relic/statistics")
        );
        assert!(public_history(&t, "../bad", None, None).is_err());
    }
    #[test]
    fn bounds_buckets_and_rejects_extreme_prices() {
        fn row(datetime: String, price: f64) -> Row {
            Row {
                datetime,
                median: price,
                moving_avg: Some(1e200),
                min_price: price,
                max_price: price,
                donch_bot: None,
                donch_top: None,
                volume: 1,
                mod_rank: None,
                subtype: None,
            }
        }
        let mut hours = Vec::new();
        for day in 1..=4 {
            for hour in 0..24 {
                hours.push(row(format!("2026-01-{day:02}T{hour:02}:00:00Z"), 10.0));
            }
        }
        hours.push(row("2026-01-04T23:30:00Z".into(), 15.0));
        hours.push(row("2026-01-05T00:00:00Z".into(), 1e200));
        let hours = points(hours, None, None, 3600, 48);
        assert_eq!(hours.len(), 48);
        assert_eq!(hours.last().unwrap().median, 15.0);
        assert_eq!(hours.last().unwrap().moving_avg, None);
        let mut days = Vec::new();
        for month in 1..=4 {
            for day in 1..=28 {
                days.push(row(format!("2026-{month:02}-{day:02}T00:00:00Z"), 10.0));
            }
        }
        let days = points(days, None, None, 86_400, 90);
        assert!(days.len() <= 90);
        assert!(days.first().unwrap().time >= days.last().unwrap().time - 89 * 86_400);
    }
}
