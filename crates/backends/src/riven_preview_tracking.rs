//! Bounded pixel-change tracking for manual Riven previews.

use super::*;

impl Cache {
    pub(crate) fn complete_preview(&self) -> Option<Preview> {
        self.best.as_ref().filter(|best| best.complete).cloned()
    }

    /// Detect departure or replacement before OCR, so an old result can be withdrawn promptly.
    pub(crate) fn changed(&mut self, image: &ImageView<'_>) -> bool {
        let located = riven_preview::locate(image, Interface::Full);
        let changed = if let Some(fingerprint) = &self.fingerprint {
            if let Some(located) = located {
                if fingerprint.rank == located.fingerprint.rank {
                    self.rank_mismatches = 0;
                } else {
                    self.rank_mismatches = self.rank_mismatches.saturating_add(1);
                }
                let title_offset = self
                    .best
                    .as_ref()
                    .filter(|best| best.complete)
                    .and(self.title_offset)
                    .unwrap_or(0);
                // Artwork can make the adaptive detector temporarily choose its
                // shorter crop. Compare the already verified tall region when
                // the frame size and current preview marker are still valid.
                let fallback = (title_offset > 0
                    && fingerprint.text.len() != located.fingerprint.text.len()
                    && self.fingerprint_frame_size == Some((image.width(), image.height())))
                .then_some(self.fingerprint_region)
                .flatten()
                .and_then(|region| {
                    riven_preview::fingerprint_in_region(image, region, located.rank)
                });
                let current = fallback.as_ref().unwrap_or(&located.fingerprint);
                if fingerprint.same_text_from(current, title_offset) {
                    self.text_mismatches = 0;
                } else {
                    self.text_mismatches = self.text_mismatches.saturating_add(1);
                }
                let text_changed = self.text_mismatches > 0
                    && (self.best.as_ref().is_none_or(|best| !best.complete)
                        || self.text_mismatches >= 2);
                text_changed || self.rank_mismatches >= 2
            } else {
                self.rank_mismatches = 0;
                self.text_mismatches = 0;
                true
            }
        } else {
            false
        };
        self.prepared_change = Some(changed);
        changed
    }
}
