use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use runtime::collection::ARTWORK_BASE_URL;
use runtime::relics::{BrowseRow, OwnedCount, Rarity};
use slint::{Model, ModelRc, VecModel};

use crate::collection::CollectionView;
use crate::{MainWindow, RelicBrowseArtwork, RelicBrowseCard, RelicBrowseDrop};

type ArtworkModel = ModelRc<RelicBrowseArtwork>;

#[derive(Default)]
pub(crate) struct RelicBrowserView {
    rows: Vec<BrowseRow>,
    artwork_models: HashMap<String, ArtworkModel>,
    dirty: bool,
    target: Option<(String, String)>,
    search: String,
    scroll_revision: i32,
}

fn empty_artwork() -> ArtworkModel {
    ModelRc::new(VecModel::from(vec![RelicBrowseArtwork::default()]))
}

fn artwork_for_name(name: Option<&str>, models: &HashMap<String, ArtworkModel>) -> ArtworkModel {
    name.and_then(|name| models.get(name).cloned())
        .unwrap_or_else(empty_artwork)
}

fn card(
    row: &BrowseRow,
    art: &HashMap<String, ArtworkModel>,
    target: Option<&(String, String)>,
    search: &str,
) -> RelicBrowseCard {
    let selected = target.filter(|(path, _)| row.refinement_paths.contains(path));
    let ownership = match row.owned {
        Some(OwnedCount {
            count,
            complete: true,
        }) => format!("Owned {count}"),
        Some(OwnedCount {
            count,
            complete: false,
        }) => format!("Observed {count}"),
        None => "Owned unknown".to_owned(),
    };
    let availability = match row.vaulted {
        Some(true) => "Vaulted",
        Some(false) => "Unvaulted",
        None => "Availability unknown",
    };
    let needle = search.trim().to_lowercase();
    let artwork = artwork_for_name(row.image_name.as_deref(), art);
    let mut rewards = row
        .drops
        .iter()
        .enumerate()
        .map(|(index, drop)| {
            let (rarity, rarity_code) = match drop.rarity {
                Rarity::Common => ("Common", 1),
                Rarity::Uncommon => ("Uncommon", 2),
                Rarity::Rare => ("Rare", 3),
                Rarity::Unknown => ("Rarity unknown", 0),
            };
            RelicBrowseDrop {
                name: drop.name.clone().into(),
                rarity: rarity.into(),
                rarity_code,
                original_index: index as i32,
                match_kind: if needle.is_empty() {
                    0
                } else {
                    let name = drop.name.to_lowercase();
                    if name == needle {
                        2
                    } else if name.contains(&needle) {
                        1
                    } else {
                        0
                    }
                },
                artwork: artwork_for_name(drop.image_name.as_deref(), art),
            }
        })
        .collect::<Vec<_>>();
    rewards.sort_by_key(|reward| std::cmp::Reverse(reward.match_kind));
    let drops = rewards
        .iter()
        .map(|reward| {
            format!(
                "{} · {}{}",
                reward.name,
                reward.rarity,
                match reward.match_kind {
                    2 => " · Exact match",
                    1 => " · Match",
                    _ => "",
                }
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let detail = format!(
        "{}; {ownership}; {availability}; {}possible drops: {drops}",
        row.name,
        selected.map_or_else(String::new, |(_, name)| format!("selected {name}; ")),
    );
    RelicBrowseCard {
        name: row.name.clone().into(),
        ownership: ownership.into(),
        availability: availability.into(),
        artwork,
        rewards: ModelRc::new(VecModel::from(rewards)),
        accessible_detail: detail.into(),
        highlighted: selected.is_some(),
        selected_refinement: selected
            .map_or_else(String::new, |(_, name)| name.clone())
            .into(),
    }
}

impl RelicBrowserView {
    pub(crate) fn target_changed(&self, target: &Option<(String, String)>) -> bool {
        &self.target != target
    }
    pub(crate) fn set_scroll_revision(&mut self, revision: i32) -> bool {
        let changed = self.scroll_revision != revision;
        self.scroll_revision = revision;
        changed
    }
    pub(crate) fn set_search(&mut self, search: &str) {
        let search = search.trim().to_lowercase();
        if self.search != search {
            self.search = search;
            self.dirty = true;
        }
    }
    pub(crate) fn set_target(&mut self, target: Option<(String, String)>) {
        if self.target != target {
            self.target = target;
            self.dirty = true;
        }
    }
    pub(crate) fn set_rows(&mut self, rows: Vec<BrowseRow>) {
        if self.rows != rows {
            self.rows = rows;
            self.dirty = true;
        }
    }

    fn wanted_artwork_names(&self, compact: bool) -> impl Iterator<Item = &String> {
        self.rows.iter().flat_map(move |row| {
            row.image_name.iter().chain(
                row.drops
                    .iter()
                    .filter(move |_| !compact)
                    .filter_map(|drop| drop.image_name.as_ref()),
            )
        })
    }

    pub(crate) fn startup_artwork_urls(&self, compact: bool) -> impl Iterator<Item = String> + '_ {
        self.wanted_artwork_names(compact)
            .map(|name| format!("{ARTWORK_BASE_URL}{name}"))
    }

    pub(crate) fn tick(
        &mut self,
        ui: &MainWindow,
        collection: &mut CollectionView,
        request_art: bool,
    ) {
        let compact = ui.get_density_preference() == 2;
        if self.dirty {
            let names = self
                .wanted_artwork_names(false)
                .cloned()
                .collect::<HashSet<_>>();
            self.artwork_models.retain(|name, _| names.contains(name));
            for name in names {
                self.artwork_models
                    .entry(name.clone())
                    .or_insert_with(empty_artwork);
            }
        }
        let mut seen = HashSet::new();
        let mut wanted = self
            .wanted_artwork_names(compact)
            .filter(|&name| request_art && seen.insert(name))
            .filter_map(|name| {
                let model = &self.artwork_models[name];
                if model.row_data(0).is_some_and(|row| row.has_image) {
                    return None;
                }
                Some((model.clone(), format!("{ARTWORK_BASE_URL}{name}")))
            })
            .collect::<Vec<_>>();
        collection.set_relic_wanted(wanted.iter().map(|(_, url)| url.clone()).collect());
        wanted.retain(|(model, url)| {
            if let Some(image) = collection.poll_relic_art(url) {
                model.set_row_data(
                    0,
                    RelicBrowseArtwork {
                        has_image: true,
                        image,
                    },
                );
                false
            } else {
                true
            }
        });
        let mut pending = wanted
            .iter()
            .filter(|(_, url)| collection.art_pending(url))
            .count();
        let now = Instant::now();
        for (_, url) in wanted {
            let existing = collection.art_pending(&url);
            if existing || pending < 8 {
                collection.request_relic_art(&url, now);
                if !existing && collection.art_pending(&url) {
                    pending += 1;
                }
            }
        }
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let cards: Vec<_> = self
            .rows
            .iter()
            .map(|row| {
                card(
                    row,
                    &self.artwork_models,
                    self.target.as_ref(),
                    &self.search,
                )
            })
            .collect();
        ui.set_relic_browse_cards(ModelRc::from(Rc::new(VecModel::from(cards))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::{ArtLoader, ArtTicket};
    use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
    use runtime::relics::BrowseDrop;
    use slint::{ComponentHandle, Model, PhysicalSize};
    use std::cell::RefCell;
    use std::sync::Arc;
    use thumbnails::Error;

    type Held = Rc<RefCell<Option<thumbnails::Outcome>>>;

    struct MockLoader {
        requests: Rc<RefCell<Vec<(String, Held)>>>,
    }
    struct MockTicket(Held);

    impl ArtTicket for MockTicket {
        fn result(&self) -> Option<thumbnails::Outcome> {
            self.0.borrow_mut().take()
        }
    }
    impl ArtLoader for MockLoader {
        fn request(&self, url: &str) -> Result<Box<dyn ArtTicket>, Error> {
            let result = Rc::new(RefCell::new(None));
            self.requests
                .borrow_mut()
                .push((url.into(), result.clone()));
            Ok(Box::new(MockTicket(result)))
        }
    }

    fn row(name: &str, image_name: &str) -> BrowseRow {
        BrowseRow {
            name: name.into(),
            refinement_paths: Vec::new(),
            image_name: Some(image_name.into()),
            vaulted: None,
            owned: None,
            drops: vec![BrowseDrop {
                name: "Example reward".into(),
                rarity: Rarity::Unknown,
                path: None,
                image_name: Some(image_name.into()),
            }],
        }
    }

    #[test]
    fn partial_counts_show_observed_values_without_lower_bound_symbols() {
        let mut entry = row("Lith A", "Lith.png");
        entry.owned = Some(OwnedCount {
            count: 3,
            complete: false,
        });
        assert_eq!(
            card(&entry, &HashMap::new(), None, "").ownership,
            "Observed 3"
        );
        entry.owned = Some(OwnedCount {
            count: 0,
            complete: false,
        });
        assert_eq!(
            card(&entry, &HashMap::new(), None, "").ownership,
            "Observed 0"
        );
        entry.owned = None;
        assert_eq!(
            card(&entry, &HashMap::new(), None, "").ownership,
            "Owned unknown"
        );
    }

    #[test]
    fn reward_matches_follow_trimmed_case_insensitive_search_and_rank_exact_first() {
        let mut entry = row("Lith A", "Lith.png");
        entry.drops.push(BrowseDrop {
            name: "Example reward blueprint".into(),
            rarity: Rarity::Rare,
            path: None,
            image_name: None,
        });
        let result = card(&entry, &HashMap::new(), None, "  EXAMPLE REWARD ");
        assert_eq!(result.rewards.row_data(0).unwrap().match_kind, 2);
        assert_eq!(result.rewards.row_data(1).unwrap().match_kind, 1);
        let reordered = card(&entry, &HashMap::new(), None, "blueprint");
        assert_eq!(reordered.rewards.row_data(0).unwrap().original_index, 1);
        assert_eq!(reordered.rewards.row_data(1).unwrap().original_index, 0);
        assert!(
            result
                .accessible_detail
                .contains("Example reward · Rarity unknown · Exact match")
        );
        assert!(
            result
                .accessible_detail
                .contains("Example reward blueprint · Rare · Match")
        );
        for search in ["", "   ", "Lith A", "missing"] {
            let card = card(&entry, &HashMap::new(), None, search);
            assert!(card.rewards.iter().all(|reward| reward.match_kind == 0));
        }
    }

    #[test]
    fn artwork_is_deduplicated_and_abandoned_results_do_not_replace_new_cards() {
        slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
            mock_time: true,
            threading: false,
            renderer_name: Some("software".into()),
        })))
        .unwrap();
        let ui = MainWindow::new().unwrap();
        ui.set_pages(ModelRc::new(VecModel::from(vec![crate::PageData {
            route: "relics".into(),
            title: "RELICS".into(),
            ..Default::default()
        }])));
        ui.set_page(0);
        ui.window().set_size(PhysicalSize::new(900, 560));
        ui.show().unwrap();
        let requests = Rc::new(RefCell::new(Vec::new()));
        let mut collection = CollectionView::new(None);
        collection.set_test_loader(Box::new(MockLoader {
            requests: requests.clone(),
        }));
        let mut view = RelicBrowserView::default();
        view.set_rows(vec![row("Lith A", "Lith.png"), row("Lith B", "Lith.png")]);
        view.tick(&ui, &mut collection, true);
        assert_eq!(requests.borrow().len(), 1);
        assert_eq!(
            requests.borrow()[0].0,
            format!("{ARTWORK_BASE_URL}Lith.png")
        );
        assert!(
            ui.get_relic_browse_cards().iter().all(|card| !card
                .artwork
                .row_data(0)
                .unwrap()
                .has_image)
        );
        let mut rgba = Vec::new();
        for y in 0_i32..48 {
            for x in 0_i32..48 {
                let inside = (x - 24).pow(2) + (y - 24).pow(2) < 20_i32.pow(2);
                rgba.extend_from_slice(if inside {
                    &[180, 135, 45, 255]
                } else {
                    &[0, 0, 0, 0]
                });
            }
        }
        *requests.borrow()[0].1.borrow_mut() = Some(Ok(Arc::new(thumbnails::Thumbnail {
            width: 48,
            height: 48,
            rgba,
        })));
        view.tick(&ui, &mut collection, true);
        assert!(
            ui.get_relic_browse_cards().iter().all(|card| card
                .artwork
                .row_data(0)
                .unwrap()
                .has_image)
        );
        assert!(ui.get_relic_browse_cards().iter().all(|card| {
            card.rewards
                .row_data(0)
                .unwrap()
                .artwork
                .row_data(0)
                .unwrap()
                .has_image
        }));
        let snapshot = ui.window().take_snapshot().unwrap();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-output/relic-browser/relic-browser-returned-art.png");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = std::fs::File::create(path).unwrap();
        let mut encoder = png::Encoder::new(file, snapshot.width(), snapshot.height());
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(snapshot.as_bytes())
            .unwrap();

        view.set_rows(vec![row("Axi A", "Axi.png")]);
        view.tick(&ui, &mut collection, true);
        assert_eq!(requests.borrow().len(), 2);
        assert!(
            !ui.get_relic_browse_cards()
                .row_data(0)
                .unwrap()
                .artwork
                .row_data(0)
                .unwrap()
                .has_image
        );
        *requests.borrow()[1].1.borrow_mut() = Some(Err(Error::Network));
        view.tick(&ui, &mut collection, true);
        assert!(
            !ui.get_relic_browse_cards()
                .row_data(0)
                .unwrap()
                .artwork
                .row_data(0)
                .unwrap()
                .has_image
        );
        view.set_rows(Vec::new());
        view.tick(&ui, &mut collection, false);
        assert_eq!(ui.get_relic_browse_cards().row_count(), 0);
        assert!(view.artwork_models.is_empty());
        let mut many = row("Lith C", "many0.png");
        many.drops = (1..12)
            .map(|i| BrowseDrop {
                name: format!("Reward {i}"),
                rarity: Rarity::Unknown,
                path: None,
                image_name: Some(format!("many{i}.png")),
            })
            .collect();
        view.set_rows(vec![many]);
        view.tick(&ui, &mut collection, true);
        assert_eq!(requests.borrow().len(), 10, "at most eight new requests");
        let mut reordered = row("Lith D", "unused.png");
        reordered.image_name = None;
        reordered.drops = ["Other", "Target"]
            .into_iter()
            .map(|name| BrowseDrop {
                name: name.into(),
                rarity: Rarity::Unknown,
                path: None,
                image_name: Some(format!("{name}.png")),
            })
            .collect();
        view.set_search("target");
        view.set_rows(vec![reordered]);
        view.tick(&ui, &mut collection, true);
        for (url, ticket) in requests.borrow().iter().skip(10) {
            let width = if url.ends_with("Target.png") { 2 } else { 1 };
            *ticket.borrow_mut() = Some(Ok(Arc::new(thumbnails::Thumbnail {
                width,
                height: 1,
                rgba: vec![255; width as usize * 4],
            })));
        }
        view.tick(&ui, &mut collection, true);
        let rewards = ui.get_relic_browse_cards().row_data(0).unwrap().rewards;
        assert_eq!(rewards.row_data(0).unwrap().name, "Target");
        assert_eq!(
            rewards
                .row_data(0)
                .unwrap()
                .artwork
                .row_data(0)
                .unwrap()
                .image
                .size()
                .width,
            2
        );
        assert_eq!(
            rewards
                .row_data(1)
                .unwrap()
                .artwork
                .row_data(0)
                .unwrap()
                .image
                .size()
                .width,
            1
        );
        let mut compact_row = row("Compact relic", "compact-relic.png");
        compact_row.drops[0].image_name = Some("compact-reward.png".into());
        view.set_rows(vec![compact_row]);
        ui.set_density_preference(2);
        let before = requests.borrow().len();
        view.tick(&ui, &mut collection, true);
        assert_eq!(requests.borrow().len(), before + 1);
        assert!(requests.borrow()[before].0.ends_with("compact-relic.png"));
        ui.set_density_preference(0);
        view.tick(&ui, &mut collection, true);
        assert_eq!(requests.borrow().len(), before + 2);
        assert!(
            requests.borrow()[before + 1]
                .0
                .ends_with("compact-reward.png")
        );
        ui.hide().unwrap();
    }
}
