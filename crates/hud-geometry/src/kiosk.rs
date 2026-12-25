//! Kiosk geometry. The reference layout is calibrated at 1920x1080. A reflowed grid is
//! measured in capture pixels and travels with the read, including its scroll position.

use crate::{Interface, Rect};

/// Design-pixel metrics used by the kiosk chip scene and mask geometry.
pub mod chip {
    pub const TILE_W: f64 = 190.0;
    pub const PAD_X: f64 = 5.0;
    pub const PAD_Y: f64 = 2.0;
    pub const RADIUS: f64 = 4.0;
    pub const GAP: f64 = 3.0;
    pub const CHIP_TEXT: f64 = 17.0;
    pub const CHIP_MARK: f64 = 12.0;
    pub const PAIR_TEXT: f64 = 15.0;
    pub const ROW_MARK: f64 = 18.0;
    pub const TOTAL_MARK: f64 = 19.0;
    pub const PAIR_DESCENT: f64 = 3.0;
    pub const STRIP_GAP: f64 = 5.0;
    pub const FACT_SIZE: f64 = 10.0;
    pub const FRACTION_SIZE: f64 = 11.0;
    pub const STRIP_MARK: f64 = 14.0;
}

pub const GRID_COLS: usize = 6;
/// Maximum card bands visible in the clipped pane while scrolling. Three fit at rest; a fourth
/// enters through the bottom edge before the first leaves through the top.
pub const GRID_ROWS: usize = 4;
/// Basket rows the pane shows at once. Row `i`'s digits sit on baseline 243+38 1/3*i and
/// the TOTAL row's digits sit on 875, so indexes 0..=15 fit (row 15's baseline is 818.0, its
/// band ends at 823 against the TOTAL band's top at ~859); a seventeenth row would print
/// into the TOTAL row itself.
pub const BASKET_ROWS: usize = 16;

/// Left edge of the basket pane at 1920x1080. Name OCR must not cross into grid column six.
const BASKET_NAME_LEFT_1080P: f32 = 1256.0;

const CAL: f32 = 1080.0;
/// The calibration's width. Only the vertical anchors are read off it, but [`grid_strip`] takes
/// a whole frame size.
const CAL_W: u32 = 1920;

/// Horizontal positions are `(pixel_at_1920 - 960) / 1080`; vertical are `pixel / 1080`.
const fn fx(px: f32) -> f32 {
    px / CAL
}

const fn fcx(px: f32) -> f32 {
    (px - 960.0) / CAL
}

const COL_PITCH: f32 = fx(207.5);
const TILE_W: f32 = fx(chip::TILE_W as f32);
const GRID_LEFT: f32 = fcx(76.0);
const ROW_TOPS: [f32; GRID_ROWS] = [fx(199.0), fx(421.0), fx(643.0), fx(865.0)];
/// The grid pane's clip edge in design pixels, measured on a live 1080p frame: card-column
/// mean luma drops 77 to 48 between y=982 and y=985, so 983 is where the pane ends. A label
/// band that would land at y=1009 is never rendered. The game clips before drawing it.
const PANE_BOTTOM: f32 = fx(983.0);
/// The strip's height in design pixels: `grid_strip`'s y extent (`193..983` at the
/// calibration). Vertical offsets measured in the strip's own rows rebase onto this span
/// for the overlay (`super::scroll::to_design_px`).
pub const GRID_STRIP_H_1080: i32 = 790;

/// The grid's vertical period in design pixels: one row's card top to the next's
/// (`ROW_TOPS` differences, 421-199 and 643-421). The scroll locator folds the pane's row
/// profile over this, because a grid scrolled by any amount repeats itself on it.
pub const ROW_PITCH_1080: i32 = 222;
/// Where the unscrolled grid's first label band starts, and how tall the band is. These are
/// the locator's anchors, not the OCR crop's: the crop is deliberately taller (three-line
/// labels stack upward out of a two-line box), and a locator window that grew with it would
/// average the label's brightness away against the artwork above it.
pub const LABEL_BAND_TOP_1080: i32 = 343;
pub const LABEL_BAND_H_1080: i32 = 46;
/// Label crop top relative to its row's card top: grown upward from the two-line band (144)
/// because three-line labels stack upward out of it. *Styanax Prime Neuroptics Blueprint*
/// renders its first line at card top +124, 20px above the old crop, and went unpriced for
/// it (measured live, 2026-08-23). The bottom edge stays where it was.
const LABEL_DY: f32 = fx(122.0);
/// Label crop height: the two-line geometry's bottom edge (+190) plus the upward growth.
const LABEL_H: f32 = fx(68.0);
/// Each card border stroke's position in design pixels, measured off a live 1080p capture
/// (the lit columns were 264/265, 471/472, 679/680, 1094/1095, 1302/1303; col3 interpolated
/// on the 207.6px pitch the others confirm). A chip's right edge sits on these, flush with
/// its card's top-right corner; see `tile_anchor`.
const COL_RIGHT_1080: [f32; 6] = [264.0, 471.5, 679.5, 887.0, 1094.5, 1302.5];

/// Digit baseline of the first basket row; rows follow on a 38 1/3px pitch.
const BASKET_FIRST_BASELINE: f32 = fx(243.0);
const BASKET_PITCH: f32 = fx(115.0 / 3.0);
/// Right edge where our `[icon][digits]` pair ends in a basket row: 9px left of the game's
/// earliest digit (the pane border sits at x~1814, so a left anchor there overflows).
const ROW_PAIR_RIGHT: f32 = fcx(1750.0);

/// Right edge of our `[icon][digits]` pair in the TOTAL row. The game's gold glyph slides
/// left as its ducat count widens, so the pair ends at 1700: ~13px clear of a five-digit
/// total, still clear at six.
const TOTAL_PAIR_RIGHT: f32 = fcx(1700.0);
const TOTAL_BASELINE: f32 = fx(875.0);

