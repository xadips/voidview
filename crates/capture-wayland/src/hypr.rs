//! Bounded Hyprland IPC client. Tests inject a temporary socket path.

use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use capture::{CaptureError, LogicalRect, OutputInfo, Scale120};
use serde::{Deserialize, Deserializer};

/// Longest a single IPC request may take.
pub const IPC_TIMEOUT: Duration = Duration::from_secs(2);
/// Largest IPC reply accepted from Hyprland (16 MiB).
pub const MAX_REPLY_BYTES: usize = 16 * 1024 * 1024;

/// Hyprland workspace reference inside client and monitor replies.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct HyprWorkspace {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub address: String,
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct HyprClient {
    #[serde(default)]
    pub address: String,
    #[serde(default = "yes")]
    pub mapped: bool,
    #[serde(default)]
    pub hidden: bool,
    /// Global logical coordinates.
    #[serde(default)]
    pub at: [i32; 2],
    #[serde(default)]
    pub size: [i32; 2],
    #[serde(default)]
    pub floating: bool,
    #[serde(default)]
    pub monitor: i64,
    #[serde(default)]
    pub class: String,
    #[serde(default, rename = "initialClass")]
    pub initial_class: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub pid: i64,
    #[serde(default)]
    pub xwayland: bool,
    /// Hyprland's internal fullscreen mode bits (1 maximized, 2 fullscreen); older releases
    /// sent a bool.
    #[serde(default, deserialize_with = "mode_bits")]
    pub fullscreen: u8,
    /// Lowercase hex without `0x`; equals the `ext_foreign_toplevel_handle_v1` identifier.
    #[serde(default, rename = "stableId")]
    pub stable_id: String,
    #[serde(default)]
    pub workspace: HyprWorkspace,
}

fn yes() -> bool {
    true
}

impl HyprClient {
    pub fn address_value(&self) -> Option<u64> {
        parse_address(&self.address)
    }

    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen & 2 != 0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct HyprMonitor {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default = "one")]
    pub scale: f64,
    #[serde(default)]
    pub transform: i32,
    #[serde(default, rename = "currentFormat")]
    pub current_format: String,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub focused: bool,
    #[serde(default, rename = "activeWorkspace")]
    pub active_workspace: HyprWorkspace,
    #[serde(default, rename = "specialWorkspace")]
    pub special_workspace: HyprWorkspace,
    /// The window address direct scanout currently serves (`0x0` or `0`: none). Absent in
    /// Hyprland releases that do not expose it.
    #[serde(
        default,
        rename = "directScanoutTo",
        deserialize_with = "text_or_number"
    )]
    pub direct_scanout_to: Option<String>,
    #[serde(default, rename = "directScanoutBlockedBy")]
    pub direct_scanout_blocked_by: Option<Vec<String>>,
}

fn one() -> f64 {
    1.0
}

/// What `j/monitors` says about direct scanout on one monitor.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DirectScanout {
    /// Direct scanout is active on the monitor.
    pub active: bool,
    /// The reasons Hyprland gives for blocking it, if it lists any.
    pub blocked_by: Vec<String>,
}

/// A monitor has a scale that cannot be represented in 1/120 units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidMonitorScale;

impl HyprMonitor {
    /// Converts usable monitor geometry. Disabled, unnamed, non-positive or rounded-empty
    /// outputs return `None`; an invalid scale returns an error. An absent IPC scale defaults
    /// to 1.0 at deserialization, as it did before this conversion was shared.
    pub fn output_info(&self) -> Result<Option<OutputInfo>, InvalidMonitorScale> {
        if self.disabled || self.name.is_empty() || self.width <= 0 || self.height <= 0 {
            return Ok(None);
        }
        let scale = Scale120::from_f64(self.scale).ok_or(InvalidMonitorScale)?;
        let (width, height) = self.logical_size();
        if width == 0 || height == 0 {
            return Ok(None);
        }
        Ok(Some(OutputInfo {
            name: self.name.clone(),
            logical_rect: LogicalRect::new(self.x, self.y, width, height),
            scale,
        }))
    }

