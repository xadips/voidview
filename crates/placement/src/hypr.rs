//! Hyprland IPC window/monitor parsing and game window matching.
//!
//! Joined to the captured
//! `ext-foreign-toplevel-list` handle (`WindowHandle::ForeignToplevel`).

use std::collections::HashMap;

use capture::{GameWindow, LogicalRect, OutputInfo, WindowHandle};

pub use crate::{TrackedWindow, TrackerEvent};
use thiserror::Error;

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum TrackerError {
    #[error("hyprland: cannot parse {what}: {reason}")]
    Parse { what: &'static str, reason: String },
    #[error("hyprland IPC failed: {0}")]
    Ipc(String),
    #[error("hyprland monitor {0:?} has an unusable scale")]
    BadMonitorScale(String),
}

pub use capture_wayland::hypr::{
    HyprClient as HyprWindow, HyprMonitor as HyprMonitorInfo, HyprWorkspace, identifier_matches,
    parse_address,
};

pub fn parse_windows(json: &[u8]) -> Result<Vec<HyprWindow>, TrackerError> {
    capture_wayland::hypr::decode_clients(json).map_err(|e| TrackerError::Parse {
        what: "j/clients",
        reason: e.to_string(),
    })
}

pub fn parse_monitors(json: &[u8]) -> Result<Vec<HyprMonitorInfo>, TrackerError> {
    capture_wayland::hypr::decode_monitors(json).map_err(|e| TrackerError::Parse {
        what: "j/monitors",
        reason: e.to_string(),
    })
}

fn output_info(monitor: &HyprMonitorInfo) -> Result<Option<OutputInfo>, TrackerError> {
    // Unavailable geometry hides the tracked window; an invalid reported scale is an error.
    monitor
        .output_info()
        .map_err(|_| TrackerError::BadMonitorScale(monitor.name.clone()))
}

fn is_workspace_active(monitor: &HyprMonitorInfo, ws: &HyprWorkspace) -> bool {
    let special = ws.kind == "special"
        || ws.address.starts_with("special:")
        || ws.name.starts_with("special:");
    let normal = ws.kind == "normal" || ws.address.starts_with("name:");
    let matches = |active: &HyprWorkspace| match (ws.address.as_str(), active.address.as_str()) {
        (window, current) if !window.is_empty() && !current.is_empty() => window == current,
        _ => ws
            .id
            .filter(|id| *id != 0)
            .is_some_and(|id| active.id == Some(id)),
    };
    if special {
        matches(&monitor.special_workspace)
    } else if normal {
        matches(&monitor.active_workspace)
    } else {
        matches(&monitor.active_workspace) || matches(&monitor.special_workspace)
    }
}

/// Normalizes a window class for comparison (lowercased, `.exe` suffix stripped).
pub fn normalize_class(s: &str) -> String {
    let s = s.trim().to_ascii_lowercase();
    s.strip_suffix(".exe").unwrap_or(&s).to_string()
}

/// Criteria for matching the game window in Hyprland `j/clients`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameMatch {
    pub classes: Vec<String>,
    pub ignore_titles: Vec<String>,
    pub launcher_title: String,
    pub pid: Option<u32>,
}

impl Default for GameMatch {
    fn default() -> Self {
        Self {
            classes: vec!["warframe.x64.exe".into(), "steam_app_230410".into()],
            ignore_titles: Vec::new(),
            launcher_title: String::new(),
            pid: None,
        }
    }
}

impl GameMatch {
    pub fn is_launcher_dialog(&self, title: &str) -> bool {
        let want = self.launcher_title.trim().to_ascii_lowercase();
        !want.is_empty() && title.to_ascii_lowercase().contains(&want)
    }

    pub fn ignored(&self, title: &str) -> bool {
        let low = title.to_ascii_lowercase();
        self.ignore_titles.iter().any(|skip| {
            let skip = skip.trim().to_ascii_lowercase();
            !skip.is_empty() && low.contains(&skip)
        })
    }

    fn class_matches(&self, w: &HyprWindow) -> bool {
        let c1 = normalize_class(&w.class);
        let c2 = normalize_class(&w.initial_class);
        self.classes.iter().any(|want| {
            let want = normalize_class(want);
            !want.is_empty() && (c1 == want || c2 == want)
        })
    }
}

/// Result of `find_game_window`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopMatch {
    pub known: bool,
    pub class: String,
    pub title: String,
    pub address: String,
    pub workspace: i64,
    pub workspace_name: String,
    pub monitor: String,
    pub on_active_workspace: bool,
    pub matched_by: String,
    pub launcher_only: bool,
    pub launcher_address: String,
}

