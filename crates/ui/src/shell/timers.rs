use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use slint::{Image, Model, SharedString};
use warframe_acquisition::CatalogIndex;

use super::{State, view};
use view::Page;

#[derive(Default)]
pub(super) struct CircuitArtwork {
    catalogue: Option<Weak<CatalogIndex>>,
    rewards: Vec<SharedString>,
    offer: Option<SharedString>,
    urls: HashMap<String, String>,
    images: HashMap<String, Image>,
}

fn offer_image(name: &str) -> Option<&'static str> {
    match name {
        "Zaw Riven Mod" | "Rifle Riven Mod" | "Shotgun Riven Mod" | "Kitgun Riven Mod" => {
            Some("OmegaMod.png")
        }
        "Umbra Forma Blueprint" => Some("FormaUmbra.png"),
        "50,000 Kuva" => Some("Kuva.png"),
        "30,000 Endo" => Some("EndoIconRenderLarge.png"),
        "3 Forma" => Some("GenericComponent.png"),
        _ => None,
    }
}

impl CircuitArtwork {
    fn update(
        &mut self,
        catalogue: Option<&Arc<CatalogIndex>>,
        rewards: Vec<SharedString>,
        offer: Option<SharedString>,
    ) -> bool {
        let same_catalogue = match (self.catalogue.as_ref(), catalogue) {
            (Some(current), Some(next)) => current.ptr_eq(&Arc::downgrade(next)),
            (None, None) => true,
            _ => false,
        };
        if same_catalogue && self.rewards == rewards && self.offer == offer {
            return false;
        }
        self.catalogue = catalogue.map(Arc::downgrade);
        self.rewards = rewards;
        self.offer = offer;
        let mut urls: HashMap<_, _> = catalogue
            .into_iter()
            .flat_map(|catalogue| catalogue.classified_items())
            .filter(|(_, item)| {
                self.rewards
                    .iter()
                    .any(|reward| reward.as_str() == item.name())
            })
            .filter_map(|(_, item)| {
                item.image_name()
                    .map(|image| (item.name().to_owned(), crate::present::artwork_url(image)))
            })
            .collect();
        if let Some(offer) = self.offer.as_ref()
            && let Some(image) = offer_image(offer)
        {
            urls.insert(offer.to_string(), crate::present::artwork_url(image));
        }
        let changed = self.urls != urls;
        self.images
            .retain(|url, _| urls.values().any(|wanted| wanted == url));
        self.urls = urls;
        changed
    }

    fn apply(
        &mut self,
        data: &crate::PageData,
        catalogue: Option<&Arc<CatalogIndex>>,
        collection: &mut crate::collection::CollectionView,
    ) -> bool {
        let circuit = data
            .sections
            .iter()
            .find(|section| section.title == "CIRCUIT");
        let traders = data
            .sections
            .iter()
            .find(|section| section.title == "TRADERS");
        let rewards = circuit
            .as_ref()
            .map(|section| {
                section
                    .circuit_normal
                    .iter()
                    .chain(section.circuit_steel.iter())
                    .map(|reward| reward.name)
                    .collect()
            })
            .unwrap_or_default();
        let offer = traders
            .as_ref()
            .and_then(|section| section.teshin_art.row_data(0))
            .map(|reward| reward.name);
        let changed = self.update(catalogue, rewards, offer);
        collection.set_relic_wanted(self.urls.values().cloned().collect());
        let now = Instant::now();
        let mut outstanding = false;
        let models = circuit
            .iter()
            .flat_map(|section| [&section.circuit_normal, &section.circuit_steel])
            .chain(traders.iter().map(|section| &section.teshin_art));
        for model in models {
            for (index, mut reward) in model.iter().enumerate() {
                if reward.has_image && !changed {
                    continue;
                }
                let Some(url) = self.urls.get(reward.name.as_str()).cloned() else {
                    if reward.has_image {
                        reward.image = Image::default();
                        reward.has_image = false;
                        model.set_row_data(index, reward);
                    }
                    continue;
                };
                let image = self
                    .images
                    .get(&url)
                    .cloned()
                    .or_else(|| collection.poll_relic_art(&url));
                if let Some(image) = image {
                    // Retain the current rotation across navigation even if the shared LRU is busy.
                    if self.images.len() < 9 {
                        self.images.insert(url, image.clone());
                    }
                    reward.image = image;
                    reward.has_image = true;
                    model.set_row_data(index, reward);
                } else {
                    outstanding = true;
                    if reward.has_image {
                        reward.image = Image::default();
                        reward.has_image = false;
                        model.set_row_data(index, reward);
                    }
                    collection.request_relic_art(&url, now);
                }
            }
        }
        outstanding
    }
}

impl State {
    pub(super) fn circuit_art(&self, data: &crate::PageData) -> bool {
        let slices = self.slices.borrow();
        self.circuit_artwork.borrow_mut().apply(
            data,
            slices.collection.overlay_data.catalog.as_ref(),
            &mut self.collection.borrow_mut(),
        )
    }
}

