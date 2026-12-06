//! Read-only Sway IPC placement, joined to ext-foreign-toplevel-list by its identifier.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use capture::matching::{self, AppIdMatch, Criteria};
use capture::{CaptureError, LogicalRect, OutputInfo, Scale120};
use serde::Deserialize;

use crate::placement::{Placement, ToplevelRef, WindowPlacement};
use crate::wl_util::connect_unix_until;

const GET_TREE: u32 = 4;
const IPC_MAGIC: &[u8; 6] = b"i3-ipc";
const MAX_REPLY_BYTES: usize = 8 * 1024 * 1024;
const IPC_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Clone, Debug)]
pub struct SwayPlacement {
    socket: PathBuf,
    corroborate_process: bool,
}

/// A focused toplevel from the same IPC snapshot as its placement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwayWindow {
    pub identifier: String,
    pub app_id: String,
    pub title: String,
    pub placement: Placement,
    pub floating: bool,
}

impl SwayPlacement {
    pub fn from_env() -> Result<Self, CaptureError> {
        let socket = std::env::var_os("SWAYSOCK")
            .filter(|value| !value.is_empty())
            .ok_or(CaptureError::Unsupported("Sway IPC needs SWAYSOCK"))?;
        Ok(Self {
            socket: socket.into(),
            corroborate_process: true,
        })
    }

    pub fn new(socket: PathBuf) -> Self {
        Self {
            socket,
            corroborate_process: false,
        }
    }

    /// Returns the visible game with keyboard focus on Sway's default seat.
    pub fn focused_game(
        &self,
        criteria: &Criteria,
        deadline: Instant,
    ) -> Result<Option<SwayWindow>, CaptureError> {
        let tree = self.tree(deadline)?;
        if self.corroborate_process && !tree.unique_game(criteria) {
            return Ok(None);
        }
        Ok(tree
            .focused_game(criteria)
            .filter(|window| !self.corroborate_process || game_process(window.placement.pid)))
    }

    fn tree(&self, deadline: Instant) -> Result<Node, CaptureError> {
        let deadline = deadline.min(Instant::now() + IPC_TIMEOUT);
        let mut stream = connect_unix_until(&self.socket, deadline, || false).map_err(ipc_io)?;
        let mut header = [0; 14];
        header[..6].copy_from_slice(IPC_MAGIC);
        header[10..].copy_from_slice(&GET_TREE.to_ne_bytes());
        stream
            .set_write_timeout(Some(time_left(deadline)?))
            .map_err(ipc_io)?;
        stream.write_all(&header).map_err(ipc_io)?;
        read_until(&mut stream, &mut header, deadline)?;
        let len = u32::from_ne_bytes(header[6..10].try_into().expect("length field")) as usize;
        let reply_type = u32::from_ne_bytes(header[10..].try_into().expect("type field"));
        if &header[..6] != IPC_MAGIC || reply_type != GET_TREE || len > MAX_REPLY_BYTES {
            return Err(CaptureError::Backend(
                "Sway IPC: invalid GET_TREE response header".into(),
            ));
        }
        let mut reply = vec![0; len];
        read_until(&mut stream, &mut reply, deadline)?;
        let tree: Node = serde_json::from_slice(&reply).map_err(|error| {
            CaptureError::Backend(format!("Sway IPC: invalid GET_TREE JSON: {error}"))
        })?;
        if tree.kind != "root" {
            return Err(CaptureError::Backend(
                "Sway IPC: missing GET_TREE root".into(),
            ));
        }
        Ok(tree)
    }
}

impl WindowPlacement for SwayPlacement {
    fn place(
        &mut self,
        toplevel: &ToplevelRef<'_>,
        deadline: Instant,
    ) -> Result<Option<Placement>, CaptureError> {
        let tree = self.tree(deadline)?;
        Ok(tree
            .place_identifier(toplevel.identifier)
            .filter(|placement| {
                if self.corroborate_process && !game_process(placement.pid) {
                    return false;
                }
                // The IPC socket and Wayland connection must also describe the same output layout.
                toplevel
                    .outputs
                    .iter()
                    .filter(|output| {
                        output.name == placement.output.name
                            && output.logical_rect == placement.output.logical_rect
                    })
                    .count()
                    == 1
            }))
    }
}

fn game_process(pid: Option<u32>) -> bool {
    let Some(pid) = pid.filter(|&pid| pid != 0) else {
        return false;
    };
    let dir = PathBuf::from(format!("/proc/{pid}"));
    std::fs::read_to_string(dir.join("comm")).is_ok_and(|comm| matching::comm_is_warframe(&comm))
        && std::fs::File::open(dir.join("cmdline")).is_ok_and(|file| {
            let mut command = Vec::new();
            file.take(8192).read_to_end(&mut command).is_ok()
                && matching::cmdline_is_warframe(&command)
        })
}