/// Matches the game window in `windows` against `monitors`.
pub fn find_game_window(
    windows: &[HyprWindow],
    monitors: &[HyprMonitorInfo],
    pid: i64,
    m: &GameMatch,
) -> DesktopMatch {
    let by_id: HashMap<i64, &HyprMonitorInfo> = monitors.iter().map(|mon| (mon.id, mon)).collect();

    let place = |w: &HyprWindow, how: &str| {
        let mut p = DesktopMatch {
            known: true,
            class: w.class.clone(),
            title: w.title.clone(),
            address: w.address.clone(),
            workspace: w.workspace.id.unwrap_or_default(),
            workspace_name: w.workspace.name.clone(),
            matched_by: how.to_string(),
            ..DesktopMatch::default()
        };
        if let Some(mon) = by_id.get(&w.monitor) {
            p.monitor = mon.name.clone();
            p.on_active_workspace = is_workspace_active(mon, &w.workspace);
        }
        p
    };

    let mut launcher = false;
    let mut launcher_addr = String::new();
    let mut note_launcher = |w: &HyprWindow| {
        launcher = true;
        if launcher_addr.is_empty() && m.is_launcher_dialog(&w.title) {
            launcher_addr = w.address.clone();
        }
    };

    if pid > 0 {
        for w in windows {
            if w.pid != pid {
                continue;
            }
            if m.ignored(&w.title) {
                note_launcher(w);
                continue;
            }
            return place(w, "process id");
        }
    }
    if !m.classes.is_empty() {
        for w in windows {
            if !m.class_matches(w) {
                continue;
            }
            if m.ignored(&w.title) {
                note_launcher(w);
                continue;
            }
            return place(w, "window class");
        }
    }
    DesktopMatch {
        launcher_only: launcher,
        launcher_address: launcher_addr,
        ..DesktopMatch::default()
    }
}

/// How the tracker identifies the game window in Hyprland `j/clients`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrackTarget {
    /// Joined to a captured `ext-foreign-toplevel-list` handle (`hyprland_address` first, falling
    /// back to `identifier == stableId`).
    Toplevel {
        identifier: String,
        hyprland_address: Option<u64>,
    },
    /// Matched by PID / class criteria (`find_game_window`).
    Criteria(GameMatch),
}

impl TrackTarget {
    /// Builds a target from a discovered [`GameWindow`]. Returns `None` for non-Wayland handles.
    pub fn from_game_window(window: &GameWindow) -> Option<Self> {
        match &window.handle {
            WindowHandle::ForeignToplevel {
                identifier,
                hyprland_address,
            } => Some(Self::Toplevel {
                identifier: identifier.clone(),
                hyprland_address: *hyprland_address,
            }),
            _ => None,
        }
    }
}

fn find_client<'a>(target: &TrackTarget, windows: &'a [HyprWindow]) -> Option<&'a HyprWindow> {
    match target {
        TrackTarget::Toplevel {
            identifier,
            hyprland_address,
        } => hyprland_address
            .and_then(|addr| windows.iter().find(|w| w.address_value() == Some(addr)))
            .or_else(|| {
                windows
                    .iter()
                    .find(|w| identifier_matches(identifier, &w.stable_id))
            }),
        TrackTarget::Criteria(m) => {
            let pid = m.pid.map_or(0, i64::from);
            if pid > 0 {
                for w in windows {
                    if w.pid == pid && !m.ignored(&w.title) {
                        return Some(w);
                    }
                }
            }
            if !m.classes.is_empty() {
                for w in windows {
                    if m.class_matches(w) && !m.ignored(&w.title) {
                        return Some(w);
                    }
                }
            }
            None
        }
    }
}

