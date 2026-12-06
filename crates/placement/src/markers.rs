//! Kiosk chip anchor and window corner markers, plus template-based physical-pixel offset
//! measurement on captured output images.

use hud_geometry::kiosk::{basket_row_pair, tile_anchor, total_row_pair};
use overlay::{DrawList, DrawOp, Placement, PxPoint, PxRect, Rgba8};
use serde::{Deserialize, Serialize};

const PAD_COLOR: Rgba8 = Rgba8::new(4, 4, 4, 255);
const CROSSHAIR_COLOR: Rgba8 = Rgba8::new(255, 0, 255, 255);
const CORNER_COLOR: Rgba8 = Rgba8::new(0, 255, 255, 255);

const CROSS_HALF_ARM: i32 = 7;
const CROSS_HALF_PAD: i32 = 9;
const CORNER_ARM_LEN: i32 = 14;
const CORNER_PAD_LEN: i32 = 19;
const CORNER_PAD_OUTER: i32 = 2;
/// Inset from the exact game corner so all four corner markers stay inside the output buffer
/// even under small shifts on fullscreen windows.
const CORNER_INSET: f32 = 12.0;

/// Minimum fraction of template pixels that must match for a valid detection.
const MIN_MATCH_FRACTION: f64 = 0.72;
/// Minimum template score (`arm_frac + pad_frac`, out of 2.0).
const MIN_SCORE: f64 = MIN_MATCH_FRACTION * 2.0;
/// When the best candidate is > 1 px from expected, require at least this margin above
/// `MIN_SCORE` so low-scoring game-background coincidences are rejected.
const FAR_OFFSET_MIN_MARGIN: f64 = 0.25;
/// Require the best peak to beat the second-best candidate by at least this margin so flat/wide
/// decoy patches are rejected.
const UNIQUENESS_MARGIN: f64 = 0.15;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MarkerKind {
    KioskTile { col: u8, row: u8 },
    KioskBasket { row: u8 },
    KioskTotal,
    WindowCorner { corner: Corner },
}

