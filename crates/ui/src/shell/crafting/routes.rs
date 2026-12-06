//! Owned relic routes for Foundry parts, with the same evidence the Mastery Helper shows.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use runtime::collection::CollectionSlice;
use runtime::mastery_helper::relics::{self, Availability, Route, Routes};
use warframe_acquisition::{CatalogIndex, RelicRewardIndex};

/// The badge, its accessible evidence and the owned routes (one per exact refinement) of a part.
pub(in crate::shell) struct Summary {
    pub badge: String,
    pub evidence: String,
    /// Whether owned counts could be read at all; false renders the "?" badge.
    pub available: bool,
    pub routes: Vec<Route>,
}

/// `canonical` is the catalogue's component identity (see `relics::canonical_path`).
pub(in crate::shell) fn summarize(routes: &Routes, canonical: &str) -> Summary {
    let unique = routes
        .for_component(canonical)
        .iter()
        .map(|route| (route.path.as_str(), route))
        .collect::<BTreeMap<_, _>>();
    let count = unique
        .values()
        .fold(0_u32, |total, route| total.saturating_add(route.count));
    let (badge, evidence, available) = match routes.availability {
        Availability::Available {
            ownership_complete, ..
        } => {
            let mut evidence = if ownership_complete {
                format!("{count} owned relics")
            } else {
                format!("{count} observed relics; inventory coverage incomplete")
            };
            let unresolved = routes.unresolved_for_component(canonical);
            if !unresolved.is_empty() {
                evidence.push_str("; route coverage incomplete for ");
                evidence.push_str(
                    &unresolved
                        .iter()
                        .take(3)
                        .copied()
                        .collect::<Vec<_>>()
                        .join(", "),
                );
                if unresolved.len() > 3 {
                    evidence.push_str(&format!(" and {} more", unresolved.len() - 3));
                }
            }
            (format!("×{count}"), evidence, true)
        }
        _ => (
            "?".to_owned(),
            "owned relic count unavailable".to_owned(),
            false,
        ),
    };
    Summary {
        badge,
        evidence,
        available,
        routes: unique.into_values().cloned().collect(),
    }
}

/// Everything a Foundry projection needs to decorate parts that can drop from relics.
pub(super) struct RelicView<'a> {
    pub catalog: &'a CatalogIndex,
    /// Canonical component path to the reward label relics list for it.
    pub drops: &'a BTreeMap<String, String>,
    pub routes: &'a Routes,
    /// Tree line ids whose relic list is expanded.
    pub open: &'a BTreeSet<String>,
}

pub(super) struct Part<'a> {
    pub canonical: &'a str,
    pub reward: &'a str,
    pub summary: Summary,
}

impl RelicView<'_> {
    pub fn canonical<'b>(&'b self, path: &'b str) -> &'b str {
        relics::canonical_path(self.catalog, path)
    }

    /// None for parts that no relic drops, which get no badge at all.
    pub fn part<'b>(&'b self, path: &'b str) -> Option<Part<'b>> {
        let canonical = self.canonical(path);
        let reward = self.drops.get(canonical)?;
        Some(Part {
            canonical,
            reward,
            summary: summarize(self.routes, canonical),
        })
    }
}

type RoutesKey = (
    Arc<CatalogIndex>,
    Option<Arc<RelicRewardIndex>>,
    Option<(Arc<[runtime::collection::CollectionRow]>, bool)>,
);

/// Public drop data and owned routes, recomputed only when their inputs are replaced.
#[derive(Default)]
pub(super) struct RelicCache {
    drops_key: Option<(Arc<CatalogIndex>, Option<Arc<RelicRewardIndex>>)>,
    drops: Arc<BTreeMap<String, String>>,
    routes_key: Option<RoutesKey>,
    routes: Option<Arc<Routes>>,
}

pub(super) struct Inputs {
    pub drops: Arc<BTreeMap<String, String>>,
    pub routes: Arc<Routes>,
}

fn same_index(a: &Option<Arc<RelicRewardIndex>>, b: &Option<Arc<RelicRewardIndex>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

impl RelicCache {
    pub fn inputs(&mut self, collection: &CollectionSlice) -> Option<Inputs> {
        let catalog = collection.overlay_data.catalog.as_ref()?;
        let index = collection
            .relic_catalog
            .as_ref()
            .map(|read| read.index.clone());
        let fresh = !self.drops_key.as_ref().is_some_and(|(old, old_index)| {
            Arc::ptr_eq(old, catalog) && same_index(old_index, &index)
        });
        if fresh {
            self.drops = Arc::new(relics::droppable_rewards(catalog, index.as_deref()));
            self.drops_key = Some((catalog.clone(), index.clone()));
        }
        let holdings = crate::shell::relics::holdings(collection);
        let held = holdings.map(|held| (held.rows.clone(), held.absence_known));
        let same_routes = self.routes.is_some()
            && self
                .routes_key
                .as_ref()
                .is_some_and(|(old, old_index, old_held)| {
                    Arc::ptr_eq(old, catalog)
                        && same_index(old_index, &index)
                        && match (old_held, &held) {
                            (Some((a, known_a)), Some((b, known_b))) => {
                                Arc::ptr_eq(a, b) && known_a == known_b
                            }
                            (None, None) => true,
                            _ => false,
                        }
                });
        if !same_routes {
            self.routes = Some(Arc::new(relics::query(catalog, index.as_deref(), holdings)));
            self.routes_key = Some((catalog.clone(), index, held));
        }
        Some(Inputs {
            drops: self.drops.clone(),
            routes: self.routes.clone()?,
        })
    }
}
