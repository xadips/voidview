use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use slint::{Model, SharedString};
use warframe_acquisition::CatalogIndex;

use super::{State, view};
use view::Page;

#[derive(Default)]
pub(super) struct CircuitArtwork {
    catalogue: Option<Weak<CatalogIndex>>,
    rewards: Vec<SharedString>,
    urls: HashMap<String, String>,
}

impl CircuitArtwork {
    fn update(&mut self, catalogue: Option<&Arc<CatalogIndex>>, rewards: Vec<SharedString>) {
        let same_catalogue = match (self.catalogue.as_ref(), catalogue) {
            (Some(current), Some(next)) => current.ptr_eq(&Arc::downgrade(next)),
            (None, None) => true,
            _ => false,
        };
        if same_catalogue && self.rewards == rewards {
            return;
        }
        self.catalogue = catalogue.map(Arc::downgrade);
        self.rewards = rewards;
        self.urls = catalogue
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
    }
}

impl State {
    pub(super) fn circuit_art(&self, data: &crate::PageData) {
        let mut collection = self.collection.borrow_mut();
        let Some(section) = data
            .sections
            .iter()
            .find(|section| section.title == "CIRCUIT")
        else {
            collection.set_relic_wanted(Default::default());
            return;
        };
        let slices = self.slices.borrow();
        let mut artwork = self.circuit_artwork.borrow_mut();
        artwork.update(
            slices.collection.overlay_data.catalog.as_ref(),
            section
                .circuit_normal
                .iter()
                .chain(section.circuit_steel.iter())
                .map(|reward| reward.name)
                .collect(),
        );
        collection.set_relic_wanted(artwork.urls.values().cloned().collect());
        let now = Instant::now();
        for model in [&section.circuit_normal, &section.circuit_steel] {
            for (index, mut reward) in model.iter().enumerate() {
                let Some(url) = artwork.urls.get(reward.name.as_str()) else {
                    continue;
                };
                if let Some(image) = collection.poll_relic_art(url) {
                    reward.image = image;
                    reward.has_image = true;
                    model.set_row_data(index, reward);
                } else {
                    collection.request_relic_art(url, now);
                }
            }
        }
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
                state.circuit_art(&data);
                state.pages.set_row_data(Page::Timers.index(), data);
            }
        },
    );
    timer
}
