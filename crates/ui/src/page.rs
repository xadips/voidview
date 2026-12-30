//! Shell destinations and the slices each one observes.

use runtime::SliceId;

/// Shell destinations in navigation order.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Page {
    Collection,
    Foundry,
    Rewards,
    Market,
    Data,
    Rivens,
    Relics,
    Timers,
    Setup,
    Diagnostics,
}

impl Page {
    pub const ALL: [Self; 10] = [
        Self::Collection,
        Self::Foundry,
        Self::Relics,
        Self::Rewards,
        Self::Market,
        Self::Data,
        Self::Rivens,
        Self::Timers,
        Self::Setup,
        Self::Diagnostics,
    ];

    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|page| *page == self)
            .expect("every page is in ALL")
    }

    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Collection => ("COLLECTION", "collection"),
            Self::Foundry => ("FOUNDRY", "foundry"),
            Self::Rewards => ("REWARDS", "rewards"),
            Self::Market => ("MARKET", "market"),
            Self::Data => ("DATA", "data"),
            Self::Rivens => ("RIVENS", "rivens"),
            Self::Relics => ("RELICS", "relics"),
            Self::Timers => ("TIMERS", "timers"),
            Self::Setup => ("SETTINGS", "setup"),
            Self::Diagnostics => ("DIAGNOSTICS", "diagnostics"),
        }
    }

    pub fn title(self) -> &'static str {
        self.names().0
    }

    /// The `--page` argument.
    pub fn slug(self) -> &'static str {
        self.names().1
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "settings" => return Some(Self::Setup),
            "selling" => return Some(Self::Market),
            _ => {}
        }
        Self::ALL.into_iter().find(|page| page.slug() == slug)
    }

    pub fn feeds(self) -> &'static [SliceId] {
        match self {
            Self::Collection | Self::Foundry => {
                &[SliceId::Collection, SliceId::Mastery, SliceId::Health]
            }
            Self::Rewards => &[
                SliceId::Setup,
                SliceId::Reward,
                SliceId::Kiosk,
                SliceId::Health,
            ],
            Self::Market => &[
                SliceId::Selling,
                SliceId::Market,
                SliceId::Health,
                SliceId::Collection,
                SliceId::Mastery,
            ],
            Self::Data => &[SliceId::Data, SliceId::Setup],
            Self::Rivens => &[SliceId::Rivens, SliceId::Setup],
            Self::Relics => &[SliceId::Collection, SliceId::Health],
            Self::Timers => &[
                SliceId::Worldstate,
                SliceId::Arbitrations,
                SliceId::Health,
                SliceId::Collection,
                SliceId::Mastery,
            ],
            Self::Setup => &[SliceId::Setup, SliceId::Health],
            Self::Diagnostics => &SliceId::ALL,
        }
    }
}
