//! What the parser produces. Times are Unix milliseconds; names are already resolved to English.

use crate::cycles::{self, Cycle};

/// A rotation DE publishes as a time window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Window {
    pub activation_ms: i64,
    pub expiry_ms: i64,
}

impl Window {
    pub const fn remaining_ms(&self, now_ms: i64) -> i64 {
        self.expiry_ms - now_ms
    }

    pub const fn is_active(&self, now_ms: i64) -> bool {
        self.activation_ms <= now_ms && now_ms < self.expiry_ms
    }
}

/// One mission of a Sortie or Archon Hunt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SortieMission {
    pub mission_type: String,
    /// The Sortie's modifier; Archon Hunt missions have none.
    pub modifier: Option<String>,
    /// `Name (Planet)`.
    pub node: String,
}

/// The daily Sortie, or the weekly Archon Hunt (same shape).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sortie {
    pub window: Window,
    pub boss: String,
    pub faction: Option<String>,
    pub missions: Vec<SortieMission>,
}

/// The Circuit's weekly choices.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Circuit {
    pub window: Window,
    /// The Normal Circuit's Warframes (`EXC_NORMAL`).
    pub warframes: Vec<String>,
    /// The Steel Path Circuit's weapons (`EXC_HARD`).
    pub weapons: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchimedeaKind {
    /// `CT_LAB`.
    Deep,
    /// `CT_HEX`.
    Temporal,
}

impl ArchimedeaKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Deep => "Deep Archimedea",
            Self::Temporal => "Temporal Archimedea",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArchimedeaMission {
    pub faction: String,
    pub mission_type: String,
    /// The normal difficulty's deviation, as words made from its key.
    pub deviation: String,
    /// Risks of the normal difficulty, then the extra ones the hard difficulty adds.
    pub risks: Vec<ArchimedeaRisk>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArchimedeaRisk {
    pub name: String,
    pub hard: bool,
}

/// Deep or Temporal Archimedea.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Archimedea {
    pub kind: ArchimedeaKind,
    pub window: Window,
    pub missions: Vec<ArchimedeaMission>,
    /// The personal modifiers (`Variables`), as words made from their keys.
    pub modifiers: Vec<String>,
}

/// Baro Ki'Teer or the Prime Resurgence vendor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Trader {
    pub name: String,
    /// `Name (Planet)` of the relay or hub.
    pub location: String,
    pub window: Window,
    /// How many items the manifest lists (empty until the trader has arrived).
    pub item_count: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChallengeKind {
    Daily,
    Weekly,
    /// The Elite Weekly challenge.
    Elite,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NightwaveChallenge {
    /// Made from the challenge's path: the language table is not vendored.
    pub name: String,
    pub kind: ChallengeKind,
    pub window: Window,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Nightwave {
    pub season: i64,
    /// The season's own name when known, otherwise words made from its tag.
    pub name: String,
    pub window: Window,
    pub challenges: Vec<NightwaveChallenge>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DailyDeal {
    pub item: String,
    pub window: Window,
    pub original_price: i64,
    pub sale_price: i64,
    pub discount_percent: i64,
    pub total: i64,
    pub sold: i64,
}

/// What an alert or an invasion side pays.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Reward {
    pub credits: i64,
    /// `Name` or `Name x3`.
    pub items: Vec<String>,
    /// The game path of each entry in `items`, in the same order.
    pub item_paths: Vec<String>,
}

impl Reward {
    pub fn is_empty(&self) -> bool {
        self.credits == 0 && self.items.is_empty()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Alert {
    pub window: Window,
    pub node: String,
    pub mission_type: String,
    pub faction: String,
    pub min_level: i64,
    pub max_level: i64,
    pub reward: Reward,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InvasionSide {
    pub faction: String,
    pub reward: Reward,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Invasion {
    pub activation_ms: i64,
    pub node: String,
    pub attacker: InvasionSide,
    pub defender: InvasionSide,
    /// An infestation outbreak: the attacker is the Infested.
    pub vs_infestation: bool,
    /// Runs so far; negative when the defender leads.
    pub count: i64,
    pub goal: i64,
    pub completed: bool,
    /// The reference's `completion`: where the bar stands, 0 to 100, and 100 less it is the
    /// defender's share. 50 is even between two factions; against an infestation outbreak it
    /// is 100 less the defenders' progress (the invasion ends when the defenders reach 100).
    pub completion_percent: f64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fissure {
    pub window: Window,
    pub node: String,
    pub mission_type: String,
    /// The faction holding the node.
    pub enemy: String,
    /// `Lith` .. `Omnia`.
    pub tier: String,
    /// 1 to 6; 0 when the tier is unknown.
    pub tier_num: u8,
    /// A Steel Path fissure.
    pub hard: bool,
    /// A Railjack void storm.
    pub storm: bool,
}

/// Everything parsed from one worldstate.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Worldstate {
    /// The payload's own `Time`, Unix seconds.
    pub time_s: i64,
    /// `CetusSyndicate`'s expiry, which drives Cetus, Cambion Drift and Zariman.
    pub bounty_end_ms: Option<i64>,
    pub sortie: Option<Sortie>,
    pub archon_hunt: Option<Sortie>,
    pub circuit: Option<Circuit>,
    pub archimedea: Vec<Archimedea>,
    pub baro: Option<Trader>,
    pub resurgence: Option<Trader>,
    pub nightwave: Option<Nightwave>,
    pub daily_deals: Vec<DailyDeal>,
    pub alerts: Vec<Alert>,
    pub invasions: Vec<Invasion>,
    pub fissures: Vec<Fissure>,
    /// Entries (or whole sections) that could not be read and were left out.
    pub skipped: usize,
}

impl Worldstate {
    /// The open-world cycles at `now_ms`.
    pub fn cycles(&self, now_ms: i64) -> Vec<Cycle> {
        cycles::all(now_ms, self.bounty_end_ms)
    }
}
