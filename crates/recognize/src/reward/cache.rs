//! Reuses the last read when full title-band pixels, candidates and options are unchanged.

use crate::engine::OcrEngine;
use crate::image::{ImageView, PixelRect};

use super::geometry::{MAX_CARDS, title_rects_in};
use super::matching::CardCandidates;
use super::read::{ReadFailure, ReadOptions, read_cards_in};
use super::recognition::RewardObservation;

type Read = Result<Vec<RewardObservation>, ReadFailure>;

/// The last read and what it was read from.
#[derive(Debug, Default)]
pub struct FrameCache {
    last: Option<Cached>,
}

#[derive(Debug)]
struct Cached {
    key: u64,
    options: ReadOptions,
    pool: Vec<super::matching::RewardEntry>,
    catalog: Vec<super::matching::RewardEntry>,
    read: Read,
}

impl FrameCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget the last read (a new screen, or new evidence about it).
    pub fn clear(&mut self) {
        self.last = None;
    }

    /// [`read_cards_in`], or the last result when the title bands, the candidates and the
    /// options are all what they were. The second value says which. An engine failure is never
    /// kept: it says nothing about the screen.
    pub fn read_cards(
        &mut self,
        engine: &mut dyn OcrEngine,
        frame: &ImageView<'_>,
        candidates: CardCandidates<'_>,
        options: ReadOptions,
    ) -> (Read, bool) {
        let key = frame_key(frame, options);
        if let (Some(key), Some(last)) = (key, &self.last)
            && key == last.key
            && options == last.options
            && candidates.pool == last.pool
            && candidates.catalog == last.catalog
        {
            return (last.read.clone(), true);
        }
        let read = read_cards_in(engine, frame, candidates, options);
        self.last = key
            .filter(|_| read.is_ok() || read.as_ref().is_err_and(ReadFailure::is_routine))
            .map(|key| Cached {
                key,
                options,
                pool: candidates.pool.to_vec(),
                catalog: candidates.catalog.to_vec(),
                read: read.clone(),
            });
        (read, false)
    }
}

