use super::{Art, CollectionView};
use std::collections::HashSet;
use std::time::Instant;
use thumbnails::Error;

pub(crate) struct StartupArtwork {
    pending: std::collections::VecDeque<String>,
    inflight: HashSet<String>,
    total: usize,
    done: usize,
}

impl StartupArtwork {
    pub(crate) fn new(urls: Vec<String>) -> Self {
        let mut seen = HashSet::new();
        let pending: std::collections::VecDeque<_> = urls
            .into_iter()
            .filter(|url| seen.insert(url.clone()))
            .collect();
        let total = pending.len();
        Self {
            pending,
            inflight: HashSet::new(),
            total,
            done: 0,
        }
    }

    pub(crate) fn progress(&self) -> (usize, usize) {
        (self.done, self.total)
    }
}

impl CollectionView {
    pub(crate) fn tick_startup_artwork(&mut self, work: &mut StartupArtwork) {
        self.initialize_loader();
        let done = work.done;
        work.inflight.retain(|url| {
            if self.startup_pending.contains_key(url) {
                self.poll_art(url);
            }
            if self.startup_pending.contains_key(url) {
                true
            } else {
                work.done += 1;
                false
            }
        });
        if work.done != done {
            self.prune_art();
        }
        // Keep startup work bounded so foreground requests remain responsive.
        for _ in 0..8 {
            if work.inflight.len() >= 4 {
                break;
            }
            let Some(url) = work.pending.pop_front() else {
                break;
            };
            if self.cached_art(&url).is_some() {
                self.touch(&url);
                work.done += 1;
            } else if self.art_pending(&url) {
                self.startup_pending.insert(url.clone(), true);
                self.request_visible(&url, Instant::now());
                work.inflight.insert(url);
            } else if let Some(loader) = &self.loader {
                let request = loader.request(&url);
                match request {
                    Ok(ticket) => {
                        self.art.insert(
                            url.clone(),
                            Art::Pending {
                                ticket,
                                foreground: true,
                            },
                        );
                        self.startup_pending.insert(url.clone(), true);
                        work.inflight.insert(url);
                    }
                    Err(Error::Busy) => {
                        work.pending.push_front(url);
                        break;
                    }
                    Err(_) => {
                        work.done += 1;
                    }
                }
            } else if self.initializing.is_some() {
                work.pending.push_front(url);
                break;
            } else {
                work.done += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::{ArtLoader, ArtTicket};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::sync::Arc;

    type ResultSlot = Rc<RefCell<Option<thumbnails::Outcome>>>;
    #[derive(Default)]
    struct Fake {
        busy: Cell<bool>,
        requests: RefCell<Vec<(String, ResultSlot)>>,
    }
    struct Loader(Rc<Fake>);
    struct Ticket(ResultSlot);
    impl ArtTicket for Ticket {
        fn result(&self) -> Option<thumbnails::Outcome> {
            self.0.borrow_mut().take()
        }
    }
    impl ArtLoader for Loader {
        fn request(&self, url: &str) -> Result<Box<dyn ArtTicket>, Error> {
            if self.0.busy.replace(false) {
                return Err(Error::Busy);
            }
            let result = Rc::new(RefCell::new(None));
            self.0
                .requests
                .borrow_mut()
                .push((url.to_owned(), result.clone()));
            Ok(Box::new(Ticket(result)))
        }
    }
    #[test]
    fn progress_tracks_deduplicated_success_failure_and_busy() {
        let fake = Rc::new(Fake::default());
        let mut view = CollectionView::new(None);
        view.set_test_loader(Box::new(Loader(fake.clone())));
        let a = "https://example.com/a.png".to_owned();
        let b = "https://example.com/b.png".to_owned();
        let mut work = StartupArtwork::new(vec![a.clone(), a.clone(), b.clone()]);
        fake.busy.set(true);
        view.tick_startup_artwork(&mut work);
        assert_eq!(work.progress(), (0, 2));
        view.tick_startup_artwork(&mut work);
        let requests = fake.requests.borrow();
        assert_eq!(requests.len(), 2);
        *requests[0].1.borrow_mut() = Some(Ok(Arc::new(thumbnails::Thumbnail {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 255],
        })));
        *requests[1].1.borrow_mut() = Some(Err(Error::Network));
        drop(requests);
        view.wanted.insert(a.clone());
        view.warm_pending.insert(a.clone());
        view.dirty = false;
        view.tick_startup_artwork(&mut work);
        assert_eq!(work.progress(), (2, 2));
        assert!(view.cached_art(&a).is_some());
        assert!(view.dirty);
        assert!(!view.warm_pending.contains(&a));
        assert!(view.cached_art(&b).is_none());
    }
}
