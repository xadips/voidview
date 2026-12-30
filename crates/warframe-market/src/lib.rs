//! Authenticated warframe.market account access.
//!
//! Separate from `warframe-acquisition::market`, which prices items anonymously, because this
//! carries a credential and fails for unrelated reasons: an unreachable API stops a price, an
//! expired token stops an account. They are diagnosed apart and reported apart.
//!
//! Every call goes through [`MarketTransport`], so the tests run offline against recorded bodies
//! rather than against the live API with somebody's real orders behind it.
#![forbid(unsafe_code)]

use thiserror::Error;
use zeroize::Zeroizing;

/// The version that still issues tokens to third parties. `/v2/auth/signin` is first-party only:
/// it requires a Firebase App Check header no third party can produce, and warframe.market's own
/// documentation directs integrations here until OAuth registration opens.
pub const API_V1: &str = "https://api.warframe.market/v1";
pub const API_V2: &str = "https://api.warframe.market/v2";

#[cfg(feature = "live")]
mod http;
#[cfg(feature = "live")]
pub use http::{MarketHttp, USER_AGENT};

mod auth;
pub use auth::{MarketToken, renewed_token, sign_in, verify_token};

mod credential_store;
pub use credential_store::{CredentialBacking, CredentialStore, KEYRING_ENTRY, KEYRING_SERVICE};

#[cfg(feature = "live")]
pub use credential_store::{KeyringStore, install_platform_keyring};

mod items;
pub use items::{
    ItemShape, Listing, MAX_ITEMS_BYTES, MAX_SET_BYTES, MarketItems, MarketSet, SetMember,
};

mod history;
pub use history::{History, HistoryPoint, public_history};

mod quotes;
pub use quotes::{
    BookOrder, LiveQuote, MAX_QUOTES_BYTES, OnlineStatus, OrderBook, plain_trader_name,
    public_order_book,
};

mod orders;
pub use orders::{
    MAX_ORDER_PLATINUM, MAX_ORDER_QUANTITY, MAX_ORDERS_BYTES, MarketOrder, NewBuyOrder,
    NewSellOrder, OrderKind, close_order, create_buy_order, create_order, delete_order, list_mine,
    set_order_price, set_order_quantity, set_order_visibility, update_order,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Method {
    Get,
    Post,
    Patch,
    Delete,
}

/// One request, with the token kept apart from the URL and body.
///
/// Separate so a transport cannot accidentally log a formatted request that carries the
/// credential, and so a test can assert on the URL without the token appearing in the failure.
#[derive(Clone)]
pub struct MarketRequest {
    pub method: Method,
    pub url: String,
    pub token: Option<MarketToken>,
    pub body: Option<Zeroizing<Vec<u8>>>,
}

/// Hand-written so a stray `{request:?}`, in a log line, a panic message or an `.expect(&format!())`,
/// prints the method and url and nothing that could be a credential. `token` is the account
/// token; `body` is, for signin, the serialized password.
impl std::fmt::Debug for MarketRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MarketRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("body", &self.body.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// The response, with the `Authorization` header kept because that is where a renewed token
/// arrives: warframe.market reissues on use rather than only at signin.
#[derive(Clone)]
pub struct MarketResponse {
    pub status: u16,
    pub authorization: Option<Zeroizing<String>>,
    pub body: Vec<u8>,
}

/// Hand-written: `authorization` carries a renewed token, and `body` on an account route
/// describes the player's orders, so neither belongs in a rendering. The status and body length
/// are kept because they are what a diagnostic actually needs.
impl std::fmt::Debug for MarketResponse {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MarketResponse")
            .field("status", &self.status)
            .field(
                "authorization",
                &self.authorization.as_ref().map(|_| "<redacted>"),
            )
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// Cancellation and account-generation admission for a single request.
pub trait RequestControl {
    fn sleep(&self, duration: std::time::Duration) -> bool;
    /// The future completes only upon cancellation.
    fn cancelled(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>>;
    /// Commits the request to the current account generation immediately before sending.
    fn admit(&self) -> bool;
}

pub trait MarketTransport {
    fn send(&self, request: MarketRequest) -> Result<MarketResponse, MarketError>;

    /// Mutations already admitted must run to their bounded result, even if cancelled later.
    fn send_controlled(
        &self,
        request: MarketRequest,
        control: &dyn RequestControl,
        _mutation: bool,
    ) -> Result<MarketResponse, MarketError> {
        if !control.admit() {
            return Err(MarketError::Unreachable);
        }
        self.send(request)
    }
}

/// Transport for offline operation or failed client construction.
pub struct NullTransport;

impl MarketTransport for NullTransport {
    fn send(&self, _request: MarketRequest) -> Result<MarketResponse, MarketError> {
        Err(MarketError::Unreachable)
    }
}

/// Fixed failure categories kept distinct for the UI (for example, rejected credentials versus
/// network errors). Variants contain no credentials or account identifiers; `Rejected` omits the
/// invalid field so API details cannot flow into logs.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum MarketError {
    #[error("warframe.market could not be reached")]
    Unreachable,
    #[error("warframe.market is rate limiting this client")]
    RateLimited,
    #[error("the stored warframe.market credential was refused")]
    Unauthorized,
    #[error("warframe.market refused the request")]
    Forbidden,
    #[error("warframe.market rejected the request")]
    Rejected,
    #[error("the warframe.market sign-in route is no longer available")]
    SigninUnavailable,
    #[error("warframe.market sent a response this client cannot read")]
    Malformed,
    #[error("no credential store is available")]
    CredentialUnavailable,
}
