//! The warframe.market presence socket.
//!
//! Status is not a REST resource: it is set over a WebSocket and holds for as long as the
//! connection does. That is the whole reason this is its own crate. `warframe-market` is
//! request/response over a `MarketTransport` trait, and a persistent connection with a background
//! thread and a reconnect loop is a different lifecycle that would infect its every test.
//!
//! Three statuses can be *set*: `online`, `ingame`, `invisible`. `offline` is observed-only:
//! going offline means closing the socket, and this crate spells it that way rather than sending a
//! value the server does not accept.
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

pub const SOCKET_URL: &str = "wss://ws.warframe.market/socket";
/// Connections without this subprotocol are refused by the server.
pub const SUBPROTOCOL: &str = "wfm";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Presence {
    Online,
    Ingame,
    Invisible,
}

impl Presence {
    pub const fn wire(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Ingame => "ingame",
            Self::Invisible => "invisible",
        }
    }

    /// The variant whose serde name is `value`.
    fn from_wire(value: &str) -> Option<Self> {
        use serde::de::IntoDeserializer;
        Self::deserialize(IntoDeserializer::<serde::de::value::Error>::into_deserializer(value))
            .ok()
    }
}

/// The credential, going out over a socket. Built with `serde_json` rather than by formatting:
/// a JWT is not ours to assume anything about the shape of, and one stray quote in it would
/// otherwise become a malformed frame the server answers with a close. The owned buffer wipes
/// the credential when the frame is dropped.
pub fn sign_in_frame(token: &str) -> Zeroizing<Vec<u8>> {
    #[derive(Serialize)]
    struct Payload<'a> {
        token: &'a str,
    }
    #[derive(Serialize)]
    struct Frame<'a> {
        route: &'static str,
        payload: Payload<'a>,
    }
    // Escaping can expand one input byte to six output bytes. Reserve before writing any
    // credential bytes so the vector never abandons a secret-bearing allocation as it grows.
    let capacity = token.len().saturating_mul(6).saturating_add(64);
    let mut frame = Zeroizing::new(Vec::with_capacity(capacity));
    serde_json::to_writer(
        &mut *frame,
        &Frame {
            route: "@wfm|cmd/auth/signIn",
            payload: Payload { token },
        },
    )
    .expect("serializing strings into a Vec cannot fail");
    frame
}

/// Clear a previous timed status when going invisible. Other statuses omit `duration`;
/// `activity` is omitted because it is rich presence and nobody asked for it.
pub fn set_status_frame(status: Presence) -> String {
    let mut payload = serde_json::json!({ "status": status.wire() });
    if status == Presence::Invisible {
        payload["duration"] = serde_json::Value::Null;
    }
    serde_json::json!({ "route": "@wfm|cmd/status/set", "payload": payload }).to_string()
}

/// The route a frame declares, if it is parseable JSON carrying one.
///
/// Every message on this socket names itself by route, so the server's several meanings (a
/// credential accepted or refused, a status committed, a report pushed) are told apart by
/// comparing it, and the comparison lives in the helpers rather than being re-typed.
fn route(frame: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(frame)
        .ok()
        .and_then(|parsed| Some(parsed.get("route")?.as_str()?.to_owned()))
}

/// Whether this frame is the server refusing the credential.
///
/// It answers a bad token with an error frame and then leaves the connection open, so nothing
/// about the socket itself says the sign-in failed. A client that only watched for the success
/// event would sit on that connection forever, signed in to nothing.
pub fn is_signin_refusal(frame: &str) -> bool {
    route(frame).is_some_and(|route| route == "@wfm|cmd/auth/signIn:error")
}

/// Whether this frame is the server accepting the credential.
///
/// Acceptance and refusal are both command replies, `signIn:ok` and `signIn:error`. The status
/// event is not a reply to signing in, and a fresh connection is not guaranteed one. The server
/// sends it when a status is *set*, not when a client *arrives*, so it cannot be the signal a
/// client waits for before asking for the status it holds.
pub fn is_sign_in_success(frame: &str) -> bool {
    route(frame).is_some_and(|route| route == "@wfm|cmd/auth/signIn:ok")
}

/// The status the server says it committed, from a frame that carries one.
///
/// The server is the source of truth here: this reads the committed value rather than the screen
/// echoing back whatever was asked for. The answer to a set is the command echo `set:ok` with the
/// status it just committed in its payload, which is what later sets in the same connection
/// receive. The event route arrives only at the start of a connection, announcing the status the
/// server held when the connection opened, so a client that read only the event would confirm the
/// first set and then hang on every later one.
pub fn committed_status(frame: &str) -> Option<Presence> {
    let parsed: serde_json::Value = serde_json::from_str(frame).ok()?;
    if !matches!(
        parsed.get("route")?.as_str()?,
        "@wfm|event/status/set" | "@wfm|cmd/status/set:ok"
    ) {
        return None;
    }
    let payload = parsed.get("payload")?;
    // The payload is observed as both the bare string and an object carrying it.
    let value = payload
        .as_str()
        .or_else(|| payload.get("status")?.as_str())?;
    Presence::from_wire(value)
}

#[cfg(feature = "live")]
mod live;
#[cfg(feature = "live")]
pub use live::StatusLink;

#[cfg(test)]
mod tests {
    use super::Presence;

    #[test]
    fn wire_names_agree_with_serde_and_from_wire() {
        for presence in [Presence::Online, Presence::Ingame, Presence::Invisible] {
            assert_eq!(
                serde_json::to_string(&presence).unwrap(),
                format!("\"{}\"", presence.wire())
            );
            assert_eq!(Presence::from_wire(presence.wire()), Some(presence));
        }
        assert_eq!(Presence::from_wire("Online"), None);
        assert_eq!(Presence::from_wire(""), None);
    }
}
