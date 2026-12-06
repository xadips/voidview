mod shell_tests;

mod foundry_tests;
mod market_art_tests;
mod navigation_tests;

mod startup_tests;

use super::*;
use crate::{
    shell::{Shell, ShellOptions},
    view::Page,
};
use i_slint_backend_testing::{
    ElementHandle, TestingBackend, TestingBackendOptions, mock_elapsed_time,
};
use runtime::{
    Runtime,
    access::{AccessIntent, AccessMode, PersistedSetup, Preferences},
    fake::FakeBackend,
};
use slint::{
    ComponentHandle, LogicalPosition, Model,
    platform::{Key, WindowEvent},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

type HeldResult = Rc<RefCell<Option<thumbnails::Outcome>>>;
type RecordedRequest = (String, Rc<Cell<bool>>, HeldResult);

#[derive(Default)]
struct FakeWork {
    requests: RefCell<Vec<RecordedRequest>>,
    busy: Cell<bool>,
    busy_url: RefCell<Option<String>>,
}
struct Held(Rc<FakeWork>);
struct HeldTicket {
    live: Rc<Cell<bool>>,
    result: Rc<RefCell<Option<thumbnails::Outcome>>>,
}
impl Drop for HeldTicket {
    fn drop(&mut self) {
        self.live.set(false);
    }
}
impl ArtTicket for HeldTicket {
    fn result(&self) -> Option<thumbnails::Outcome> {
        self.result.borrow_mut().take()
    }
}
impl ArtLoader for Held {
    fn request(&self, url: &str) -> Result<Box<dyn ArtTicket>, Error> {
        if self.0.busy.replace(false) {
            *self.0.busy_url.borrow_mut() = Some(url.to_owned());
            return Err(Error::Busy);
        }
        let live = Rc::new(Cell::new(true));
        let result = Rc::new(RefCell::new(None));
        self.0
            .requests
            .borrow_mut()
            .push((url.to_owned(), live.clone(), result.clone()));
        Ok(Box::new(HeldTicket { live, result }))
    }
}
fn test_row(id: usize) -> CollectionRow {
    CollectionRow {
        id: format!("/Lotus/Item/{id}"),
        name: format!("Item {id}"),
        image_name: Some(format!("{id}.png")),
        ..Default::default()
    }
}

fn finish_request(work: &FakeWork, url: &str, outcome: thumbnails::Outcome) {
    let requests = work.requests.borrow();
    let (_, _, result) = requests
        .iter()
        .rev()
        .find(|(name, live, _)| name == url && live.get())
        .expect("active request");
    *result.borrow_mut() = Some(outcome);
}

fn pixel() -> thumbnails::Outcome {
    Ok(Arc::new(thumbnails::Thumbnail {
        width: 1,
        height: 1,
        rgba: vec![12, 34, 56, 255],
    }))
}

#[test]
fn warmed_art_is_reused_across_foundry_navigation_and_catalogue_rows() {
    let work = Rc::new(FakeWork::default());
    let mut view = CollectionView::new(None);
    view.set_test_loader(Box::new(Held(work.clone())));
    let rows = vec![test_row(1), test_row(2)];
    view.set_warm_rows(&rows);
    view.tick_warm();
    assert_eq!(work.requests.borrow().len(), 2);
    for row in &rows {
        finish_request(&work, &row.image_url().unwrap(), pixel());
    }
    view.tick_warm();
    assert!(view.warm_pending.is_empty());
    view.rows = rows.clone();
    view.geometry(340.0, 190.0, 0.0);
    view.tick_art();
    assert_eq!(
        work.requests.borrow().len(),
        2,
        "warm images are already ready"
    );
    assert!(
        rows.iter()
            .all(|row| matches!(view.art.get(&row.image_url().unwrap()), Some(Art::Ready(_))))
    );
    view.clear();
    view.rows = rows.clone();
    view.tick_art();
    assert_eq!(
        work.requests.borrow().len(),
        2,
        "return uses resident images"
    );
    view.rows[0].id = "/Lotus/Different/Row".into();
    view.tick_art();
    assert_eq!(
        work.requests.borrow().len(),
        2,
        "same canonical URL is shared"
    );
    view.rows[0].image_name = Some("different.png".into());
    view.tick_art();
    assert_eq!(
        work.requests.borrow().len(),
        3,
        "changed URL requests fresh artwork"
    );
}

#[test]
fn warmed_next_page_has_all_twelve_images_at_first_projection() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let ui = MainWindow::new().unwrap();
    let work = Rc::new(FakeWork::default());
    let mut view = CollectionView::new(None);
    view.set_test_loader(Box::new(Held(work.clone())));
    let rows = (48..60).map(test_row).collect::<Vec<_>>();
    view.set_warm_rows(&rows);
    for _ in 0..6 {
        view.tick_warm();
        let pending = view.warm_pending.clone();
        assert_eq!(pending.len(), 2);
        for url in pending {
            finish_request(&work, &url, pixel());
        }
    }
    view.tick_warm();
    let before = work.requests.borrow().len();
    assert_eq!(before, 12);
    view.geometry(6.0 * 170.0, 190.0, 0.0);
    let slice = CollectionSlice {
        rows: rows.into(),
        query: CollectionQuery {
            page: 2,
            ..Default::default()
        },
        ..Default::default()
    };
    view.update(&ui, &slice, &slice.query, false, false, 0);
    view.tick(&ui);
    assert_eq!(
        ui.get_collection_cards()
            .iter()
            .filter(|card| card.has_image)
            .count(),
        12
    );
    assert_eq!(work.requests.borrow().len(), before);
}

