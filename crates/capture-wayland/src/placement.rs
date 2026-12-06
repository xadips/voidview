//! Resolves toplevels to global window geometry, output, process and fullscreen state.

use std::time::Instant;

use capture::{CaptureError, LogicalRect, OutputInfo};

use crate::hypr::{self, HyprClient, HyprMonitor, HyprlandIpc};

/// A toplevel the window source selected, with what the Wayland side knows about it.
#[derive(Clone, Copy, Debug)]
pub struct ToplevelRef<'a> {
    pub identifier: &'a str,
    pub app_id: &'a str,
    pub title: &'a str,
    /// The Hyprland window address from `hyprland-toplevel-mapping-v1`, when the compositor
    /// answered.
    pub hyprland_address: Option<u64>,
    /// Every output as `wl_output`/`xdg-output` describe it.
    pub outputs: &'a [OutputInfo],
}

/// A window's placement in global logical coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    /// The Hyprland client address the toplevel was joined to, when known.
    pub hyprland_address: Option<u64>,
    pub logical_rect: LogicalRect,
    pub output: OutputInfo,
    pub pid: Option<u32>,
    pub fullscreen: bool,
}

pub trait WindowPlacement: Send {
    /// `Ok(None)` when the compositor does not know the window (yet). Every wait ends by
    /// `deadline`.
    fn place(
        &mut self,
        toplevel: &ToplevelRef<'_>,
        deadline: Instant,
    ) -> Result<Option<Placement>, CaptureError>;
}

/// Placement through Hyprland IPC: the toplevel mapping address (falling back to
/// identifier == `stableId`) joins `j/clients`; `j/monitors` gives the output and its scale.
pub struct HyprlandPlacement {
    ipc: HyprlandIpc,
}

impl HyprlandPlacement {
    pub fn new(ipc: HyprlandIpc) -> Self {
        Self { ipc }
    }

    pub fn from_env() -> Result<Self, CaptureError> {
        Ok(Self::new(HyprlandIpc::from_env()?))
    }

    pub fn ipc(&self) -> &HyprlandIpc {
        &self.ipc
    }
}

impl WindowPlacement for HyprlandPlacement {
    fn place(
        &mut self,
        toplevel: &ToplevelRef<'_>,
        deadline: Instant,
    ) -> Result<Option<Placement>, CaptureError> {
        let clients = self.ipc.clients_until(deadline)?;
        let client = toplevel
            .hyprland_address
            .and_then(|a| hypr::by_address(&clients, a))
            .or_else(|| hypr::by_identifier(&clients, toplevel.identifier));
        let Some(client) = client.filter(|c| c.mapped) else {
            return Ok(None);
        };
        let monitors = self.ipc.monitors_until(deadline)?;
        place_client(client, &monitors)
    }
}

fn place_client(
    client: &HyprClient,
    monitors: &[HyprMonitor],
) -> Result<Option<Placement>, CaptureError> {
    let (Some(client_w), Some(client_h)) = (
        u32::try_from(client.size[0]).ok().filter(|&v| v > 0),
        u32::try_from(client.size[1]).ok().filter(|&v| v > 0),
    ) else {
        return Ok(None);
    };
    // A missing monitor is an IPC inconsistency, unlike a known but unavailable output.
    let monitor = hypr::monitor_by_id(monitors, client.monitor).ok_or_else(|| {
        CaptureError::Backend("hyprland: the window's monitor is not in j/monitors".into())
    })?;
    // Unavailable geometry delays placement; an invalid reported scale is a backend error.
    let Some(output) = monitor.output_info().map_err(|_| {
        CaptureError::Backend(format!(
            "hyprland: unusable monitor scale {}",
            monitor.scale
        ))
    })?
    else {
        return Ok(None);
    };
    Ok(Some(Placement {
        hyprland_address: client.address_value(),
        logical_rect: LogicalRect::new(client.at[0], client.at[1], client_w, client_h),
        output,
        pid: u32::try_from(client.pid).ok().filter(|p| *p > 0),
        fullscreen: client.is_fullscreen(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_monitor() -> HyprMonitor {
        HyprMonitor {
            id: 0,
            name: "DP-1".into(),
            width: 2560,
            height: 1440,
            x: 0,
            y: 0,
            scale: 1.0,
            ..HyprMonitor::default()
        }
    }

    fn test_client(size: [i32; 2]) -> HyprClient {
        HyprClient {
            address: "0x10".into(),
            mapped: true,
            at: [10, 20],
            size,
            monitor: 0,
            pid: 42,
            ..HyprClient::default()
        }
    }

    #[test]
    fn monitor_geometry_controls_capture_placement() {
        let client = test_client([64, 48]);
        let base = test_monitor();
        for (transform, scale, expected) in [
            (0, 1.0, (2560, 1440)),
            (1, 1.0, (1440, 2560)),
            (0, 1.6, (1600, 900)),
        ] {
            let monitor = HyprMonitor {
                transform,
                scale,
                x: -100,
                y: 20,
                ..base.clone()
            };
            let output = place_client(&client, &[monitor]).unwrap().unwrap().output;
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
            assert_eq!(place_client(&client, &[monitor]).unwrap(), None);
        }
        for scale in [0.0, -1.0, f64::NAN, f64::INFINITY, 0.0001, f64::MAX] {
            let monitor = HyprMonitor {
                scale,
                ..base.clone()
            };
            assert!(matches!(
                place_client(&client, &[monitor]),
                Err(CaptureError::Backend(_))
            ));
        }
        let missing: HyprMonitor =
            serde_json::from_str(r#"{"id":0,"name":"DP-1","width":2560,"height":1440}"#).unwrap();
        assert_eq!(
            place_client(&client, &[missing])
                .unwrap()
                .unwrap()
                .output
                .scale,
            capture::Scale120::ONE
        );
        assert!(place_client(&client, &[]).is_err());
    }

    #[test]
    fn non_positive_client_size_yields_none() {
        let monitors = [test_monitor()];
        for bad in [[0, 48], [64, 0], [0, 0], [-1, 48], [64, -5], [-10, -20]] {
            assert_eq!(
                place_client(&test_client(bad), &monitors).unwrap(),
                None,
                "size {bad:?}"
            );
        }
        let placed = place_client(&test_client([64, 48]), &monitors)
            .unwrap()
            .expect("positive size places");
        assert_eq!(placed.logical_rect, LogicalRect::new(10, 20, 64, 48));
    }
}
