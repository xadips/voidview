//! Map opaque market item IDs to collection paths and contextual listing fields. Orders cannot be
//! reconciled by display name: `GET /v2/items` publishes the `gameRef` path that joins the two.

use std::collections::{HashMap, HashSet};

mod ambassador;
mod part_blueprints;
mod variants;

use serde::Deserialize;

use crate::{API_V2, MarketError, MarketRequest, MarketTransport, Method};

/// Maximum accepted item payload size, bounding response allocation.
pub const MAX_ITEMS_BYTES: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
struct ItemsResponse {
    data: Vec<ItemRecord>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemRecord {
    id: String,
    #[serde(default)]
    slug: Option<String>,
    /// The `/Lotus/` path. Absent for retired items that no longer exist in the game.
    #[serde(default)]
    game_ref: Option<String>,
    /// Present when one market item stands for several collection rows. A relic publishes one
    /// entry with four refinements, and the collection holds each refinement separately.
    #[serde(default)]
    subtypes: Option<Vec<String>>,
    /// The four fields that make a listing's shape contextual. Each is present exactly when the
    /// item supports that dimension, and the POST that omits the matching field is rejected.
    #[serde(default)]
    max_rank: Option<u32>,
    #[serde(default)]
    max_charges: Option<u32>,
    #[serde(default)]
    max_amber_stars: Option<u32>,
    #[serde(default)]
    max_cyan_stars: Option<u32>,
    #[serde(default)]
    bulk_tradable: bool,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    i18n: HashMap<String, ItemNames>,
}

#[derive(Deserialize)]
struct ItemNames {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct SetResponse {
    data: SetData,
}

#[derive(Deserialize)]
struct SetData {
    id: String,
    items: Vec<SetRecord>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetRecord {
    id: String,
    slug: String,
    #[serde(default)]
    game_ref: Option<String>,
    #[serde(default)]
    set_root: bool,
    #[serde(default)]
    set_parts: Vec<String>,
    #[serde(default)]
    quantity_in_set: Option<u32>,
    #[serde(default)]
    tradable: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SetMember {
    pub item_id: String,
    pub quantity: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MarketSet {
    pub members: Vec<SetMember>,
}

/// A collection row's market listing. Context fields (`rank`, `subtype`, `per_trade`) are set
/// only when the API requires them. Bulk listings use one copy; the market site owns batch size.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Listing<'a> {
    pub item_id: &'a str,
    pub rank: Option<u32>,
    pub subtype: Option<&'a str>,
    pub per_trade: Option<u32>,
}

/// What the table says about one item's order dimensions: enough to build and check a buy order
/// without a collection row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ItemShape<'a> {
    pub name: &'a str,
    /// A vetted public slug, as [`MarketItems::public_slug`].
    pub slug: Option<&'a str>,
    /// `Some` for every ranked item (mods and arcanes): the highest rank an order may name.
    pub max_rank: Option<u32>,
    pub subtypes: &'a [String],
    /// Whether an order must declare a per-trade size.
    pub bulk_tradable: bool,
    /// Whether an order must declare socketed star counts or charges, which this app never asks
    /// for.
    pub star_counted: bool,
    pub is_set: bool,
}

/// What an `itemId` means, for as many items as warframe.market publishes.
#[derive(Clone, Debug, Default)]
pub struct MarketItems {
    entries: HashMap<String, ItemEntry>,
    by_path: HashMap<String, Vec<String>>,
    by_name: HashMap<String, Vec<String>>,
}

#[derive(Clone, Debug)]
struct ItemEntry {
    catalog_path: Option<String>,
    name: Option<String>,
    slug: Option<String>,
    /// Whether this item's path can stand for one collection row. See `path_is_comparable`.
    comparable: bool,
    /// The fusion ceiling a ranked listing is measured against. `Some` for every mod and arcane.
    max_rank: Option<u32>,
    /// The subtypes the entry publishes, empty when it has none. A relic's are its four
    /// refinements; anything else here is a variant split the path alone cannot resolve.
    subtypes: Vec<String>,
    /// Whether a listing must declare socketed star counts no collection row knows.
    star_counted: bool,
    /// Whether a listing must declare a per-trade size.
    bulk_tradable: bool,
    is_set: bool,
}

impl MarketItems {
    /// A path exists even when its identity is ambiguous or unsupported; callers must not use
    /// an alias to bypass that refusal.
    pub fn contains_path(&self, path: &str) -> bool {
        self.by_path.contains_key(path)
    }

