//! What the kiosk poller publishes and what its backend reports.

use std::fmt;
use std::time::Duration;

use capture::FrameGeometry;

/// A slot's rectangle in the captured frame's own pixels. Map it onto the screen through
/// [`KioskSlice::geometry`] (`FrameGeometry`); the overlay's design-pixel placement needs only
/// the column, row, [`KioskSlice::grid`] and [`KioskSlice::scroll_dy`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChipRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// One grid tile's label, as read. Prices and mastery are joined by the consumer.
#[derive(Clone, Debug, PartialEq)]
pub struct KioskCell {
    pub col: u32,
    pub row: u32,
    pub name: String,
    /// The match score, 0 to 1.
    pub score: f32,
    /// The label's rectangle in the frame at the scroll offset of the read.
    pub rect: ChipRect,
}

/// One basket row's item and stack size, as read.
#[derive(Clone, Debug, PartialEq)]
pub struct KioskBasketRow {
    pub index: u32,
    pub name: String,
    pub quantity: u32,
    pub score: f32,
    pub rect: ChipRect,
}

/// Where a visit stands, as far as the log and the poller know.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum KioskState {
    /// No visit: nothing is being captured.
    #[default]
    Closed,
    /// The kiosk is open and being watched.
    Open,
    /// The log reported a close; the poller keeps watching for a reopen (a sale rebuilds the
    /// screen) until the grace window ends.
    Closing,
}

/// How far the grid moved at the latest look.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct KioskScroll {
    /// Counts the looks that changed this value, so a consumer sees every delta and every
    /// unreadable look; still looks (`Some(0)`) repeat without a new count.
    pub look: u64,
    /// The delta since the previous look in the overlay's design pixels; `None` is an unreadable
    /// look (no grid in the frame, a capture failure).
    pub dy: Option<i32>,
}

/// The Ducat Kiosk as the poller last saw it. Mastery and prices are joined by consumers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KioskSlice {
    /// Identifies the visit; a new visit gets a new id. `None` while closed.
    pub session: Option<u64>,
    pub state: KioskState,
    /// Where the latest frame sits on the screen.
    pub geometry: Option<FrameGeometry>,
    pub scroll: KioskScroll,
    /// Scroll look at which the retained read was last made or confirmed on identical pixels.
    pub settled_look: Option<u64>,
    /// Visit to which that confirmation belongs.
    pub settled_session: Option<u64>,
    /// Frame geometry in which the retained read was made or confirmed.
    pub settled_geometry: Option<FrameGeometry>,
    /// The grid's offset at the latest read, in the overlay's design pixels
    /// (`KioskView::scroll_dy`); deltas in [`Self::scroll`] accumulate on it.
    pub scroll_dy: Option<i32>,
    /// Measured tile positions for this settled read, or the reference layout.
    pub grid: Option<hud_geometry::kiosk::Grid>,
    pub cells: Vec<KioskCell>,
    pub basket: Vec<KioskBasketRow>,
    /// How long the look that produced `cells` and `basket` took, capture to result.
    pub read_latency: Option<Duration>,
    /// The engine row and the interface mode of the latest look (`full`, `legacy`, ...).
    pub engine: Option<String>,
    pub interface: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LookReport {
    /// Where the frame sat, when one was captured.
    pub geometry: Option<FrameGeometry>,
    /// How far the grid moved since the previous look, in design pixels; `None` when the look
    /// could not tell (no grid, nothing to compare with after a failure).
    pub scroll: Option<i32>,
    /// What the grid and basket say, when this look read them (the grid is still, and its pixels
    /// changed since the last read).
    pub read: Option<KioskRead>,
    /// A measured, settled frame exactly matches the frame of the retained read.
    pub revalidated: bool,
    /// Repeated grid locator checks found no grid; invalidate any previously published read.
    pub grid_absent: bool,
    /// How long the look took, capture to result.
    pub latency: Duration,
    /// The engine row that read, for the health row.
    pub engine: String,
    /// The interface mode the look read with (`full`, `legacy`, `custom 75%`).
    pub interface: String,
}

/// A settled read of the grid and basket.
#[derive(Clone, Debug, PartialEq)]
pub struct KioskRead {
    pub grid: Option<hud_geometry::kiosk::Grid>,
    pub cells: Vec<KioskCell>,
    pub basket: Vec<KioskBasketRow>,
    /// The grid's offset in design pixels.
    pub scroll_dy: i32,
}

/// A look that failed: the capture or the engine, not an empty screen.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LookFailureKind {
    Other,
    OverlayPossible,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LookFailure {
    /// What to show on the health row; never a player name or balance.
    pub message: String,
    pub kind: LookFailureKind,
}

impl LookFailure {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: LookFailureKind::Other,
        }
    }

    /// The captured source can contain Voidview's own overlay.
    pub fn overlay_possible() -> Self {
        Self {
            message: "the kiosk frame may contain the overlay".into(),
            kind: LookFailureKind::OverlayPossible,
        }
    }
}

impl fmt::Display for LookFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