    /// The monitor's size in global logical coordinates: the pixel mode, turned by the
    /// transform, over the scale, rounded.
    pub fn logical_size(&self) -> (u32, u32) {
        let (w, h) = if self.transform % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        };
        let scale = if self.scale > 0.0 { self.scale } else { 1.0 };
        (
            (f64::from(w) / scale).round().max(0.0) as u32,
            (f64::from(h) / scale).round().max(0.0) as u32,
        )
    }

    /// `None` when this Hyprland does not expose direct scanout in `j/monitors`.
    pub fn direct_scanout(&self) -> Option<DirectScanout> {
        if self.direct_scanout_to.is_none() && self.direct_scanout_blocked_by.is_none() {
            return None;
        }
        let active = self.direct_scanout_to.as_deref().is_some_and(|to| {
            let digits = to.trim().trim_start_matches("0x");
            !digits.is_empty() && digits.chars().any(|c| c != '0')
        });
        Some(DirectScanout {
            active,
            blocked_by: self.direct_scanout_blocked_by.clone().unwrap_or_default(),
        })
    }
}

fn mode_bits<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Bool(b) => u8::from(b) * 2,
        serde_json::Value::Number(n) => n.as_u64().map_or(0, |n| n.min(255) as u8),
        _ => 0,
    })
}

fn text_or_number<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) => Some(s),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(u8::from(b).to_string()),
        _ => None,
    })
}

fn parse_error(what: &str, e: serde_json::Error) -> CaptureError {
    CaptureError::Backend(format!("hyprland: cannot read {what}: {e}"))
}

pub fn decode_clients(json: &[u8]) -> Result<Vec<HyprClient>, serde_json::Error> {
    serde_json::from_slice(json)
}

pub fn decode_monitors(json: &[u8]) -> Result<Vec<HyprMonitor>, serde_json::Error> {
    serde_json::from_slice(json)
}

pub fn parse_clients(json: &[u8]) -> Result<Vec<HyprClient>, CaptureError> {
    decode_clients(json).map_err(|e| parse_error("j/clients", e))
}

pub fn parse_monitors(json: &[u8]) -> Result<Vec<HyprMonitor>, CaptureError> {
    decode_monitors(json).map_err(|e| parse_error("j/monitors", e))
}

/// The value of a `j/getoption` reply as text (`true`, `1`, ...), whatever its type.
pub fn parse_option(json: &[u8]) -> Result<String, CaptureError> {
    let text = String::from_utf8_lossy(json);
    if text.trim() == "no such option" {
        return Err(CaptureError::Backend("hyprland: no such option".into()));
    }
    let value: serde_json::Value =
        serde_json::from_slice(json).map_err(|e| parse_error("an option", e))?;
    for key in ["bool", "int", "float", "str", "custom"] {
        if let Some(v) = value.get(key) {
            return Ok(match v {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            });
        }
    }
    Err(CaptureError::Backend(
        "hyprland: an option reply has no value".into(),
    ))
}

/// `0x55d0c2a3b4c0` (or bare hex) to a number.
pub fn parse_address(text: &str) -> Option<u64> {
    let hex = text.trim();
    let hex = hex.strip_prefix("0x").unwrap_or(hex);
    if hex.is_empty() {
        return None;
    }
    u64::from_str_radix(hex, 16).ok()
}

/// Whether a toplevel identifier and a `stableId` name the same window. Both are hex numbers;
/// compare their values so case or a `0x` prefix cannot cause a false mismatch.
pub fn identifier_matches(identifier: &str, stable_id: &str) -> bool {
    match (parse_address(identifier), parse_address(stable_id)) {
        (Some(a), Some(b)) => a == b,
        _ => !identifier.is_empty() && identifier == stable_id,
    }
}

pub fn by_identifier<'a>(clients: &'a [HyprClient], identifier: &str) -> Option<&'a HyprClient> {
    clients
        .iter()
        .find(|c| identifier_matches(identifier, &c.stable_id))
}

pub fn by_address(clients: &[HyprClient], address: u64) -> Option<&HyprClient> {
    clients.iter().find(|c| c.address_value() == Some(address))
}

pub fn monitor_by_id(monitors: &[HyprMonitor], id: i64) -> Option<&HyprMonitor> {
    monitors.iter().find(|m| m.id == id)
}