    pub fn from_response(body: &[u8]) -> Result<Self, MarketError> {
        let response =
            serde_json::from_slice::<ItemsResponse>(body).map_err(|_| MarketError::Malformed)?;
        let entries: HashMap<String, ItemEntry> = response
            .data
            .into_iter()
            .map(|record| {
                if record.id.trim().is_empty() {
                    return Err(MarketError::Malformed);
                }
                let name = record
                    .i18n
                    .get("en")
                    .map(|names| names.name.clone())
                    .filter(|name| !name.trim().is_empty());
                // Read before `game_ref` is moved out below.
                let star_counted = record.max_amber_stars.is_some()
                    || record.max_cyan_stars.is_some()
                    || record.max_charges.is_some();
                let is_set = record.tags.iter().any(|tag| tag == "set")
                    || name
                        .as_deref()
                        .is_some_and(|name| name.trim().ends_with(" Set"));
                let catalog_path = record
                    .game_ref
                    .filter(|path| path.starts_with("/Lotus/"))
                    .map(|path| {
                        variants::normalize_market_path(
                            record.slug.as_deref(),
                            path,
                            record.max_rank.is_some()
                                && record.subtypes.as_ref().is_none_or(Vec::is_empty)
                                && !star_counted
                                && !is_set
                                && name.is_some(),
                        )
                    });
                let mut comparable = path_is_comparable(
                    catalog_path.as_deref(),
                    name.as_deref(),
                    record.subtypes.as_deref(),
                );
                comparable &= !is_set;
                let subtypes = record.subtypes.unwrap_or_default();
                Ok((
                    record.id,
                    ItemEntry {
                        catalog_path,
                        name,
                        slug: record.slug,
                        comparable,
                        max_rank: record.max_rank,
                        subtypes,
                        star_counted,
                        bulk_tradable: record.bulk_tradable,
                        is_set,
                    },
                ))
            })
            .try_fold(HashMap::new(), |mut entries, entry| {
                let (id, entry) = entry?;
                if entries.insert(id, entry).is_some() {
                    return Err(MarketError::Malformed);
                }
                Ok(entries)
            })?;
        let mut by_path: HashMap<String, Vec<String>> = HashMap::new();
        let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
        for (id, entry) in &entries {
            if let Some(path) = &entry.catalog_path {
                by_path.entry(path.clone()).or_default().push(id.clone());
            }
            if let Some(name) = &entry.name {
                by_name.entry(name.clone()).or_default().push(id.clone());
            }
        }
        Ok(Self {
            entries,
            by_path,
            by_name,
        })
    }

    pub fn fetch(transport: &dyn MarketTransport) -> Result<Self, MarketError> {
        let response = transport.send(MarketRequest {
            method: Method::Get,
            url: format!("{API_V2}/items"),
            // Public. Sending the credential would spend the account's identity on a request that
            // does not need it, and on the one request large enough to be worth caching publicly.
            token: None,
            body: None,
        })?;
        match response.status {
            200..=299 if response.body.len() <= MAX_ITEMS_BYTES => {
                let items = Self::from_response(&response.body)?;
                if !items.entries.iter().any(|(id, entry)| {
                    !id.is_empty() && entry.catalog_path.is_some() && entry.name.is_some()
                }) {
                    Err(MarketError::Malformed)
                } else {
                    Ok(items)
                }
            }
            200..=299 => Err(MarketError::Malformed),
            429 => Err(MarketError::RateLimited),
            _ => Err(MarketError::Unreachable),
        }
    }