#[test]
fn artwork_completion_updates_rows_without_replacing_card_model() {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let ui = MainWindow::new().unwrap();
    let work = Rc::new(FakeWork::default());
    let mut view = CollectionView::new(None);
    view.set_test_loader(Box::new(Held(work.clone())));
    view.geometry(340.0, 190.0, 0.0);
    let rows = vec![test_row(1), test_row(2)];
    let slice = CollectionSlice {
        rows: rows.clone().into(),
        ..Default::default()
    };
    view.update(&ui, &slice, &slice.query, false, false, 0);
    view.tick(&ui);
    let model = ui.get_collection_cards();
    assert!(!model.row_data(0).unwrap().has_image);
    finish_request(&work, &rows[0].image_url().unwrap(), pixel());
    view.tick(&ui);
    assert!(model == ui.get_collection_cards());
    assert!(model.row_data(0).unwrap().has_image);
    assert!(!model.row_data(1).unwrap().has_image);
}

#[test]
fn ingredient_art_uses_shared_cache_and_deduplicates_card_images() {
    let work = Rc::new(FakeWork::default());
    let mut view = CollectionView::new(None);
    view.set_test_loader(Box::new(Held(work.clone())));
    let row = test_row(1);
    let url = row.image_url().unwrap();
    view.rows = vec![row];
    view.geometry(170.0, 190.0, 0.0);
    view.set_extra_art(vec![url.clone(), url.clone()], false);
    view.tick_art();
    assert_eq!(work.requests.borrow().len(), 1);
    finish_request(&work, &url, pixel());
    view.tick_art();
    assert!(view.cached_art(&url).is_some());
    view.set_extra_art(Vec::new(), false);
    view.clear();
    view.set_extra_art(vec![url.clone()], false);
    view.tick_art();
    assert_eq!(work.requests.borrow().len(), 1);
    assert!(view.cached_art(&url).is_some());
}

