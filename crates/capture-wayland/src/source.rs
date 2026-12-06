//! Finds and places the game's `ext-foreign-toplevel-list` entry.

use std::time::{Duration, Instant};

use capture::matching::{self, AppIdMatch, Criteria};
use capture::{CaptureError, GameWindow, GameWindowSource, OutputInfo, WindowHandle};
use wayland_client::Connection;

use crate::placement::{ToplevelRef, WindowPlacement};
use crate::wl::{self, Mapping, Wl};

/// The longest `find` may take.
pub const FIND_BUDGET: Duration = Duration::from_secs(2);
/// How long to wait for Hyprland's mapping answer before joining by identifier alone.
const MAPPING_WAIT: Duration = Duration::from_millis(500);

type CommReader = Box<dyn Fn(u32) -> Option<String> + Send>;

fn proc_comm(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()
}

/// Implements [`GameWindowSource`] on its own Wayland connection.
///
/// A match on a known or overridden app id is trusted; a weaker one (title only, or an app id
/// merely containing "warframe") must be confirmed by the owning process's name.
pub struct WaylandWindowSource {
    wl: Wl,
    criteria: Criteria,
    placement: Option<Box<dyn WindowPlacement>>,
    comm: CommReader,
    budget: Duration,
    require_unique: bool,
}

impl WaylandWindowSource {
    /// Connects to `$WAYLAND_DISPLAY`.
    pub fn connect() -> Result<Self, CaptureError> {
        Ok(Self::new(Wl::connect()?))
    }

    /// On an existing connection (tests hand in a socket pair).
    pub fn from_connection(conn: Connection) -> Result<Self, CaptureError> {
        Ok(Self::new(Wl::from_connection(conn)?))
    }

    fn new(wl: Wl) -> Self {
        Self {
            wl,
            criteria: Criteria::default(),
            placement: None,
            comm: Box::new(proc_comm),
            budget: FIND_BUDGET,
            require_unique: false,
        }
    }

    #[must_use]
    pub fn with_criteria(mut self, criteria: Criteria) -> Self {
        self.criteria = criteria;
        self
    }

    #[must_use]
    pub fn with_unique_match(mut self) -> Self {
        self.require_unique = true;
        self
    }

    /// Without a placement provider (non-Hyprland compositors) `find` is `Unsupported`.
    #[must_use]
    pub fn with_placement(mut self, placement: Box<dyn WindowPlacement>) -> Self {
        self.placement = Some(placement);
        self
    }

    /// Replaces the `/proc/<pid>/comm` reader.
    #[must_use]
    pub fn with_comm_reader(
        mut self,
        reader: impl Fn(u32) -> Option<String> + Send + 'static,
    ) -> Self {
        self.comm = Box::new(reader);
        self
    }

    /// Replaces the [`FIND_BUDGET`] that bounds one `find`.
    #[must_use]
    pub fn with_find_budget(mut self, budget: Duration) -> Self {
        self.budget = budget;
        self
    }

    /// The compositor's outputs as `wl_output` and `xdg-output` describe them. The scale is the
    /// mode over the logical size when `xdg-output` is present, so a fractional scale shows up.
    pub fn outputs(&mut self) -> Result<Vec<OutputInfo>, CaptureError> {
        self.wl.pump()?;
        Ok(self.wl.outputs_info())
    }

    fn find_within(&mut self, deadline: Instant) -> Result<Option<GameWindow>, CaptureError> {
        if self.wl.globals.toplevel_list.is_none() {
            return Err(CaptureError::Unsupported(wl::TOPLEVEL_LIST));
        }
        if self.placement.is_none() {
            return Err(CaptureError::Unsupported("window placement"));
        }
        if !self.wl.sync_toplevels(deadline)? {
            return Err(CaptureError::Timeout);
        }

        let (id, found) = {
            let live: Vec<_> = self.wl.state.toplevels.iter().filter(|t| t.done).collect();
            let pairs: Vec<(&str, &str)> = live
                .iter()
                .map(|t| (t.app_id.as_str(), t.title.as_str()))
                .collect();
            let Some(found) = matching::find(&pairs, &self.criteria) else {
                return Ok(None);
            };
            if self.require_unique && found.candidates != 1 {
                return Ok(None);
            }
            (live[found.index].id, found)
        };

        // The mapping answer is best effort: without it the identifier alone joins.
        let map_by = deadline.min(Instant::now() + MAPPING_WAIT);
        self.wl.map_toplevel(id, map_by)?;

        let outputs = self.wl.outputs_info();
        let Some(toplevel) = self.wl.state.toplevels.iter().find(|t| t.id == id) else {
            return Ok(None);
        };
        let reference = ToplevelRef {
            identifier: &toplevel.identifier,
            app_id: &toplevel.app_id,
            title: &toplevel.title,
            hyprland_address: match toplevel.mapping {
                Mapping::Address(a) => Some(a),
                _ => None,
            },
            outputs: &outputs,
        };
        let placement = self.placement.as_mut().expect("checked above");
        let Some(placed) = placement.place(&reference, deadline)? else {
            return Ok(None);
        };

        let trusted = matches!(found.app_id_match, AppIdMatch::Known | AppIdMatch::Override);
        if !trusted {
            let confirmed = placed
                .pid
                .and_then(|pid| (self.comm)(pid))
                .is_some_and(|comm| matching::comm_is_warframe(&comm));
            if !confirmed {
                return Ok(None);
            }
        }

        Ok(Some(GameWindow {
            handle: WindowHandle::ForeignToplevel {
                identifier: toplevel.identifier.clone(),
                hyprland_address: placed.hyprland_address,
            },
            app_id: toplevel.app_id.clone(),
            title: toplevel.title.clone(),
            pid: placed.pid,
            logical_rect: placed.logical_rect,
            output: placed.output,
            fullscreen: placed.fullscreen,
        }))
    }
}

impl GameWindowSource for WaylandWindowSource {
    fn find(&mut self) -> Result<Option<GameWindow>, CaptureError> {
        self.find_within(Instant::now() + self.budget)
    }
}