    /// The collection's own identity for this order's item, when the market publishes one.
    ///
    /// `None` is a real answer and not a failure: it is what makes an order unverifiable rather
    /// than wrongly flagged.
    pub fn catalog_path(&self, item_id: &str) -> Option<&str> {
        self.entries.get(item_id)?.catalog_path.as_deref()
    }

    /// Whether an owned quantity for this item can be read off the collection at all.
    ///
    /// `false` is not an error and not a missing entry: it says the market's identity for this
    /// item and the collection's identity for a row are not the same kind of thing, so no
    /// comparison between them means anything. The caller owes such an order `Unverifiable`.
    pub fn comparable(&self, item_id: &str) -> bool {
        self.entries.get(item_id).is_some_and(|entry| {
            entry.comparable
                && (!variants::is_galvanized_slug(entry.slug.as_deref())
                    || (variants::valid_galvanized(entry)
                        && entry
                            .catalog_path
                            .as_deref()
                            .and_then(|path| self.by_path.get(path))
                            .is_some_and(|ids| ids.len() == 1)))
        })
    }

    /// Resolve a collection row to a listing. IDs use a bare path for unranked holdings,
    /// `path#rank` for ranked copies, and a tier-suffixed path for relic refinements. Ranked rows
    /// resolve at rank zero or max; selling may resolve intermediate ranks. Ambiguous subtypes and
    /// Ayatan star counts are refused because the collection cannot identify one holding exactly.
    pub fn listing_for(&self, id: &str, at_max: bool) -> Option<Listing<'_>> {
        let (path, row_rank) = match id.split_once('#') {
            None => (id, None),
            // A suffix that is not a number names a row the inventory never writes; it is
            // nothing's listing, not the unranked stack's.
            Some((path, suffix)) => (path, Some(suffix.parse::<u32>().ok()?)),
        };
        if row_rank.is_none()
            && let Some(listing) = self
                .ambassador_holding(path)
                .or_else(|| self.part_blueprint_holding(path))
                .or_else(|| self.variant_holding(path))
        {
            return Some(listing);
        }
        if let Some((item_id, entry)) = self.entry_for_path(path) {
            return entry.listing(item_id, row_rank, at_max);
        }
        let (base, tier) = refinement_of(path)?;
        let (item_id, entry) = self.entry_for_path(base)?;
        if row_rank.is_some() || entry.max_rank.is_some() || entry.star_counted {
            return None;
        }
        // The subtype is read from the entry's own vocabulary rather than the tier mapping, so
        // the answer can only be a word the market itself publishes, and a relic-shaped entry
        // whose subtypes are not refinements answers nothing, same as on the exact-match path.
        let subtype = entry
            .subtypes
            .iter()
            .find(|published| published.as_str() == tier)?;
        Some(Listing {
            item_id,
            rank: None,
            subtype: Some(subtype.as_str()),
            per_trade: entry.bulk_tradable.then_some(1),
        })
    }

    /// Resolve a holding without confusing a set with its built item or selecting arbitrarily
    /// among multiple public identities. The row's rank must fit the public ceiling.
    pub fn holding_listing(&self, id: &str) -> Option<Listing<'_>> {
        let (path, rank) = match id.split_once('#') {
            Some((path, rank)) => (path, Some(rank.parse::<u32>().ok()?)),
            None => (id, None),
        };
        if rank.is_none()
            && let Some(listing) = self
                .ambassador_holding(path)
                .or_else(|| self.part_blueprint_holding(path))
                .or_else(|| self.variant_holding(path))
        {
            return Some(listing);
        }
        let (base, tier) =
            refinement_of(path).map_or((path, None), |(base, tier)| (base, Some(tier)));
        let mut matches = self
            .by_path
            .get(base)?
            .iter()
            .filter(|id| !self.entries[*id].is_set);
        let id = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        let entry = &self.entries[id];
        entry.name.as_ref()?;
        if let Some(tier) = tier {
            if rank.is_some() || entry.max_rank.is_some() {
                return None;
            }
            let subtype = entry.subtypes.iter().find(|s| s.as_str() == tier)?;
            if entry.star_counted {
                return None;
            }
            return Some(Listing {
                item_id: id,
                rank: None,
                subtype: Some(subtype),
                per_trade: entry.bulk_tradable.then_some(1),
            });
        }
        if let Some(rank) = rank
            && entry.max_rank.is_none_or(|max| rank > max)
        {
            return None;
        }
        if rank == Some(0) {
            return entry.listing(id, None, false);
        }
        entry.listing(id, rank, rank.is_some())
    }