fn ipc_io(error: io::Error) -> CaptureError {
    match error.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => CaptureError::Timeout,
        _ => CaptureError::Backend(format!("Sway IPC: GET_TREE: {error}")),
    }
}

fn time_left(deadline: Instant) -> Result<Duration, CaptureError> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(CaptureError::Timeout);
    }
    Ok(left)
}

fn read_until(
    stream: &mut UnixStream,
    mut buffer: &mut [u8],
    deadline: Instant,
) -> Result<(), CaptureError> {
    while !buffer.is_empty() {
        stream
            .set_read_timeout(Some(time_left(deadline)?))
            .map_err(ipc_io)?;
        match stream.read(buffer) {
            Ok(0) => return Err(ipc_io(io::ErrorKind::UnexpectedEof.into())),
            Ok(n) => buffer = &mut buffer[n..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(ipc_io(error)),
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Deserialize)]
struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Rect {
    fn positive(self) -> Option<LogicalRect> {
        let rect = LogicalRect::new(
            self.x,
            self.y,
            u32::try_from(self.width).ok()?,
            u32::try_from(self.height).ok()?,
        );
        (!rect.is_empty()).then_some(rect)
    }
}

#[derive(Deserialize)]
struct Node {
    #[serde(rename = "type")]
    kind: String,
    name: Option<String>,
    app_id: Option<String>,
    pid: Option<u32>,
    foreign_toplevel_identifier: Option<String>,
    #[serde(default)]
    nodes: Vec<Node>,
    #[serde(default)]
    floating_nodes: Vec<Node>,
    #[serde(default)]
    visible: bool,
    #[serde(default)]
    focused: bool,
    #[serde(default)]
    active: bool,
    power: Option<bool>,
    scale: Option<f64>,
    rect: Option<Rect>,
    window_rect: Option<Rect>,
    border: Option<String>,
    #[serde(default)]
    fullscreen_mode: u32,
}

impl Node {
    fn visit<'a>(
        &'a self,
        output: Option<&'a Node>,
        fullscreen: bool,
        floating: bool,
        visit: &mut impl FnMut(&'a Node, Option<&'a Node>, bool, bool),
    ) {
        let output = if self.kind == "output" {
            Some(self)
        } else {
            output
        };
        let fullscreen = fullscreen
            || (matches!(self.kind.as_str(), "con" | "floating_con") && self.fullscreen_mode != 0);
        let floating = floating || self.kind == "floating_con";
        visit(self, output, fullscreen, floating);
        for child in &self.nodes {
            child.visit(output, fullscreen, floating, visit);
        }
        for child in &self.floating_nodes {
            child.visit(output, fullscreen, true, visit);
        }
    }

    fn place_identifier(&self, identifier: &str) -> Option<Placement> {
        if identifier.is_empty() {
            return None;
        }
        let mut matches = 0;
        let mut placed = None;
        self.visit(None, false, false, &mut |node, output, fullscreen, _| {
            if node.foreign_toplevel_identifier.as_deref() == Some(identifier) {
                matches += 1;
                placed = self.place_node(node, output, fullscreen);
            }
        });
        (matches == 1).then_some(placed).flatten()
    }

    fn unique_game(&self, criteria: &Criteria) -> bool {
        let mut count = 0;
        self.visit(None, false, false, &mut |node, _, _, _| {
            if node.foreign_toplevel_identifier.is_some()
                && matching::find(
                    &[(
                        node.app_id.as_deref().unwrap_or_default(),
                        node.name.as_deref().unwrap_or_default(),
                    )],
                    criteria,
                )
                .is_some()
            {
                count += 1;
            }
        });
        count == 1
    }

    fn focused_game(&self, criteria: &Criteria) -> Option<SwayWindow> {
        let mut focused = None;
        let mut count = 0;
        self.visit(None, false, false, &mut |node, _, _, floating| {
            if node.focused {
                focused = Some((node, floating));
                count += 1;
            }
        });
        let (node, floating) = focused.filter(|_| count == 1)?;
        let identifier = node.foreign_toplevel_identifier.as_deref()?;
        let app_id = node.app_id.as_deref().unwrap_or_default();
        let title = node.name.as_deref().unwrap_or_default();
        let found = matching::find(&[(app_id, title)], criteria)?;
        let trusted = matches!(found.app_id_match, AppIdMatch::Known | AppIdMatch::Override)
            || game_process(node.pid);
        if !trusted {
            return None;
        }
        Some(SwayWindow {
            identifier: identifier.into(),
            app_id: app_id.into(),
            title: title.into(),
            placement: self.place_identifier(identifier)?,
            floating,
        })
    }

    fn place_node(
        &self,
        node: &Node,
        output: Option<&Node>,
        fullscreen: bool,
    ) -> Option<Placement> {
        let output = output?;
        if !matches!(node.kind.as_str(), "con" | "floating_con")
            || !node.visible
            || !output.active
            || output.power != Some(true)
            || (!fullscreen && node.border.as_deref() != Some("none"))
        {
            return None;
        }
        let outer = node.rect?.positive()?;
        let content = node.window_rect?.positive()?;
        // Sway's window_rect.y can be titlebar-relative. Require matching borderless bounds.
        if content != LogicalRect::new(0, 0, outer.width, outer.height) {
            return None;
        }
        let output_rect = output.rect?.positive()?;
        if output_rect.intersect(&outer) != Some(outer)
            || self.nodes.iter().any(|other| {
                !std::ptr::eq(other, output)
                    && other.kind == "output"
                    && other.active
                    && other
                        .rect
                        .and_then(Rect::positive)
                        .is_some_and(|rect| rect.intersect(&outer).is_some())
            })
        {
            return None;
        }
        Some(Placement {
            hyprland_address: None,
            logical_rect: outer,
            output: OutputInfo {
                name: output.name.clone().filter(|name| !name.is_empty())?,
                logical_rect: output_rect,
                scale: Scale120::from_f64(output.scale?)?,
            },
            pid: node.pid.filter(|&pid| pid != 0),
            fullscreen,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn tree() -> Value {
        json!({
            "type": "root",
            "nodes": [{
                "type": "output", "name": "DP-1", "active": true, "power": true, "scale": 1.25,
                "rect": {"x": -1600, "y": 0, "width": 1600, "height": 900},
                "nodes": [{
                    "type": "workspace", "name": "1", "fullscreen_mode": 1,
                    "floating_nodes": [{
                        "type": "floating_con", "name": "Warframe", "app_id": "steam_app_230410",
                        "foreign_toplevel_identifier": "wayland-id", "visible": true, "focused": true,
                        "border": "none", "rect": {"x": -1550, "y": 60, "width": 1024, "height": 768},
                        "window_rect": {"x": 0, "y": 0, "width": 1024, "height": 768}
                    }]
                }]
            }]
        })
    }

    fn game(tree: &mut Value) -> &mut Value {
        &mut tree["nodes"][0]["nodes"][0]["floating_nodes"][0]
    }

    #[test]
    fn exact_identifier_and_focus_share_the_same_geometry() {
        let mut data = tree();
        let other = json!({
            "type": "con", "name": "Warframe", "app_id": "steam_app_230410",
            "foreign_toplevel_identifier": "other-id", "visible": true
        });
        data["nodes"][0]["nodes"][0]["nodes"] = json!([other]);
        let tree: Node = serde_json::from_value(data).unwrap();
        assert!(tree.place_identifier("Warframe").is_none());
        assert!(tree.place_identifier("other-id").is_none());
        let focused = tree.focused_game(&Criteria::default()).unwrap();
        assert_eq!(focused.identifier, "wayland-id");
        assert_eq!(
            focused.placement,
            tree.place_identifier("wayland-id").unwrap()
        );
        assert_eq!(
            focused.placement.logical_rect,
            LogicalRect::new(-1550, 60, 1024, 768)
        );
        assert_eq!(focused.placement.output.name, "DP-1");
        assert_eq!(focused.placement.output.scale, Scale120::new(150).unwrap());
        assert!(!focused.placement.fullscreen);
        assert!(focused.floating);
    }

    #[test]
    fn capture_placement_requires_visible_unique_borderless_geometry_on_one_output() {
        let mut duplicate = tree();
        duplicate["nodes"][0]["nodes"][0]["nodes"] = json!([game(&mut tree()).clone()]);
        let mut overlap = tree();
        overlap["nodes"].as_array_mut().unwrap().push(json!({
            "type": "output", "name": "DP-2", "active": true, "power": true, "scale": 1.0,
            "rect": {"x": -600, "y": 0, "width": 600, "height": 900}
        }));
        let mut clipped = tree();
        game(&mut clipped)["rect"]["x"] = json!(-1610);
        let mut decorated = tree();
        game(&mut decorated)["border"] = json!("normal");
        let mut offset = tree();
        game(&mut offset)["window_rect"]["y"] = json!(1);
        let mut hidden = tree();
        game(&mut hidden)["visible"] = json!(false);
        for case in [duplicate, overlap, clipped, decorated, offset, hidden] {
            let tree: Node = serde_json::from_value(case).unwrap();
            assert!(tree.place_identifier("wayland-id").is_none());
            assert!(tree.focused_game(&Criteria::default()).is_none());
        }
    }

    #[test]
    fn unfocused_placement_is_available_for_capture_only() {
        let mut data = tree();
        game(&mut data)["focused"] = json!(false);
        let tree: Node = serde_json::from_value(data).unwrap();
        assert!(tree.place_identifier("wayland-id").is_some());
        assert!(tree.focused_game(&Criteria::default()).is_none());
    }
}