/// Overlay digit/icon sizes, matching the game's own (see spec).
/// Chip text size for grid corner chips.
pub const CHIP_TEXT: f32 = fx(chip::CHIP_TEXT as f32);
/// Full layout label locator contrast.
pub const MIN_LABEL_CONTRAST: f32 = 3.0;

/// Column `col`'s left edge in pixels.
fn col_left(width: u32, height: u32, col: usize) -> f32 {
    width as f32 / 2.0 + (GRID_LEFT + COL_PITCH * col as f32) * height as f32
}

/// The OCR crop over one visible tile label: `(x, y, w, h)`, or `None` outside the clipped pane.
///
/// `dy` locates the topmost rendered band relative to the calibration. Four row positions are
/// enumerated because a scroll phase can expose the next band through the pane's bottom edge.
pub fn grid_label_rect(
    width: u32,
    height: u32,
    col: usize,
    row: usize,
    dy: i32,
) -> Option<Rect<u32>> {
    if col >= GRID_COLS || row >= GRID_ROWS {
        return None;
    }
    let x = col_left(width, height, col).round() as u32;
    let y_f = (ROW_TOPS[row] + LABEL_DY) * height as f32 + dy as f32;
    if y_f < 0.0 {
        return None;
    }
    let y = y_f.round() as u32;
    if y_f + (LABEL_H * height as f32) > PANE_BOTTOM * height as f32 {
        return None;
    }
    Some(Rect::new(
        x,
        y,
        (TILE_W * height as f32).round() as u32,
        (LABEL_H * height as f32).round() as u32,
    ))
}

/// The price chip's width in 1080p design pixels. A mastery strip replaces the chip and is
/// wider, so the width travels with the call.
pub const PRICE_CHIP_W_1080: f32 = 100.0;
/// The game's owned badge ends about 47 design px into a tile with one digit and 59 with two,
/// so the strip stops 51 or 63 px short of the tile's left edge.
pub const BADGE_CLEARANCE_1080: f32 = 51.0;
pub const BADGE_CLEARANCE_TWO_DIGITS_1080: f32 = 63.0;

/// A mastery strip's width in 1080p design pixels: the tile minus the badge clearance for
/// the count the game is showing.
pub fn strip_mask_width_1080(held: u32) -> f32 {
    chip::TILE_W as f32
        - if held >= 10 {
            BADGE_CLEARANCE_TWO_DIGITS_1080
        } else {
            BADGE_CLEARANCE_1080
        }
}

/// Where a grid chip's top-right corner sits, in pixels.
///
/// The corner is the card border stroke's own position, measured per column off a live
/// capture (2026-08-24): the 207.5px column pitch rasterizes each border on a different
/// half-pixel, and a pitch formula rounded once per chip drifted up to 5px by the last
/// column. The player asked for pixel-for-pixel and the formula could not deliver it.
pub fn tile_anchor(width: u32, height: u32, col: usize, row: usize) -> Option<(f32, f32)> {
    if col >= GRID_COLS || row >= GRID_ROWS {
        return None;
    }
    // An edge on the stroke's centre renders as its floor: the stroke's last full pixel.
    let scale = height as f32 / 1080.0;
    let x = (width as f32 / 2.0 + (COL_RIGHT_1080[col] - 960.0) * scale).floor();
    let y = ROW_TOPS[row] * height as f32;
    Some((x, y))
}

/// A basket row's pair right edge and digit baseline, in pixels: `(right_x, baseline_y)`.
/// The overlay right-aligns its `[icon][digits]` pair onto `right_x` with `translateX(-100%)`.
pub fn basket_row_pair(width: u32, height: u32, row: usize) -> Option<(f32, f32)> {
    if row >= BASKET_ROWS {
        return None;
    }
    let right = width as f32 / 2.0 + ROW_PAIR_RIGHT * height as f32;
    let baseline = (BASKET_FIRST_BASELINE + BASKET_PITCH * row as f32) * height as f32;
    Some((right, baseline))
}

/// The screen area one published grid chip occupies, in pixels: the chip's top-right corner
/// sits on `tile_anchor(col, row)` and extends left. The live kiosk rejects captures that may
/// contain the overlay before decoding or OCR; this helper remains available for mask geometry.
///
/// The box is the chip's own geometry grown by a few pixels of antialias fringe; text behind
/// it is occluded on screen anyway, so nothing readable is masked out.
pub fn grid_chip_mask(
    width: u32,
    height: u32,
    col: usize,
    row: usize,
    dy: i32,
    chip_w_1080: f32,
) -> Option<Rect<u32>> {
    let (right, top) = tile_anchor(width, height, col, row)?;
    let scale = height as f32;
    // `dy` arrives in the overlay's design pixels (the published scroll offset); tile_anchor
    // works in capture pixels. Pane and frame scale together, so one height factor converts.
    let top = top + dy as f32 / CAL * scale;
    if top < ROW_TOPS_MIN_CLIP * scale || top > PANE_BOTTOM * scale {
        return None;
    }
    Some(mask_box(
        right,
        top,
        chip_w_1080,
        34.0,
        scale,
        width,
        height,
    ))
}

/// The mask box for one basket row's chip (`[icon][digits]` right-aligned on the row's pair
/// edge). Drawn even for an unpriced row (the em dash), so it is masked regardless.
pub fn basket_chip_mask(width: u32, height: u32, row: usize) -> Option<Rect<u32>> {
    let (right, baseline) = basket_row_pair(width, height, row)?;
    let scale = height as f32;
    // The chip's bottom edge sits on the baseline plus its descent; it grows upward.
    let bottom = baseline + fx(PAIR_DESCENT_PX + 2.0) * scale;
    Some(mask_box(
        right,
        bottom - fx(36.0) * scale,
        112.0,
        36.0,
        scale,
        width,
        height,
    ))
}