    /// A vetted public catalogue slug, never an inventory-derived URL segment.
    pub fn public_slug(&self, id: &str) -> Option<&str> {
        let slug = self.entries.get(id)?.slug.as_deref()?;
        valid_public_slug(slug).then_some(slug)
    }

    /// Lot-size dimension used by the public order book for this catalogue item.
    pub fn public_lot_size(&self, id: &str) -> Option<u32> {
        self.entries.get(id)?.bulk_tradable.then_some(1)
    }

    pub fn set_slug(&self, id: &str) -> Option<&str> {
        self.entries
            .get(id)?
            .is_set
            .then(|| self.public_slug(id))
            .flatten()
    }

    pub fn fetch_set(
        &self,
        transport: &dyn MarketTransport,
        root_id: &str,
        slug: &str,
    ) -> Result<MarketSet, MarketError> {
        self.fetch_set_data(transport, root_id, slug)
            .map(|(set, _)| set)
    }

    /// Fetches validated public data together with the body for a public-only cache.
    pub fn fetch_set_data(
        &self,
        transport: &dyn MarketTransport,
        root_id: &str,
        slug: &str,
    ) -> Result<(MarketSet, Vec<u8>), MarketError> {
        if self.set_slug(root_id) != Some(slug) {
            return Err(MarketError::Malformed);
        }
        let response = transport.send(MarketRequest {
            method: Method::Get,
            url: format!("{API_V2}/item/{slug}/set"),
            token: None,
            body: None,
        })?;
        match response.status {
            200..=299 if response.body.len() <= MAX_SET_BYTES => self
                .parse_set_response(root_id, slug, &response.body)
                .map(|set| (set, response.body)),
            429 => Err(MarketError::RateLimited),
            400..=499 => Err(MarketError::Rejected),
            200..=299 => Err(MarketError::Malformed),
            _ => Err(MarketError::Unreachable),
        }
    }

    /// Revalidates a cached public bundle against the current bulk item table.
    pub fn parse_set_response(
        &self,
        root_id: &str,
        slug: &str,
        body: &[u8],
    ) -> Result<MarketSet, MarketError> {
        if self.set_slug(root_id) != Some(slug) || body.len() > MAX_SET_BYTES {
            return Err(MarketError::Malformed);
        }
        let response: SetResponse =
            serde_json::from_slice(body).map_err(|_| MarketError::Malformed)?;
        if response.data.id != root_id
            || response.data.items.len() < 2
            || response.data.items.len() > 128
        {
            return Err(MarketError::Malformed);
        }
        let root = self.entries.get(root_id).ok_or(MarketError::Malformed)?;
        let typed_root = supports_part_variants(root);
        if !root.subtypes.is_empty() && !typed_root {
            return Err(MarketError::Malformed);
        }
        let mut ids = HashSet::new();
        let mut members = Vec::new();
        let mut root_parts = None;
        for item in response.data.items {
            if !ids.insert(item.id.clone()) || !item.tradable {
                return Err(MarketError::Malformed);
            }
            let entry = self.entries.get(&item.id).ok_or(MarketError::Malformed)?;
            if entry.slug.as_deref() != Some(item.slug.as_str())
                || entry.catalog_path.as_deref() != item.game_ref.as_deref()
                || entry.name.is_none()
            {
                return Err(MarketError::Malformed);
            }
            if item.set_root {
                if item.id != root_id || item.slug != slug || !entry.is_set || root_parts.is_some()
                {
                    return Err(MarketError::Malformed);
                }
                root_parts = Some(item.set_parts);
            } else {
                let path = item.game_ref.as_deref().ok_or(MarketError::Malformed)?;
                let listing = if typed_root && supports_part_variants(entry) {
                    self.component_listing_variant(path, "blueprint")
                } else {
                    self.holding_listing(path)
                };
                if entry.is_set || listing.is_none_or(|listing| listing.item_id != item.id) {
                    return Err(MarketError::Malformed);
                }
                let quantity = item
                    .quantity_in_set
                    .filter(|n| *n > 0)
                    .ok_or(MarketError::Malformed)?;
                members.push(SetMember {
                    item_id: item.id,
                    quantity,
                });
            }
        }
        let parts = root_parts.ok_or(MarketError::Malformed)?;
        let part_ids: HashSet<_> = parts.iter().cloned().collect();
        if part_ids.len() != parts.len() || part_ids != ids || members.is_empty() {
            return Err(MarketError::Malformed);
        }
        Ok(MarketSet { members })
    }

