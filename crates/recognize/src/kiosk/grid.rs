//! Acquire a reflowed grid from thin, bright card borders. The two axes are fitted
//! independently: square cards do not imply that horizontal and vertical gaps match.
//! Only the settled reader does this search, never the motion tracker or OCR workers.

use hud_geometry::kiosk::{Axis, Grid, Layout, canvas_height};

use super::scroll::{LocatedLabels, row_profiles_scaled};
use crate::{ImageView, Interface};

pub(super) fn resolve(luma: &ImageView<'_>, interface: Interface) -> Option<Layout> {
    let layout = Layout::new(interface, luma.width(), luma.height())?;
    if interface != Interface::Full {
        return Some(layout);
    }
    // Keep the calibrated subpixel crops (including partly visible rows) when
    // the evidence fits them. A different tile size or pitch can signal reflow
    // even on a nominally 16:9 display. A tooltip can hide outer columns, so a
    // lower count alone does not disprove the calibration.
    let Some(grid) = measure(luma) else {
        return (!layout.needs_measurement()).then_some(layout);
    };
    // A successfully measured lattice is not evidence of the interface mode.
    // Do not publish a known Legacy kiosk as Full if EE.cfg is missing.
    if let Some(legacy) = Layout::new(Interface::Legacy, luma.width(), luma.height())
        && matches_reference(grid, legacy)
    {
        return None;
    }
    let measured = Layout::measured(grid);
    if !layout.needs_measurement() && matches_reference(grid, layout) {
        Some(layout)
    } else {
        Some(measured)
    }
}

fn matches_reference(grid: Grid, layout: Layout) -> bool {
    let (Some(tile), Some(next), Some(reference), Some(adjacent)) = (
        grid.tile(0, 0),
        grid.tile(1, 1),
        layout.grid_label_rect(0, 0, 0),
        layout.grid_label_rect(1, 1, 0),
    ) else {
        return false;
    };
    let tolerance = (reference.width / 32).max(3);
    let aligned = (0..layout.grid_cols()).any(|col| {
        layout
            .grid_label_rect(col, 0, 0)
            .is_some_and(|r| r.x.abs_diff(tile.x) <= tolerance)
    });
    aligned
        && grid.tile(layout.grid_cols(), 0).is_none()
        && tile.width.abs_diff(reference.width) <= tolerance
        && (next.x - tile.x).abs_diff(adjacent.x - reference.x) <= tolerance
        && (next.y - tile.y).abs_diff(adjacent.y - reference.y) <= tolerance
}

/// Merge adjacent votes for the same antialiased stroke. Reject textured/striped
/// scenes before enumerating hypotheses; the search cost must not grow with image area.
fn lines(hits: &[u32], threshold: u32) -> Option<Vec<u32>> {
    let mut lines = Vec::new();
    let mut i = 0;
    while i < hits.len() {
        if hits[i] < threshold {
            i += 1;
            continue;
        }
        let start = i;
        while i < hits.len() && hits[i] >= threshold {
            i += 1;
        }
        lines.push(((start + i) / 2) as u32);
        if lines.len() > 96 {
            return None;
        }
    }
    Some(lines)
}

fn measure(luma: &ImageView<'_>) -> Option<Grid> {
    let (w, h) = (luma.width(), luma.height());
    let unit = canvas_height(w, h);
    let span = (unit as usize / 360).max(2);
    if unit < 240 || luma.format() != crate::PixelFormat::Gray8 {
        return None;
    }
    // A border need not be white: on the dark theme it is only a few levels
    // brighter than the gap and the tile on either side.
    let mut columns = vec![0; w as usize];
    for y in 0..h {
        let row = luma.row(y);
        for x in span..row.len() - span {
            if row[x].saturating_sub(row[x - span].max(row[x + span])) >= 2 {
                columns[x] += 1;
            }
        }
    }
    // Prefer long strokes. A scroll or a short final page can leave only two
    // complete rows, so retry with less vertical support before giving up.
    let x = [unit / 3, unit / 5].into_iter().find_map(|threshold| {
        let vertical = lines(&columns, threshold)?;
        series(&vertical, unit / 12, unit / 3, 3)
    })?;
    let right = (x.last + x.extent) as usize;
    // The last matching edge may be a few pixels closer than the first one.
    if right > w as usize {
        return None;
    }
    let mut rows = vec![0; h as usize];
    for (y, hits) in rows
        .iter_mut()
        .enumerate()
        .take(h as usize - span)
        .skip(span)
    {
        let row = luma.row(y as u32);
        let above = luma.row((y - span) as u32);
        let below = luma.row((y + span) as u32);
        for i in x.first as usize..right {
            if row[i].saturating_sub(above[i].max(below[i])) >= 2 {
                *hits += 1;
            }
        }
    }
    let horizontal = lines(&rows, (right as u32 - x.first) / 3)?;
    let tolerance = (x.extent / 24).max(3);
    let y = series(&horizontal, x.extent - tolerance, x.extent + tolerance, 2)?;
    Grid::new(w, h, x, y)
}