/// The basket TOTAL row's chip mask, same construction.
pub fn total_chip_mask(width: u32, height: u32) -> Rect<u32> {
    let (right, baseline) = total_row_pair(width, height);
    let scale = height as f32;
    let bottom = baseline + fx(PAIR_DESCENT_PX + 2.0) * scale;
    mask_box(
        right,
        bottom - fx(40.0) * scale,
        140.0,
        40.0,
        scale,
        width,
        height,
    )
}

/// Digits' descender drop under a baseline, in 1080p design pixels (mirrors the overlay's).
const PAIR_DESCENT_PX: f32 = chip::PAIR_DESCENT as f32;
/// The grid pane's top clip as a height fraction: chips scrolled above it are not drawn.
const ROW_TOPS_MIN_CLIP: f32 = fx(193.0);

/// Clip `[right-w_1080*scale, top) x (w_1080, h_1080)*scale` into the frame.
fn mask_box(
    right: f32,
    top: f32,
    w_1080: f32,
    h_1080: f32,
    scale: f32,
    width: u32,
    height: u32,
) -> Rect<u32> {
    let w = (fx(w_1080) * scale).round() as u32;
    let h = (fx(h_1080) * scale).round() as u32;
    let right = (right + fx(3.0) * scale).round().clamp(0.0, width as f32) as u32;
    let top = (top - fx(3.0) * scale).round().clamp(0.0, height as f32) as u32;
    Rect::new(
        right.saturating_sub(w).min(width),
        top,
        w.min(width),
        h.min(height),
    )
}

/// The TOTAL row pair's right edge and digit baseline, in pixels: `(right_x, baseline_y)`.
pub fn total_row_pair(width: u32, height: u32) -> (f32, f32) {
    (
        width as f32 / 2.0 + TOTAL_PAIR_RIGHT * height as f32,
        TOTAL_BASELINE * height as f32,
    )
}

/// The grid pane region the scroll tracker profiles: every column's width and the whole
/// pane's height, `(x, y, w, h)` in pixels.
///
/// The pane, not the window: the basket beside it never moves, and rows outside it (title
/// bar, navigation) carry no scroll information. Including them only dilutes the correlation.
/// The bottom is the pane's own clip edge, not the last calibrated row: at some scroll phases
/// the game renders a fourth label band below row 2, and a band the tracker cannot see is a
/// row of items that never gets read.
pub fn grid_strip(width: u32, height: u32) -> Rect<u32> {
    let left = col_left(width, height, 0) - fx(6.0) * height as f32;
    let right = col_left(width, height, GRID_COLS - 1) + (TILE_W + fx(6.0)) * height as f32;
    let top = ROW_TOPS[0] * height as f32 - fx(6.0) * height as f32;
    // The pane's own clip edge, measured on a live 1080p frame (card content stops between
    // y=982 and y=985). The strip has to reach it: at some scroll phases the pane renders a
    // fourth label band as low as y=937, and the locator can only find bands it can see.
    let bottom = PANE_BOTTOM * height as f32;
    Rect::new(
        left.round() as u32,
        top.round() as u32,
        (right - left).round() as u32,
        (bottom - top).round() as u32,
    )
}

/// Where the scroll locator's label bands fall inside a row profile of `rows` samples, in that
/// profile's own pixels.
///
/// The locator reads a profile of the [`grid_strip`] pane, and every profile it can be handed
/// (a 1440p capture's strip, a downscaled one, the 1080p calibration itself) is the same pane
/// at a different length. That ratio is the only thing separating the calibrated anchors from
/// the ones the locator needs, so it is applied here rather than at each call site: two callers
/// re-deriving `profile.len() / strip_h` had already drifted apart on which of the three numbers
/// they remembered to scale.
pub fn label_anchors(rows: usize) -> LabelAnchors {
    let Rect {
        y: cal_top,
        height: cal_h,
        ..
    } = grid_strip(CAL_W, CAL as u32);
    let scale = rows as f32 / cal_h as f32;
    let at = |px: i32| (px as f32 * scale).round() as i32;
    LabelAnchors {
        strip_top: at(cal_top as i32),
        first_top: at(LABEL_BAND_TOP_1080),
        pitch: at(ROW_PITCH_1080),
        band: at(LABEL_BAND_H_1080),
    }
}

/// The label geometry [`label_anchors`] measures, in one profile's pixel space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LabelAnchors {
    /// The profile's first row, as a screen offset: the locator folds absolute rows.
    pub strip_top: i32,
    /// The topmost calibrated label band.
    pub first_top: i32,
    /// One row's vertical period.
    pub pitch: i32,
    /// A label band's height.
    pub band: i32,
}

/// The name-OCR crop over one basket row's item name.
///
/// The basket begins at x=1256. Starting farther left crosses the sixth grid card's label band:
/// an empty basket slot can then become a valid closed-set match for an adjacent grid item.
pub fn basket_label_rect(width: u32, height: u32, row: usize) -> Option<Rect<u32>> {
    basket_row_rect(width, height, row, BASKET_NAME_LEFT_1080P)
}

/// The quantity-OCR crop over one basket row's optional stack count and item name.
///
/// Stack prefixes are right-aligned with their item names and can extend left of the basket's
/// name boundary. Quantity OCR reads the full character set and parses a digit+X prefix;
/// this wider crop can include the adjacent grid but stops before the basket's ducat digits.
pub fn basket_quantity_rect(width: u32, height: u32, row: usize) -> Option<Rect<u32>> {
    basket_row_rect(width, height, row, 1080.0)
}