    /// A distinct, unambiguous public set identity for a catalogue parent.
    pub fn set_listing(&self, path: &str) -> Option<Listing<'_>> {
        if path == ambassador::ROOT
            && let Some(listing) = self.set_listing_variant(path, Some("blueprint"))
            && self.set_slug(listing.item_id) == Some("ambassador_set")
        {
            return Some(listing);
        }
        self.set_listing_variant(path, None)
    }

    /// Resolve a set with a published blueprint or crafted subtype.
    pub fn set_listing_variant(&self, path: &str, subtype: Option<&str>) -> Option<Listing<'_>> {
        let ids = self.by_path.get(path)?;
        if ids.iter().any(|id| self.entries[id].name.is_none())
            || (subtype.is_some() && ids.iter().filter(|id| self.entries[*id].is_set).count() != 1)
        {
            return None;
        }
        let mut matches = ids.iter().filter_map(|id| {
            let entry = &self.entries[id];
            if !entry.is_set || entry.star_counted || entry.max_rank.is_some() {
                return None;
            }
            let subtype = match subtype {
                None if entry.subtypes.is_empty() => None,
                Some(subtype) if supports_part_variants(entry) => Some(
                    entry
                        .subtypes
                        .iter()
                        .find(|value| value.as_str() == subtype)?
                        .as_str(),
                ),
                _ => return None,
            };
            Some(Listing {
                item_id: id,
                rank: None,
                subtype,
                per_trade: entry.bulk_tradable.then_some(1),
            })
        });
        let one = matches.next()?;
        (matches.next().is_none() && self.name(one.item_id).is_some()).then_some(one)
    }

    /// Resolve a canonical market component path to one of its published part subtypes.
    pub fn component_listing_variant(&self, path: &str, subtype: &str) -> Option<Listing<'_>> {
        let (id, entry) = self.entry_for_path(path)?;
        if entry.name.is_none()
            || entry.star_counted
            || entry.max_rank.is_some()
            || !supports_part_variants(entry)
        {
            return None;
        }
        let subtype = entry
            .subtypes
            .iter()
            .find(|value| value.as_str() == subtype)?;
        Some(Listing {
            item_id: id,
            rank: None,
            subtype: Some(subtype),
            per_trade: entry.bulk_tradable.then_some(1),
        })
    }

    /// Dump records use only the name and dimensions. Ambiguous identities cannot be priced.
    pub fn quote_identity_is_unique(&self, listing: &Listing<'_>) -> bool {
        let Some(name) = self.name(listing.item_id) else {
            return false;
        };
        let Some(ids) = self.by_name.get(name) else {
            return false;
        };
        let mut matches = ids.iter().filter(|id| {
            let entry = &self.entries[*id];
            let rank_matches = match listing.rank {
                Some(rank) => entry.max_rank.is_some_and(|max| rank <= max),
                None => entry.max_rank.is_none(),
            };
            let subtype_matches = match listing.subtype {
                Some(subtype) => entry.subtypes.iter().any(|s| s == subtype),
                None => entry.subtypes.is_empty(),
            };
            rank_matches && subtype_matches
        });
        matches.next().is_some_and(|id| id == listing.item_id) && matches.next().is_none()
    }

    /// The entry whose `gameRef` is exactly this path, if the market publishes one.
    fn entry_for_path(&self, path: &str) -> Option<(&str, &ItemEntry)> {
        let mut matches = self.by_path.get(path)?.iter().filter_map(|id| {
            let entry = &self.entries[id];
            (!entry.is_set).then_some((id.as_str(), entry))
        });
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }

    /// Resolve an order to exactly one collection row. Returns `None` for unknown or ambiguous
    /// identities, unsupported contextual fields, and holdings the collection cannot distinguish;
    /// callers must treat these as unverifiable rather than claim ownership or offer edits.
    pub fn row_of(
        &self,
        item_id: &str,
        rank: Option<u32>,
        subtype: Option<&str>,
    ) -> Option<String> {
        if let Some(row) = self
            .ambassador_row(item_id, rank, subtype)
            .or_else(|| self.part_blueprint_row(item_id, rank, subtype))
            .or_else(|| self.variant_row(item_id, rank, subtype))
        {
            return Some(row);
        }
        let entry = self.entries.get(item_id)?;
        if variants::is_galvanized_slug(entry.slug.as_deref()) && !self.comparable(item_id) {
            return None;
        }
        // Star counts are known only to the sculpture itself; its orders name no row.
        if entry.star_counted {
            return None;
        }
        // A set's path names the built item; the rows a seller holds are its parts. Same refusal
        // `path_is_comparable` makes, read from the entry's own name, so a set order is never
        // attributed to a row the collection cannot carry.
        if entry.is_set {
            return None;
        }
        if !entry.subtypes.is_empty() {
            // Only a relic's subtypes are refinements of one path; anything else is a variant
            // split, and the subtype cannot say which row the order is about.
            let path = entry.catalog_path.as_deref()?;
            if !path.contains("/Projections/") {
                return None;
            }
            let subtype = subtype?;
            if !entry.subtypes.iter().any(|published| published == subtype) {
                return None;
            }
            let tier = tier_suffix(subtype)?;
            return Some(format!("{path}{tier}"));
        }
        let path = entry.catalog_path.as_deref()?;
        // Contextual fields on an entry that publishes none are not this collection's row.
        if subtype.is_some() {
            return None;
        }
        match (entry.max_rank, rank) {
            // A plain item's row is the path itself.
            (None, None) => Some(path.to_owned()),
            // The unranked stack is the bare path; a maxed copy is its own ranked row.
            (Some(_), Some(0)) => Some(path.to_owned()),
            (Some(max), Some(rank)) if rank == max => Some(format!("{path}#{rank}")),
            // A part-ranked copy is quoted at neither end; a rank on an unranked item or the
            // absence of one on a ranked card names nothing the collection holds.
            _ => None,
        }
    }

    pub fn name(&self, item_id: &str) -> Option<&str> {
        self.entries.get(item_id)?.name.as_deref()
    }

    /// The order dimensions of a named item. `None` for an unknown id or one with no name.
    pub fn shape(&self, item_id: &str) -> Option<ItemShape<'_>> {
        self.entries.get(item_id).and_then(|entry| {
            Some(ItemShape {
                name: entry.name.as_deref()?,
                slug: self.public_slug(item_id),
                max_rank: entry.max_rank,
                subtypes: &entry.subtypes,
                bulk_tradable: entry.bulk_tradable,
                star_counted: entry.star_counted,
                is_set: entry.is_set,
            })
        })
    }

    /// Every named item with its id and shape, in no particular order.
    pub fn shapes(&self) -> impl Iterator<Item = (&str, ItemShape<'_>)> {
        self.entries
            .keys()
            .filter_map(|id| Some((id.as_str(), self.shape(id)?)))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn supports_part_variants(entry: &ItemEntry) -> bool {
    entry.subtypes.len() == 2
        && entry.subtypes.iter().any(|value| value == "blueprint")
        && entry.subtypes.iter().any(|value| value == "crafted")
}

impl ItemEntry {
    /// The listing for a row whose path is this entry's own `gameRef`.
    fn listing<'a>(
        &self,
        item_id: &'a str,
        row_rank: Option<u32>,
        at_max: bool,
    ) -> Option<Listing<'a>> {
        // Star counts are known only to the sculpture itself. Publishing a guess would sell an
        // empty one the player may not be holding.
        if self.star_counted {
            return None;
        }
        // A subtyped entry reached by its own path is a variant split (the atragraph mods)
        // and the path cannot say which variant the row holds. A relic never reaches here: the
        // collection holds only tier-suffixed paths, never the base one this would match.
        if !self.subtypes.is_empty() {
            return None;
        }
        if row_rank.is_some_and(|rank| self.max_rank.is_none_or(|max| rank > max)) {
            return None;
        }
        let rank = match (self.max_rank.is_some(), row_rank, at_max) {
            (false, _, _) => None,
            // The unranked stack lists at rank zero, one of the two ranks the market quotes.
            (true, None, _) => Some(0),
            // A maxed copy lists at its ceiling, the other quoted rank.
            (true, Some(rank), true) => Some(rank),
            // A copy held part-way up is quoted at neither end; there is no listing to publish.
            (true, Some(_), false) => return None,
        };
        Some(Listing {
            item_id,
            rank,
            subtype: None,
            per_trade: self.bulk_tradable.then_some(1),
        })
    }
}

