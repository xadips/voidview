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
fn points(rows: Vec<Row>, rank: Option<u32>, subtype: Option<&str>) -> Vec<HistoryPoint> {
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
            if !r.median.is_finite() || !low.is_finite() || !high.is_finite() || low > high {
                return None;
            }
            Some(HistoryPoint {
                time,
                median: r.median,
                moving_avg: r.moving_avg.filter(|v| v.is_finite()),
                low,
                high,
                volume: r.volume,
            })
        })
        .collect();
    result.sort_by_key(|r| r.time);
    result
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
                hours: points(data.payload.statistics_closed.hours, rank, subtype),
                days: points(data.payload.statistics_closed.days, rank, subtype),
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
}
