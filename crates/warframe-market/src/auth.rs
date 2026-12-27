//! Obtain, verify and protect market account tokens.
#![forbid(unsafe_code)]

use serde::Serialize;
use zeroize::Zeroizing;

use crate::{API_V1, API_V2, MarketError, MarketRequest, MarketResponse, MarketTransport, Method};

/// An account token, which is a credential: whoever holds it can post and delete orders on the
/// account. Wrapped rather than passed as a `String` so it cannot be printed by accident.
///
/// `Debug` is written by hand. A derived one would put the token in the first log line that
/// renders any struct holding it, and that edit looks harmless in review.
#[derive(Clone)]
pub struct MarketToken {
    token: secret::Secret,
    identity: Option<secret::Secret>,
}

impl PartialEq for MarketToken {
    fn eq(&self, other: &Self) -> bool {
        self.token == other.token
    }
}
impl Eq for MarketToken {}

impl MarketToken {
    pub fn new(value: String) -> Self {
        Self {
            token: secret::Secret::new(value),
            identity: None,
        }
    }

    /// The token itself, for the one caller that has to put it on a request.
    ///
    /// Named `expose` rather than `as_str` so that reaching for it reads as a decision at every
    /// call site.
    pub fn expose(&self) -> &str {
        self.token.expose()
    }

    /// Server-supplied, domain-prefixed account identity, when available.
    pub fn account_identity(&self) -> Option<&str> {
        self.identity.as_ref().map(secret::Secret::expose)
    }

    pub fn is_empty(&self) -> bool {
        self.token.expose().trim().is_empty()
    }
}

impl std::fmt::Debug for MarketToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("MarketToken(redacted)")
    }
}

/// What the v1 signin route expects.
///
/// `auth_type: "header"` is what makes the route answer with the token in a response header
/// instead of setting a cookie this client would have to keep a jar for.
#[derive(Serialize)]
struct SigninBody<'a> {
    email: &'a str,
    password: &'a str,
    auth_type: &'a str,
}

/// Exchange an email and password for an account token.
///
/// The password is borrowed and serialized into a zeroizing request body.
pub fn sign_in(
    transport: &dyn MarketTransport,
    email: &str,
    password: &str,
) -> Result<MarketToken, MarketError> {
    // JSON escapes can expand each input byte to at most six bytes. Reserving up front
    // prevents Vec growth from abandoning an allocation containing a password.
    let capacity = email
        .len()
        .saturating_add(password.len())
        .saturating_mul(6)
        .saturating_add(64);
    let mut body = Zeroizing::new(Vec::with_capacity(capacity));
    serde_json::to_writer(
        &mut *body,
        &SigninBody {
            email,
            password,
            auth_type: "header",
        },
    )
    .map_err(|_| MarketError::Malformed)?;
    let response = transport.send(MarketRequest {
        method: Method::Post,
        url: format!("{API_V1}/auth/signin"),
        // The seed value the route requires. Not a credential: it names the scheme the client
        // wants its token issued under.
        token: Some(MarketToken::new(String::new())),
        body: Some(body),
    })?;
    match response.status {
        200..=299 => {
            let mut token = token_from(&response).ok_or(MarketError::Malformed)?;
            token.identity = account_identity(&response, false);
            Ok(token)
        }
        // The route answering 404 or 410 means the route is gone, which the interface must not
        // present as a wrong password: the paste-token path still works, and a player told their
        // password failed will go and change a password that was never the problem.
        404 | 410 => Err(MarketError::SigninUnavailable),
        429 => Err(MarketError::RateLimited),
        401 | 403 | 400 => Err(MarketError::Rejected),
        _ => Err(MarketError::Unreachable),
    }
}

/// Check a token against the account route, and take whatever token comes back.
///
/// Used for a pasted token before it is stored, so a bad paste fails at the paste box.
pub fn verify_token(
    transport: &dyn MarketTransport,
    token: &MarketToken,
) -> Result<MarketToken, MarketError> {
    if token.is_empty() {
        return Err(MarketError::Rejected);
    }
    let response = transport.send(MarketRequest {
        method: Method::Get,
        url: format!("{API_V2}/me"),
        token: Some(token.clone()),
        body: None,
    })?;
    match response.status {
        200..=299 => {
            let mut verified = renewed_token(&response, token);
            if let Some(identity) = account_identity(&response, true) {
                verified.identity = Some(identity);
            }
            Ok(verified)
        }
        401 | 403 => Err(MarketError::Unauthorized),
        429 => Err(MarketError::RateLimited),
        _ => Err(MarketError::Unreachable),
    }
}

/// The token a response reissued, or the one that was sent if it reissued none.
///
/// warframe.market renews on use rather than only at signin, so an account used regularly never
/// reaches the roughly sixty-day expiry. Missing the renewal would expire an account that was in
/// daily use, which reads as the feature randomly logging itself out.
pub fn renewed_token(response: &MarketResponse, current: &MarketToken) -> MarketToken {
    match token_from(response) {
        Some(mut renewed) => {
            renewed.identity = current.identity.clone();
            renewed
        }
        None => current.clone(),
    }
}

/// The token out of an `Authorization` header, whichever scheme labels it.
///
/// v1 issues `JWT <token>` and v2 issues `Bearer <token>`; one client sees both, because the
/// token from v1 signin is the one sent to v2 routes.
fn token_from(response: &MarketResponse) -> Option<MarketToken> {
    let header = response.authorization.as_ref()?.as_str();
    let value = header
        .strip_prefix("JWT ")
        .or_else(|| header.strip_prefix("Bearer "))
        .unwrap_or(header)
        .trim();
    (!value.is_empty()).then(|| MarketToken::new(value.to_owned()))
}

// Only the account routes provide identity; never infer it from credentials or token contents.
fn account_identity(response: &MarketResponse, v2: bool) -> Option<secret::Secret> {
    let body: serde_json::Value = serde_json::from_slice(&response.body).ok()?;
    let account = if v2 {
        body.get("data")?
    } else {
        body.get("payload")?.get("user")?
    };
    let nested = if v2 { account.get("user") } else { None };
    let field = |key| {
        [Some(account), nested]
            .into_iter()
            .flatten()
            .filter_map(|value| value.get(key).and_then(serde_json::Value::as_str))
            .map(str::trim)
            .find(|value| !value.is_empty())
    };
    field("id")
        .map(|value| format!("id:{value}"))
        .or_else(|| {
            field(if v2 { "ingameName" } else { "ingame_name" })
                .map(|value| format!("name:{value}"))
        })
        .map(secret::Secret::new)
}