#[derive(Clone, Debug, PartialEq)]
pub struct MarkerSpec {
    pub kind: MarkerKind,
    pub name: String,
    /// Ideal anchor in surface/output physical pixels.
    pub ideal_x: f64,
    pub ideal_y: f64,
    /// Integer pixel where the marker is drawn.
    pub draw_x: i32,
    pub draw_y: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkerHit {
    pub measured_x: i32,
    pub measured_y: i32,
    /// `measured - ideal` in physical pixels.
    pub dx_ideal: f64,
    pub dy_ideal: f64,
    /// Euclidean distance `hypot(dx_ideal, dy_ideal)` in physical pixels.
    pub offset_px: f64,
    /// `measured - draw` in physical pixels (whole pixels).
    pub dx_drawn: i32,
    pub dy_drawn: i32,
    /// Normalized template score in `0.0..=2.0`.
    pub score: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct OffsetStats {
    pub count: usize,
    pub max_px: f64,
    pub median_px: f64,
    pub mean_px: f64,
}

/// Builds markers at representative kiosk chip anchors (grid tiles, basket rows, total row)
/// and at all four corners of the game window.
pub fn build_markers(placement: &Placement) -> Vec<MarkerSpec> {
    let hud = placement.hud();
    let mut out = Vec::new();
    let push_point = |out: &mut Vec<MarkerSpec>, kind: MarkerKind, name: String, p: PxPoint| {
        let ideal_x = f64::from(p.x);
        let ideal_y = f64::from(p.y);
        out.push(MarkerSpec {
            kind,
            name,
            ideal_x,
            ideal_y,
            draw_x: ideal_x.round() as i32,
            draw_y: ideal_y.round() as i32,
        });
    };

    for &(col, row) in &[(0u8, 0u8), (5, 0), (2, 1), (0, 2), (5, 2)] {
        if let Some((x, y)) = tile_anchor(1920, 1080, usize::from(col), usize::from(row)) {
            let p = PxPoint::new(hud.x_from_centre(f64::from(x)), hud.y(f64::from(y)));
            push_point(
                &mut out,
                MarkerKind::KioskTile { col, row },
                format!("kiosk_tile_{col}_{row}"),
                p,
            );
        }
    }
    for &row in &[0u8, 15] {
        if let Some((right, baseline)) = basket_row_pair(1920, 1080, usize::from(row)) {
            let p = PxPoint::new(
                hud.x_from_centre(f64::from(right)),
                hud.y(f64::from(baseline)),
            );
            push_point(
                &mut out,
                MarkerKind::KioskBasket { row },
                format!("kiosk_basket_{row}"),
                p,
            );
        }
    }
    {
        let (right, baseline) = total_row_pair(1920, 1080);
        let p = PxPoint::new(
            hud.x_from_centre(f64::from(right)),
            hud.y(f64::from(baseline)),
        );
        push_point(&mut out, MarkerKind::KioskTotal, "kiosk_total".into(), p);
    }

    let r = placement.game_rect_px();
    for (corner, name, x, y) in [
        (
            Corner::TopLeft,
            "corner_top_left",
            r.x + CORNER_INSET,
            r.y + CORNER_INSET,
        ),
        (
            Corner::TopRight,
            "corner_top_right",
            r.right() - CORNER_INSET,
            r.y + CORNER_INSET,
        ),
        (
            Corner::BottomLeft,
            "corner_bottom_left",
            r.x + CORNER_INSET,
            r.bottom() - CORNER_INSET,
        ),
        (
            Corner::BottomRight,
            "corner_bottom_right",
            r.right() - CORNER_INSET,
            r.bottom() - CORNER_INSET,
        ),
    ] {
        push_point(
            &mut out,
            MarkerKind::WindowCorner { corner },
            name.into(),
            PxPoint::new(x, y),
        );
    }
    out
}

fn fill_rect(x: i32, y: i32, w: i32, h: i32, color: Rgba8) -> DrawOp {
    DrawOp::Rect {
        rect: PxRect::new(x as f32, y as f32, w as f32, h as f32),
        radius: 0.0,
        fill: Some(color),
        stroke: None,
    }
}

/// Appends the marker draw ops into `list`.
pub fn draw_markers(list: &mut DrawList, markers: &[MarkerSpec]) {
    for m in markers {
        match m.kind {
            MarkerKind::KioskTile { .. }
            | MarkerKind::KioskBasket { .. }
            | MarkerKind::KioskTotal => {
                let pad = 2 * CROSS_HALF_PAD + 1;
                let arm = 2 * CROSS_HALF_ARM + 1;
                list.push(fill_rect(
                    m.draw_x - CROSS_HALF_PAD,
                    m.draw_y - CROSS_HALF_PAD,
                    pad,
                    pad,
                    PAD_COLOR,
                ));
                list.push(fill_rect(
                    m.draw_x - CROSS_HALF_ARM,
                    m.draw_y,
                    arm,
                    1,
                    CROSSHAIR_COLOR,
                ));
                list.push(fill_rect(
                    m.draw_x,
                    m.draw_y - CROSS_HALF_ARM,
                    1,
                    arm,
                    CROSSHAIR_COLOR,
                ));
            }
            MarkerKind::WindowCorner { corner } => {
                let (px, py) = corner_pad_origin(corner, m.draw_x, m.draw_y);
                list.push(fill_rect(px, py, CORNER_PAD_LEN, CORNER_PAD_LEN, PAD_COLOR));
                let (hx, hy, hw, hh) = corner_h_bar(corner, m.draw_x, m.draw_y);
                let (vx, vy, vw, vh) = corner_v_bar(corner, m.draw_x, m.draw_y);
                list.push(fill_rect(hx, hy, hw, hh, CORNER_COLOR));
                list.push(fill_rect(vx, vy, vw, vh, CORNER_COLOR));
            }
        }
    }
}

fn corner_pad_origin(corner: Corner, x: i32, y: i32) -> (i32, i32) {
    match corner {
        Corner::TopLeft => (x - CORNER_PAD_OUTER, y - CORNER_PAD_OUTER),
        Corner::TopRight => (x - CORNER_PAD_LEN + CORNER_PAD_OUTER, y - CORNER_PAD_OUTER),
        Corner::BottomLeft => (x - CORNER_PAD_OUTER, y - CORNER_PAD_LEN + CORNER_PAD_OUTER),
        Corner::BottomRight => (
            x - CORNER_PAD_LEN + CORNER_PAD_OUTER,
            y - CORNER_PAD_LEN + CORNER_PAD_OUTER,
        ),
    }
}

fn corner_h_bar(corner: Corner, x: i32, y: i32) -> (i32, i32, i32, i32) {
    match corner {
        Corner::TopLeft => (x, y, CORNER_ARM_LEN, 1),
        Corner::TopRight => (x - CORNER_ARM_LEN, y, CORNER_ARM_LEN, 1),
        Corner::BottomLeft => (x, y - 1, CORNER_ARM_LEN, 1),
        Corner::BottomRight => (x - CORNER_ARM_LEN, y - 1, CORNER_ARM_LEN, 1),
    }
}

fn corner_v_bar(corner: Corner, x: i32, y: i32) -> (i32, i32, i32, i32) {
    match corner {
        Corner::TopLeft => (x, y, 1, CORNER_ARM_LEN),
        Corner::TopRight => (x - 1, y, 1, CORNER_ARM_LEN),
        Corner::BottomLeft => (x, y - CORNER_ARM_LEN, 1, CORNER_ARM_LEN),
        Corner::BottomRight => (x - 1, y - CORNER_ARM_LEN, 1, CORNER_ARM_LEN),
    }
}

fn is_dark(px: [u8; 4]) -> bool {
    px[0] <= 50 && px[1] <= 50 && px[2] <= 50
}

fn is_magenta(px: [u8; 4]) -> bool {
    px[0] >= 160 && px[2] >= 160 && px[1] <= 100 && px[0].abs_diff(px[2]) <= 80
}

fn is_cyan(px: [u8; 4]) -> bool {
    px[1] >= 160 && px[2] >= 160 && px[0] <= 100 && px[1].abs_diff(px[2]) <= 80
}

fn pixel_at(rgba: &[u8], width: u32, height: u32, x: i32, y: i32) -> Option<[u8; 4]> {
    if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
        return None;
    }
    let idx = ((y as usize * width as usize) + x as usize) * 4;
    let slice = rgba.get(idx..idx + 4)?;
    Some([slice[0], slice[1], slice[2], slice[3]])
}

fn score_crosshair(rgba: &[u8], width: u32, height: u32, cx: i32, cy: i32) -> Option<f64> {
    let mut arm_hits = 0usize;
    let mut arm_total = 0usize;
    let mut pad_hits = 0usize;
    let mut pad_total = 0usize;

    for dy in -CROSS_HALF_PAD..=CROSS_HALF_PAD {
        for dx in -CROSS_HALF_PAD..=CROSS_HALF_PAD {
            let Some(px) = pixel_at(rgba, width, height, cx + dx, cy + dy) else {
                continue;
            };
            let on_arm =
                (dx == 0 && dy.abs() <= CROSS_HALF_ARM) || (dy == 0 && dx.abs() <= CROSS_HALF_ARM);
            if on_arm {
                arm_total += 1;
                if is_magenta(px) {
                    arm_hits += 1;
                }
            } else {
                pad_total += 1;
                if is_dark(px) {
                    pad_hits += 1;
                }
            }
        }
    }

    let expected_arm = (4 * CROSS_HALF_ARM + 1) as usize;
    let expected_pad =
        ((2 * CROSS_HALF_PAD + 1) * (2 * CROSS_HALF_PAD + 1)) as usize - expected_arm;
    if arm_total * 2 < expected_arm || pad_total * 2 < expected_pad {
        return None;
    }
    let arm_frac = arm_hits as f64 / arm_total as f64;
    let pad_frac = pad_hits as f64 / pad_total as f64;
    if arm_frac < MIN_MATCH_FRACTION || pad_frac < MIN_MATCH_FRACTION {
        return None;
    }
    Some(arm_frac + pad_frac)
}

fn score_corner(
    rgba: &[u8],
    width: u32,
    height: u32,
    corner: Corner,
    cx: i32,
    cy: i32,
) -> Option<f64> {
    let (px0, py0) = corner_pad_origin(corner, cx, cy);
    let (hx, hy, hw, hh) = corner_h_bar(corner, cx, cy);
    let (vx, vy, vw, vh) = corner_v_bar(corner, cx, cy);

    let mut arm_hits = 0usize;
    let mut arm_total = 0usize;
    let mut pad_hits = 0usize;
    let mut pad_total = 0usize;

    for py in py0..py0 + CORNER_PAD_LEN {
        for px in px0..px0 + CORNER_PAD_LEN {
            let Some(color) = pixel_at(rgba, width, height, px, py) else {
                continue;
            };
            let on_h = px >= hx && px < hx + hw && py >= hy && py < hy + hh;
            let on_v = px >= vx && px < vx + vw && py >= vy && py < vy + vh;
            if on_h || on_v {
                arm_total += 1;
                if is_cyan(color) {
                    arm_hits += 1;
                }
            } else {
                pad_total += 1;
                if is_dark(color) {
                    pad_hits += 1;
                }
            }
        }
    }

    let expected_arm = (2 * CORNER_ARM_LEN - 1) as usize;
    let expected_pad = (CORNER_PAD_LEN * CORNER_PAD_LEN) as usize - expected_arm;
    if arm_total * 2 < expected_arm || pad_total * 2 < expected_pad {
        return None;
    }
    let arm_frac = arm_hits as f64 / arm_total as f64;
    let pad_frac = pad_hits as f64 / pad_total as f64;
    if arm_frac < MIN_MATCH_FRACTION || pad_frac < MIN_MATCH_FRACTION {
        return None;
    }
    Some(arm_frac + pad_frac)
}

/// Locates `marker` in an RGBA8 frame (`width` x `height`, tightly packed `width * 4` stride)
/// within `±radius` pixels of `(marker.draw_x, marker.draw_y)`.
pub fn measure_marker(
    rgba: &[u8],
    width: u32,
    height: u32,
    marker: &MarkerSpec,
    radius: i32,
) -> Option<MarkerHit> {
    if rgba.len() < width as usize * height as usize * 4 {
        return None;
    }
    let mut best: Option<(f64, i64, i32, i32)> = None;
    let mut second_best: f64 = 0.0;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let cx = marker.draw_x + dx;
            let cy = marker.draw_y + dy;
            let score = match marker.kind {
                MarkerKind::KioskTile { .. }
                | MarkerKind::KioskBasket { .. }
                | MarkerKind::KioskTotal => score_crosshair(rgba, width, height, cx, cy),
                MarkerKind::WindowCorner { corner } => {
                    score_corner(rgba, width, height, corner, cx, cy)
                }
            };
            let Some(score) = score else {
                continue;
            };
            let dist2 = i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy);
            let better = match best {
                None => true,
                Some((bs, bd, _, _)) => {
                    score > bs + 1e-6 || ((score - bs).abs() <= 1e-6 && dist2 < bd)
                }
            };
            if better {
                if let Some((prev_score, _, _, _)) = best {
                    second_best = second_best.max(prev_score);
                }
                best = Some((score, dist2, cx, cy));
            } else {
                second_best = second_best.max(score);
            }
        }
    }
    let (score, _, measured_x, measured_y) = best?;
    let dx_ideal = f64::from(measured_x) - marker.ideal_x;
    let dy_ideal = f64::from(measured_y) - marker.ideal_y;
    let offset_px = dx_ideal.hypot(dy_ideal);
    if offset_px > 1.0 && (score - MIN_SCORE) < FAR_OFFSET_MIN_MARGIN {
        return None;
    }
    if (score - second_best) < UNIQUENESS_MARGIN {
        return None;
    }
    Some(MarkerHit {
        measured_x,
        measured_y,
        dx_ideal,
        dy_ideal,
        offset_px,
        dx_drawn: measured_x - marker.draw_x,
        dy_drawn: measured_y - marker.draw_y,
        score,
    })
}