#[derive(Clone, Debug)]
pub struct HyprlandIpc {
    socket: PathBuf,
}

impl HyprlandIpc {
    /// An IPC client for the socket at `socket`.
    pub fn at(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
        }
    }

    /// `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket.sock`, or the old
    /// `/tmp/hypr`.
    pub fn from_env() -> Result<Self, CaptureError> {
        let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
            .ok()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CaptureError::Backend(
                    "HYPRLAND_INSTANCE_SIGNATURE is unset: not running under Hyprland".into(),
                )
            })?;
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty());
        Self::locate(&sig, runtime.as_deref().map(Path::new))
    }

    fn locate(signature: &str, runtime_dir: Option<&Path>) -> Result<Self, CaptureError> {
        if signature.is_empty()
            || signature.len() > 256
            || signature.contains('/')
            || signature.contains('\0')
            || matches!(signature, "." | "..")
        {
            return Err(CaptureError::Backend(
                "invalid HYPRLAND_INSTANCE_SIGNATURE".into(),
            ));
        }
        let mut dirs = Vec::new();
        if let Some(runtime) = runtime_dir {
            dirs.push(runtime.join("hypr"));
        }
        dirs.push(PathBuf::from("/tmp/hypr"));
        for dir in &dirs {
            let socket = dir.join(signature).join(".socket.sock");
            if socket.exists() {
                return Ok(Self { socket });
            }
        }
        Err(CaptureError::Backend(
            "no Hyprland IPC socket for this session".into(),
        ))
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// One request, with every step bounded by `deadline` and at most [`IPC_TIMEOUT`].
    pub fn query_until(&self, command: &str, deadline: Instant) -> Result<Vec<u8>, CaptureError> {
        let deadline = deadline.min(Instant::now() + IPC_TIMEOUT);
        let io = |e: std::io::Error| match e.kind() {
            ErrorKind::WouldBlock | ErrorKind::TimedOut => CaptureError::Timeout,
            _ => CaptureError::Backend(format!("hyprland: {command}: {e}")),
        };
        let left = || {
            deadline
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or(CaptureError::Timeout)
        };
        let mut stream =
            crate::wl_util::connect_unix_until(&self.socket, deadline, || false).map_err(io)?;
        stream.set_write_timeout(Some(left()?)).map_err(io)?;
        stream.write_all(command.as_bytes()).map_err(io)?;
        let mut reply = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            stream.set_read_timeout(Some(left()?)).map_err(io)?;
            match stream.read(&mut chunk) {
                Ok(0) => return Ok(reply),
                Ok(n) => {
                    if n > MAX_REPLY_BYTES - reply.len() {
                        return Err(CaptureError::Backend("hyprland: reply too large".into()));
                    }
                    reply.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(io(e)),
            }
        }
    }

    pub fn query(&self, command: &str) -> Result<Vec<u8>, CaptureError> {
        self.query_until(command, Instant::now() + IPC_TIMEOUT)
    }

    pub fn clients_until(&self, deadline: Instant) -> Result<Vec<HyprClient>, CaptureError> {
        parse_clients(&self.query_until("j/clients", deadline)?)
    }

    pub fn monitors_until(&self, deadline: Instant) -> Result<Vec<HyprMonitor>, CaptureError> {
        parse_monitors(&self.query_until("j/monitors", deadline)?)
    }

    pub fn clients(&self) -> Result<Vec<HyprClient>, CaptureError> {
        self.clients_until(Instant::now() + IPC_TIMEOUT)
    }

    pub fn monitors(&self) -> Result<Vec<HyprMonitor>, CaptureError> {
        self.monitors_until(Instant::now() + IPC_TIMEOUT)
    }

    pub(crate) fn option(&self, name: &str) -> Result<String, CaptureError> {
        if !valid_option_name(name) {
            return Err(CaptureError::Backend(
                "hyprland: invalid option name".into(),
            ));
        }
        parse_option(&self.query(&format!("j/getoption {name}"))?)
    }

    /// Whether `ecosystem:enforce_permissions` is on, so screen capture may wait for the user's
    /// consent. `false` when the option is unknown.
    pub fn permissions_enforced(&self) -> bool {
        self.option("ecosystem:enforce_permissions")
            .is_ok_and(|v| matches!(v.trim(), "true" | "1"))
    }
}

