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
pub(crate) enum Era {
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
    words.iter().enumerate().any(|(i, word)| {
        word.starts_with("EQUIP") && words[i..].join("").starts_with("EQUIPFORMISSION")
    })
}

/// Recognize a mission picker from its heading and action button.
/// The standalone ALL filter only means Omnia when the relic heading also matches.
pub(crate) fn read_picker(
    engine: &mut dyn recognize::OcrEngine,
    image: &ImageView<'_>,
) -> Option<Era> {
    picker_from_crops(image.width(), image.height(), |rect| {
        let crop = image.crop(rect).ok()?;
        Some(
            engine
                .recognize_text(&OcrRequest::text(crop, Layout::Sparse))
                .ok()?
                .text(),
        )
    })
}

fn picker_from_crops(
    w: u32,
    h: u32,
    mut read: impl FnMut(recognize::PixelRect) -> Option<String>,
) -> Option<Era> {
    if w < 640 || h < 360 {
        return None;
    }
    let action = read(recognize::PixelRect {
        x: w * 60 / 100,
        y: h * 80 / 100,
        width: w * 40 / 100,
        height: h * 18 / 100,
    })?;
    if !picker_marker(&action) {
        return None;
    }
    let header = read(recognize::PixelRect {
        x: 0,
        y: 0,
        width: w / 2,
        height: h / 5,
    })?;
    if let Some(era) = parse_heading(&header).or_else(|| parse_bare_era(&header)) {
        return Some(era);
    }
    let upper = header.to_ascii_uppercase();
    let words: Vec<_> = upper
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|s| !s.is_empty())
        .collect();
    (words.join("").contains("VOIDRELICSREFINEMENT")
        && words
            .iter()
            .any(|word| *word == "ALL" || *word == "ALLCOLLECTED"))
    .then_some(Era::Omnia)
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
                            let era = era.or_else(|| {
                                picker_from_crops(size.width, size.height, |rect| {
                                    if !permitted() {
                                        return None;
                                    }
                                    read_crop(
                                        engine.as_mut(),
                                        &frame,
                                        BufferRect::new(rect.x, rect.y, rect.width, rect.height),
                                        &mut pixels,
                                    )
                                })
                            });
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
    fn omnia_requires_relic_title_and_mission_button() {
        fn parse(action: &str, header: &str) -> Option<Era> {
            let mut replies = [action, header].into_iter();
            picker_from_crops(2480, 1406, |_| replies.next().map(str::to_owned))
        }
        assert_eq!(
            parse("EQUIP FOR MISSION", "VOID RELICS REFINEMENT ALL"),
            Some(Era::Omnia)
        );
        assert_eq!(parse("EQUIP FOR MISSION", "ALL"), None);
        assert_eq!(
            parse("EQUIPFORMISSION", "VOID RELICS REFINEMENT ALLCOLLECTED"),
            Some(Era::Omnia)
        );
        assert_eq!(parse("EQUIP", "VOID RELICS REFINEMENT ALL"), None);
        assert_eq!(
            parse("UNEQUIP FOR MISSION", "VOID RELICS REFINEMENT ALL"),
            None
        );
        assert_eq!(
            parse("EQUIPFOR MISSION", "VOID RELICS REFINEMENT ALLCOLLECTED"),
            Some(Era::Omnia)
        );
        assert_eq!(parse("EQUIP FOR MISSION", "LITH ERA"), Some(Era::Lith));
        assert_eq!(parse("EQUIP FOR MISSION", "LITH ERA NEO ERA"), None);
    }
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