#[test]
fn artwork_is_shared_across_startup_and_routes_and_outlives_recent_cache() {
    use crate::relic_browser::RelicBrowserView;
    use runtime::relics::{BrowseDrop, BrowseRow, Rarity};

    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
    let ui = MainWindow::new().unwrap();
    let work = Rc::new(FakeWork::default());
    let mut collection = CollectionView::new(None);
    collection.set_test_loader(Box::new(Held(work.clone())));
    let row = test_row(1);
    let url = row.image_url().unwrap();
    let name = row.image_name.clone();
    let mut startup = StartupArtwork::new(vec![url.clone()]);
    let slice = CollectionSlice {
        rows: vec![row].into(),
        ..Default::default()
    };
    collection.update(&ui, &slice, &slice.query, false, false, 0);
    collection.tick(&ui);
    collection.tick_startup_artwork(&mut startup);
    collection.set_extra_art(vec![url.clone()], true);
    collection.tick_art();

    let mut relics = RelicBrowserView::default();
    relics.set_rows(vec![BrowseRow {
        name: "Fixture relic".into(),
        refinement_paths: Vec::new(),
        image_name: name.clone(),
        vaulted: None,
        owned: None,
        drops: vec![BrowseDrop {
            name: "Fixture reward".into(),
            rarity: Rarity::Unknown,
            path: None,
            image_name: name,
        }],
    }]);
    relics.tick(&ui, &mut collection, true);
    assert_eq!(work.requests.borrow().len(), 1);
    let live = work.requests.borrow()[0].1.clone();
    collection.clear();
    relics.tick(&ui, &mut collection, false);
    assert!(live.get(), "startup still needs the result");
    relics.tick(&ui, &mut collection, true);

    finish_request(&work, &url, pixel());
    relics.tick(&ui, &mut collection, true);
    collection.tick_startup_artwork(&mut startup);
    assert_eq!(startup.progress(), (1, 1));
    assert!(!live.get());
    collection.update(&ui, &slice, &slice.query, false, false, 0);
    collection.tick(&ui);
    relics.tick(&ui, &mut collection, false);
    let relic = ui.get_relic_browse_cards().row_data(0).unwrap();
    let drop = relic.rewards.row_data(0).unwrap();
    assert!(relic.artwork == drop.artwork);
    let relic_pixels = relic.artwork.row_data(0).unwrap().image.to_rgba8().unwrap();
    let collection_pixels = ui
        .get_collection_cards()
        .row_data(0)
        .unwrap()
        .image
        .to_rgba8()
        .unwrap();
    assert_eq!(
        relic_pixels.as_bytes().as_ptr(),
        collection_pixels.as_bytes().as_ptr()
    );
    assert_eq!(work.requests.borrow().len(), 1);

    let tiny = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(1, 1));
    for index in 0..RECENT_ART_LIMIT {
        let url = format!("fixture-eviction-{index}");
        collection.art.insert(url.clone(), Art::Ready(tiny.clone()));
        collection.touch(&url);
    }
    assert!(collection.cached_art(&url).is_none());
    let retained = relic.artwork.row_data(0).unwrap().image.to_rgba8().unwrap();
    assert_eq!(
        retained.as_bytes().as_ptr(),
        relic_pixels.as_bytes().as_ptr()
    );
}

#[test]
fn slow_visible_art_does_not_stop_prefetch_and_filter_changes_cancel_it() {
    let work = Rc::new(FakeWork::default());
    let mut view = CollectionView::new(None);
    view.set_test_loader(Box::new(Held(work.clone())));
    let visible = test_row(1);
    view.rows = vec![visible.clone()];
    view.geometry(170.0, 190.0, 0.0);
    view.set_warm_rows(&(10..100).map(test_row).collect::<Vec<_>>());
    assert_eq!(view.warm.len(), WARM_ART_LIMIT);
    view.tick_art();
    view.tick_warm();
    let requests = work.requests.borrow();
    assert_eq!(requests.len(), 1 + WARM_IN_FLIGHT);
    assert_eq!(requests[0].0, visible.image_url().unwrap());
    let held_visible = requests[0].1.clone();
    let prefetched = requests[1].0.clone();
    let stale = requests[2].1.clone();
    drop(requests);
    finish_request(&work, &prefetched, pixel());
    view.tick_warm();
    assert!(held_visible.get());
    assert!(view.cached_art(&prefetched).is_some());
    assert_eq!(view.warm_pending.len(), WARM_IN_FLIGHT);
    view.set_warm_urls(Vec::new());
    view.rows = vec![test_row(2)];
    view.tick_art();
    view.tick_warm();
    assert!(!held_visible.get());
    assert!(!stale.get());
    assert!(view.warm_pending.is_empty());
}

