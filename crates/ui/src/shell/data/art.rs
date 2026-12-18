//! Disk-only artwork for the two Data views. Catalogue matching and cache reads run off-thread.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use slint::{ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer};
use warframe_acquisition::CatalogIndex;

use super::super::State;
use crate::{DataModel, DataTrade, MainWindow, TurnoverModel};

type Lookup = BTreeMap<String, Option<String>>;
type Results = (Arc<Lookup>, Vec<(String, Option<thumbnails::Thumbnail>)>);

pub(super) fn marked_rank(part: &str) -> Option<(&str, usize)> {
    let part = part.trim();
    let marks: Vec<_> = part
        .chars()
        .rev()
        .take_while(|c| matches!(c, '\u{e0aa}' | '\u{e0a8}'))
        .collect();
    if marks.is_empty() {
        return None;
    }
    Some((
        part.trim_end_matches(['\u{e0aa}', '\u{e0a8}']).trim_end(),
        marks.iter().filter(|c| **c == '\u{e0aa}').count(),
    ))
}
pub(super) fn clean_name(name: &str) -> String {
    name.split(", ")
        .map(|part| {
            let part = part.trim();
            if let Some((part, rank)) = marked_rank(part) {
                format!("{part} · Rank {rank}")
            } else if let Some((base, suffix)) = part.rsplit_once(" (") {
                if let Some((_, rank)) = suffix
                    .strip_suffix(')')
                    .and_then(|s| s.rsplit_once(" RANK "))
                    && !rank.is_empty()
                    && rank.chars().all(|c| c.is_ascii_digit())
                {
                    return format!("{base} · Rank {rank}");
                }
                part.to_owned()
            } else {
                part.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}
fn name_key(name: &str) -> String {
    let clean = clean_name(name);
    let name = clean
        .split(", ")
        .next()
        .unwrap_or(&clean)
        .split(" · ")
        .next()
        .unwrap_or(&clean)
        .trim()
        .to_lowercase();
    name.strip_suffix(" set").unwrap_or(&name).to_owned()
}
fn insert(lookup: &mut Lookup, name: &str, image: &str) {
    let entry = lookup
        .entry(name_key(name))
        .or_insert_with(|| Some(image.to_owned()));
    if entry.as_deref() != Some(image) {
        *entry = None;
    }
}
fn build_lookup(catalog: &CatalogIndex) -> Lookup {
    let mut lookup = BTreeMap::new();
    for (_, item) in catalog.items() {
        if let Some(image) = item.image_name() {
            insert(&mut lookup, item.name(), image);
        }
    }
    for recipe in catalog.recipes() {
        for component in &recipe.components {
            if let Some(image) = component
                .image_name
                .as_deref()
                .or_else(|| catalog.artwork_name(&component.path))
            {
                insert(&mut lookup, &component.name, image);
                if !component.name.starts_with(&recipe.parent_name) {
                    insert(
                        &mut lookup,
                        &format!("{} {}", recipe.parent_name, component.name),
                        image,
                    );
                }
            }
        }
    }
    for (_, tables) in catalog.relic_table_groups() {
        for table in tables {
            if let Some(image) = &table.image_name {
                insert(&mut lookup, &table.name, image);
            }
        }
    }
    lookup
}
pub(crate) struct Artwork {
    directory: Option<PathBuf>,
    wake: Arc<dyn Fn() + Send + Sync>,
    catalog: Option<Arc<CatalogIndex>>,
    images: HashMap<String, Option<Image>>,
    lookup: Option<Arc<Lookup>>,
    pending: Option<mpsc::Receiver<Results>>,
}
impl Artwork {
    pub(crate) fn clear(&mut self) {
        self.images.clear();
        self.pending = None;
    }

    pub(crate) fn new(directory: Option<PathBuf>, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            directory,
            wake,
            catalog: None,
            images: HashMap::new(),
            lookup: None,
            pending: None,
        }
    }
}
fn load_trade_images(trades: &ModelRc<DataTrade>, images: &HashMap<String, Option<Image>>) {
    for (i, mut row) in trades.iter().enumerate() {
        if !row.has_image
            && let Some(Some(image)) =
                images.get(row.item.split(", ").next().unwrap_or(row.item.as_str()))
        {
            row.image = image.clone();
            row.has_image = true;
            trades.set_row_data(i, row.clone());
        }
        if !row.has_image2
            && let Some(name) = row.item.split(", ").nth(1)
            && let Some(Some(image)) = images.get(name)
        {
            row.image2 = image.clone();
            row.has_image2 = true;
            trades.set_row_data(i, row);
        }
    }
}
impl State {
    pub(crate) fn tick_data_art(&self, ui: &MainWindow) -> bool {
        let mut art = self.data_art.borrow_mut();
        let catalog = self.slices.borrow().collection.overlay_data.catalog.clone();
        let Some(catalog) = catalog else { return false };
        if !art
            .catalog
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, &catalog))
        {
            art.catalog = Some(catalog.clone());
            art.images.clear();
            art.lookup = None;
            art.pending = None;
        }
        let completed = art.pending.as_ref().map(|receiver| receiver.try_recv());
        match completed {
            Some(Ok((lookup, results))) => {
                art.lookup = Some(lookup);
                for (name, image) in results {
                    let image = image.map(|image| {
                        let mut pixels =
                            SharedPixelBuffer::<Rgba8Pixel>::new(image.width, image.height);
                        pixels.make_mut_bytes().copy_from_slice(&image.rgba);
                        Image::from_rgba8(pixels)
                    });
                    art.images.insert(name, image);
                }
                art.pending = None;
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                art.pending = None;
            }
            _ => {}
        }
        let data = ui.global::<DataModel>();
        let turnover = ui.global::<TurnoverModel>();
        let trades = data.get_trades();
        let sales = data.get_sales();
        let purchases = data.get_purchases();
        let market = turnover.get_rows();
        let names: BTreeSet<String> = trades
            .iter()
            .flat_map(|r| {
                r.item
                    .split(", ")
                    .take(2)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .chain(sales.iter().map(|r| r.name.to_string()))
            .chain(purchases.iter().map(|r| r.name.to_string()))
            .chain(market.iter().map(|r| r.name.to_string()))
            .collect();
        load_trade_images(&trades, &art.images);
        for model in [sales, purchases] {
            for (i, mut row) in model.iter().enumerate() {
                if !row.has_image
                    && let Some(Some(image)) = art.images.get(row.name.as_str())
                {
                    row.image = image.clone();
                    row.has_image = true;
                    model.set_row_data(i, row);
                }
            }
        }
        for (i, mut row) in market.iter().enumerate() {
            if !row.has_image
                && let Some(Some(image)) = art.images.get(row.name.as_str())
            {
                row.image = image.clone();
                row.has_image = true;
                market.set_row_data(i, row);
            }
        }
        let missing: Vec<_> = names
            .into_iter()
            .filter(|name| !art.images.contains_key(name))
            .collect();
        if art.pending.is_none()
            && !missing.is_empty()
            && let Some(directory) = art.directory.clone()
        {
            if art.images.len() > 200 {
                art.images.clear();
            }
            let (send, receive) = mpsc::sync_channel(1);
            let wake = art.wake.clone();
            let lookup = art.lookup.clone();
            if std::thread::Builder::new()
                .name("data-art-cache".into())
                .spawn(move || {
                    let lookup = lookup.unwrap_or_else(|| Arc::new(build_lookup(&catalog)));
                    let results = missing
                        .into_iter()
                        .map(|name| {
                            let image = lookup
                                .get(&name_key(&name))
                                .and_then(|image| image.as_ref())
                                .and_then(|image| {
                                    thumbnails::read_cached(
                                        &directory,
                                        &crate::present::artwork_url(image),
                                    )
                                });
                            (name, image)
                        })
                        .collect();
                    let _ = send.send((lookup, results));
                    wake();
                })
                .is_ok()
            {
                art.pending = Some(receive);
            }
        }
        art.pending.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matching_drops_variants_and_rejects_ambiguous_art() {
        assert_eq!(name_key("Wisp Prime Set · rank 0"), "wisp prime");
        assert_eq!(name_key("wisp prime set"), "wisp prime");
        assert_eq!(name_key("Focus Fire (RARE RANK 0)"), "focus fire");
        assert_eq!(
            clean_name("Focus Fire (RARE RANK )"),
            "Focus Fire (RARE RANK )"
        );
        assert_eq!(
            name_key("Arcane Universal Fallout \u{e0aa}\u{e0aa}\u{e0aa}\u{e0aa}\u{e0aa}"),
            "arcane universal fallout"
        );
        assert_eq!(
            name_key("Primed Fulmination (LEGENDARY RANK 10)"),
            "primed fulmination"
        );
        assert_eq!(
            clean_name("Arcane Universal Fallout \u{e0aa}\u{e0aa}\u{e0aa}\u{e0aa}\u{e0aa}"),
            "Arcane Universal Fallout · Rank 5"
        );
        assert_eq!(
            name_key("Quassus Prime Blade, Quassus Prime Handle"),
            "quassus prime blade"
        );
        let mut map = Lookup::new();
        insert(&mut map, "Example", "one.png");
        insert(&mut map, "Example", "two.png");
        assert_eq!(map["example"], None);
    }
}