/// Fit repeated pairs of borders. A single missing interior pair (e.g. a hover
/// panel) is allowed, but not a run supported only at its two ends.
fn series(lines: &[u32], min: u32, max: u32, required: usize) -> Option<Axis> {
    let mut best = None;
    let mut most = 0;
    let mut ambiguous = false;
    for (i, &first) in lines.iter().enumerate() {
        for (j, &end) in lines.iter().enumerate().skip(i + 1) {
            let extent = end - first;
            if extent > max {
                break;
            }
            if extent < min {
                continue;
            }
            let tolerance = (extent / 50).max(2);
            let near = |target: u32| {
                let at = lines.partition_point(|&v| v < target);
                lines[at.saturating_sub(1)..(at + 1).min(lines.len())]
                    .iter()
                    .copied()
                    .min_by_key(|v| v.abs_diff(target))
                    .filter(|&v| v.abs_diff(target) <= tolerance)
            };
            for &second in &lines[j + 1..] {
                let gap = second - end;
                if gap > extent / 2 {
                    break;
                }
                if gap <= tolerance || near(second + extent).is_none() {
                    continue;
                }
                let mut last = second;
                let mut count = 2;
                let mut hits = 2;
                // Refine pitch with the longest baseline observed so far.
                for step in 2..32 {
                    let predicted = first + ((last - first) * step + (count - 1) / 2) / (count - 1);
                    if let Some(start) = near(predicted)
                        && near(start + extent).is_some()
                    {
                        last = start;
                        count = step + 1;
                        hits += 1;
                    } else if step > hits {
                        break;
                    }
                }
                if hits < required as u32 || count > hits + 1 {
                    continue;
                }
                let score = 2 * hits - (count - hits);
                let candidate = Axis {
                    first,
                    last,
                    extent: extent + 1, // both border pixels belong to the card
                    count: count as u8,
                };
                if score > most {
                    best = Some(candidate);
                    most = score;
                    ambiguous = false;
                } else if score == most && best != Some(candidate) {
                    ambiguous = true;
                }
            }
        }
    }
    best.filter(|_| !ambiguous)
}

