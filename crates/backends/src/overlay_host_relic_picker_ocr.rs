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
        let era = match pair[0].as_str() {
            "LITH" => Era::Lith,
            "MESO" => Era::Meso,
            "NEO" => Era::Neo,
            "AXI" => Era::Axi,
            "REQUIEM" => Era::Requiem,
            "ALL" | "OMNIA" => Era::Omnia,
            "VANGUARD" => Era::Vanguard,
            _ => continue,
        };
        if found.is_some_and(|previous| previous != era) {
            return None;
        }
        found = Some(era);
    }
    found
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
                    let chosen = recognize::choice::reward(&config.models).ok()?;
                    let mut engine = chosen.factory.create().ok()?;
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
                            let size = geometry.buffer_px();
                            let crop = BufferRect::new(0, 0, size.width / 2, size.height / 4);
                            let size = frame.rgba8(crop, &mut pixels).ok()?;
                            let image = ImageView::new(
                                size.width,
                                size.height,
                                size.width as usize * 4,
                                PixelFormat::Rgba8,
                                &pixels,
                            )
                            .ok()?;
                            let text = engine
                                .recognize_text(&OcrRequest::text(image, Layout::Sparse))
                                .ok()?;
                            if !permitted() || !config.screen.frame_current(&geometry) {
                                return None;
                            }
                            Some((parse_heading(&text.text())?, geometry))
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
                        } else if started.elapsed() > Duration::from_secs(3) {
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
    fn heading_requires_unambiguous_era() {
        assert_eq!(parse_heading("LITH ERA"), Some(Era::Lith));
        assert_eq!(parse_heading("All Eras"), Some(Era::Omnia));
        assert_eq!(parse_heading("REQUIEM ERA"), Some(Era::Requiem));
        assert_eq!(parse_heading("LITH ERA NEO ERA"), None);
        assert_eq!(parse_heading("LITH RELICS"), None);
    }
}
