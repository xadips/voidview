#![forbid(unsafe_code)]
#![cfg(target_os = "linux")]
//! KWin evidence is session scoped and never makes a placement decision by itself.
//! No live desktop is contacted until `Tracker::start` is called.

use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Instant};

fn known_id(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    let id = lower.strip_suffix(".desktop").unwrap_or(&lower);
    capture::matching::KNOWN_APP_IDS.contains(&id)
}

/// Validates the selected PipeWire node name, before any pixels are read.
pub fn warframe_media_name(name: &str) -> bool {
    name.get(..16)
        .is_some_and(|p| p.eq_ignore_ascii_case("kwin-screencast-"))
        && known_id(&name[16..])
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Output {
    pub name: String,
    pub geometry: Rect,
    pub scale: f64,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Window {
    pub uuid: String,
    pub desktop_file_name: String,
    pub app_id: String,
    pub client: Rect,
    pub frame: Rect,
    pub output: Output,
    pub active: bool,
    pub minimized: bool,
    pub popup: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Evidence {
    pub window: Window,
    pub observed_at: Instant,
    pub geometry_since: Instant,
    pub pixels_since: Instant,
}
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Pending,
    Available(Arc<Evidence>),
    Hidden,
    Gone,
    Unsupported,
    /// A pre-picker binding was ambiguous or lost and must not be reused.
    BindingFailed,
}

fn valid_rect(r: &Rect) -> bool {
    [r.x, r.y, r.width, r.height]
        .iter()
        .all(|n| n.is_finite() && n.fract() == 0.0)
        && r.width > 0.0
        && r.height > 0.0
}

struct Matcher {
    desktop: Option<String>,
    pinned: Option<String>,
    pinned_desktop: Option<String>,
    strict: bool,
    failed: bool,
    geometry: Option<(Rect, Rect, Output, Instant)>,
    pixels: Option<(Rect, Rect, Output, Instant)>,
}
impl Matcher {
    fn new(media: &str) -> Option<Self> {
        warframe_media_name(media).then(|| Self {
            desktop: Some(media[16..].to_string()),
            pinned: None,
            pinned_desktop: None,
            strict: false,
            failed: false,
            geometry: None,
            pixels: None,
        })
    }
    fn discovery() -> Self {
        Self {
            desktop: None,
            pinned: None,
            pinned_desktop: None,
            strict: true,
            failed: false,
            geometry: None,
            pixels: None,
        }
    }
    fn fail(&mut self) -> State {
        self.geometry = None;
        self.pixels = None;
        if self.strict {
            self.failed = true;
            State::BindingFailed
        } else {
            State::Gone
        }
    }
    fn observe(&mut self, windows: Vec<Window>) -> State {
        if self.failed {
            return State::BindingFailed;
        }
        let mut matched = windows.into_iter().filter(|w| {
            known_id(&w.desktop_file_name)
                && self
                    .desktop
                    .as_ref()
                    .is_none_or(|desktop| w.desktop_file_name.eq_ignore_ascii_case(desktop))
        });
        let Some(w) = matched.next() else {
            self.geometry = None;
            self.pixels = None;
            return if self.pinned.is_some() {
                self.fail()
            } else {
                State::Pending
            };
        };
        if matched.next().is_some() {
            self.geometry = None;
            self.pixels = None;
            return if self.strict {
                self.fail()
            } else {
                State::Hidden
            };
        }
        if self.pinned.as_ref().is_some_and(|p| p != &w.uuid)
            || self
                .pinned_desktop
                .as_ref()
                .is_some_and(|p| p != &w.desktop_file_name)
        {
            return self.fail();
        }
        if (w.uuid.is_empty() || !known_id(&w.app_id)) && self.strict && self.pinned.is_some() {
            return self.fail();
        }
        if w.uuid.is_empty() || w.popup || !known_id(&w.app_id) {
            self.geometry = None;
            self.pixels = None;
            return State::Hidden;
        }
        self.pinned.get_or_insert_with(|| w.uuid.clone());
        self.pinned_desktop
            .get_or_insert_with(|| w.desktop_file_name.clone());
        if !valid_rect(&w.client)
            || !valid_rect(&w.frame)
            || !valid_rect(&w.output.geometry)
            || w.output.name.is_empty()
            || !w.output.scale.is_finite()
            || w.output.scale <= 0.0
        {
            self.geometry = None;
            self.pixels = None;
            return State::Hidden;
        }
        let now = Instant::now();
        let geometry_since = match &self.geometry {
            Some((client, frame, output, since))
                if *client == w.client && *frame == w.frame && *output == w.output =>
            {
                *since
            }
            _ => now,
        };
        let pixels_since = match &self.pixels {
            Some((client, frame, output, since))
                if *output == w.output
                    && client.width == w.client.width
                    && client.height == w.client.height
                    && frame.width == w.frame.width
                    && frame.height == w.frame.height
                    && w.client.x - client.x == w.frame.x - frame.x
                    && w.client.y - client.y == w.frame.y - frame.y =>
            {
                *since
            }
            _ => now,
        };
        self.pixels = Some((
            w.client.clone(),
            w.frame.clone(),
            w.output.clone(),
            pixels_since,
        ));
        self.geometry = Some((
            w.client.clone(),
            w.frame.clone(),
            w.output.clone(),
            geometry_since,
        ));
        State::Available(Arc::new(Evidence {
            window: w,
            observed_at: now,
            geometry_since,
            pixels_since,
        }))
    }
}

#[cfg(target_os = "linux")]
mod tracker;
#[cfg(target_os = "linux")]
pub use tracker::Tracker;

#[cfg(test)]
mod tests {
    use super::*;
    fn window() -> Window {
        serde_json::from_str(r#"{"uuid":"id","desktop_file_name":"warframe.x64.exe","app_id":"warframe.x64.exe","client":{"x":0,"y":0,"width":100,"height":100},"frame":{"x":0,"y":0,"width":100,"height":100},"output":{"name":"DP-1","geometry":{"x":0,"y":0,"width":1920,"height":1080},"scale":1.0},"active":true,"minimized":false,"popup":false}"#).unwrap()
    }
    #[test]
    fn node_names_are_strict() {
        assert!(warframe_media_name(
            "kwin-screencast-Warframe.X64.EXE.desktop"
        ));
        assert!(warframe_media_name("kwin-screencast-steam_app_230410"));
        assert!(!warframe_media_name("kwin-screencast-notwarframe.x64.exe"));
    }
    #[test]
    fn unique_identity_is_pinned() {
        let mut m = Matcher::new("kwin-screencast-warframe.x64.exe").unwrap();
        let w = window();
        assert!(matches!(
            m.observe(vec![w.clone(), w.clone()]),
            State::Hidden
        ));
        assert!(matches!(m.observe(vec![w.clone()]), State::Available(_)));
        let mut next = w.clone();
        next.uuid = "other".into();
        assert_eq!(m.observe(vec![next]), State::Gone);
        assert_eq!(m.observe(vec![]), State::Gone);
    }
    #[test]
    fn focus_move_and_modal_are_reported() {
        let mut m = Matcher::new("kwin-screencast-warframe.x64.exe").unwrap();
        let mut w = window();
        assert!(matches!(m.observe(vec![w.clone()]), State::Available(_)));
        w.active = false;
        w.client.x = 2.;
        assert!(matches!(
            m.observe(vec![w.clone()]),
            State::Available(ref evidence) if !evidence.window.active
        ));
        w.popup = true;
        assert_eq!(m.observe(vec![w]), State::Hidden);
    }
    #[test]
    fn discovery_ambiguity_and_replacement_are_permanent() {
        let w = window();
        let mut duplicate = w.clone();
        duplicate.uuid = "other".into();
        let mut m = Matcher::discovery();
        assert_eq!(
            m.observe(vec![w.clone(), duplicate.clone()]),
            State::BindingFailed
        );
        assert_eq!(m.observe(vec![w.clone()]), State::BindingFailed);
        let mut m = Matcher::discovery();
        assert!(matches!(m.observe(vec![w.clone()]), State::Available(_)));
        assert_eq!(m.observe(vec![duplicate]), State::BindingFailed);
        assert_eq!(m.observe(vec![w.clone()]), State::BindingFailed);
        let mut m = Matcher::discovery();
        assert!(matches!(m.observe(vec![w.clone()]), State::Available(_)));
        let mut changed = w.clone();
        changed.desktop_file_name = "steam_app_230410".into();
        assert_eq!(m.observe(vec![changed]), State::BindingFailed);
        assert_eq!(m.observe(vec![w]), State::BindingFailed);
    }
    #[test]
    fn discovery_geometry_and_focus_can_recover() {
        let mut m = Matcher::discovery();
        let mut w = window();
        assert!(matches!(m.observe(vec![w.clone()]), State::Available(_)));
        w.client.width = 0.;
        assert_eq!(m.observe(vec![w.clone()]), State::Hidden);
        w.client.width = 100.;
        w.active = false;
        assert!(matches!(m.observe(vec![w]), State::Available(_)));
    }
    #[test]
    fn pixels_epoch_survives_only_a_rigid_move() {
        let mut m = Matcher::discovery();
        let mut w = window();
        let evidence = |s| match s {
            State::Available(e) => e,
            _ => panic!("expected evidence"),
        };
        let initial = evidence(m.observe(vec![w.clone()]));
        std::thread::sleep(std::time::Duration::from_millis(2));
        w.client.x += 10.;
        w.client.y += 5.;
        w.frame.x += 10.;
        w.frame.y += 5.;
        let moved = evidence(m.observe(vec![w.clone()]));
        assert!(moved.geometry_since > initial.geometry_since);
        assert_eq!(moved.pixels_since, initial.pixels_since);
        std::thread::sleep(std::time::Duration::from_millis(2));
        w.client.width += 1.;
        w.frame.width += 1.;
        let resized = evidence(m.observe(vec![w.clone()]));
        assert!(resized.pixels_since > moved.pixels_since);
        std::thread::sleep(std::time::Duration::from_millis(2));
        w.output.scale = 1.5;
        let scaled = evidence(m.observe(vec![w.clone()]));
        assert!(scaled.pixels_since > resized.pixels_since);
        std::thread::sleep(std::time::Duration::from_millis(2));
        w.frame.x += 1.;
        let frame_changed = evidence(m.observe(vec![w.clone()]));
        assert!(frame_changed.pixels_since > scaled.pixels_since);
        w.client.width = 0.;
        assert_eq!(m.observe(vec![w.clone()]), State::Hidden);
        std::thread::sleep(std::time::Duration::from_millis(2));
        w.client.width = 101.;
        let restored = evidence(m.observe(vec![w]));
        assert!(restored.pixels_since > frame_changed.pixels_since);
    }
}