fn basket_row_rect(width: u32, height: u32, row: usize, left_1080: f32) -> Option<Rect<u32>> {
    if row >= BASKET_ROWS {
        return None;
    }
    let (_, baseline) = basket_row_pair(width, height, row)?;
    let x = (width as f32 / 2.0 + fcx(left_1080) * height as f32).round() as u32;
    let y = (baseline - fx(21.0) * height as f32).round() as u32;
    Some(Rect::new(
        x,
        y,
        (fx(1748.0 - left_1080) * height as f32).round() as u32,
        (fx(26.0) * height as f32).round() as u32,
    ))
}

/// The frame size the Legacy kiosk was measured at. Its layout is a different screen (11 columns
/// and a smaller tile), not a scaled Full one, and how it flows at other sizes is not known, so
/// [`Layout::new`] answers only for this size.
pub const LEGACY_FRAME: (u32, u32) = (2560, 1440);

/// The Legacy grid: tiles are 158 px square on a 182 px column pitch and a 185 px row pitch, in
/// pixels of a [`LEGACY_FRAME`] frame (two own captures; the tile frames and the faint card
/// borders were read off the pixels).
mod legacy {
    pub const COLS: usize = 11;
    pub const ROWS: usize = 4;
    pub const TILE: u32 = 158;
    pub const COL_LEFT: u32 = 63;
    pub const COL_PITCH: u32 = 182;
    pub const ROW_TOP: i32 = 436;
    pub const ROW_PITCH: i32 = 185;
    /// The label crop within a tile: from 98 px under the tile top (three lines of a label
    /// stack upward from the tile's bottom) to its bottom edge.
    pub const LABEL_DY: i32 = 98;
    pub const LABEL_H: u32 = 60;
    /// Where the pane stops drawing: art is cut at y=1088.
    pub const PANE_BOTTOM: i32 = 1088;
    /// The locator's label band: the two-line band 120 px under the tile top, 38 px tall.
    pub const BAND_DY: i32 = 120;
    pub const BAND_H: i32 = 38;
    pub const STRIP_MARGIN: i32 = 6;
    /// Label rows against the art's floor in the locator's profile: 2.6 and 2.9 on the own
    /// frames (Full's are 11 to 30).
    pub const LABEL_CONTRAST: f32 = 2.0;
    /// The basket: names start at x=2115; rows are 32 px apart, the first one's glyphs top at
    /// y=459 (baseline 473). The crop starts left of the names and stops short of the digits
    /// (x>=2426).
    pub const BASKET_LEFT: u32 = 2090;
    pub const BASKET_W: u32 = 310;
    pub const BASKET_TOP: i32 = 456;
    pub const BASKET_PITCH: i32 = 32;
    pub const BASKET_H: u32 = 26;
}

/// Equally spaced tile edges on one axis. Interpolate between the outermost observed
/// positions instead of accumulating rounding error over many columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Axis {
    pub first: u32,
    pub last: u32,
    pub extent: u32,
    pub count: u8,
}

impl Axis {
    fn fits(self, limit: u32) -> bool {
        self.count >= 2
            && self.extent > 0
            && self
                .last
                .checked_add(self.extent)
                .is_some_and(|end| end <= limit)
            && self.last.saturating_sub(self.first) / u32::from(self.count - 1) >= self.extent
    }

    fn position(self, index: usize) -> Option<u32> {
        (index < usize::from(self.count)).then(|| {
            let intervals = u32::from(self.count - 1);
            self.first + ((self.last - self.first) * index as u32 + intervals / 2) / intervals
        })
    }
}

/// A bounded, verified lattice of complete tiles. No unobserved outer rows are extrapolated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    width: u32,
    height: u32,
    x: Axis,
    y: Axis,
}

impl Grid {
    pub fn new(width: u32, height: u32, x: Axis, y: Axis) -> Option<Self> {
        (width.max(height) <= crate::MAX_DIMENSION && x.fits(width) && y.fits(height)).then_some(
            Self {
                width,
                height,
                x,
                y,
            },
        )
    }

    pub fn size(self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn tile(self, col: usize, row: usize) -> Option<Rect<u32>> {
        Some(Rect::new(
            self.x.position(col)?,
            self.y.position(row)?,
            self.x.extent,
            self.y.extent,
        ))
    }

    pub fn bounds(self) -> Rect<u32> {
        Rect::new(
            self.x.first,
            self.y.first,
            self.x.last - self.x.first + self.x.extent,
            self.y.last - self.y.first + self.y.extent,
        )
    }
}

/// Fit the fixed HUD (including basket and tooltip) on the constraining axis. Tile
/// dimensions and positions are *not* inferred from this scale.
pub fn canvas_height(width: u32, height: u32) -> u32 {
    height.min((f64::from(width) * 9.0 / 16.0).round() as u32)
}

/// Where the kiosk draws its grid and basket for one interface and frame size.
///
/// Full is the calibration (the free functions above, which stay what the overlay uses). Legacy
/// is measured at [`LEGACY_FRAME`] only; any other size, and the slider, have no layout (`None`)
/// until they are measured, so nothing is read from a screen whose geometry is a guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    width: u32,
    height: u32,
    legacy: bool,
    grid: Option<Grid>,
}

impl Layout {
    pub fn new(interface: Interface, width: u32, height: u32) -> Option<Self> {
        match interface {
            Interface::Full => Some(Self {
                width,
                height,
                legacy: false,
                grid: None,
            }),
            Interface::Legacy if (width, height) == LEGACY_FRAME => Some(Self {
                width,
                height,
                legacy: true,
                grid: None,
            }),
            Interface::Legacy | Interface::Custom(_) => None,
        }
    }