/// The borders already include the current scroll phase. Verify that sharp
/// glyph strokes repeat near the bottoms of different rows, without shifting
/// the measured corners toward a bright thumbnail or tooltip.
pub(super) fn verify(luma: &ImageView<'_>, layout: Layout) -> Option<LocatedLabels> {
    let bounds = layout.grid_strip();
    let scale = layout.hud_height() as f32 / 1080.0;
    let span = (3.0 * scale).round().max(2.0) as usize;
    let profile = row_profiles_scaled(luma, bounds, span);
    let mut bands = 0;
    for row in 0..layout.grid_rows() {
        let label = layout.grid_label_rect(0, row, 0)?;
        let start = (label.y - bounds.y) as usize;
        let band = &profile[start..start + label.height as usize];
        let loud = band
            .iter()
            .filter(|&&v| v > bounds.width as f32 * 0.035)
            .count();
        if loud >= (4.0 * scale).ceil() as usize {
            bands += 1;
        }
    }
    (bands >= 2).then_some(LocatedLabels { dy: 0, bands })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kiosk::{
        prep::FrameLuma,
        testing::{TestFrame, corpus_frame},
    };

    #[test]
    fn rediscovers_real_kiosk_borders_without_calibration() {
        for name in [
            "kiosk-open.png",
            "kiosk-quantity.png",
            "kiosk-dim-1440p.png",
        ] {
            let frame = corpus_frame(name);
            let plane = FrameLuma::new(&frame.view());
            let grid = measure(&plane.view()).unwrap_or_else(|| panic!("{name}"));
            let layout = Layout::measured(grid);
            assert_eq!(layout.grid_cols(), 6, "{name}: {grid:?}");
            assert!(verify(&plane.view(), layout).is_some(), "{name}: {grid:?}");
        }
    }

    // Move individual, unscaled label bands to the measured laptop positions.
    // Also exercise genuinely different column counts, origins and row pitches.
    fn reflow(w: u32, h: u32, x: Axis, y: Axis) -> TestFrame {
        let source = corpus_frame("kiosk-open.png");
        let mut out = TestFrame {
            width: w,
            height: h,
            rgba: [8, 8, 8, 255].repeat((w * h) as usize),
        };
        let grid = Grid::new(w, h, x, y).unwrap();
        for row in 0..usize::from(y.count) {
            for col in 0..usize::from(x.count) {
                let r = grid.tile(col, row).unwrap();
                let label = source.crop(
                    76 + (207.5 * (col % 6) as f32).round() as u32 + (190 - r.width) / 2,
                    321 + 222 * (row % 3) as u32,
                    r.width,
                    68,
                );
                out.paste(&label, r.x, r.y + r.height - 68);
                for j in 0..r.height {
                    for i in 0..r.width {
                        if i == 0 || j == 0 || i == r.width - 1 || j == r.height - 1 {
                            let at = (((r.y + j) * w + r.x + i) * 4) as usize;
                            out.rgba[at..at + 3].fill(90);
                        }
                    }
                }
            }
        }
        out
    }

    const LAPTOP_X: Axis = Axis {
        first: 98,
        last: 1129,
        extent: 177,
        count: 6,
    };
    const LAPTOP_Y: Axis = Axis {
        first: 259,
        last: 679,
        extent: 177,
        count: 3,
    };

    #[test]
    fn requires_models_reflow_reads_real_names_without_assuming_their_positions() {
        let Some(mut reader) = crate::kiosk::testing::Reader::production() else {
            return;
        };
        let frame = reflow(1920, 1200, LAPTOP_X, LAPTOP_Y);
        let names = [
            "Titania Prime Systems Blueprint",
            "Tiberon Prime Barrel",
            "Atlas Prime Chassis Blueprint",
        ];
        let candidates = crate::CandidateSet::new(names.into_iter().chain([
            "Titania Prime Chassis Blueprint",
            "Tiberon Prime Stock",
            "Atlas Prime Systems Blueprint",
        ]));
        let cells = reader.grid(&frame, &candidates, 0);
        for (row, expected) in names.into_iter().enumerate() {
            assert!(
                cells
                    .iter()
                    .any(|cell| cell.col == 0 && cell.row == row && cell.name == expected),
                "{cells:?}"
            );
        }
    }

    #[test]
    fn borders_without_labels_and_equally_supported_lattices_are_not_evidence() {
        let mut frame = reflow(1920, 1200, LAPTOP_X, LAPTOP_Y);
        for pixel in frame.rgba.as_chunks_mut::<4>().0 {
            if pixel[..3] != [90; 3] {
                pixel[..3].fill(8);
            }
        }
        let plane = FrameLuma::new(&frame.view());
        let layout = resolve(&plane.view(), Interface::Full).unwrap();
        assert!(verify(&plane.view(), layout).is_none());
        assert!(
            series(
                &[0, 100, 120, 220, 240, 340, 600, 700, 720, 820, 840, 940],
                90,
                110,
                3
            )
            .is_none()
        );
    }

    #[test]
    fn a_repositioned_capture_preserves_basket_and_grid_at_different_pixel_densities() {
        for (file, w, h) in [
            ("kiosk-open.png", 1920, 1200),
            ("kiosk-dim-1440p.png", 2560, 1600),
            ("kiosk-open.png", 3840, 1080),
        ] {
            let source = corpus_frame(file);
            let mut frame = TestFrame {
                width: w,
                height: h,
                rgba: [8, 8, 8, 255].repeat((w * h) as usize),
            };
            let dx = (w - source.width) / 2;
            let dy = (h - source.height) / 2;
            frame.paste(&source, dx, dy);
            let plane = FrameLuma::new(&frame.view());
            let layout = resolve(&plane.view(), Interface::Full).unwrap();
            assert!(verify(&plane.view(), layout).is_some());
            let old = Layout::new(Interface::Full, source.width, source.height).unwrap();
            let expected = old.basket_ducat_rect(2).unwrap();
            let got = layout.basket_ducat_rect(2).unwrap();
            assert_eq!((got.x, got.y), (expected.x + dx, expected.y + dy));
            let tile = layout.grid().unwrap().tile(0, 0).unwrap();
            assert!(
                tile.x.abs_diff(dx + source.width * 76 / 1920) <= 2,
                "{tile:?}"
            );
        }
    }

    #[test]
    fn recovers_tiles_across_generated_viewports() {
        // Construct independently of Layout, Grid and the corpus. Vary aspect,
        // pixel density, number of tiles, origin, gaps and border contrast.
        for seed in 0_u32..32 {
            let h = 512 + seed * 37;
            let w = h * (115 + (seed * 79) % 268) / 100;
            let side = (w / 9).min(h / (5 + seed % 3));
            let pitch_x = side + side / (5 + seed % 5);
            let pitch_y = side + side / (4 + seed % 4);
            let left = w / (9 + seed % 7);
            let top = h / (6 + seed % 3);
            let cols = (w * 3 / 4 - left) / pitch_x;
            let rows = if seed % 3 == 0 {
                2
            } else {
                (h * 9 / 10 - top) / pitch_y
            };
            let mut pixels = vec![10; (w * h) as usize];
            for row in 0..rows {
                for col in 0..cols {
                    // A panel occludes the same interior column in every row.
                    if seed % 2 == 0 && col == cols / 2 && cols >= 5 {
                        continue;
                    }
                    let x = left + col * pitch_x;
                    let y = top + row * pitch_y;
                    for i in 0..side {
                        let at = ((y + i) * w + x) as usize;
                        let line = &mut pixels[at..at + side as usize];
                        let border = 14 + (seed % 12) as u8;
                        if i == 0 || i == side - 1 {
                            line.fill(border);
                        } else {
                            line[0] = border;
                            line[side as usize - 1] = border;
                            if (side * 4 / 5..side * 19 / 20).contains(&i) {
                                for stroke in line.as_chunks_mut::<7>().0 {
                                    stroke[3..5].fill(220);
                                }
                            }
                        }
                    }
                }
            }
            let image = ImageView::gray(w, h, &pixels).unwrap();
            let layout = resolve(&image, Interface::Full).unwrap_or_else(|| panic!("{w}x{h}"));
            assert_eq!(
                (layout.grid_cols(), layout.grid_rows()),
                (cols as usize, rows as usize),
                "{w}x{h}"
            );
            let tile = layout
                .grid()
                .unwrap()
                .tile(cols as usize - 1, rows as usize - 1)
                .unwrap();
            assert_eq!(
                (tile.x, tile.y),
                (left + (cols - 1) * pitch_x, top + (rows - 1) * pitch_y)
            );
            assert!(verify(&image, layout).is_some(), "{w}x{h}");
        }
    }

    #[test]
    fn detects_reflow_not_just_resized_screens() {
        for (w, h, x, y) in [
            (1920, 1200, LAPTOP_X, LAPTOP_Y),
            (1920, 1080, LAPTOP_X, LAPTOP_Y),
            (
                1440,
                1080,
                Axis {
                    first: 38,
                    last: 798,
                    extent: 165,
                    count: 5,
                },
                Axis {
                    first: 202,
                    last: 817,
                    extent: 165,
                    count: 4,
                },
            ),
            (
                3840,
                1080,
                Axis {
                    first: 465,
                    last: 2720,
                    extent: 184,
                    count: 12,
                },
                Axis {
                    first: 237,
                    last: 669,
                    extent: 184,
                    count: 3,
                },
            ),
        ] {
            let frame = reflow(w, h, x, y);
            let plane = FrameLuma::new(&frame.view());
            let layout = resolve(&plane.view(), Interface::Full).unwrap();
            assert_eq!(layout.grid_cols(), usize::from(x.count), "{layout:?}");
            assert_eq!(layout.grid_rows(), usize::from(y.count), "{layout:?}");
            let last = layout
                .grid()
                .unwrap()
                .tile(layout.grid_cols() - 1, layout.grid_rows() - 1)
                .unwrap();
            assert_eq!((last.x, last.y), (x.last, y.last));
            assert!(verify(&plane.view(), layout).is_some(), "{layout:?}");
        }
    }
}
