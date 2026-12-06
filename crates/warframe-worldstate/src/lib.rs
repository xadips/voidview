//! DE's public worldstate: a blocking, transport-testable client, tolerant parser and pure
//! time-based cycle calculations. See `THIRD_PARTY_NOTICES` for data and formula attribution.
//! No async client or third-party worldstate service.

#![forbid(unsafe_code)]

mod client;
pub mod cycles;
mod model;
pub mod names;
mod parse;

pub use client::{
    Client, FetchError, MAX_BODY_BYTES, Response, Transport, TransportError, WORLDSTATE_URL,
};
#[cfg(feature = "live")]
pub use client::{HttpTransport, USER_AGENT};
pub use cycles::{Cycle, CycleKind, Phase};
pub use model::{
    Alert, Archimedea, ArchimedeaKind, ArchimedeaMission, ArchimedeaRisk, ChallengeKind, Circuit,
    DailyDeal, Fissure, Invasion, InvasionSide, Nightwave, NightwaveChallenge, Reward, Sortie,
    SortieMission, Trader, Window, Worldstate,
};
pub use parse::{ParseError, parse};
