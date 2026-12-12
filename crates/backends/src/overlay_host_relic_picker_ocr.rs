//! Bounded, cancellable recognition of the mission relic picker heading.
use capture::{BufferRect, FrameGeometry};
use recognize::{ImageView, Layout, OcrRequest, PixelFormat};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Era {
    Lith,
    Meso,
    Neo,
    Axi,
    Requiem,
    Omnia,
    Vanguard,
}
impl Era {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Lith => "Lith",
            Self::Meso => "Meso",
            Self::Neo => "Neo",
            Self::Axi => "Axi",
            Self::Requiem => "Requiem",
            Self::Omnia => "Omnia",
            Self::Vanguard => "Vanguard",
        }
    }
}

fn era_word(word: &str) -> Option<Era> {
    match word {
        "LITH" => Some(Era::Lith),
        "MESO" => Some(Era::Meso),
        "NEO" => Some(Era::Neo),
        "AXI" => Some(Era::Axi),
        "REQUIEM" => Some(Era::Requiem),
        "OMNIA" => Some(Era::Omnia),
        "VANGUARD" => Some(Era::Vanguard),
        _ => None,
    }
}

fn parse_heading(text: &str) -> Option<Era> {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|word| {
            word.trim_matches(|c: char| !c.is_ascii_alphabetic())
                .to_ascii_uppercase()
        })
        .collect();
    let mut found = None;
    for pair in words.windows(2) {
        if pair[1] != "ERA" && pair[1] != "ERAS" {
            continue;
        }
        let era = if pair[0] == "ALL" {
            Era::Omnia
        } else if let Some(era) = era_word(&pair[0]) {
            era
        } else {
            continue;
        };
        if found.is_some_and(|previous| previous != era) {
            return None;
        }
        found = Some(era);
    }
    found
}

/// Require a single era in the heading area.
fn parse_bare_era(header: &str) -> Option<Era> {
    let mut era = None;
    for word in header
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|word| !word.is_empty())
    {
        let Some(current) = era_word(&word.to_ascii_uppercase()) else {
            continue;
        };
        if current == Era::Vanguard {
            continue;
        }
        if era.is_some_and(|previous| previous != current) {
            return None;
        }
        era = Some(current);
    }
    era
}

fn picker_marker(body: &str) -> bool {
    let words: Vec<_> = body
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_uppercase)
        .collect();
    words
        .windows(3)
        .any(|triple| triple == ["EQUIP", "FOR", "MISSION"])
}

fn read_crop(
    engine: &mut dyn recognize::OcrEngine,
    frame: &capture::Frame,
    rect: BufferRect,
    pixels: &mut Vec<u8>,
) -> Option<String> {
    let size = frame.rgba8(rect, pixels).ok()?;
    let image = ImageView::new(
        size.width,
        size.height,
        size.width as usize * 4,
        PixelFormat::Rgba8,
        pixels,
    )
    .ok()?;
    Some(
        engine
            .recognize_text(&OcrRequest::text(image, Layout::Sparse))
            .ok()?
            .text(),
    )
}

fn optional_ocr<T>(hint: Option<Era>, load: impl FnOnce() -> Option<T>) -> Option<Option<T>> {
    if hint.is_some() {
        Some(None)
    } else {
        load().map(Some)
    }
}

pub(super) struct Config {
    screen: Arc<crate::screen::Screen>,
    models: recognize::choice::Locations,
}
impl Config {
    pub(super) fn new(paths: &platform::paths::Paths, options: &crate::Options) -> Self {
        Self {
            screen: Arc::new(options.screen(true)),
            models: crate::ocr_locations(paths),
        }
    }
}