/// Summarizes marker offset distances in physical pixels (rounded to 3 decimals).
pub fn summarize_offsets(offsets: &[f64]) -> Option<OffsetStats> {
    if offsets.is_empty() {
        return None;
    }
    let mut sorted: Vec<f64> = offsets.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    let median = if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    };
    let max = *sorted.last().unwrap_or(&0.0);
    let mean = sorted.iter().sum::<f64>() / n as f64;
    let round3 = |v: f64| (v * 1000.0).round() / 1000.0;
    Some(OffsetStats {
        count: n,
        max_px: round3(max),
        median_px: round3(median),
        mean_px: round3(mean),
    })
}

#[cfg(test)]
mod tests {
    use capture::{
        BufferSize, FrameGeometry, LogicalRect, OutputInfo, Scale120, SourceKind, Transform,
    };
    use overlay::{PixelOrder, Renderer};

    use super::*;

    fn test_placement(
        buf: (u32, u32),
        win: LogicalRect,
        out: LogicalRect,
        scale: u32,
    ) -> Placement {
        let scale = Scale120::new(scale).unwrap();
        let fg = FrameGeometry::new(
            BufferSize::new(buf.0, buf.1),
            win,
            OutputInfo {
                name: "DP-1".into(),
                logical_rect: out,
                scale,
            },
            scale,
            Transform::Normal,
            SourceKind::Window,
        )
        .unwrap();
        Placement::from_frame(out, scale, &fg).unwrap()
    }