/// Resolves `target` against `windows` and `monitors`, returning `Ok(None)` when the window is
/// absent, unmapped, hidden, empty, on an inactive workspace, or on a disabled/missing monitor.
pub fn resolve_tracked_window(
    target: &TrackTarget,
    windows: &[HyprWindow],
    monitors: &[HyprMonitorInfo],
) -> Result<Option<TrackedWindow>, TrackerError> {
    let Some(client) = find_client(target, windows) else {
        return Ok(None);
    };
    if !client.mapped || client.hidden {
        return Ok(None);
    }
    let (Ok(width), Ok(height)) = (u32::try_from(client.size[0]), u32::try_from(client.size[1]))
    else {
        return Ok(None);
    };
    if width == 0 || height == 0 {
        return Ok(None);
    }
    let Some(monitor) = monitors.iter().find(|m| m.id == client.monitor) else {
        return Ok(None);
    };
    if !is_workspace_active(monitor, &client.workspace) {
        return Ok(None);
    }
    let Some(output) = output_info(monitor)? else {
        return Ok(None);
    };
    Ok(Some(TrackedWindow {
        foreign_toplevel: None,
        x11_identity: None,
        hyprland_address: client.address_value(),
        logical_rect: LogicalRect::new(client.at[0], client.at[1], width, height),
        output,
        fullscreen: client.is_fullscreen(),
        floating: client.floating,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HYPR_CLIENTS: &str = r#"[
  {"class":"kitty","initialClass":"kitty","title":"~","pid":2695,"monitor":0,
   "mapped":true,"workspace":{"id":2,"name":"2"},"at":[0,0],"size":[800,600],"stableId":"18000001"},
  {"class":"warframe.x64.exe","initialClass":"warframe.x64.exe","title":"Warframe",
   "address":"0x55d0c2a3b4c0","pid":77863,"monitor":1,"mapped":true,"hidden":false,
   "floating":false,"fullscreen":2,"workspace":{"id":13,"name":"13"},
   "at":[2560,0],"size":[1600,900],"stableId":"1800000c"},
  {"class":"firefox","initialClass":"firefox","title":"Warframe Wiki",
   "pid":1607,"monitor":0,"mapped":true,"workspace":{"id":1,"name":"1"},"at":[0,0],"size":[800,600]}
]"#;

    const HYPR_MONITORS: &str = r#"[
  {"id":0,"name":"DP-1","width":2560,"height":1440,"x":0,"y":0,"scale":1.0,"focused":false,
   "activeWorkspace":{"id":1,"name":"1"},"specialWorkspace":{"id":0,"name":""}},
  {"id":1,"name":"DP-2","width":2560,"height":1440,"x":2560,"y":0,"scale":1.6,"focused":true,
   "activeWorkspace":{"id":13,"name":"13"},"specialWorkspace":{"id":0,"name":""}}
]"#;

    fn fixtures() -> (Vec<HyprWindow>, Vec<HyprMonitorInfo>) {
        (
            parse_windows(HYPR_CLIENTS.as_bytes()).unwrap(),
            parse_monitors(HYPR_MONITORS.as_bytes()).unwrap(),
        )
    }

    #[test]
    fn monitor_geometry_controls_tracking() {
        let (windows, monitors) = fixtures();
        let target = TrackTarget::Toplevel {
            identifier: "1800000c".into(),
            hyprland_address: Some(0x55d0_c2a3_b4c0),
        };
        let base = monitors[1].clone();
        for (transform, scale, expected) in [
            (0, 1.0, (2560, 1440)),
            (1, 1.0, (1440, 2560)),
            (0, 1.6, (1600, 900)),
        ] {
            let monitor = HyprMonitorInfo {
                transform,
                scale,
                x: -100,
                y: 20,
                ..base.clone()
            };
            let output = resolve_tracked_window(&target, &windows, &[monitor])
                .unwrap()
                .unwrap()
                .output;
            assert_eq!(
                output.logical_rect,
                LogicalRect::new(-100, 20, expected.0, expected.1)
            );
            assert_eq!(output.scale, capture::Scale120::from_f64(scale).unwrap());
        }
        let mut rejected = Vec::new();
        let mut m = base.clone();
        m.disabled = true;
        rejected.push(m);
        let mut m = base.clone();
        m.name.clear();
        rejected.push(m);
        for (width, height) in [
            (0, 1440),
            (-1, 1440),
            (2560, 0),
            (2560, -1),
            (1, 1440),
            (2560, 1),
        ] {
            let mut m = base.clone();
            m.width = width;
            m.height = height;
            if width == 1 || height == 1 {
                m.scale = 3.0;
            }
            rejected.push(m);
        }
        for monitor in rejected {
            assert_eq!(
                resolve_tracked_window(&target, &windows, &[monitor]).unwrap(),
                None
            );
        }
        for scale in [0.0, -1.0, f64::NAN, f64::INFINITY, 0.0001, f64::MAX] {
            let monitor = HyprMonitorInfo {
                scale,
                ..base.clone()
            };
            assert!(matches!(
                resolve_tracked_window(&target, &windows, &[monitor]),
                Err(TrackerError::BadMonitorScale(_))
            ));
        }
        let mut missing: HyprMonitorInfo =
            serde_json::from_str(r#"{"id":1,"name":"DP-2","width":2560,"height":1440}"#).unwrap();
        missing.active_workspace = base.active_workspace;
        assert_eq!(
            resolve_tracked_window(&target, &windows, &[missing])
                .unwrap()
                .unwrap()
                .output
                .scale,
            capture::Scale120::ONE
        );
        assert_eq!(
            resolve_tracked_window(&target, &windows, &[]).unwrap(),
            None
        );
    }

    #[test]
    fn large_numbered_workspace_resolves_and_retains_its_id() {
        let clients = br#"[{"address":"0x10","class":"warframe.x64.exe","title":"Warframe",
            "pid":42,"monitor":0,"mapped":true,"workspace":{"id":4294967295,"name":"4294967295"},
            "at":[10,20],"size":[800,600],"stableId":"1800000c"}]"#;
        let monitors = br#"[{"id":0,"name":"DP-1","width":1920,"height":1080,"scale":1.0,
            "activeWorkspace":{"id":4294967295,"name":"4294967295"}}]"#;
        let windows = capture_wayland::hypr::parse_clients(clients).unwrap();
        let monitors = capture_wayland::hypr::parse_monitors(monitors).unwrap();
        let found = find_game_window(&windows, &monitors, 42, &GameMatch::default());
        assert!(found.known && found.on_active_workspace);
        assert_eq!(found.workspace, i64::from(u32::MAX));
        assert_eq!(monitors[0].active_workspace.id, Some(i64::from(u32::MAX)));
        let tracked = resolve_tracked_window(
            &TrackTarget::Toplevel {
                identifier: "1800000c".into(),
                hyprland_address: Some(0x10),
            },
            &windows,
            &monitors,
        )
        .unwrap()
        .expect("large workspace remains visible");
        assert_eq!(tracked.logical_rect, LogicalRect::new(10, 20, 800, 600));
        assert_eq!(tracked.output.name, "DP-1");
    }

    #[test]
    fn find_game_window_by_pid_and_class() {
        let (windows, monitors) = fixtures();
        let m = GameMatch::default();
        let by_pid = find_game_window(&windows, &monitors, 77863, &m);
        assert!(by_pid.known);
        assert_eq!(by_pid.matched_by, "process id");
        assert_eq!(by_pid.monitor, "DP-2");
        assert!(by_pid.on_active_workspace);

        let by_class = find_game_window(&windows, &monitors, 999999, &m);
        assert!(by_class.known);
        assert_eq!(by_class.matched_by, "window class");
        assert_eq!(by_class.class, "warframe.x64.exe");

        let never_title = find_game_window(
            &windows,
            &monitors,
            0,
            &GameMatch {
                classes: vec!["somethingelse.exe".into()],
                ..GameMatch::default()
            },
        );
        assert!(!never_title.known);
    }

    #[test]
    fn find_game_window_skips_launcher_and_handles_special_workspace() {
        let windows = vec![
            HyprWindow {
                class: "warframe.x64.exe".into(),
                title: "Warframe Configuration".into(),
                address: "0x30".into(),
                pid: 42,
                monitor: 0,
                workspace: HyprWorkspace {
                    id: Some(-98),
                    name: "special:magic".into(),
                    ..HyprWorkspace::default()
                },
                ..HyprWindow::default()
            },
            HyprWindow {
                class: "warframe.x64.exe".into(),
                title: "Warframe".into(),
                address: "0x31".into(),
                pid: 42,
                monitor: 0,
                workspace: HyprWorkspace {
                    id: Some(-98),
                    name: "special:magic".into(),
                    ..HyprWorkspace::default()
                },
                ..HyprWindow::default()
            },
        ];
        let mut monitors = vec![HyprMonitorInfo {
            id: 0,
            name: "DP-1".into(),
            active_workspace: HyprWorkspace {
                id: Some(1),
                name: "1".into(),
                ..HyprWorkspace::default()
            },
            special_workspace: HyprWorkspace {
                id: Some(-98),
                name: "special:magic".into(),
                ..HyprWorkspace::default()
            },
            ..HyprMonitorInfo::default()
        }];
        let m = GameMatch {
            ignore_titles: vec!["configuration".into()],
            launcher_title: "configuration".into(),
            ..GameMatch::default()
        };
        let got = find_game_window(&windows, &monitors, 42, &m);
        assert!(got.known && !got.launcher_only);
        assert_eq!(got.address, "0x31");
        assert!(got.on_active_workspace);

        monitors[0].special_workspace.id = Some(0);
        let got = find_game_window(&windows, &monitors, 42, &m);
        assert!(!got.on_active_workspace);

        let launcher_only = find_game_window(&windows[..1], &monitors, 42, &m);
        assert!(!launcher_only.known && launcher_only.launcher_only);
        assert_eq!(launcher_only.launcher_address, "0x30");
    }

    #[test]
    fn modern_workspace_addresses_and_legacy_ids_are_compared_without_empty_aliases() {
        let decode = |client: &str, active: &str, special: &str| {
            let window = format!(r#"[{{"workspace":{client}}}]"#);
            let monitor =
                format!(r#"[{{"activeWorkspace":{active},"specialWorkspace":{special}}}]"#);
            let windows = parse_windows(window.as_bytes()).unwrap();
            let monitors = parse_monitors(monitor.as_bytes()).unwrap();
            is_workspace_active(&monitors[0], &windows[0].workspace)
        };
        assert!(decode(
            r#"{"address":"name:relic","type":"normal"}"#,
            r#"{"address":"name:relic"}"#,
            "{}"
        ));
        assert!(!decode(
            r#"{"address":"name:other","id":1}"#,
            r#"{"address":"name:relic","id":1}"#,
            "{}"
        ));
        assert!(decode(
            r#"{"address":"special:relic","type":"special"}"#,
            "{}",
            r#"{"address":"special:relic"}"#
        ));
        assert!(!decode(
            r#"{"address":"special:relic","type":"special"}"#,
            "{}",
            r#"{"address":"special:other"}"#
        ));
        assert!(!decode("{}", "{}", "{}"));
        assert!(!decode(r#"{"address":""}"#, r#"{"address":""}"#, "{}"));
        assert!(decode(r#"{"id":4294967295}"#, r#"{"id":4294967295}"#, "{}"));
        assert!(decode(r#"{"id":-1337}"#, r#"{"id":-1337}"#, "{}"));
        assert!(!decode(r#"{"id":-1337}"#, r#"{"id":1}"#, "{}"));
        assert!(decode(r#"{"id":-98}"#, "{}", r#"{"id":-98}"#));
        assert!(!decode(r#"{"id":-98}"#, "{}", "{}"));
        assert!(!decode(r#"{"id":0}"#, r#"{"id":0}"#, "{}"));
    }

    #[test]
    fn resolve_joins_toplevel_and_checks_workspace_visibility() {
        let (mut windows, mut monitors) = fixtures();
        let target = TrackTarget::Toplevel {
            identifier: "1800000c".into(),
            hyprland_address: Some(0x55d0_c2a3_b4c0),
        };
        let tracked = resolve_tracked_window(&target, &windows, &monitors)
            .unwrap()
            .expect("game tracked");
        assert_eq!(tracked.output.name, "DP-2");
        assert_eq!(tracked.output.scale.get(), 192);
        assert_eq!(
            tracked.output.logical_rect,
            LogicalRect::new(2560, 0, 1600, 900)
        );
        assert_eq!(tracked.logical_rect, LogicalRect::new(2560, 0, 1600, 900));
        assert!(tracked.fullscreen);
        assert!(!tracked.floating);

        // Falls back to stableId when address is None.
        let by_id = TrackTarget::Toplevel {
            identifier: "1800000C".into(),
            hyprland_address: None,
        };
        assert_eq!(
            resolve_tracked_window(&by_id, &windows, &monitors).unwrap(),
            Some(tracked)
        );

        // Switching away from workspace 13 yields None (Gone).
        monitors[1].active_workspace.id = Some(14);
        assert_eq!(
            resolve_tracked_window(&target, &windows, &monitors).unwrap(),
            None
        );
        monitors[1].active_workspace.id = Some(13);

        // Hidden or unmapped or disabled monitor yields None.
        windows[1].hidden = true;
        assert_eq!(
            resolve_tracked_window(&target, &windows, &monitors).unwrap(),
            None
        );
        windows[1].hidden = false;
        windows[1].mapped = false;
        assert_eq!(
            resolve_tracked_window(&target, &windows, &monitors).unwrap(),
            None
        );
        windows[1].mapped = true;
        monitors[1].disabled = true;
        assert_eq!(
            resolve_tracked_window(&target, &windows, &monitors).unwrap(),
            None
        );
    }

    #[test]
    fn normalize_class_strips_exe_and_trims() {
        assert_eq!(normalize_class(" Warframe.x64.EXE "), "warframe.x64");
        assert_eq!(normalize_class("steam_app_230410"), "steam_app_230410");
    }
}