    pub fn measured(grid: Grid) -> Self {
        Self {
            width: grid.width,
            height: grid.height,
            legacy: false,
            grid: Some(grid),
        }
    }

    pub fn grid(&self) -> Option<Grid> {
        self.grid
    }

    /// Allow small rounding differences from window decorations and fractional DPI.
    /// Outside the calibrated aspect, a fixed strip is not evidence of a kiosk.
    pub fn needs_measurement(&self) -> bool {
        !self.legacy
            && self.grid.is_none()
            && (f64::from(self.width) * 9.0 - f64::from(self.height) * 16.0).abs()
                > f64::from(self.height) * 16.0 * 0.015
    }

    pub fn grid_cols(&self) -> usize {
        if let Some(grid) = self.grid {
            return usize::from(grid.x.count);
        }
        if self.legacy { legacy::COLS } else { GRID_COLS }
    }

    pub fn grid_rows(&self) -> usize {
        if let Some(grid) = self.grid {
            return usize::from(grid.y.count);
        }
        if self.legacy { legacy::ROWS } else { GRID_ROWS }
    }

    pub fn grid_label_rect(&self, col: usize, row: usize, dy: i32) -> Option<Rect<u32>> {
        if let Some(grid) = self.grid {
            let tile = grid.tile(col, row)?;
            // Names stack upward from the bottom border. Allow three lines even
            // when the game shrinks tiles without shrinking the text.
            let h = (LABEL_H * self.hud_height() as f32).round() as u32;
            let h = h.min(tile.height);
            let y = (tile.y + tile.height - h).checked_add_signed(dy)?;
            return (y <= self.height - h).then_some(Rect::new(tile.x, y, tile.width, h));
        }
        if !self.legacy {
            return grid_label_rect(self.width, self.height, col, row, dy);
        }
        if col >= legacy::COLS || row >= legacy::ROWS {
            return None;
        }
        let y = legacy::ROW_TOP + legacy::ROW_PITCH * row as i32 + legacy::LABEL_DY + dy;
        if y < 0 || y + legacy::LABEL_H as i32 > legacy::PANE_BOTTOM {
            return None;
        }
        Some(Rect::new(
            legacy::COL_LEFT + legacy::COL_PITCH * col as u32,
            y as u32,
            legacy::TILE,
            legacy::LABEL_H,
        ))
    }

    pub fn hud_height(&self) -> u32 {
        if self.grid.is_some() {
            canvas_height(self.width, self.height)
        } else {
            self.height
        }
    }

    fn basket_rect(&self, mut rect: Rect<u32>) -> Option<Rect<u32>> {
        if let Some(grid) = self.grid {
            let h = self.hud_height();
            rect.y += (self.height - h) / 2;
            // A reflow may extend into the expected basket. Never read those
            // tiles as a sale or infer a total from the wrong pane.
            let right = grid.bounds().right() as u32;
            let end = rect.x + rect.width;
            rect.x = rect.x.max(right);
            rect.width = end.checked_sub(rect.x)?;
            if rect.is_empty()
                || end > self.width
                || right > self.width / 2 + (fcx(1360.0) * h as f32) as u32
            {
                return None;
            }
        }
        Some(rect)
    }

    pub fn basket_label_rect(&self, row: usize) -> Option<Rect<u32>> {
        if !self.legacy {
            return self.basket_rect(basket_label_rect(self.width, self.hud_height(), row)?);
        }
        (row < BASKET_ROWS).then(|| {
            Rect::new(
                legacy::BASKET_LEFT,
                (legacy::BASKET_TOP + legacy::BASKET_PITCH * row as i32) as u32,
                legacy::BASKET_W,
                legacy::BASKET_H,
            )
        })
    }

    /// [`basket_quantity_rect`] for this layout. Legacy's stack prefix sits in the name's own
    /// lane (the basket names start 25 px inside the pane), so it is the same crop.
    pub fn basket_quantity_rect(&self, row: usize) -> Option<Rect<u32>> {
        if !self.legacy {
            return self.basket_rect(basket_quantity_rect(self.width, self.hud_height(), row)?);
        }
        self.basket_label_rect(row)
    }

    /// The game's own right-aligned Ducat digits, separate from our price chip.
    pub fn basket_ducat_rect(&self, row: usize) -> Option<Rect<u32>> {
        if self.legacy {
            return None;
        }
        let (_, baseline) = basket_row_pair(self.width, self.hud_height(), row)?;
        let scale = self.hud_height() as f32 / 1080.0;
        let x = (self.width as f32 / 2.0 + (1780.0 - 960.0) * scale).round();
        self.basket_rect(Rect::new(
            x as u32,
            (baseline - 21.0 * scale).round() as u32,
            (21.0 * scale).round() as u32,
            (26.0 * scale).round() as u32,
        ))
    }

    pub fn grid_strip(&self) -> Rect<u32> {
        if let Some(grid) = self.grid {
            return grid.bounds();
        }
        if !self.legacy {
            return grid_strip(self.width, self.height);
        }
        let left = legacy::COL_LEFT as i32 - legacy::STRIP_MARGIN;
        let right = (legacy::COL_LEFT
            + legacy::COL_PITCH * (legacy::COLS as u32 - 1)
            + legacy::TILE) as i32
            + legacy::STRIP_MARGIN;
        let top = legacy::ROW_TOP - legacy::STRIP_MARGIN;
        Rect::new(
            left as u32,
            top as u32,
            (right - left) as u32,
            (legacy::PANE_BOTTOM - top) as u32,
        )
    }