    fn render_rgba(list: &DrawList) -> Vec<u8> {
        let mut renderer = Renderer::new();
        renderer.render_full(list).unwrap();
        let size = list.size();
        let mut out = vec![0u8; size.width as usize * size.height as usize * 4];
        renderer
            .copy_to(
                &mut out,
                size.width as usize * 4,
                PixelOrder::Rgba,
                size.full_rect(),
            )
            .unwrap();
        out
    }

    #[test]
    fn rendered_markers_measure_within_half_pixel_on_synthetic_1440p_and_scaled() {
        for (buf, win, out, scale) in [
            (
                (2560, 1440),
                LogicalRect::new(0, 0, 2560, 1440),
                LogicalRect::new(0, 0, 2560, 1440),
                120,
            ),
            (
                (2560, 1440),
                LogicalRect::new(0, 0, 1600, 900),
                LogicalRect::new(0, 0, 1600, 900),
                192,
            ),
            (
                (2528, 1350),
                LogicalRect::new(10, 20, 1580, 844),
                LogicalRect::new(0, 0, 1600, 900),
                192,
            ),
        ] {
            let placement = test_placement(buf, win, out, scale);
            let markers = build_markers(&placement);
            assert_eq!(markers.len(), 12);

            let mut list = DrawList::new(placement.buffer());
            draw_markers(&mut list, &markers);
            let mut rgba = render_rgba(&list);
            // Paint bright noise everywhere transparent (alpha == 0) to verify game background
            // cannot confuse marker detection.
            for px in rgba.as_chunks_mut::<4>().0 {
                if px[3] == 0 {
                    px.copy_from_slice(&[240, 180, 250, 255]);
                }
            }

            let mut offsets = Vec::new();
            for m in &markers {
                let hit = measure_marker(
                    &rgba,
                    placement.buffer().width,
                    placement.buffer().height,
                    m,
                    16,
                )
                .unwrap_or_else(|| panic!("missed marker {}", m.name));
                assert_eq!((hit.dx_drawn, hit.dy_drawn), (0, 0), "{}", m.name);
                assert!(hit.offset_px <= 0.72, "{} offset {}", m.name, hit.offset_px);
                offsets.push(hit.offset_px);
            }
            let stats = summarize_offsets(&offsets).unwrap();
            assert!(stats.max_px <= 0.72);
        }
    }