/// The key of a frame under a read; `None` when the frame is too small to hold the block.
fn frame_key(frame: &ImageView<'_>, options: ReadOptions) -> Option<u64> {
    let bands = title_rects_in(options.interface, MAX_CARDS, frame.width(), frame.height());
    let (first, last) = (bands.first()?, bands.last()?);
    let block = frame
        .crop(PixelRect {
            x: first.x,
            y: first.y,
            width: (last.x + last.width).checked_sub(first.x)?,
            height: first.height,
        })
        .ok()?;
    Some(block.pixel_hash(0))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::engine::{OcrError, OcrLine, OcrOutput, OcrWord};
    use crate::fake::{FakeEngine, FakeScript};
    use crate::image::PixelFormat;
    use crate::reward::RewardEntry;

    fn text(text: &str) -> Result<OcrOutput, OcrError> {
        let bbox = PixelRect {
            x: 0,
            y: 0,
            width: 10,
            height: 30,
        };
        Ok(OcrOutput {
            lines: vec![OcrLine {
                words: vec![OcrWord {
                    text: text.to_owned(),
                    confidence: 1.0,
                    bbox,
                    symbols: Vec::new(),
                }],
                bbox,
                confidence: 1.0,
            }],
            elapsed: Duration::ZERO,
        })
    }

    fn pool() -> Vec<RewardEntry> {
        ["Braton Prime Blueprint", "Burston Prime Stock"]
            .into_iter()
            .map(|name| RewardEntry::new(name, 0))
            .collect()
    }

    fn engine(script: &[&str]) -> FakeEngine {
        let scripted = FakeScript::new();
        for line in script {
            scripted.push(text(line));
        }
        FakeEngine::with_script(scripted)
    }

    fn frame(data: &[u8]) -> ImageView<'_> {
        ImageView::new(1920, 1080, 1920, PixelFormat::Gray8, data).unwrap()
    }

    #[test]
    fn an_unchanged_screen_is_not_read_twice() {
        let pixels = vec![40_u8; 1920 * 1080];
        let pool = pool();
        let candidates = CardCandidates {
            pool: &pool,
            catalog: &[],
        };
        let mut engine = engine(&["Braton Prime Blueprint", "Burston Prime Stock"]);
        let mut cache = FrameCache::new();
        let options = ReadOptions {
            expected_cards: Some(2),
            ..ReadOptions::default()
        };
        let (first, hit) = cache.read_cards(&mut engine, &frame(&pixels), candidates, options);
        assert!(!hit);
        assert_eq!(first.unwrap().len(), 2);
        let spent = engine.requests().len();
        let (second, hit) = cache.read_cards(&mut engine, &frame(&pixels), candidates, options);
        assert!(hit);
        assert_eq!(second.unwrap().len(), 2);
        assert_eq!(engine.requests().len(), spent, "no crop for a cached read");
    }

    #[test]
    fn a_changed_card_band_a_changed_pool_or_changed_options_read_again() {
        let mut pixels = vec![40_u8; 1920 * 1080];
        let pool = pool();
        let candidates = CardCandidates {
            pool: &pool,
            catalog: &[],
        };
        let options = ReadOptions {
            expected_cards: Some(2),
            ..ReadOptions::default()
        };
        let script: Vec<&str> = ["Braton Prime Blueprint", "Burston Prime Stock"]
            .into_iter()
            .cycle()
            .take(8)
            .collect();
        let mut engine = engine(&script);
        let mut cache = FrameCache::new();
        let _ = cache.read_cards(&mut engine, &frame(&pixels), candidates, options);
        // A card's title changes.
        let band = title_rects_in(options.interface, MAX_CARDS, 1920, 1080)[1];
        for y in band.y..band.y + band.height {
            for x in band.x..band.x + band.width {
                pixels[y as usize * 1920 + x as usize] = 220;
            }
        }
        assert!(
            !cache
                .read_cards(&mut engine, &frame(&pixels), candidates, options)
                .1
        );
        assert!(
            cache
                .read_cards(&mut engine, &frame(&pixels), candidates, options)
                .1
        );
        let other = [RewardEntry::new("Braton Prime Blueprint", 0)];
        let narrower = CardCandidates {
            pool: &other,
            catalog: &[],
        };
        assert!(
            !cache
                .read_cards(&mut engine, &frame(&pixels), narrower, options)
                .1
        );
        let wider = ReadOptions {
            expected_cards: Some(3),
            ..options
        };
        assert!(
            !cache
                .read_cards(&mut engine, &frame(&pixels), narrower, wider)
                .1
        );
    }

    #[test]
    fn a_change_between_old_samples_cannot_hit_the_cache() {
        let mut pixels = vec![40_u8; 1920 * 1080];
        let pool = pool();
        let candidates = CardCandidates {
            pool: &pool,
            catalog: &[],
        };
        let options = ReadOptions {
            expected_cards: Some(2),
            ..ReadOptions::default()
        };
        let mut engine = engine(&[
            "Braton Prime Blueprint",
            "Burston Prime Stock",
            "Braton Prime Blueprint",
            "Burston Prime Stock",
        ]);
        let mut cache = FrameCache::new();
        let _ = cache.read_cards(&mut engine, &frame(&pixels), candidates, options);
        let band = title_rects_in(options.interface, MAX_CARDS, 1920, 1080)[0];
        pixels[(band.y as usize + 1) * 1920 + band.x as usize + 1] += 1;
        assert!(
            !cache
                .read_cards(&mut engine, &frame(&pixels), candidates, options)
                .1
        );
    }

    #[test]
    fn an_engine_failure_is_not_remembered_and_a_routine_miss_is() {
        let pixels = vec![40_u8; 1920 * 1080];
        let pool = pool();
        let candidates = CardCandidates {
            pool: &pool,
            catalog: &[],
        };
        let options = ReadOptions {
            expected_cards: Some(2),
            ..ReadOptions::default()
        };
        let broken = FakeScript::new();
        broken.push(Err(OcrError::Engine("boom")));
        let mut engine = FakeEngine::with_script(broken);
        let mut cache = FrameCache::new();
        let (read, hit) = cache.read_cards(&mut engine, &frame(&pixels), candidates, options);
        assert!(matches!(read, Err(ReadFailure::Engine(_))) && !hit);
        let blank = FakeScript::new();
        blank.push(text(""));
        let mut engine = FakeEngine::with_script(blank);
        let (read, hit) = cache.read_cards(&mut engine, &frame(&pixels), candidates, options);
        assert!(matches!(read, Err(ReadFailure::Blank { .. })) && !hit);
        let (read, hit) = cache.read_cards(&mut engine, &frame(&pixels), candidates, options);
        assert!(matches!(read, Err(ReadFailure::Blank { .. })) && hit);
    }

    #[test]
    fn clear_forgets_the_last_read() {
        let pixels = vec![40_u8; 1920 * 1080];
        let pool = pool();
        let candidates = CardCandidates {
            pool: &pool,
            catalog: &[],
        };
        let options = ReadOptions {
            expected_cards: Some(2),
            ..ReadOptions::default()
        };
        let mut engine = engine(&[
            "Braton Prime Blueprint",
            "Burston Prime Stock",
            "Braton Prime Blueprint",
            "Burston Prime Stock",
        ]);
        let mut cache = FrameCache::new();
        let _ = cache.read_cards(&mut engine, &frame(&pixels), candidates, options);
        cache.clear();
        assert!(
            !cache
                .read_cards(&mut engine, &frame(&pixels), candidates, options)
                .1
        );
    }
}