pub(super) fn start(state: &Rc<State>) -> slint::Timer {
    let weak = Rc::downgrade(state);
    if let Some(ui) = state.ui.upgrade() {
        ui.on_timer_target_current(move |identity| {
            weak.upgrade().is_some_and(|state| {
                let snapshot = state.runtime.snapshot();
                let next = view::page(Page::Timers, &snapshot.slices, &state.context()).timer_next;
                !identity.is_empty() && next.identity == identity
            })
        });
    }
    let timer = slint::Timer::default();
    let weak = Rc::downgrade(state);
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_secs(1),
        move || {
            if let Some(state) = weak.upgrade() {
                super::reminders::tick(&state);
            }
            if let Some(state) = weak.upgrade()
                && let Some(ui) = state.ui.upgrade()
                && ui.get_page() == Page::Timers.index() as i32
                && !ui.get_arbitrations_open()
            {
                let data = view::page(Page::Timers, &state.slices.borrow(), &state.context());
                let outstanding = state.circuit_art(&data);
                state.pages.set_row_data(Page::Timers.index(), data);
                if outstanding {
                    state.invalidate_artwork();
                }
            }
        },
    );
    timer
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::{ArtLoader, ArtTicket};
    use crate::shell::{Shell, ShellOptions};
    use crate::test_support::{Slot, SlotTicket, pixel, set_headless_platform};
    use crate::{CircuitReward, PageData, SectionData};
    use runtime::{Runtime, fake::FakeBackend};
    use slint::{ModelRc, VecModel};

    struct Held(Slot);

    impl ArtLoader for Held {
        fn request(&self, _url: &str) -> Result<Box<dyn ArtTicket>, thumbnails::Error> {
            Ok(Box::new(SlotTicket(self.0.clone())))
        }
    }

    fn page(name: &str) -> PageData {
        PageData {
            sections: ModelRc::new(VecModel::from(vec![SectionData {
                title: "CIRCUIT".into(),
                circuit_normal: ModelRc::new(VecModel::from(vec![CircuitReward {
                    name: name.into(),
                    ..Default::default()
                }])),
                ..Default::default()
            }])),
            ..Default::default()
        }
    }

    #[test]
    fn all_teshin_offers_have_artwork() {
        let anchor = 1_796_601_600_000;
        let week = 7 * 24 * 60 * 60 * 1000;
        for offset in 0..8 {
            let offer = runtime::worldstate::data::cycles::steel_path_offer(anchor + offset * week)
                .unwrap();
            assert!(offer_image(offer.item).is_some(), "{}", offer.item);
        }
    }

    #[test]
    fn standalone_teshin_art_loads_and_rotates() {
        set_headless_platform(false);
        let fake = Arc::new(FakeBackend::new());
        let shell = Shell::new(
            Runtime::start(fake.backends()).unwrap(),
            ShellOptions::default(),
        )
        .unwrap();
        let slot = Slot::default();
        shell.set_test_loader(Box::new(Held(slot.clone())));
        let page = |name: &str| PageData {
            sections: ModelRc::new(VecModel::from(vec![SectionData {
                title: "TRADERS".into(),
                teshin_art: ModelRc::new(VecModel::from(vec![CircuitReward {
                    name: name.into(),
                    ..Default::default()
                }])),
                ..Default::default()
            }])),
            ..Default::default()
        };
        let first = page("30,000 Endo");
        assert!(shell.state.circuit_art(&first));
        *slot.borrow_mut() = Some(pixel([12, 34, 56, 255]));
        shell.state.circuit_art(&first);
        assert!(
            first
                .sections
                .row_data(0)
                .unwrap()
                .teshin_art
                .row_data(0)
                .unwrap()
                .has_image
        );
        let next = page("50,000 Kuva");
        assert!(shell.state.circuit_art(&next));
        assert!(
            !next
                .sections
                .row_data(0)
                .unwrap()
                .teshin_art
                .row_data(0)
                .unwrap()
                .has_image
        );
        assert_eq!(shell.state.circuit_artwork.borrow().urls.len(), 1);
        assert!(shell.state.circuit_artwork.borrow().urls["50,000 Kuva"].contains("Kuva.png"));
    }

    #[test]
    fn completion_wake_updates_circuit_and_retains_current_rotation() {
        set_headless_platform(false);
        let fake = Arc::new(FakeBackend::new());
        let shell = Shell::new(
            Runtime::start(fake.backends()).unwrap(),
            ShellOptions::default(),
        )
        .unwrap();
        let catalog = Arc::new(CatalogIndex::from_wfcd_json(br#"[
            {"uniqueName":"/Lotus/Powersuits/Ash","name":"Ash","type":"Warframe","category":"Warframes","masterable":true,"imageName":"ash.png"},
            {"uniqueName":"/Lotus/Powersuits/Frost","name":"Frost","type":"Warframe","category":"Warframes","masterable":true,"imageName":"frost.png"}
        ]"#).unwrap());
        Arc::make_mut(&mut shell.state.slices.borrow_mut().collection)
            .overlay_data
            .catalog = Some(catalog);
        let slot = Slot::default();
        shell.set_test_loader(Box::new(Held(slot.clone())));
        let ui = shell.window();
        ui.set_page(Page::Timers.index() as i32);
        let data = page("Ash");
        shell
            .state
            .pages
            .set_row_data(Page::Timers.index(), data.clone());
        let reward = || {
            data.sections
                .row_data(0)
                .unwrap()
                .circuit_normal
                .row_data(0)
                .unwrap()
        };

        ui.invoke_artwork_ready();
        assert!(!reward().has_image);
        *slot.borrow_mut() = Some(pixel([12, 34, 56, 255]));
        ui.invoke_artwork_ready();
        assert!(
            reward().has_image,
            "completion must update the visible model immediately"
        );

        // A newly projected page can reuse the retained image even after the shared cache is gone.
        *shell.state.collection.borrow_mut() = crate::collection::CollectionView::new(None);
        let rebuilt = page("Ash");
        shell
            .state
            .pages
            .set_row_data(Page::Timers.index(), rebuilt.clone());
        ui.invoke_artwork_ready();
        assert!(
            rebuilt
                .sections
                .row_data(0)
                .unwrap()
                .circuit_normal
                .row_data(0)
                .unwrap()
                .has_image
        );

        let next = page("Frost");
        shell.state.pages.set_row_data(Page::Timers.index(), next);
        ui.invoke_artwork_ready();
        assert!(shell.state.circuit_artwork.borrow().images.is_empty());
    }
}