#[test]
fn pending_warm_art_is_promoted_when_it_becomes_visible() {
    let work = Rc::new(FakeWork::default());
    let mut view = CollectionView::new(None);
    view.set_test_loader(Box::new(Held(work.clone())));
    let warm = test_row(48);
    let other = test_row(49);
    view.set_warm_rows(&[warm.clone(), other]);
    view.tick_warm();
    let requests = work.requests.borrow();
    let promoted = requests[0].1.clone();
    let canceled = requests[1].1.clone();
    drop(requests);
    // Prefetched work stays live when no cards are visible.
    view.rows.clear();
    view.tick_art();
    assert!(promoted.get());
    view.rows = vec![warm.clone()];
    view.geometry(170.0, 190.0, 0.0);
    view.tick_art();
    assert!(
        !promoted.get(),
        "the foreground waiter replaced the prefetch waiter"
    );
    assert!(canceled.get(), "other useful prefetch remains active");
    assert_eq!(work.requests.borrow().len(), 3);
    finish_request(&work, &warm.image_url().unwrap(), pixel());
    view.tick_art();
    assert!(view.cached_art(&warm.image_url().unwrap()).is_some());
}

#[test]
fn recent_art_is_bounded_and_failed_warmup_uses_retry_backoff() {
    let work = Rc::new(FakeWork::default());
    let mut view = CollectionView::new(None);
    view.set_test_loader(Box::new(Held(work.clone())));
    for id in 0..(RECENT_ART_LIMIT + 1) {
        let row = test_row(id);
        let url = row.image_url().unwrap();
        view.rows = vec![row];
        view.geometry(170.0, 190.0, 0.0);
        view.tick_art();
        finish_request(&work, &url, pixel());
        view.tick_art();
    }
    assert_eq!(view.recent_art.len(), RECENT_ART_LIMIT);
    assert!(!view.art.contains_key(&test_row(0).image_url().unwrap()));
    view.clear();
    let row = test_row(1000);
    let url = row.image_url().unwrap();
    view.set_warm_rows(std::slice::from_ref(&row));
    view.tick_warm();
    finish_request(&work, &url, Err(Error::Network));
    view.tick_warm();
    let before = work.requests.borrow().len();
    view.tick_warm();
    assert_eq!(work.requests.borrow().len(), before);
    assert!(matches!(view.art.get(&url), Some(Art::Retry(_))));
}

#[test]
fn decoded_cache_accounts_for_mixed_sizes_and_keeps_revisited_images() {
    let mut view = CollectionView::new(None);
    let portrait = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(160, 160));
    let fallback = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(192, 192));
    for index in 0..200 {
        let url = format!("portrait-{index}");
        view.art.insert(url.clone(), Art::Ready(portrait.clone()));
        view.touch(&url);
    }
    view.touch("portrait-0");
    for index in 0..220 {
        let url = format!("fallback-{index}");
        view.art.insert(url.clone(), Art::Ready(fallback.clone()));
        view.touch(&url);
    }
    assert!(view.art.contains_key("portrait-0"));
    assert!(!view.art.contains_key("portrait-1"));
    assert!(view.art.contains_key("fallback-219"));
    assert!(view.recent_art_bytes <= RECENT_ART_BYTES);
    assert_eq!(
        view.recent_art_bytes,
        view.recent_art.values().sum::<usize>()
    );
    assert!(view.recent_art.len() < RECENT_ART_LIMIT);
}

#[test]
fn decoded_cache_caps_tiny_images_and_updates_recency() {
    let mut view = CollectionView::new(None);
    let tiny = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(1, 1));
    for index in 0..RECENT_ART_LIMIT {
        let url = format!("tiny-{index}");
        view.art.insert(url.clone(), Art::Ready(tiny.clone()));
        view.touch(&url);
    }
    view.touch("tiny-0");
    view.art.insert("one-more".into(), Art::Ready(tiny));
    view.touch("one-more");
    assert_eq!(view.recent_art.len(), RECENT_ART_LIMIT);
    assert_eq!(view.recent_art_bytes, RECENT_ART_LIMIT * 4);
    assert!(view.art.contains_key("tiny-0"));
    assert!(!view.art.contains_key("tiny-1"));
}

fn settle(shell: &Shell) {
    shell.pump();
    mock_elapsed_time(Duration::from_millis(120));
    shell.window().window().take_snapshot().unwrap();
    mock_elapsed_time(Duration::from_millis(120));
}
#[track_caller]
fn until(shell: &Shell, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out");
        settle(shell);
        std::thread::sleep(Duration::from_millis(3));
    }
}
