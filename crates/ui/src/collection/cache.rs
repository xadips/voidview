//! Bounded decoded artwork cache and loader delivery.
use std::collections::HashSet;
use std::time::{Duration, Instant};

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use thumbnails::Error;

use super::{Art, CollectionView, RECENT_ART_BYTES, RECENT_ART_LIMIT};

impl CollectionView {
    // Completions normally wake us immediately. Keep a fallback while tickets,
    // loader initialization, or bounded batches can still make progress.
    pub(crate) fn artwork_delay(
        &self,
        now: Instant,
        warm: bool,
        more_batches: bool,
    ) -> Option<Duration> {
        const NEXT_PASS: Duration = Duration::from_millis(100);
        if self.initializing.is_some() || more_batches || !self.warm_pending.is_empty() {
            return Some(NEXT_PASS);
        }
        let delay_until = |at: Instant| at.saturating_duration_since(now).max(NEXT_PASS);
        self.wanted
            .iter()
            .chain(&self.relic_wanted)
            .filter_map(|url| match self.art.get(url) {
                Some(Art::Pending { .. }) => Some(NEXT_PASS),
                Some(Art::Busy(at) | Art::Retry(at)) => Some(delay_until(*at)),
                _ => None,
            })
            .chain(self.warm_retry.filter(|_| warm).map(delay_until))
            .min()
    }

    pub(super) fn touch(&mut self, url: &str) {
        if self.recent_art.to_back(url).is_some() {
            return;
        }
        let Some(Art::Ready(image)) = self.art.get(url) else {
            return;
        };
        let size = image.size();
        let bytes = usize::try_from(size.width)
            .unwrap_or(usize::MAX)
            .saturating_mul(usize::try_from(size.height).unwrap_or(usize::MAX))
            .saturating_mul(4);
        self.recent_art.insert(url.to_owned(), bytes);
        self.recent_art_bytes = self.recent_art_bytes.saturating_add(bytes);
        while self.recent_art.len() > RECENT_ART_LIMIT || self.recent_art_bytes > RECENT_ART_BYTES {
            if let Some((old, bytes)) = self.recent_art.pop_front() {
                self.recent_art_bytes = self.recent_art_bytes.saturating_sub(bytes);
                self.art.remove(&old);
            } else {
                break;
            }
        }
    }

    pub(super) fn prune_art(&mut self) {
        self.art.retain(|url, art| {
            matches!(art, Art::Ready(_))
                || self.wanted.contains(url)
                || self.relic_wanted.contains(url)
                || self.startup_pending.contains_key(url)
                || self.warm_pending.contains(url)
                || (matches!(art, Art::Retry(_))
                    && (self.warm.contains(url)
                        || self.scroll_warm.contains(url)
                        || self.extra_warm.contains(url)))
        });
    }

    pub(crate) fn set_relic_wanted(&mut self, urls: HashSet<String>) {
        if self.relic_wanted != urls {
            self.relic_wanted = urls;
            self.prune_art();
        }
    }

    pub(super) fn poll_art(&mut self, url: &str) {
        let Some(Art::Pending { ticket, .. }) = self.art.get(url) else {
            return;
        };
        let Some(result) = ticket.result() else {
            return;
        };
        let retain = self.wanted.contains(url)
            || self.relic_wanted.contains(url)
            || self.warm_pending.contains(url)
            || self.startup_pending.get(url) == Some(&true);
        self.startup_pending.remove(url);
        self.warm_pending.remove(url);
        if !retain {
            self.art.remove(url);
            return;
        }
        let art = match result {
            Ok(image) => {
                let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(image.width, image.height);
                pixels.make_mut_bytes().copy_from_slice(&image.rgba);
                Art::Ready(Image::from_rgba8(pixels))
            }
            Err(_) => Art::Retry(Instant::now() + Duration::from_secs(30)),
        };
        let ready = matches!(art, Art::Ready(_));
        self.art.insert(url.to_owned(), art);
        if ready {
            self.touch(url);
        }
        if self.wanted.contains(url) {
            self.dirty = true;
        }
    }

    pub(crate) fn art_pending(&self, url: &str) -> bool {
        matches!(self.art.get(url), Some(Art::Pending { .. }))
    }

    /// True while a wanted URL still has no ticket (loader starting or queue full); a failed
    /// URL waiting out its retry delay does not count.
    pub(crate) fn art_unqueued(&self, url: &str) -> bool {
        matches!(self.art.get(url), None | Some(Art::Busy(_)))
    }

    pub(crate) fn request_relic_art(&mut self, url: &str, now: Instant) {
        self.request_art(url, now, Some(Duration::from_millis(500)));
    }

    pub(super) fn request_visible(&mut self, url: &str, now: Instant) {
        self.request_art(url, now, None);
    }

    fn request_art(&mut self, url: &str, now: Instant, busy_retry: Option<Duration>) {
        let promote = matches!(
            self.art.get(url),
            Some(Art::Pending {
                foreground: false,
                ..
            })
        );
        let request = match self.art.get(url) {
            None => true,
            Some(Art::Busy(at)) => busy_retry.is_none() || *at <= now,
            Some(Art::Retry(at)) => *at <= now,
            _ => promote,
        };
        if !request {
            return;
        }
        self.initialize_loader();
        let Some(loader) = &self.loader else {
            return;
        };
        let result = loader.request(url);
        if promote {
            // The original ticket can complete while the loader queues the promotion.
            self.poll_art(url);
            if !self.art_pending(url) {
                return;
            }
        }
        let art = match result {
            Ok(ticket) => Art::Pending {
                ticket,
                foreground: true,
            },
            Err(_) if promote => return,
            Err(Error::Busy) => Art::Busy(now + busy_retry.unwrap_or_default()),
            Err(_) => Art::Retry(now + Duration::from_secs(30)),
        };
        self.art.insert(url.to_owned(), art);
    }

    pub(crate) fn poll_relic_art(&mut self, url: &str) -> Option<Image> {
        self.poll_art(url);
        let image = self.cached_art(url)?;
        self.touch(url);
        Some(image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::ArtTicket;

    struct Pending;

    impl ArtTicket for Pending {
        fn result(&self) -> Option<thumbnails::Outcome> {
            None
        }
    }

    #[test]
    fn artwork_deadline_tracks_only_work_that_can_progress() {
        let now = Instant::now();
        let fallback = Some(Duration::from_millis(100));
        let retry = now + Duration::from_secs(30);
        let mut view = CollectionView::new(None);
        assert_eq!(view.artwork_delay(now, true, false), None);
        assert_eq!(view.artwork_delay(now, true, true), fallback);

        view.art.insert("visible".into(), Art::Retry(retry));
        assert_eq!(view.artwork_delay(now, true, false), None);
        view.wanted.insert("visible".into());
        assert_eq!(view.artwork_delay(now, true, false), Some(retry - now));

        view.art.insert("visible".into(), Art::Busy(now));
        assert_eq!(view.artwork_delay(now, true, false), fallback);
        view.art.insert(
            "visible".into(),
            Art::Pending {
                ticket: Box::new(Pending),
                foreground: true,
            },
        );
        assert_eq!(view.artwork_delay(now, true, false), fallback);
        view.clear();
        assert_eq!(view.artwork_delay(now, true, false), None);

        view.note_warm_retry(retry);
        assert_eq!(view.artwork_delay(now, false, false), None);
        assert_eq!(view.artwork_delay(now, true, false), Some(retry - now));
    }
}