    #[test]
    fn shifted_marker_reports_exact_injected_offset() {
        let placement = test_placement(
            (1920, 1080),
            LogicalRect::new(0, 0, 1920, 1080),
            LogicalRect::new(0, 0, 1920, 1080),
            120,
        );
        let markers = build_markers(&placement);
        let shifted: Vec<MarkerSpec> = markers
            .iter()
            .map(|m| MarkerSpec {
                draw_x: m.draw_x + 3,
                draw_y: m.draw_y - 2,
                ..m.clone()
            })
            .collect();
        let mut list = DrawList::new(placement.buffer());
        draw_markers(&mut list, &shifted);
        let rgba = render_rgba(&list);

        for m in &markers {
            let hit = measure_marker(&rgba, 1920, 1080, m, 16)
                .unwrap_or_else(|| panic!("missed shifted {}", m.name));
            assert_eq!((hit.dx_drawn, hit.dy_drawn), (3, -2), "{}", m.name);
        }
    }

    #[test]
    fn missing_marker_on_blank_image_returns_none() {
        let placement = test_placement(
            (1920, 1080),
            LogicalRect::new(0, 0, 1920, 1080),
            LogicalRect::new(0, 0, 1920, 1080),
            120,
        );
        let markers = build_markers(&placement);
        let blank = vec![0u8; 1920 * 1080 * 4];
        for m in &markers {
            assert_eq!(measure_marker(&blank, 1920, 1080, m, 16), None);
        }
    }

