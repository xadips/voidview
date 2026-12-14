//! Anonymous top-of-book online order books.
//!
//! One request to `/orders/itemId/{id}/top` returns at most five online orders per side, ranked by
//! platinum per trade, already filtered to the listing's rank and subtype by the API. Both sides
//! are still filtered and re-sorted per unit here, so for bulk lots the cheapest per-unit ask can
//! sit outside the five the API returns.
//!
//! The only owner detail kept is the public in-game name, and only when it is a plain name safe to
//! put in a `/w` whisper. The name is held in memory in the book and in the UI's listing rows for
//! display; it is never persisted, logged or put in errors; `BookOrder`'s `Debug` redacts it.
use serde::Deserialize;

use crate::{API_V2, Listing, MarketError, MarketRequest, MarketTransport, Method};

/// Ten orders fit in a few tens of KiB; anything larger is not a top-orders answer.
pub const MAX_QUOTES_BYTES: usize = 256 * 1024;

/// The actual cheapest lot, not a rounded per-unit estimate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LiveQuote {
    pub platinum: u32,
    pub per_trade: u32,
    pub stock: u32,
}

impl LiveQuote {
    /// Convert a quote to an exact price for another lot, within market limits.
    pub fn price_for_lot(self, lot: u32) -> Option<u32> {
        let numerator = u64::from(self.platinum) * u64::from(lot);
        let denominator = u64::from(self.per_trade);
        if denominator == 0 || !numerator.is_multiple_of(denominator) {
            return None;
        }
        u32::try_from(numerator / denominator)
            .ok()
            .filter(|price| (1..=crate::MAX_ORDER_PLATINUM).contains(price))
    }
}

/// A public order's lot terms and availability, and the trader's public in-game name when it is a
/// plain one.
///
/// `trader` is `Some` only for 1-40 ASCII letters, digits, `-`, `_` or `.`; anything else (or no
/// name) is `None`. The name is held in memory in the book and in the UI's listing rows for
/// display; it is never persisted, logged or put in errors; `Debug` redacts it.
#[derive(Clone, Eq, PartialEq)]
pub struct BookOrder {
    pub id: Option<String>,
    pub quote: LiveQuote,
    pub status: OnlineStatus,
    pub trader: Option<String>,
}

