//! Live warframe.market prices for reward advice.

#[cfg(feature = "live")]
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[cfg(feature = "live")]
use reqwest::blocking::Client;
use serde::Deserialize;

#[cfg(feature = "live")]
use net::RequestPacer;

#[cfg(feature = "live")]
const ORDERS_URL: &str = "https://api.warframe.market/v2/orders/item/";
#[cfg(feature = "live")]
const MAX_ORDERS_BYTES: usize = 256 * 1024;

/// Build a warframe.market slug by collapsing non-alphanumeric characters to underscores.
pub fn market_slug(name: &str) -> String {
    let mut slug = String::with_capacity(name.len());
    for character in name.chars() {
        if character.is_ascii_alphanumeric() {
            slug.extend(character.to_lowercase());
        } else if !slug.ends_with('_') {
            slug.push('_');
        }
    }
    slug.trim_matches('_').to_owned()
}

/// Return the listing slug and, for relics, the normalized refinement subtype.
pub fn slug_and_subtype(name: &str) -> (String, Option<String>) {
    if let Some(base) = crate::relic_base(name) {
        let refinement = market_slug(&name[base.len() + 2..name.len() - 1]);
        let subtype = if refinement.is_empty() {
            "intact".to_owned()
        } else {
            refinement
        };
        return (market_slug(base), Some(subtype));
    }
    if name.ends_with(" Relic") {
        return (market_slug(name), Some("intact".to_owned()));
    }
    (market_slug(name), None)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PriceLookup {
    Priced(u32),
    NoSellers,
    Unavailable,
    Oversize,
}

pub trait MarketPriceSource {
    fn lowest_sell(&self, name: &str) -> PriceLookup;
}

#[derive(Deserialize)]
struct TopResponse {
    data: TopOrders,
}

#[derive(Deserialize)]
struct TopOrders {
    #[serde(default)]
    sell: Vec<Order>,
}

fn one() -> u32 {
    1
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Order {
    platinum: u32,
    #[serde(default)]
    visible: bool,
    user: OrderUser,
    /// Units covered by `platinum`.
    #[serde(default = "one")]
    per_trade: u32,
    #[serde(default)]
    subtype: Option<String>,
}

#[derive(Deserialize)]
struct OrderUser {
    #[serde(default)]
    status: String,
}

/// Find the cheapest visible in-game ask, filtering subtype locally as well as on the request.
pub fn lowest_sell_top(body: &[u8], subtype: Option<&str>) -> PriceLookup {
    let Ok(response) = serde_json::from_slice::<TopResponse>(body) else {
        return PriceLookup::Unavailable;
    };
    response
        .data
        .sell
        .into_iter()
        .filter(|order| order.visible && order.user.status == "ingame")
        .filter(|order| subtype.is_none_or(|wanted| order.subtype.as_deref() == Some(wanted)))
        .map(|order| {
            // Round the per-unit price and keep malformed zero counts and sub-platinum asks at 1.
            let per_trade = order.per_trade.max(1);
            ((order.platinum + per_trade / 2) / per_trade).max(1)
        })
        .min()
        .map_or(PriceLookup::NoSellers, PriceLookup::Priced)
}

#[cfg(feature = "live")]
pub struct WarframeMarketHttp {
    client: Client,
}

#[cfg(feature = "live")]
impl WarframeMarketHttp {
    pub fn new() -> Option<Self> {
        net::client_builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(8))
            .build()
            .ok()
            .map(|client| Self { client })
    }
}

#[cfg(feature = "live")]
impl MarketPriceSource for WarframeMarketHttp {
    fn lowest_sell(&self, name: &str) -> PriceLookup {
        let (slug, subtype) = slug_and_subtype(name);
        if slug.is_empty() {
            return PriceLookup::Unavailable;
        }
        let url = match &subtype {
            Some(subtype) => format!("{ORDERS_URL}{slug}/top?subtype={subtype}"),
            None => format!("{ORDERS_URL}{slug}/top"),
        };
        self.lowest_sell_at(&url, subtype.as_deref())
    }
}

#[cfg(feature = "live")]
impl WarframeMarketHttp {
    fn public_order_request(&self, url: &str) -> reqwest::blocking::RequestBuilder {
        self.client
            .get(url)
            .header("Platform", "pc")
            .header("Crossplay", "true")
    }

    fn lowest_sell_at(&self, url: &str, subtype: Option<&str>) -> PriceLookup {
        let Ok(response) = self.public_order_request(url).send() else {
            return PriceLookup::Unavailable;
        };
        if response.status().is_redirection() {
            return PriceLookup::Unavailable;
        }
        let Ok(response) = response.error_for_status() else {
            return PriceLookup::Unavailable;
        };
        match net::read_bounded(response, MAX_ORDERS_BYTES) {
            Err(_) => PriceLookup::Unavailable,
            Ok(None) => PriceLookup::Oversize,
            Ok(Some(body)) => lowest_sell_top(&body, subtype),
        }
    }
}

#[cfg(feature = "live")]
const PRICE_TTL: Duration = Duration::from_secs(15 * 60);

/// Cache successful lookups so reward screens need not wait on requests. Misses are not cached
/// because an outage and an untradeable item are indistinguishable here.
#[cfg(feature = "live")]
#[derive(Clone, Default)]
pub struct MarketPriceCache {
    entries: Arc<Mutex<HashMap<String, (u32, Instant)>>>,
    pacer: RequestPacer,
}

#[cfg(feature = "live")]
impl MarketPriceCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_pacer(pacer: RequestPacer) -> Self {
        Self {
            entries: Arc::default(),
            pacer,
        }
    }

    pub fn pacer(&self) -> RequestPacer {
        self.pacer.clone()
    }

    pub fn get(&self, name: &str) -> Option<u32> {
        let entries = self.entries.lock().ok()?;
        let (price, fetched) = entries.get(name)?;
        (fetched.elapsed() < PRICE_TTL).then_some(*price)
    }

    pub fn insert(&self, name: &str, price: u32) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.insert(name.to_owned(), (price, Instant::now()));
        }
    }

    /// Price uncached names, spaced by at least `gap` plus the shared minimum interval.
    pub fn warm(
        &self,
        source: &dyn MarketPriceSource,
        names: &[String],
        gap: Duration,
    ) -> WarmOutcome {
        let mut outcome = WarmOutcome::default();
        for name in names {
            if self.get(name).is_some() {
                continue;
            }
            self.pacer.take_slot(gap);
            match source.lowest_sell(name) {
                PriceLookup::Priced(price) => {
                    self.insert(name, price);
                    outcome.stored += 1;
                }
                PriceLookup::NoSellers => outcome.no_sellers += 1,
                PriceLookup::Unavailable => outcome.unavailable += 1,
                PriceLookup::Oversize => outcome.oversize += 1,
            }
        }
        outcome
    }
}