    /// [`label_anchors`] for this layout, for a profile of `rows` samples of its strip.
    pub fn label_anchors(&self, rows: usize) -> LabelAnchors {
        if let Some(grid) = self.grid {
            let scale = rows as f32 / grid.bounds().height as f32;
            let unit = self.hud_height() as f32 / CAL;
            return LabelAnchors {
                strip_top: 0,
                first_top: ((grid.y.extent as f32 - LABEL_BAND_H_1080 as f32 * unit) * scale)
                    .round() as i32,
                pitch: ((grid.y.last - grid.y.first) as f32 / f32::from(grid.y.count - 1) * scale)
                    .round() as i32,
                band: (LABEL_BAND_H_1080 as f32 * unit * scale).round() as i32,
            };
        }
        if !self.legacy {
            return label_anchors(rows);
        }
        let Rect {
            y: top,
            height: strip_h,
            ..
        } = self.grid_strip();
        let scale = rows as f32 / strip_h as f32;
        let at = |px: i32| (px as f32 * scale).round() as i32;
        LabelAnchors {
            strip_top: at(top as i32),
            first_top: at(legacy::ROW_TOP + legacy::BAND_DY),
            pitch: at(legacy::ROW_PITCH),
            band: at(legacy::BAND_H),
        }
    }

    /// The contrast the locator demands of this layout's label rows.
    pub const fn label_contrast(&self) -> f32 {
        if self.legacy {
            legacy::LABEL_CONTRAST
        } else {
            MIN_LABEL_CONTRAST
        }
    }

    /// The height of the grid strip in the overlay design-pixel units:
    /// Full's 790 design pixels; Legacy has no overlay design, so its own pixels.
    pub fn strip_design_height(&self) -> i32 {
        if let Some(grid) = self.grid {
            (grid.bounds().height as f32 * CAL / self.hud_height() as f32).round() as i32
        } else if self.legacy {
            self.grid_strip().height as i32
        } else {
            GRID_STRIP_H_1080
        }
    }
}

#[cfg(test)]
mod basket_label_tests {
    use super::*;

    #[test]
    fn name_crop_stays_inside_basket_while_quantity_crop_includes_stack_prefix() {
        assert_eq!(
            basket_label_rect(1920, 1080, 0),
            Some(Rect::new(1256, 222, 492, 26))
        );
        assert_eq!(
            basket_quantity_rect(1920, 1080, 0),
            Some(Rect::new(1080, 222, 668, 26))
        );
        assert_eq!(basket_label_rect(1920, 1080, BASKET_ROWS), None);
        assert_eq!(basket_quantity_rect(1920, 1080, BASKET_ROWS), None);
    }

    #[test]
    fn the_scroll_strip_spans_the_pane() {
        // Six columns on a 207.5 pitch from x=76, tile width 190: right edge 1303.5, inset 6
        // each side; vertically from above row 0's cards (199) down to the pane's clip edge.
        assert_eq!(grid_strip(1920, 1080), Rect::new(70, 193, 1240, 790));
    }