impl std::fmt::Debug for BookOrder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BookOrder")
            .field("id", &self.id)
            .field("quote", &self.quote)
            .field("status", &self.status)
            .field("trader", &self.trader.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// A name that may be shown and put in a whisper: 1-40 ASCII letters, digits, `-`, `_` or `.`.
pub fn plain_trader_name(name: &str) -> Option<&str> {
    (!name.is_empty()
        && name.len() <= 40
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
    .then_some(name)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OnlineStatus {
    Online,
    InGame,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OrderBook {
    /// Cheapest unit price first.
    pub sells: Vec<BookOrder>,
    /// Highest unit price first.
    pub buys: Vec<BookOrder>,
}

impl OrderBook {
    /// Select the first identifiable order that does not belong to the account.
    /// Browse the original book to include anonymous rows.
    pub fn competitor(
        &self,
        sell: bool,
        is_own: impl Fn(&str) -> bool,
    ) -> Option<(&str, LiveQuote)> {
        let orders = if sell { &self.sells } else { &self.buys };
        orders.iter().find_map(|order| {
            let id = order
                .id
                .as_deref()
                .filter(|id| !id.is_empty() && !is_own(id))?;
            Some((id, order.quote))
        })
    }
}

#[derive(Deserialize)]
struct Response {
    data: Sides,
}

#[derive(Deserialize)]
struct Sides {
    sell: Vec<Order>,
    buy: Vec<Order>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Order {
    id: Option<String>,
    item_id: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    platinum: u32,
    quantity: u32,
    visible: bool,
    per_trade: Option<u32>,
    rank: Option<u32>,
    subtype: Option<String>,
    charges: Option<u32>,
    amber_stars: Option<u32>,
    cyan_stars: Option<u32>,
    user: Option<User>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct User {
    status: String,
    ingame_name: Option<String>,
}

/// Fetch the top orders of both sides in one anonymous request for PC with cross-play enabled.
pub fn public_order_book(
    transport: &dyn MarketTransport,
    listing: &Listing<'_>,
) -> Result<OrderBook, MarketError> {
    let id = listing.item_id;
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(MarketError::Malformed);
    }
    let mut url = format!("{API_V2}/orders/itemId/{id}/top");
    let mut separator = '?';
    if let Some(rank) = listing.rank {
        url.push_str(&format!("{separator}rank={rank}"));
        separator = '&';
    }
    if let Some(subtype) = listing.subtype {
        if subtype.is_empty()
            || subtype.len() > 32
            || !subtype
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b' '))
        {
            return Err(MarketError::Malformed);
        }
        url.push(separator);
        url.push_str("subtype=");
        for b in subtype.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_') {
                url.push(char::from(b));
            } else {
                url.push_str(&format!("%{b:02X}"));
            }
        }
    }
    let response = transport.send(MarketRequest {
        method: Method::Get,
        url,
        token: None,
        body: None,
    })?;
    match response.status {
        200..=299 if response.body.len() <= MAX_QUOTES_BYTES => parse(&response.body, listing),
        200..=299 => Err(MarketError::Malformed),
        429 => Err(MarketError::RateLimited),
        400..=499 => Err(MarketError::Rejected),
        _ => Err(MarketError::Unreachable),
    }
}

fn parse(body: &[u8], listing: &Listing<'_>) -> Result<OrderBook, MarketError> {
    let response: Response = serde_json::from_slice(body).map_err(|_| MarketError::Malformed)?;
    let mut book = OrderBook::default();
    let sides = [("sell", response.data.sell), ("buy", response.data.buy)];
    for (side, orders) in sides {
        for order in orders {
            let per_trade = order.per_trade.unwrap_or(1);
            if order
                .item_id
                .as_deref()
                .is_some_and(|id| id != listing.item_id)
                || order.kind != side
                || !order.visible
                || !order
                    .user
                    .as_ref()
                    .is_some_and(|user| matches!(user.status.as_str(), "online" | "ingame"))
                || order.rank != listing.rank
                || order.subtype.as_deref() != listing.subtype
                || order.charges.is_some()
                || order.amber_stars.is_some()
                || order.cyan_stars.is_some()
                || order.platinum == 0
                || order.platinum > crate::MAX_ORDER_PLATINUM
                || order.quantity == 0
                || order.quantity > crate::MAX_ORDER_QUANTITY
                || per_trade == 0
                || per_trade > 6
                || order.quantity % per_trade != 0
                || (listing.per_trade.is_some() && order.per_trade.is_none())
                || (listing.per_trade.is_none() && per_trade != 1)
            {
                continue;
            }
            let quote = LiveQuote {
                platinum: order.platinum,
                per_trade,
                stock: order.quantity,
            };
            let status = match order.user.as_ref().map(|user| user.status.as_str()) {
                Some("online") => OnlineStatus::Online,
                Some("ingame") => OnlineStatus::InGame,
                _ => continue,
            };
            let row = BookOrder {
                id: order.id,
                quote,
                status,
                trader: order
                    .user
                    .as_ref()
                    .and_then(|user| user.ingame_name.as_deref())
                    .and_then(plain_trader_name)
                    .map(str::to_owned),
            };
            if order.kind == "sell" {
                book.sells.push(row);
            } else {
                book.buys.push(row);
            }
        }
    }
    let compare = |a: &BookOrder, b: &BookOrder| {
        (u64::from(a.quote.platinum) * u64::from(b.quote.per_trade))
            .cmp(&(u64::from(b.quote.platinum) * u64::from(a.quote.per_trade)))
    };
    book.sells
        .sort_by(|a, b| compare(a, b).then_with(|| b.quote.stock.cmp(&a.quote.stock)));
    book.buys
        .sort_by(|a, b| compare(b, a).then_with(|| b.quote.stock.cmp(&a.quote.stock)));

    Ok(book)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MarketResponse;
    use std::sync::Mutex;

    struct Transport {
        body: Vec<u8>,
        status: u16,
        requests: Mutex<Vec<MarketRequest>>,
    }
    impl MarketTransport for Transport {
        fn send(&self, request: MarketRequest) -> Result<MarketResponse, MarketError> {
            self.requests.lock().unwrap().push(request);
            Ok(MarketResponse {
                status: self.status,
                authorization: None,
                body: self.body.clone(),
            })
        }
    }
    fn transport(body: &str) -> Transport {
        Transport {
            body: body.as_bytes().to_vec(),
            status: 200,
            requests: Mutex::new(Vec::new()),
        }
    }
    /// A top-orders body from the comma-separated order objects of each side.
    fn top(sell: &str, buy: &str) -> String {
        format!(r#"{{"apiVersion":"0.1","data":{{"sell":[{sell}],"buy":[{buy}]}},"error":null}}"#)
    }
    /// The cheapest eligible online sell from the top orders, `None` when there is none.
    fn lowest_online_sell(
        transport: &dyn MarketTransport,
        listing: &Listing<'_>,
    ) -> Result<Option<LiveQuote>, MarketError> {
        Ok(public_order_book(transport, listing)?
            .sells
            .first()
            .map(|order| order.quote))
    }
    fn listing() -> Listing<'static> {
        Listing {
            item_id: "part-id",
            rank: None,
            subtype: None,
            per_trade: Some(1),
        }
    }
    #[test]
    fn cheapest_per_unit_is_selected_from_visible_online_top_orders() {
        let t = transport(&top(
            r#"
          {"type":"sell","platinum":1,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"offline"}},
          {"type":"sell","platinum":1,"quantity":1,"perTrade":1,"visible":false,"user":{"status":"online"}},
          {"type":"sell","platinum":2,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online"}},
          {"type":"sell","platinum":7,"quantity":6,"perTrade":3,"visible":true,"user":{"status":"ingame"}},
          {"type":"sell","platinum":7,"quantity":12,"perTrade":6,"visible":true,"user":{"status":"online","ingameName":"Fixture.Seller_1"}},
          {"type":"sell","platinum":1,"quantity":5,"perTrade":6,"visible":true,"user":{"status":"online"}},
          {"type":"sell","itemId":"wrong","platinum":1,"quantity":6,"perTrade":6,"visible":true,"user":{"status":"online"}}"#,
            r#"{"type":"buy","platinum":1,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"ingame"}}"#,
        ));
        assert_eq!(
            lowest_online_sell(&t, &listing()),
            Ok(Some(LiveQuote {
                platinum: 7,
                per_trade: 6,
                stock: 12
            }))
        );
        let requests = t.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].url,
            format!("{API_V2}/orders/itemId/part-id/top")
        );
        assert!(requests[0].token.is_none());
        assert!(requests[0].body.is_none());
    }
    #[test]
    fn sell_side_in_per_trade_order_is_resorted_per_unit() {
        // `/top` ranks by price per trade: 4 for 1 precedes the 6-for-3 lot (2 each).
        let t = transport(&top(
            r#"{"id":"single","type":"sell","platinum":4,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online"}},
          {"id":"lot","type":"sell","platinum":6,"quantity":3,"perTrade":3,"visible":true,"user":{"status":"online"}}"#,
            r#"{"id":"b1","type":"buy","platinum":9,"quantity":2,"perTrade":2,"visible":true,"user":{"status":"online"}},
          {"id":"b2","type":"buy","platinum":5,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online"}}"#,
        ));
        let book = public_order_book(&t, &listing()).unwrap();
        assert_eq!(book.sells[0].id.as_deref(), Some("lot"));
        assert_eq!(book.sells[1].id.as_deref(), Some("single"));
        assert_eq!(book.buys[0].id.as_deref(), Some("b2"));
        assert_eq!(book.buys[1].id.as_deref(), Some("b1"));
    }
    #[test]
    fn book_sorts_both_sides_by_unit_and_excludes_own_orders() {
        let t = transport(&top(
            r#"{"id":"seller","type":"sell","platinum":7,"quantity":6,"perTrade":3,"visible":true,"user":{"status":"online"}},
          {"id":"other","type":"sell","platinum":3,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online"}},
          {"type":"sell","platinum":1,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online"}}"#,
            r#"{"id":"own","type":"buy","platinum":10,"quantity":6,"perTrade":2,"visible":true,"user":{"status":"online"}},
          {"id":"buyer","type":"buy","platinum":8,"quantity":6,"perTrade":2,"visible":true,"user":{"status":"ingame"}}"#,
        ));
        let book = public_order_book(&t, &listing()).unwrap();
        assert_eq!(book.sells[0].id, None);
        assert_eq!(book.sells[1].id.as_deref(), Some("seller"));
        assert_eq!(book.sells[2].id.as_deref(), Some("other"));
        assert_eq!(book.buys[0].id.as_deref(), Some("own"));
        assert_eq!(book.buys[1].status, OnlineStatus::InGame);
        assert_eq!(book.competitor(false, |id| id == "own").unwrap().0, "buyer");
        assert_eq!(book.competitor(true, |_| false).unwrap().0, "seller");
        assert_eq!(t.requests.lock().unwrap().len(), 1);
    }
    #[test]
    fn unsupported_dimensions_and_missing_seller_never_create_a_quote() {
        let t = transport(&top(
            r#"{"type":"sell","platinum":1,"quantity":1,"visible":true,"rank":0,"user":{"status":"online"}},
          {"type":"sell","platinum":1,"quantity":1,"visible":true,"subtype":"blueprint","user":{"status":"online"}},
          {"type":"sell","platinum":1,"quantity":1,"visible":true,"charges":1,"user":{"status":"online"}},
          {"type":"sell","platinum":1,"quantity":1,"visible":true,"amberStars":1,"user":{"status":"online"}},
          {"type":"sell","platinum":1,"quantity":1,"visible":true,"cyanStars":1,"user":{"status":"online"}},
          {"type":"buy","platinum":1,"quantity":1,"visible":true,"user":{"status":"online"}},
          {"type":"sell","platinum":1,"quantity":1,"visible":true,"user":null}"#,
            "",
        ));
        let mut item = listing();
        item.per_trade = None;
        assert_eq!(lowest_online_sell(&t, &item), Ok(None));
    }
    #[test]
    fn a_side_never_takes_orders_of_the_other_kind() {
        let t = transport(&top(
            r#"{"type":"buy","platinum":1,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online"}}"#,
            r#"{"type":"sell","platinum":1,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online"}}"#,
        ));
        assert_eq!(public_order_book(&t, &listing()), Ok(OrderBook::default()));
    }
    #[test]
    fn rank_and_encoded_subtype_are_sent_in_the_query() {
        let mut item = listing();
        item.rank = Some(10);
        let t = transport(&top("", ""));
        public_order_book(&t, &item).unwrap();
        item.rank = None;
        item.subtype = Some("radiant");
        public_order_book(&t, &item).unwrap();
        item.rank = Some(0);
        item.subtype = Some("fanged fortuna");
        public_order_book(&t, &item).unwrap();
        let urls: Vec<_> = t
            .requests
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.url.clone())
            .collect();
        let base = format!("{API_V2}/orders/itemId/part-id/top");
        assert_eq!(
            urls,
            [
                format!("{base}?rank=10"),
                format!("{base}?subtype=radiant"),
                format!("{base}?rank=0&subtype=fanged%20fortuna"),
            ]
        );
    }
    #[test]
    fn unsafe_subtypes_are_refused_without_a_request() {
        let t = transport(&top("", ""));
        let mut item = listing();
        let long = "a".repeat(33);
        for bad in [
            "",
            "a&rank=1",
            "a/b",
            "a#b",
            "ü",
            "a\nb",
            "a%20b",
            long.as_str(),
        ] {
            item.subtype = Some(bad);
            assert_eq!(public_order_book(&t, &item), Err(MarketError::Malformed));
        }
        assert!(t.requests.lock().unwrap().is_empty());
    }
    #[test]
    fn empty_sides_give_an_empty_book() {
        let t = transport(&top("", ""));
        assert_eq!(public_order_book(&t, &listing()), Ok(OrderBook::default()));
        assert_eq!(lowest_online_sell(&t, &listing()), Ok(None));
        let t = transport(&top(
            "",
            r#"{"type":"buy","platinum":3,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online"}}"#,
        ));
        let book = public_order_book(&t, &listing()).unwrap();
        assert!(book.sells.is_empty());
        assert_eq!(book.buys.len(), 1);
    }
    #[test]
    fn legacy_array_body_is_malformed() {
        let t = transport(
            r#"{"data":[{"type":"sell","platinum":1,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"online"}}]}"#,
        );
        assert_eq!(
            public_order_book(&t, &listing()),
            Err(MarketError::Malformed)
        );
    }
    #[test]
    fn only_plain_trader_names_are_kept_and_never_debug_printed() {
        let long = "a".repeat(41);
        let sells = format!(
            r#"{{"id":"a","type":"sell","platinum":1,"quantity":1,"perTrade":1,"visible":true,"user":{{"status":"online","ingameName":"Fixture-Trader_9.x"}}}},
          {{"id":"b","type":"sell","platinum":2,"quantity":1,"perTrade":1,"visible":true,"user":{{"status":"online","ingameName":"Bad Name"}}}},
          {{"id":"c","type":"sell","platinum":3,"quantity":1,"perTrade":1,"visible":true,"user":{{"status":"online","ingameName":"{long}"}}}},
          {{"id":"d","type":"sell","platinum":4,"quantity":1,"perTrade":1,"visible":true,"user":{{"status":"online","ingameName":""}}}},
          {{"id":"e","type":"sell","platinum":5,"quantity":1,"perTrade":1,"visible":true,"user":{{"status":"online","ingameName":"Ünïcode"}}}}"#
        );
        let buys = r#"{"id":"f","type":"buy","platinum":6,"quantity":1,"perTrade":1,"visible":true,"user":{"status":"ingame"}}"#;
        let book = public_order_book(&transport(&top(&sells, buys)), &listing()).unwrap();
        let names: Vec<_> = book.sells.iter().map(|o| o.trader.as_deref()).collect();
        assert_eq!(names, [Some("Fixture-Trader_9.x"), None, None, None, None]);
        assert_eq!(book.buys[0].trader, None);
        let printed = format!("{book:?}");
        assert!(!printed.contains("Fixture-Trader_9.x"), "{printed}");
        assert!(printed.contains("<redacted>"));
    }
    #[test]
    fn failed_or_malformed_requests_are_not_reported_as_no_sellers() {
        assert_eq!(
            lowest_online_sell(&transport("{}"), &listing()),
            Err(MarketError::Malformed)
        );
        for (status, expected) in [
            (429, MarketError::RateLimited),
            (400, MarketError::Rejected),
            (404, MarketError::Rejected),
            (503, MarketError::Unreachable),
        ] {
            let mut t = transport(&top("", ""));
            t.status = status;
            assert_eq!(lowest_online_sell(&t, &listing()), Err(expected));
        }
        let mut oversize = transport(&top("", ""));
        oversize.body = vec![b' '; MAX_QUOTES_BYTES + 1];
        assert_eq!(
            lowest_online_sell(&oversize, &listing()),
            Err(MarketError::Malformed)
        );
        let t = transport(&top("", ""));
        let mut item = listing();
        item.item_id = "../unsafe";
        assert_eq!(lowest_online_sell(&t, &item), Err(MarketError::Malformed));
        assert!(t.requests.lock().unwrap().is_empty());
    }
}