    #[test]
    fn decoy_patch_inside_search_radius_is_rejected() {
        let placement = test_placement(
            (1920, 1080),
            LogicalRect::new(0, 0, 1920, 1080),
            LogicalRect::new(0, 0, 1920, 1080),
            120,
        );
        let markers = build_markers(&placement);
        let kiosk = markers
            .iter()
            .find(|m| matches!(m.kind, MarkerKind::KioskTile { col: 0, row: 0 }))
            .unwrap();
        let corner = markers
            .iter()
            .find(|m| {
                matches!(
                    m.kind,
                    MarkerKind::WindowCorner {
                        corner: Corner::TopLeft
                    }
                )
            })
            .unwrap();

        // Paint thick 3px-arm magenta and cyan decoys on dark pads at (10, -8) inside radius 24.
        let mut list = DrawList::new(placement.buffer());
        let (kx, ky) = (kiosk.draw_x + 10, kiosk.draw_y - 8);
        list.push(fill_rect(kx - 12, ky - 12, 25, 25, PAD_COLOR));
        list.push(fill_rect(kx - 8, ky - 1, 17, 3, CROSSHAIR_COLOR));
        list.push(fill_rect(kx - 1, ky - 8, 3, 17, CROSSHAIR_COLOR));

        let (cx, cy) = (corner.draw_x + 10, corner.draw_y + 8);
        list.push(fill_rect(cx - 4, cy - 4, 24, 24, PAD_COLOR));
        list.push(fill_rect(cx, cy, 16, 3, CORNER_COLOR));
        list.push(fill_rect(cx, cy, 3, 16, CORNER_COLOR));

        let rgba = render_rgba(&list);
        assert_eq!(measure_marker(&rgba, 1920, 1080, kiosk, 24), None);
        assert_eq!(measure_marker(&rgba, 1920, 1080, corner, 24), None);
    }
}
