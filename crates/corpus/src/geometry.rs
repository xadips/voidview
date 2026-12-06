//! Where Warframe draws reward titles and kiosk labels, as corpus pixel arrays.

use hud_geometry::kiosk::{self, Layout};
use hud_geometry::reward;
use hud_geometry::{Interface, Rect as HudRect};

use crate::pixels::Rect;

pub use hud_geometry::kiosk::{BASKET_ROWS, GRID_COLS, GRID_ROWS};
pub use hud_geometry::reward::MAX_CARDS;

fn rect(r: HudRect<u32>) -> Rect {
    [r.x, r.y, r.width, r.height]
}

/// Full title coordinates, including zero-height relay destinations.
pub fn reward_title_rect(cards: usize, slot: usize, width: u32, height: u32) -> Option<Rect> {
    reward::title_rect_unchecked_size(cards, slot, width, height).map(rect)
}

/// The Full interface label band, with scroll phase `dy` in frame pixels.
pub fn kiosk_label_rect(width: u32, height: u32, col: usize, row: usize, dy: i32) -> Option<Rect> {
    kiosk::grid_label_rect(width, height, col, row, dy).map(rect)
}

pub fn basket_name_rect(width: u32, height: u32, row: usize) -> Option<Rect> {
    kiosk::basket_label_rect(width, height, row).map(rect)
}

pub fn basket_quantity_rect(width: u32, height: u32, row: usize) -> Option<Rect> {
    kiosk::basket_quantity_rect(width, height, row).map(rect)
}

/// The title band in `interface`; Full also permits zero-size relay destinations.
pub fn reward_title_rect_in(
    interface: Interface,
    cards: usize,
    slot: usize,
    width: u32,
    height: u32,
) -> Option<Rect> {
    if interface == Interface::Full {
        reward_title_rect(cards, slot, width, height)
    } else {
        reward::title_rect_in(interface, cards, slot, width, height).map(rect)
    }
}

/// The number of grid columns and rows for a measured kiosk layout.
pub fn kiosk_grid(interface: Interface, width: u32, height: u32) -> Option<(usize, usize)> {
    Layout::new(interface, width, height).map(|l| (l.grid_cols(), l.grid_rows()))
}

pub fn kiosk_label_rect_in(
    interface: Interface,
    width: u32,
    height: u32,
    col: usize,
    row: usize,
    dy: i32,
) -> Option<Rect> {
    Layout::new(interface, width, height)?
        .grid_label_rect(col, row, dy)
        .map(rect)
}

pub fn basket_name_rect_in(
    interface: Interface,
    width: u32,
    height: u32,
    row: usize,
) -> Option<Rect> {
    Layout::new(interface, width, height)?
        .basket_label_rect(row)
        .map(rect)
}

pub fn basket_quantity_rect_in(
    interface: Interface,
    width: u32,
    height: u32,
    row: usize,
) -> Option<Rect> {
    Layout::new(interface, width, height)?
        .basket_quantity_rect(row)
        .map(rect)
}

/// The kiosk's panels, the only parts of a frame the readers look at: the grid strip and the
/// basket's name and quantity lanes (the lanes of rows 0 to 15, whole). Everything else on a
/// kiosk frame (the header, balances, buttons) is not read.
pub fn kiosk_panels(interface: Interface, width: u32, height: u32) -> Option<Vec<Rect>> {
    let layout = Layout::new(interface, width, height)?;
    let grid = layout.grid_strip();
    let lanes: Vec<Rect> = (0..BASKET_ROWS)
        .flat_map(|row| {
            [
                layout.basket_label_rect(row),
                layout.basket_quantity_rect(row),
            ]
        })
        .flatten()
        .map(rect)
        .collect();
    let left = lanes.iter().map(|r| r[0]).min()?;
    let right = lanes.iter().map(|r| r[0] + r[2]).max()?;
    let top = lanes.iter().map(|r| r[1]).min()?;
    let bottom = lanes.iter().map(|r| r[1] + r[3]).max()?;
    Some(vec![rect(grid), [left, top, right - left, bottom - top]])
}