pub(super) struct Worker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    receive: Receiver<Option<(Era, FrameGeometry)>>,
}
impl Worker {
    pub(super) fn start(
        config: Arc<Config>,
        hint: Option<Era>,
        allowed: impl Fn() -> bool + Send + 'static,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let (send, receive) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("relic-picker-ocr".into())
            .spawn(move || {
                let permitted = || !stopped.load(Ordering::Acquire) && allowed();
                let result = || {
                    let mut engine = optional_ocr(hint, || {
                        let chosen = recognize::choice::reward(&config.models).ok()?;
                        chosen.factory.create().ok()
                    })?;
                    let started = Instant::now();
                    let mut confirmed = false;
                    let mut pixels = Vec::new();
                    let mut misses = 0;
                    while permitted() {
                        let read = (|| {
                            let frame = config
                                .screen
                                .grab_unless(crate::screen::GRAB_TIMEOUT, || !permitted())?
                                .ok()?;
                            let geometry = frame.geometry().clone();
                            if let Some(era) = hint {
                                return (permitted() && config.screen.frame_current(&geometry))
                                    .then_some((era, geometry));
                            }
                            let engine = engine.as_mut()?;
                            let size = geometry.buffer_px();
                            let label = read_crop(
                                engine.as_mut(),
                                &frame,
                                BufferRect::new(0, 0, size.width / 5, size.height / 5),
                                &mut pixels,
                            )?;
                            if !permitted() {
                                return None;
                            }
                            let era = if let Some(era) = parse_heading(&label) {
                                Some(era)
                            } else {
                                let text = read_crop(
                                    engine.as_mut(),
                                    &frame,
                                    BufferRect::new(0, 0, size.width / 2, size.height / 4),
                                    &mut pixels,
                                )?;
                                if !permitted() {
                                    return None;
                                }
                                parse_heading(&text).or_else(|| {
                                    let era = parse_bare_era(&label)?;
                                    let action = read_crop(
                                        engine.as_mut(),
                                        &frame,
                                        BufferRect::new(
                                            size.width * 55 / 100,
                                            size.height * 82 / 100,
                                            size.width * 30 / 100,
                                            size.height * 7 / 100,
                                        ),
                                        &mut pixels,
                                    )?;
                                    picker_marker(&action).then_some(era)
                                })
                            };
                            if !permitted() || !config.screen.frame_current(&geometry) {
                                return None;
                            }
                            Some((era?, geometry))
                        })();
                        if let Some(read) = read {
                            confirmed = true;
                            misses = 0;
                            let _ = send.try_send(Some(read));
                        } else if confirmed {
                            misses += 1;
                            if misses >= 2 {
                                let _ = send.try_send(None);
                                break;
                            }
                        } else if started.elapsed() > Duration::from_secs(8) {
                            break;
                        }
                        let until = Instant::now()
                            + if confirmed {
                                Duration::from_secs(1)
                            } else {
                                Duration::from_millis(250)
                            };
                        while permitted() && Instant::now() < until {
                            thread::sleep(Duration::from_millis(50));
                        }
                    }
                    Some(())
                };
                let _ = result();
                config.screen.release();
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
            receive,
        })
    }
    pub(super) fn poll(&self) -> Option<Option<(Era, FrameGeometry)>> {
        self.receive.try_recv().ok()
    }
    pub(super) fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mission_hint_does_not_load_ocr() {
        let engine: Option<Option<()>> = optional_ocr(Some(Era::Lith), || panic!("OCR was loaded"));
        assert_eq!(engine, Some(None));
        assert_eq!(optional_ocr(None, || Some(7)), Some(Some(7)));
        assert_eq!(optional_ocr::<()>(None, || None), None);
    }
    #[test]
    fn endless_picker_requires_a_unique_heading_era_and_picker_marker() {
        assert_eq!(
            parse_bare_era("AXI").filter(|_| picker_marker("EQUIP FOR MISSION")),
            Some(Era::Axi)
        );
        assert_eq!(
            parse_bare_era("AXI LITH").filter(|_| picker_marker("EQUIP FOR MISSION")),
            None
        );
        assert_eq!(
            parse_bare_era("AXI").filter(|_| picker_marker("AXI S6 RELIC")),
            None
        );
        assert_eq!(
            parse_bare_era("").filter(|_| picker_marker("EQUIP FOR MISSION")),
            None
        );
    }
    #[test]
    fn heading_requires_unambiguous_era() {
        assert_eq!(parse_heading("LITH ERA"), Some(Era::Lith));
        assert_eq!(parse_heading("All Eras"), Some(Era::Omnia));
        assert_eq!(parse_heading("REQUIEM ERA"), Some(Era::Requiem));
        assert_eq!(parse_heading("LITH ERA NEO ERA"), None);
        assert_eq!(parse_heading("LITH RELICS"), None);
    }
}