fn valid_option_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'.' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shaped like Hyprland 0.57.2 `j/clients`; values are synthetic.
    const CLIENTS: &str = r#"[{
    "address": "0x55d0c2a3b4c0",
    "mapped": true,
    "hidden": false,
    "at": [2560, 0],
    "size": [1920, 1080],
    "floating": false,
    "monitor": 1,
    "class": "warframe.x64.exe",
    "title": "Warframe",
    "pid": 4242,
    "xwayland": false,
    "fullscreen": 2,
    "fullscreenClient": 2,
    "stableId": "1800000c"
},{
    "address": "0x55d0c1000010",
    "at": [10, 40],
    "size": [800, 600],
    "monitor": 0,
    "class": "kitty",
    "title": "~",
    "pid": 77,
    "fullscreen": false,
    "stableId": "18000002"
}]"#;

    const MONITORS: &str = r#"[{
    "id": 0, "name": "DP-1", "width": 2560, "height": 1440,
    "refreshRate": 164.95800, "x": 0, "y": 0, "scale": 1, "transform": 0,
    "vrr": true, "disabled": false, "currentFormat": "XRGB8888",
    "directScanoutTo": "0x0", "directScanoutBlockedBy": ["USER", "CANDIDATE"]
},{
    "id": 1, "name": "DP-2", "width": 3840, "height": 2160, "refreshRate": 60.0,
    "x": 2560, "y": 0, "scale": 1.5, "transform": 1, "currentFormat": "XRGB2101010",
    "directScanoutTo": "0x55d0c2a3b4c0"
},{
    "id": 2, "name": "DP-3", "width": 2560, "height": 1440, "scale": 1.6
}]"#;

    #[test]
    fn parses_clients() {
        let clients = parse_clients(CLIENTS.as_bytes()).unwrap();
        assert_eq!(clients.len(), 2);
        let game = &clients[0];
        assert_eq!(game.address_value(), Some(0x55d0_c2a3_b4c0));
        assert_eq!(game.at, [2560, 0]);
        assert_eq!(game.size, [1920, 1080]);
        assert_eq!(game.monitor, 1);
        assert_eq!(game.pid, 4242);
        assert!(game.is_fullscreen() && game.mapped);
        assert_eq!(game.stable_id, "1800000c");
        assert!(!clients[1].is_fullscreen());
        assert!(clients[1].mapped, "mapped defaults to true");
    }

    #[test]
    fn fullscreen_bits() {
        let c = |json: &str| parse_clients(json.as_bytes()).unwrap().remove(0);
        assert!(!c(r#"[{"fullscreen": 1}]"#).is_fullscreen());
        assert!(c(r#"[{"fullscreen": 3}]"#).is_fullscreen());
        assert!(c(r#"[{"fullscreen": true}]"#).is_fullscreen());
        assert!(!c(r#"[{"fullscreen": 0}]"#).is_fullscreen());
        assert!(!c(r"[{}]").is_fullscreen());
    }

    #[test]
    fn parses_monitors_and_logical_sizes() {
        let monitors = parse_monitors(MONITORS.as_bytes()).unwrap();
        assert_eq!(monitors[0].logical_size(), (2560, 1440));
        // 2160x3840 turned, over 1.5.
        assert_eq!(monitors[1].logical_size(), (1440, 2560));
        assert_eq!(monitors[2].logical_size(), (1600, 900));
        assert_eq!(monitors[1].current_format, "XRGB2101010");
        assert_eq!(monitor_by_id(&monitors, 1).unwrap().name, "DP-2");
    }

    #[test]
    fn direct_scanout_state() {
        let monitors = parse_monitors(MONITORS.as_bytes()).unwrap();
        assert_eq!(
            monitors[0].direct_scanout(),
            Some(DirectScanout {
                active: false,
                blocked_by: vec!["USER".into(), "CANDIDATE".into()]
            })
        );
        assert_eq!(
            monitors[1].direct_scanout(),
            Some(DirectScanout {
                active: true,
                blocked_by: vec![]
            })
        );
        assert_eq!(monitors[2].direct_scanout(), None);
    }

    #[test]
    fn joins_by_identifier_and_address() {
        let clients = parse_clients(CLIENTS.as_bytes()).unwrap();
        assert_eq!(by_identifier(&clients, "1800000c").unwrap().pid, 4242);
        assert_eq!(by_identifier(&clients, "1800000C").unwrap().pid, 4242);
        assert!(by_identifier(&clients, "18000003").is_none());
        assert!(by_identifier(&clients, "").is_none());
        assert_eq!(
            by_address(&clients, 0x55d0_c100_0010).unwrap().class,
            "kitty"
        );
        assert!(by_address(&clients, 1).is_none());
    }

    #[test]
    fn options() {
        assert_eq!(
            parse_option(br#"{"option": "x", "bool": true, "set": false }"#).unwrap(),
            "true"
        );
        assert_eq!(
            parse_option(br#"{"option": "x", "int": 1, "set": true }"#).unwrap(),
            "1"
        );
        assert_eq!(
            parse_option(br#"{"option": "x", "str": "abc", "set": true }"#).unwrap(),
            "abc"
        );
        assert!(parse_option(b"no such option").is_err());
        assert!(parse_option(b"{}").is_err());
    }

    #[test]
    fn address_parsing() {
        assert_eq!(parse_address("0x10"), Some(16));
        assert_eq!(parse_address("ff"), Some(255));
        assert_eq!(parse_address(""), None);
        assert_eq!(parse_address("0x"), None);
        assert_eq!(parse_address("zz"), None);
    }

    #[test]
    fn bad_json_is_a_clear_error() {
        let err = parse_clients(b"unknown request").unwrap_err();
        assert!(err.to_string().contains("j/clients"), "{err}");
    }

    #[test]
    fn locating_the_socket_needs_the_file() {
        let err = HyprlandIpc::locate("nope", Some(Path::new("/nonexistent"))).unwrap_err();
        assert!(matches!(err, CaptureError::Backend(_)));
    }

    #[test]
    fn locate_rejects_invalid_signatures() {
        struct CleanDir(PathBuf);
        impl Drop for CleanDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let base =
            CleanDir(std::env::temp_dir().join(format!("voidview-locate-{}", std::process::id())));
        let hypr_dir = base.0.join("hypr");
        std::fs::create_dir_all(&hypr_dir).unwrap();
        // Put a real file at hypr/.socket.sock so "." would exist if not rejected first.
        std::fs::write(hypr_dir.join(".socket.sock"), b"").unwrap();
        let long = "a".repeat(257);
        for bad in ["", long.as_str(), "a/b", "a\0b", ".", ".."] {
            let err = HyprlandIpc::locate(bad, Some(&base.0)).unwrap_err();
            assert_eq!(
                err,
                CaptureError::Backend("invalid HYPRLAND_INSTANCE_SIGNATURE".into()),
                "bad signature {bad:?}"
            );
        }
        let max_valid = "a".repeat(256);
        assert_eq!(
            HyprlandIpc::locate(&max_valid, Some(&base.0)).unwrap_err(),
            CaptureError::Backend("no Hyprland IPC socket for this session".into()),
        );
        let sig_255 = "a".repeat(255);
        let sig_dir = hypr_dir.join(&sig_255);
        std::fs::create_dir_all(&sig_dir).unwrap();
        std::fs::write(sig_dir.join(".socket.sock"), b"").unwrap();
        assert!(HyprlandIpc::locate(&sig_255, Some(&base.0)).is_ok());
    }

    #[test]
    fn option_rejects_invalid_names() {
        let ipc = HyprlandIpc::at("/nonexistent/voidview-option-test.sock");
        let long = "a".repeat(129);
        for bad in [
            "",
            long.as_str(),
            "ecosystem:enforce_permissions\nj/kill",
            "a b",
            "a/b",
            "a\0b",
        ] {
            let err = ipc.option(bad).unwrap_err();
            assert_eq!(
                err,
                CaptureError::Backend("hyprland: invalid option name".into()),
                "bad option {bad:?}"
            );
        }
        assert!(valid_option_name("ecosystem:enforce_permissions"));
        assert!(valid_option_name("misc:screencopy_force_8b"));
        assert!(valid_option_name("a.b-c_1"));
        assert!(valid_option_name(&"a".repeat(128)));
    }
}