    /// Live 1080p captures clip card content at y=982-985; at some scroll phases the fourth
    /// label band is still visible, so the profile strip must reach the pane's clip edge.
    #[test]
    fn the_strip_reaches_the_panes_clip_edge() {
        let Rect { y, height: h, .. } = grid_strip(1920, 1080);
        assert_eq!(
            y + h,
            (PANE_BOTTOM * 1080.0).round() as u32,
            "the strip stops where the game stops drawing"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixture calibration: badge centres at `(tile_left+20, tile_top+17.5)` on a 207.5x222
    /// grid, borders at `x=265.95+207.55k`, and measured Ducat digit baselines.
    #[test]
    fn chip_masks_cover_where_the_overlay_draws() {
        // The grid chip's top-right corner is the tile anchor; the mask spans left of it.
        let Rect {
            x,
            y,
            width: w,
            height: h,
            ..
        } = grid_chip_mask(1920, 1080, 0, 0, 0, PRICE_CHIP_W_1080).expect("a visible tile masks");
        let (ax, ay) = tile_anchor(1920, 1080, 0, 0).unwrap();
        let right = (ax.round() as u32 + 3).min(1920);
        assert_eq!(
            x + w,
            right,
            "mask ends at the chip's right edge plus bleed"
        );
        assert!(
            (ay as u32) < y + 6 && (ay as u32) > y,
            "mask starts at the chip top"
        );
        assert!(
            w >= 90 && h >= 25,
            "mask covers icon + four digits: {x},{y},{w},{h}"
        );
        // A scrolled chip rides its row: the dy offset moves the mask with the publish.
        let scrolled =
            grid_chip_mask(1920, 1080, 0, 0, 40, PRICE_CHIP_W_1080).expect("scrolled chip masks");
        assert_eq!(scrolled.y, y + 40);
        // Chips scrolled past the pane's own clip edge are not drawn and not masked.
        assert_eq!(
            grid_chip_mask(1920, 1080, 0, 0, 900, PRICE_CHIP_W_1080),
            None
        );
        // Absent tiles do not mask either.
        assert_eq!(grid_chip_mask(1920, 1080, 6, 0, 0, PRICE_CHIP_W_1080), None);

        // Basket chips right-align on the row's pair edge, above its baseline.
        let Rect {
            x: bx,
            y: by,
            width: bw,
            height: bh,
            ..
        } = basket_chip_mask(1920, 1080, 1).expect("row 1 masks");
        let (right, baseline) = basket_row_pair(1920, 1080, 1).unwrap();
        assert_eq!(bx + bw, (right.round() as u32 + 3).min(1920));
        assert!(
            (by + bh) as f32 > baseline - 5.0 && (by + bh) as f32 <= baseline + 8.0,
            "basket mask sits on the chip band just above the baseline: {by}+{bh} vs {baseline}"
        );
        // Rows past BASKET_ROWS do not exist to mask.
        assert_eq!(basket_chip_mask(1920, 1080, BASKET_ROWS), None);
        // A scrolled publish shifts masks by design pixels: at 1440p capture scale the
        // +30-design-pixel anchor is +40 capture pixels.
        let base = grid_chip_mask(2560, 1440, 0, 0, 0, PRICE_CHIP_W_1080).unwrap();
        let shifted = grid_chip_mask(2560, 1440, 0, 0, 30, PRICE_CHIP_W_1080).unwrap();
        assert_eq!(shifted.y - base.y, 40, "design dy scales to capture px");
        assert_eq!(shifted.x, base.x, "horizontal anchor is scroll-immune");
        // A strip mask shares the price chip's right edge and spans the strip width.
        let strip = grid_chip_mask(2560, 1440, 0, 0, 0, strip_mask_width_1080(2)).unwrap();
        assert_eq!(strip.x + strip.width, base.x + base.width);
        assert_eq!(strip.width, (fx(139.0) * 1440.0).round() as u32);

        // The TOTAL row masks outright.
        let total = total_chip_mask(1920, 1080);
        let (_tr, _tb) = total_row_pair(1920, 1080);
        assert!(
            total.width >= 120,
            "the total chip is the widest: {total:?}"
        );
    }

    #[test]
    fn a_strip_mask_starts_past_the_owned_badge_and_ends_at_the_tile_edge() {
        let (w, h) = (1920, 1080);
        let price = grid_chip_mask(w, h, 3, 1, 0, PRICE_CHIP_W_1080).unwrap();
        let strip = grid_chip_mask(w, h, 3, 1, 0, strip_mask_width_1080(2)).unwrap();
        let wide = grid_chip_mask(w, h, 3, 1, 0, strip_mask_width_1080(12)).unwrap();
        // All three right-align at the same tile edge.
        assert_eq!(price.x + price.width, strip.x + strip.width);
        assert_eq!(strip.width, 139);
        assert_eq!(
            wide.width, 127,
            "two digits on the badge narrow the strip by 12"
        );
    }

    #[test]
    fn the_1920x1080_calibration_reproduces_the_fixture() {
        assert_eq!(
            grid_label_rect(1920, 1080, 0, 0, 0),
            Some(Rect::new(76, 321, 190, 68)),
            "row 0 col 0 label crop"
        );
        assert_eq!(
            grid_label_rect(1920, 1080, 5, 2, 0),
            Some(Rect::new(1114, 765, 190, 68)),
            "last column, last row"
        );
        // A scrolled grid sits off its calibration rows by the tracked drift: the reads shift
        // with it (2026-08-23's dead session stopped at dy=-142).
        assert_eq!(
            grid_label_rect(1920, 1080, 0, 0, -142),
            Some(Rect::new(76, 179, 190, 68)),
            "label crop follows the scroll"
        );
        assert_eq!(
            grid_label_rect(1920, 1080, 0, 3, -142),
            Some(Rect::new(76, 845, 190, 68)),
            "the fourth band entering from below is readable"
        );
        assert_eq!(
            grid_label_rect(1920, 1080, 0, 3, 0),
            None,
            "the fourth band is clipped at rest"
        );
        assert_eq!(
            grid_label_rect(1920, 1080, 0, 2, 500),
            None,
            "a band pushed past the frame has nothing to read"
        );
        let (x, y) = tile_anchor(1920, 1080, 0, 0).unwrap();
        assert_eq!((x.round(), y.round()), (264.0, 199.0));
        // Chip anchors track the measured card corners, not the assumed ones.
        let (x5, y5) = tile_anchor(1920, 1080, 5, 2).unwrap();
        assert_eq!((x5.round(), y5.round()), (1302.0, 643.0));
        let (left, baseline) = basket_row_pair(1920, 1080, 0).unwrap();
        assert_eq!((left.round(), baseline.round()), (1750.0, 243.0));
        // Pitch 38 1/3: the seventh row's digits sit at 473 on the fixture.
        let (_, sixth) = basket_row_pair(1920, 1080, 6).unwrap();
        assert_eq!(sixth.round(), 473.0);
        let (right, base) = total_row_pair(1920, 1080);
        assert_eq!((right.round(), base.round()), (1700.0, 875.0));
        // Row 15 is the last that fits: its digits sit at 818, its band ends at 823,
        // and the TOTAL band starts at ~859.
        let (_, fifteenth) = basket_row_pair(1920, 1080, 15).unwrap();
        assert_eq!(fifteenth.round(), 818.0);
        assert_eq!(basket_row_pair(1920, 1080, BASKET_ROWS), None);
    }

    #[test]
    fn a_smaller_16x9_window_scales_by_height_and_stays_centred() {
        let Rect { x, width: w, .. } = grid_label_rect(1280, 720, 1, 1, 0).unwrap();
        // left = 640 + (76 - 960 + 207.5) * 720/1080
        assert_eq!(
            x,
            (640.0f32 + (76.0 - 960.0 + 207.5) * 720.0 / 1080.0).round() as u32,
            "centre-relative offset scales with height"
        );
        assert_eq!(w, (190.0f32 * 720.0 / 1080.0).round() as u32);
    }

    #[test]
    fn out_of_range_slots_are_none() {
        assert_eq!(grid_label_rect(1920, 1080, 6, 0, 0), None);
        assert_eq!(grid_label_rect(1920, 1080, 0, 4, 0), None);
        assert_eq!(tile_anchor(1920, 1080, 6, 0), None);
        assert_eq!(tile_anchor(1920, 1080, 0, 4), None);
        assert_eq!(basket_row_pair(1920, 1080, BASKET_ROWS), None);
    }

    /// The measured three-line `Styanax Prime Neuroptics Blueprint` label occupies rows +124..+182
    /// and stacks upward, so the crop grows upward while retaining the two-line bottom edge.
    #[test]
    fn a_three_line_label_fits_inside_the_crop() {
        let Rect { y, height: h, .. } = grid_label_rect(1920, 1080, 0, 0, 0).expect("row 0 crop");
        assert!(
            y <= 199 + 124,
            "crop top {y} clips the third line's cap height"
        );
        assert!(
            y + h >= 199 + 183,
            "crop bottom {} clips the first line's descenders",
            y + h
        );
    }

    /// OCR crops can grow for three-line labels without changing the profile's unscrolled band.
    #[test]
    fn the_label_band_anchors_are_independent_of_the_ocr_crop() {
        let Rect { y, height: h, .. } = grid_label_rect(1920, 1080, 0, 0, 0).expect("row 0 crop");
        assert!(
            y <= LABEL_BAND_TOP_1080 as u32,
            "the crop starts at or above the band it must contain: crop {y}, band {LABEL_BAND_TOP_1080}"
        );
        assert!(
            y + h >= (LABEL_BAND_TOP_1080 + LABEL_BAND_H_1080) as u32,
            "and ends at or below its bottom"
        );
    }

    #[test]
    fn label_anchors_are_the_calibration_constants_at_calibration_size() {
        let Rect {
            y: cal_top,
            height: cal_h,
            ..
        } = grid_strip(CAL_W, CAL as u32);
        let at = label_anchors(cal_h as usize);
        assert_eq!(at.strip_top, cal_top as i32);
        assert_eq!(at.first_top, LABEL_BAND_TOP_1080);
        assert_eq!(at.pitch, ROW_PITCH_1080);
        assert_eq!(at.band, LABEL_BAND_H_1080);
    }

    #[test]
    fn label_anchors_scale_with_the_profile_length() {
        let Rect { height: cal_h, .. } = grid_strip(CAL_W, CAL as u32);
        let at = label_anchors(cal_h as usize * 2);
        assert_eq!(at.first_top, LABEL_BAND_TOP_1080 * 2);
        assert_eq!(at.pitch, ROW_PITCH_1080 * 2);
        assert_eq!(at.band, LABEL_BAND_H_1080 * 2);
    }

    #[test]
    fn full_layouts_are_the_free_functions() {
        for (w, h) in [(1920, 1080), (2560, 1440)] {
            let layout = Layout::new(Interface::Full, w, h).unwrap();
            assert_eq!(
                (layout.grid_cols(), layout.grid_rows()),
                (GRID_COLS, GRID_ROWS)
            );
            for row in 0..GRID_ROWS {
                for col in 0..GRID_COLS {
                    assert_eq!(
                        layout.grid_label_rect(col, row, -7),
                        grid_label_rect(w, h, col, row, -7)
                    );
                }
            }
            assert_eq!(layout.basket_label_rect(3), basket_label_rect(w, h, 3));
            assert_eq!(
                layout.basket_quantity_rect(3),
                basket_quantity_rect(w, h, 3)
            );
            assert_eq!(layout.grid_strip(), grid_strip(w, h));
            assert_eq!(layout.label_anchors(700), label_anchors(700));
            assert_eq!(layout.strip_design_height(), GRID_STRIP_H_1080);
        }
    }

    /// Two own 2560x1440 Legacy kiosk frames: an 11-column grid, tiles 158 px on a 182 px
    /// pitch from x=63, rows at y=436, 621, 806 and 991 (the fourth row's label is under the
    /// pane's clip at y=1088), basket rows 32 px apart from y=459.
    #[test]
    fn the_legacy_kiosk_sits_where_the_own_captures_measured_it() {
        let layout = Layout::new(Interface::Legacy, 2560, 1440).unwrap();
        assert_eq!((layout.grid_cols(), layout.grid_rows()), (11, 4));
        assert_eq!(
            layout.grid_label_rect(0, 0, 0),
            Some(Rect::new(63, 534, 158, 60))
        );
        assert_eq!(
            layout.grid_label_rect(10, 2, 0),
            Some(Rect::new(1883, 904, 158, 60))
        );
        assert_eq!(layout.grid_label_rect(11, 0, 0), None);
        assert_eq!(
            layout.grid_label_rect(0, 3, 0),
            None,
            "the fourth row's label is clipped"
        );
        assert!(
            layout.grid_label_rect(0, 3, -100).is_some(),
            "and enters as the grid scrolls"
        );
        // Every label crop ends on its tile's bottom edge.
        let Rect { y, height: h, .. } = layout.grid_label_rect(4, 1, 0).unwrap();
        assert_eq!(y + h, 621 + 158);
        assert_eq!(
            layout.basket_label_rect(0),
            Some(Rect::new(2090, 456, 310, 26))
        );
        assert_eq!(
            layout.basket_label_rect(15),
            Some(Rect::new(2090, 936, 310, 26))
        );
        assert_eq!(layout.basket_label_rect(BASKET_ROWS), None);
        assert_eq!(layout.basket_quantity_rect(2), layout.basket_label_rect(2));
        assert_eq!(layout.grid_strip(), Rect::new(57, 430, 1990, 658));
        let at = layout.label_anchors(658);
        assert_eq!(
            (at.strip_top, at.first_top, at.pitch, at.band),
            (430, 556, 185, 38)
        );
        let half = layout.label_anchors(329);
        assert_eq!((half.first_top, half.pitch), (278, 93));
    }

    #[test]
    fn only_the_measured_legacy_size_has_a_layout() {
        assert!(Layout::new(Interface::Legacy, 1920, 1080).is_none());
        assert!(Layout::new(Interface::Legacy, 3840, 2160).is_none());
        assert!(Layout::new(Interface::Custom(750), 2560, 1440).is_none());
    }
}