/// Counts of cached, unsold, unavailable and oversized lookups.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WarmOutcome {
    pub stored: usize,
    pub no_sellers: usize,
    pub unavailable: usize,
    pub oversize: usize,
}

impl WarmOutcome {
    /// Report systemic failures before ordinary no-seller results.
    pub fn failure(self) -> Option<&'static str> {
        if self.oversize > 0 {
            return Some("warframe.market responses are over the size cap; no price can be read");
        }
        if self.unavailable > 0 {
            return Some(if self.stored > 0 {
                "warframe.market answered for only some items; the rest are unpriced"
            } else {
                "warframe.market could not be reached"
            });
        }
        if self.stored > 0 {
            return None;
        }
        (self.no_sellers > 0).then_some("No live warframe.market sellers for these items")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(feature = "live")]
    fn anonymous_client_sends_identity_and_refuses_redirects() {
        let market = super::WarframeMarketHttp {
            client: net::client_builder().no_proxy().build().unwrap(),
        };
        assert_eq!(
            crate::test_http::assert_defaults(|url| market.lowest_sell_at(url, None)),
            super::PriceLookup::Unavailable
        );
    }

    #[test]
    #[cfg(feature = "live")]
    fn reward_quotes_request_crossplay_and_preserve_subtype() {
        let market = super::WarframeMarketHttp::new().unwrap();
        let url = "https://api.warframe.market/v2/orders/item/axi_a1_relic/top?subtype=radiant";
        let request = market.public_order_request(url).build().unwrap();
        assert_eq!(request.url().as_str(), url);
        assert_eq!(request.headers()["platform"], "pc");
        assert_eq!(request.headers()["crossplay"], "true");
        assert!(!request.headers().contains_key("authorization"));
    }

    use super::slug_and_subtype;

    #[test]
    fn real_relic_refinements_keep_their_subtype() {
        for (name, expected_subtype) in [
            ("Axi A1 Relic (Intact)", "intact"),
            ("Axi A1 Relic (Exceptional)", "exceptional"),
            ("Axi A1 Relic (Flawless)", "flawless"),
            ("Axi A1 Relic (Radiant)", "radiant"),
        ] {
            let (slug, subtype) = slug_and_subtype(name);
            assert_eq!(slug, "axi_a1_relic", "slug for {name}");
            assert_eq!(subtype.as_deref(), Some(expected_subtype), "for {name}");
        }
    }

    #[test]
    fn query_punctuation_in_refinement_is_sanitized_to_slug_characters() {
        let (slug, subtype) = slug_and_subtype("Axi A1 Relic (Radiant&x=1#y)");
        assert_eq!(slug, "axi_a1_relic");
        let subtype = subtype.expect("a refined relic asks about a subtype");
        assert_eq!(subtype, "radiant_x_1_y");
        assert!(
            subtype
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_'),
            "subtype {subtype:?} contains non-slug characters"
        );
    }

    #[test]
    fn a_refinement_of_only_punctuation_falls_back_to_intact() {
        for name in ["Axi A1 Relic (&#)", "Axi A1 Relic ()"] {
            let (slug, subtype) = slug_and_subtype(name);
            assert_eq!(slug, "axi_a1_relic", "slug for {name}");
            assert_eq!(subtype.as_deref(), Some("intact"), "for {name}");
        }
    }
}