/// Largest accepted item-set response body.
pub const MAX_SET_BYTES: usize = 512 * 1024;

/// A relic refinement's two vocabularies: the metal tier the game suffixes onto the path, and the
/// lowercase subtype the market publishes. These four pairs are the whole vocabulary in both
/// directions.
const REFINEMENTS: [(&str, &str); 4] = [
    ("Bronze", "intact"),
    ("Silver", "exceptional"),
    ("Gold", "flawless"),
    ("Platinum", "radiant"),
];

/// The base projection path and the market subtype a relic refinement path names, or `None` for
/// any path that is not one.
///
/// The game writes a relic's refinement as a metal tier on the end of the path; the market
/// publishes it as a lowercase subtype.
fn refinement_of(path: &str) -> Option<(&str, &str)> {
    if !path.contains("/Projections/") {
        return None;
    }
    REFINEMENTS
        .into_iter()
        .find_map(|(suffix, subtype)| path.strip_suffix(suffix).map(|base| (base, subtype)))
}

/// The metal tier a market subtype puts back on a relic's path, the reverse direction of
/// `refinement_of`, over the same vocabulary.
fn tier_suffix(subtype: &str) -> Option<&'static str> {
    REFINEMENTS
        .into_iter()
        .find_map(|(suffix, word)| (word == subtype).then_some(suffix))
}

/// Whether `gameRef` identifies one collection row. Most paths join exactly; relic entries name
/// a base projection path while rows use tier-suffixed paths, and set entries name the built item
/// while rows are recipe parts. Subtyped entries are conservatively unverifiable because the path
/// cannot distinguish variants. A false ownership claim can mark a valid order missing and offer
/// to remove it, so ambiguous paths are refused.
fn path_is_comparable(path: Option<&str>, name: Option<&str>, subtypes: Option<&[String]>) -> bool {
    let Some(path) = path else { return false };
    if subtypes.is_some_and(|subtypes| !subtypes.is_empty()) {
        return false;
    }
    // Checked as well as the subtype list: a relic entry that ever ships without one is still a
    // base projection path, and the collection still holds only suffixed refinements.
    if path.contains("/Projections/") {
        return false;
    }
    !name.is_some_and(|name| name.trim().ends_with(" Set"))
}

pub(crate) fn valid_public_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 128
        && slug
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}
