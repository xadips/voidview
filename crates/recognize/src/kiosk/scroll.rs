//! One row profile drives motion tracking and label alignment, avoiding an OCR crop per slot on
//! every look. Near-white label rows stand out from badges and thumbnails (measured 2026-08-23:
//! labels 200-330 counts, badges 8-54, gold art rarely above 100), so the top visible band gives
//! the grid offset without a drifting anchor.
//!
//! Motion is frame-to-frame: a stale anchor once kept a still grid "moving" indefinitely.
//! Normalized cross-correlation supplies confidence; the shift limit stays below half the 222-row
//! pitch to avoid matching the next row, and ambiguous peaks are rejected.

use super::prep::gray_floor;
use crate::image::{ImageView, PixelRect};
#[cfg(test)]
use hud_geometry::kiosk::GRID_STRIP_H_1080;

/// Maximum shift per look; 180 leaves headroom over a 60 ms, ~120 px flick but stays below half
/// the 222 px row pitch.
pub const FRAME_DELTA_MAX: i32 = 180;

/// Minimum correlation peak; clean shifts exceed 0.9 and unrelated frames are near 0.3.
pub const MIN_PEAK_RATIO: f32 = 0.5;

/// Required margin over a competing peak to reject periodic or ambiguous profiles.
pub const MIN_PEAK_MARGIN: f32 = 0.08;

/// Minimum peak-to-median label contrast; live captures measured 11.8, 24.8 and 29.5.
pub use hud_geometry::kiosk::MIN_LABEL_CONTRAST;
/// Absolute band floor, rejecting count badges (8-54 counts) without label text. Live label
/// windows average above 100 (about 22 rows at 250 counts in a 46-row band).
const MIN_BAND_MEAN: f32 = 40.0;
/// Minimum band score relative to the brightest visible band; measured present bands scored 87-108.
const BAND_PRESENT_RATIO: f32 = 0.35;

/// Relative folded-row threshold for glyph cores (130-330 counts); fringes measured below 85.
const LOUD_ROW_FRACTION: f32 = 0.4;

/// Convert strip-row offsets to design pixels; raw strip pixels overshoot above 1080p.
#[cfg(test)]
pub(crate) fn to_design_px(dy: i32, strip_rows: usize) -> i32 {
    to_design_px_in(dy, strip_rows, GRID_STRIP_H_1080)
}

/// Convert an offset for a strip spanning `design_rows` design pixels.
pub fn to_design_px_in(dy: i32, strip_rows: usize, design_rows: i32) -> i32 {
    if strip_rows == 0 {
        return dy;
    }
    (dy as f64 * f64::from(design_rows) / strip_rows as f64).round() as i32
}

/// Returns the confident vertical shift from `prev` to `next` (positive means content moved down).
/// Scores only overlapping rows; the winner must clear an absolute floor and a runner-up margin.
pub fn estimate_dy(prev: &[f32], next: &[f32], max_shift: i32, min_peak: f32) -> Option<i32> {
    let len = prev.len().min(next.len());
    let range = max_shift.min(len as i32 / 2 - 4);
    if range < 4 {
        return None;
    }
    let (prev, next) = (&prev[..len], &next[..len]);
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
    let (pm, nm) = (mean(prev), mean(next));
    // Remove brightness bias before comparing row structure.
    let centered = |v: &[f32], m: f32| v.iter().map(|x| x - m).collect::<Vec<f32>>();
    let (p, n) = (centered(prev, pm), centered(next, nm));
    let variance = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>();
    // A flat profile has no motion evidence.
    if variance(&p) <= f32::EPSILON * len as f32 || variance(&n) <= f32::EPSILON * len as f32 {
        return None;
    }

    // Ignore a winner's shoulder when measuring the competing peak.
    let (mut best_shift, mut best_score, mut rival_score) =
        (0_i32, f32::NEG_INFINITY, f32::NEG_INFINITY);
    for shift in -range..=range {
        // next[i] against prev[i - shift], over the rows both cover.
        let lo = shift.max(0) as usize;
        let hi = (len as i32 + shift).min(len as i32) as usize;
        if hi <= lo {
            continue;
        }
        let mut dot = 0.0_f32;
        let mut left = 0.0_f32;
        let mut right = 0.0_f32;
        for i in lo..hi {
            // Signed subtraction is needed for negative shifts.
            let p_at = p[(i as i64 - shift as i64) as usize];
            dot += n[i] * p_at;
            left += p_at * p_at;
            right += n[i] * n[i];
        }
        let score = dot / (left * right).sqrt();
        if score > best_score {
            if (shift - best_shift).abs() >= 8 {
                rival_score = best_score;
            }
            best_score = score;
            best_shift = shift;
        } else if score > rival_score && (shift - best_shift).abs() >= 8 {
            rival_score = score;
        }
    }
    (best_score >= min_peak && best_score - rival_score >= MIN_PEAK_MARGIN).then_some(best_shift)
}

/// Locates the topmost visible label band by folding the profile over the grid pitch. Multiple
/// bands vote for the same phase, so this works at any scroll position and through clipped rows.
/// A band-wide mean leaves ~14 rows of ambiguity (46-row window around ~32 rows of glyphs); live
/// texture once biased that tie by 8 rows. Counting decisive glyph rows and taking the circular
/// midpoint of the tied phase run avoids that drift. `None` means no labels in this profile, not
/// that the kiosk is closed.
#[cfg(test)]
pub(crate) fn label_offset(
    profile: &[f32],
    y0: i32,
    first_label_top: i32,
    pitch: i32,
    band: i32,
) -> Option<LocatedLabels> {
    label_offset_with(
        profile,
        y0,
        first_label_top,
        pitch,
        band,
        MIN_LABEL_CONTRAST,
    )
}

/// Locate labels with a layout-specific contrast gate; Legacy's smaller labels need a lower gate.
pub fn label_offset_with(
    profile: &[f32],
    y0: i32,
    first_label_top: i32,
    pitch: i32,
    band: i32,
    min_contrast: f32,
) -> Option<LocatedLabels> {
    if profile.is_empty() || pitch <= 0 || band <= 0 || band >= pitch {
        return None;
    }
    let (pitch_n, band_n) = (pitch as usize, band as usize);
    // Average buckets because the strip may contain a fractional number of pitches.
    let mut sums = vec![0.0_f32; pitch_n];
    let mut counts = vec![0.0_f32; pitch_n];
    for (row, value) in profile.iter().enumerate() {
        let bucket = (row as i32 + y0 - first_label_top).rem_euclid(pitch) as usize;
        sums[bucket] += value;
        counts[bucket] += 1.0;
    }
    let folded: Vec<f32> = sums
        .iter()
        .zip(&counts)
        .map(|(sum, count)| if *count > 0.0 { sum / count } else { 0.0 })
        .collect();
    let mean_at = |start: usize| -> f32 {
        (0..band_n)
            .map(|offset| folded[(start + offset) % pitch_n])
            .sum::<f32>()
            / band_n as f32
    };
    let means: Vec<f32> = (0..pitch_n).map(mean_at).collect();
    let mut sorted = means.clone();
    sorted.sort_by(f32::total_cmp);
    let median = sorted[sorted.len() / 2];
    let peak = means.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    if peak < median.max(f32::EPSILON) * min_contrast || peak < MIN_BAND_MEAN {
        return None;
    }
    // Use decisive glyph-row counts to find the midpoint of the tied phase run.
    let loudest = folded.iter().copied().fold(0.0_f32, f32::max);
    let loud_at = |start: usize| -> i32 {
        (0..band_n)
            .filter(|offset| folded[(start + offset) % pitch_n] >= loudest * LOUD_ROW_FRACTION)
            .count() as i32
    };
    let counts: Vec<i32> = (0..pitch_n).map(loud_at).collect();
    let tallest = counts.iter().copied().max().unwrap_or(0);
    let (mut run_start, mut walked) = (
        counts
            .iter()
            .position(|&count| count == tallest)
            .unwrap_or(0),
        0_usize,
    );
    while walked < pitch_n && counts[(run_start + pitch_n - 1) % pitch_n] == tallest {
        run_start = (run_start + pitch_n - 1) % pitch_n;
        walked += 1;
    }
    let mut run_len = 1_usize;
    while run_len < pitch_n && counts[(run_start + run_len) % pitch_n] == tallest {
        run_len += 1;
    }
    let phase = (run_start + (run_len - 1) / 2) % pitch_n;
    // Use the unfolded profile to discard bands clipped by the pane.
    let band_top = |k: i32| first_label_top + phase as i32 + pitch * k;
    let first_k = (y0 - band_top(0)).div_euclid(pitch);
    let mut bands = Vec::new();
    for k in first_k..first_k + profile.len() as i32 / pitch + 2 {
        let top = band_top(k);
        let start = top - y0;
        if start < 0 || start + band > profile.len() as i32 {
            continue;
        }
        let score = profile[start as usize..(start + band) as usize]
            .iter()
            .sum::<f32>()
            / band as f32;
        bands.push((top, score));
    }
    let best = bands.iter().map(|(_, score)| *score).fold(0.0, f32::max);
    let present = bands
        .iter()
        .filter(|(_, score)| *score >= best * BAND_PRESENT_RATIO)
        .count();
    bands
        .into_iter()
        .find(|(_, score)| *score >= best * BAND_PRESENT_RATIO)
        .map(|(top, _)| LocatedLabels {
            dy: top - first_label_top,
            bands: present,
        })
}

/// Grid offset and visible label-band count; the count distinguishes sparse grids from
/// misphased populated ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocatedLabels {
    /// The topmost rendered band's offset from the calibration, in profile rows.
    pub dy: i32,
    /// How many bands the pane renders at the named phase.
    pub bands: usize,
}

/// Counts sharp horizontal glyph edges per row in the requested rectangle, separating dim text
/// from smooth gradients and trim better than a luma threshold.
pub fn row_profiles(frame: &ImageView<'_>, x: u32, y: u32, w: u32, h: u32) -> Vec<f32> {
    row_profiles_scaled(frame, PixelRect::new(x, y, w, h), TEXT_EDGE_SPAN as usize)
}

pub(super) fn row_profiles_scaled(frame: &ImageView<'_>, rect: PixelRect, span: usize) -> Vec<f32> {
    let PixelRect {
        x,
        y,
        width: w,
        height: h,
    } = rect;
    let (width, height) = (frame.width(), frame.height());
    let w = w.min(width.saturating_sub(x));
    let h = h.min(height.saturating_sub(y));
    let mut rows = vec![0.0_f32; h as usize];
    if w == 0 || h == 0 {
        return rows;
    }
    let Ok(region) = frame.crop(PixelRect {
        x,
        y,
        width: w,
        height: h,
    }) else {
        return rows;
    };
    let converted;
    let luma = if region.format() == crate::PixelFormat::Gray8 && region.stride() == w as usize {
        &region.data()[..w as usize * h as usize]
    } else {
        converted = gray_floor(&region);
        &converted
    };
    let stride = w as usize;
    if !holds_any_text_class(luma) {
        return rows;
    }
    for (row, slot) in rows.iter_mut().enumerate() {
        let line = &luma[row * stride..(row + 1) * stride];
        let mut sum = 0_u32;
        if line.len() <= 2 * span {
            continue;
        }
        for column in span..line.len() - span {
            let value = i32::from(line[column]);
            if value > i32::from(line[column - span]) + TEXT_EDGE_DELTA
                && value > i32::from(line[column + span]) + TEXT_EDGE_DELTA
            {
                sum += 1;
            }
        }
        *slot = sum as f32;
    }
    rows
}

/// Profile the selected layout, retrying narrower panes when a tooltip masks its strip.
pub fn row_profiles_for(frame: &ImageView<'_>, layout: &hud_geometry::kiosk::Layout) -> Vec<f32> {
    if layout.needs_measurement() {
        // Motion must be measured in a fixed region, not one that follows the
        // cards. The first settled look will locate the actual grid.
        let h = hud_geometry::kiosk::canvas_height(frame.width(), frame.height());
        return row_profiles_scaled(
            frame,
            PixelRect::new(0, 0, frame.width(), frame.height()),
            (h as usize / 360).max(2),
        );
    }
    let PixelRect {
        x,
        y,
        width: w,
        height: h,
    } = layout.grid_strip();
    let rows_for = |left, width| {
        // Reference profiles (including Legacy) have a calibrated stroke span.
        // Scale it and the absolute edge-count floor only for measured grids.
        let scale = if layout.grid().is_some() {
            layout.hud_height() as f32 / 1080.0
        } else {
            1.0
        };
        let span = ((TEXT_EDGE_SPAN as f32 * scale).floor() as usize).max(2);
        let mut rows = row_profiles_scaled(frame, PixelRect::new(left, y, width, h), span);
        if scale < 1.0 && scale > 0.0 {
            for value in &mut rows {
                *value /= scale;
            }
        }
        rows
    };
    let rows = rows_for(x, w);
    // Retry narrower regions when tooltip text defeats the full-width profile.
    {
        let at = layout.label_anchors(rows.len());
        if label_offset_with(
            &rows,
            at.strip_top,
            at.first_top,
            at.pitch,
            at.band,
            layout.label_contrast(),
        )
        .is_some()
        {
            return rows;
        }
        for parts in [2, 3] {
            let part_width = w / parts;
            for index in 0..parts {
                let left = if index == parts - 1 {
                    x + w - part_width
                } else {
                    x + index * part_width
                };
                let mut candidate = rows_for(left, part_width);
                for value in &mut candidate {
                    *value *= parts as f32;
                }
                if label_offset_with(
                    &candidate,
                    at.strip_top,
                    at.first_top,
                    at.pitch,
                    at.band,
                    layout.label_contrast(),
                )
                .is_some_and(|found| found.bands >= 2)
                {
                    return candidate;
                }
            }
        }
    }
    rows
}

/// Rows vote a pixel into the profile when it outshines both neighbours this far away by
/// [`TEXT_EDGE_DELTA`]: three columns is inside a glyph stroke at every supported density
/// (a 1080p stroke is 2px, 1440p 3px) and past the reach of a smooth gradient's slope.
const TEXT_EDGE_SPAN: u32 = 3;
/// Glyph-to-field contrast floor: low enough to admit dim pipelines, high enough above
/// sensor noise to keep it out by a wide margin.
const TEXT_EDGE_DELTA: i32 = 60;

/// Whether the strip's whitest structure reaches a level at which any text class can live:
/// the 99.5th-percentile luma scaled by 0.98 against the calibrated 140 floor. Below it the
/// frame is too dark to hold labels at all: no row may vote, so the fold sees a genuinely
/// empty pane.
fn holds_any_text_class(luma: &[u8]) -> bool {
    /// The floor the 99.5th-percentile ceiling must clear, scaled by the same 0.98 fringe
    /// margin the white-gate calibration used.
    const PRESENCE_FLOOR: u32 = 140;
    if luma.is_empty() {
        return false;
    }
    let mut histogram = [0_u32; 256];
    for value in luma {
        histogram[usize::from(*value)] += 1;
    }
    let tail = (luma.len() as u64 / 200).max(1) as u32;
    let mut seen = 0_u32;
    let mut ceiling = 0_u8;
    for level in (0..=255_u8).rev() {
        seen += histogram[usize::from(level)];
        if seen >= tail {
            ceiling = level;
            break;
        }
    }
    u32::from(ceiling) * 98 / 100 >= PRESENCE_FLOOR
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kiosk::testing::{TestFrame, corpus_frame, strip_frame};
    use hud_geometry::kiosk::{grid_strip, label_anchors};

    /// A strip with label-like structure at 1080p scale: bands every 222 rows over a textured
    /// floor, like the real pane. Each band's two text lines carry their own noise-like
    /// pattern and tone, because real rows show different items. The texture is load-bearing:
    /// flat floors and ramp patterns correlate positively with each other at every shift
    /// (Pearson only sees covariance), which manufactures alias peaks no implementation could
    /// refuse. A uniform floor would make wrong shifts score ~0.95 against a true 1.0.
    fn label_strip(len: usize, first_label: usize) -> Vec<f32> {
        // Per-band glyph tones, the way some labels catch more light than others.
        const TONES: [f32; 4] = [252.0, 188.0, 270.0, 158.0];
        // One round of xorshift-multiply hashing; enough noise to stand in for glyphs.
        let pattern = |j: usize, band: usize, line: u64| -> f32 {
            let mut x = (j as u64).wrapping_mul(37_476_139_368)
                ^ (band as u64).wrapping_mul(668_265_263)
                ^ line.wrapping_mul(2_246_822_519);
            x ^= x >> 13;
            x = x.wrapping_mul(1_274_126_177);
            ((x ^ (x >> 16)) % 97) as f32 / 97.0
        };
        let mut rows = vec![0.0_f32; len];
        for (i, row) in rows.iter_mut().enumerate() {
            // Thumbnails, borders, gradients: the pane's floor is textured, not flat.
            *row = 4.0 + ((i * 7919) % 23) as f32 * 1.6;
        }
        let mut label = first_label;
        let mut band = 0_usize;
        while label + 39 <= len {
            let tone = TONES[band % TONES.len()];
            for (j, row) in (label..label + 17).enumerate() {
                rows[row] = tone * (0.30 + 0.70 * pattern(j, band, 1));
            }
            for (j, row) in (label + 22..label + 39).enumerate() {
                if row < len {
                    rows[row] = tone * (0.26 + 0.70 * pattern(j, band, 2));
                }
            }
            // a count badge above the thumbnail: bright but flat and weak
            if label >= 127 + 14 {
                for row in &mut rows[(label - 127)..(label - 113).min(len)] {
                    *row = 30.0;
                }
            }
            band += 1;
            label += 222;
        }
        rows
    }

    #[test]
    fn a_shifted_strip_is_recovered_exactly() {
        let base = label_strip(648, 150);
        for dy in [17_i32, -9, 0, 48, -48] {
            let next = shift(&base, dy);
            assert_eq!(
                estimate_dy(&base, &next, FRAME_DELTA_MAX, MIN_PEAK_RATIO),
                Some(dy),
                "dy={dy}"
            );
        }
    }

    #[test]
    fn a_fast_flick_between_looks_is_measured() {
        let base = label_strip(648, 150);
        for dy in [120_i32, -142, 180, -64] {
            let next = shift(&base, dy);
            assert_eq!(
                estimate_dy(&base, &next, FRAME_DELTA_MAX, MIN_PEAK_RATIO),
                Some(dy),
                "dy={dy}"
            );
        }
    }

    /// `new[i] = old[i - dy]` where the source row exists, and fresh floor where it does not:
    /// real scrolling moves content in and out of the pane, it does not wrap around. (A
    /// wrap-around helper on a periodic strip manufactures alias peaks at dy±222 that no
    /// correlation could distinguish from the truth.)
    fn shift(rows: &[f32], dy: i32) -> Vec<f32> {
        let len = rows.len() as i64;
        (0..rows.len())
            .map(|i| {
                let source = i as i64 - dy as i64;
                if source < 0 || source >= len {
                    4.0 + ((i * 10_4729) % 23) as f32 * 1.6
                } else {
                    rows[source as usize]
                }
            })
            .collect()
    }

    /// A whole pitch jumped: rows impersonate each other past half a pitch, so this may
    /// honestly fail to see the jump, but whatever it names must be small. A confident far
    /// shift here would fling the chips; a transient "still" only costs one look before the
    /// settled read re-anchors the view absolutely.
    #[test]
    fn a_whole_pitch_jump_never_names_a_far_shift() {
        let base = label_strip(648, 150);
        let next = shift(&base, 222);
        match estimate_dy(&base, &next, FRAME_DELTA_MAX, MIN_PEAK_RATIO) {
            None => {}
            Some(dy) => assert!(
                dy.abs() < 8,
                "a whole-row jump was named as dy={dy}; that is a guess, not a measurement"
            ),
        }
    }

    #[test]
    fn unrelated_strips_do_not_measure() {
        // Two independent noisy strips: every normalized correlation must land near zero, so
        // the best of ~97 shifts is noise, below the floor, because a confident wrong dy is
        // the one error this module must never make.
        let left = noise(400, 1);
        let right = noise(400, 2);
        assert_eq!(
            estimate_dy(&left, &right, FRAME_DELTA_MAX, MIN_PEAK_RATIO),
            None
        );
    }

    /// A profile whose structure repeats on a period the search can reach: every copy of the
    /// period scores identically, so no shift carries a margin and the tracker refuses rather
    /// than pick one. (The copies must sit inside the search range for the tie to exist at
    /// all, because a half-length alias is structurally unreachable: the range never
    /// exceeds half the strip.)
    #[test]
    fn an_ambiguous_peak_is_refused_even_when_tall() {
        let mut cell = vec![2.0_f32; 100];
        for row in &mut cell[30..47] {
            *row = 250.0;
        }
        for row in &mut cell[52..68] {
            *row = 240.0;
        }
        let periodic: Vec<f32> = cell.iter().cycle().take(300).copied().collect();
        assert_eq!(
            estimate_dy(&periodic, &periodic, 110, MIN_PEAK_RATIO),
            None,
            "a tie between periods 0 and +/-100 is not a measurement"
        );
    }

    #[test]
    fn flat_strips_are_blind_not_still() {
        let flat = vec![128.0_f32; 300];
        assert_eq!(
            estimate_dy(&flat, &flat, FRAME_DELTA_MAX, MIN_PEAK_RATIO),
            None
        );
    }

    // Locator

    const PITCH: i32 = 222;
    const BAND: i32 = 46;
    const STRIP: usize = 790;

    /// A synthetic pane: label bands on the grid's period, each two bright text lines inside a
    /// 46-row band, with faint badge rows between them. `present` says which bands the pane
    /// renders, the ones the player can actually see.
    fn pane(len: usize, phase: i32, present: &[bool]) -> Vec<f32> {
        let mut rows = vec![2.0_f32; len];
        for (k, rendered) in present.iter().enumerate() {
            if !rendered {
                continue;
            }
            // band top in strip coordinates: the calibration band (343) at `phase`, minus the
            // strip's own origin (193)
            let top = 343 + PITCH * k as i32 + phase - 193;
            for line in [6_i32, 27] {
                for at in top + line..top + line + 11 {
                    if at >= 0 && (at as usize) < len {
                        rows[at as usize] = 250.0;
                    }
                }
            }
            // a count badge above the thumbnail: bright, but nothing like text
            let badge = top - 120;
            for at in badge..badge + 14 {
                if at >= 0 && (at as usize) < len {
                    rows[at as usize] = 30.0;
                }
            }
        }
        rows
    }

    /// The phases here span where live sessions actually sat on 2026-08-23 (0, -142, -111)
    /// plus both ends of a pitch, and the anchor is the topmost band whose text lies inside
    /// the strip. A band scrolled mostly past the pane's top edge cannot be read by anybody.
    ///
    /// The assertions are exact, not containment: the pane's folded profile is perfectly flat
    /// across the whole containment plateau, so every algorithm gets the same tie to break,
    /// and the tie-break is part of the contract. (Textured fixtures cannot pin this, because the
    /// fold averages their floor noise into near-ties whose winner is noise, which is
    /// precisely how the real grid's unscrolled frame came to publish -8.)
    #[test]
    fn the_grid_offset_is_named_at_any_scroll_position() {
        for phase in [0_i32, -33, -111, -142, -200] {
            let strip = pane(STRIP, phase, &[true, true, true]);
            // The first band's text clears the strip top (y=193) only when its top (343 +
            // phase) sits at or above 187; otherwise the anchor is the next band down.
            let anchor = if phase >= -156 { phase } else { phase + PITCH };
            // Glyph rows span band rows 6..37, so windows starting anywhere in -8..=6
            // contain them all; fifteen tied starts, midpoint -8+7 = -1.
            assert_eq!(
                label_offset(&strip, 193, 343, PITCH, BAND).map(|located| located.dy),
                Some(anchor - 1)
            );
        }
    }

    /// Four bands render when the phase pushes one in from the bottom; row 0 must anchor on
    /// the topmost rendered band, so all read rows land on real labels instead of one landing
    /// past the end.
    #[test]
    fn the_topmost_rendered_band_anchors_the_read() {
        let strip = pane(STRIP, -149, &[true, true, true, true]);
        assert_eq!(
            label_offset(&strip, 193, 343, PITCH, BAND).map(|located| located.dy),
            Some(-150)
        );
    }

    #[test]
    fn a_band_the_pane_does_not_render_is_not_the_anchor() {
        let strip = pane(STRIP, -20, &[false, true, true, true]);
        assert_eq!(
            label_offset(&strip, 193, 343, PITCH, BAND).map(|located| located.dy),
            Some(-20 + PITCH - 1)
        );
    }

    /// The locator also reports how many bands back its answer: the poller's fullness
    /// signal for telling a sparse grid (one band, one or two true cells) from a
    /// misphased one (several bands, nothing readable).
    #[test]
    fn the_locator_counts_the_bands_it_anchors_on() {
        let full = pane(STRIP, 0, &[true, true, true]);
        assert_eq!(
            label_offset(&full, 193, 343, PITCH, BAND).map(|located| located.bands),
            Some(3)
        );
        let sparse = pane(STRIP, 0, &[true, false, false]);
        assert_eq!(
            label_offset(&sparse, 193, 343, PITCH, BAND).map(|located| located.bands),
            Some(1)
        );
    }

    /// No labels anywhere: an animation frame, or a grid filtered down to nothing. The
    /// locator says so instead of naming an offset, and the caller skips the look. (It does
    /// NOT mean the kiosk closed: EE.log decides that.)
    #[test]
    fn a_pane_without_labels_locates_nothing() {
        assert_eq!(label_offset(&vec![2.0; STRIP], 193, 343, PITCH, BAND), None);
        let mut badges = vec![2.0_f32; STRIP];
        for badge in &mut badges[120..140] {
            *badge = 30.0;
        }
        assert_eq!(label_offset(&badges, 193, 343, PITCH, BAND), None);
    }

    #[test]
    fn noise_does_not_locate() {
        assert_eq!(label_offset(&noise(STRIP, 3), 193, 343, PITCH, BAND), None);
    }

    /// Deterministic pseudo-noise (`x = (x * 7919 + 13) % 1000`), so the test is reproducible.
    fn noise(len: usize, seed: u64) -> Vec<f32> {
        let mut state = seed * 2_654_435_761;
        (0..len)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                (state % 1000) as f32
            })
            .collect()
    }

    #[test]
    fn to_design_px_rebases_caption_units_on_the_overlay() {
        // A 1440p panel's strip is 1053 rows tall (the pane's 790 design px x 4/3): its
        // 296-row pitch is the design's 222px pitch.
        assert_eq!(to_design_px(296, 1053), 222);
        assert_eq!(to_design_px(-192, 1053), -144);
        // Identity at the calibration strip height, and a still grid stays still anywhere.
        assert_eq!(to_design_px(-30, 790), -30);
        assert_eq!(to_design_px(0, 900), 0);
        // Rounding lands on the nearer pixel, and an unmeasured strip passes the value on.
        assert_eq!(to_design_px(1, 1053), 1);
        assert_eq!(to_design_px(57, 0), 57);
    }

    #[test]
    fn every_field_fixture_clears_the_fold_gates() {
        let fixtures = [
            ("kiosk-baseline", strip_frame("kiosk-baseline-strip.png")),
            ("kiosk-dim-evening", corpus_frame("kiosk-dim-1440p.png")),
            (
                "kiosk-hover-polluted",
                strip_frame("kiosk-hover-polluted-strip.png"),
            ),
            ("kiosk-open", corpus_frame("kiosk-open.png")),
            ("kiosk-quantity-game", corpus_frame("kiosk-quantity.png")),
            (
                "kiosk-selected-chips-baked-1440p",
                strip_frame("kiosk-selected-chips-1440p-strip.png"),
            ),
        ];
        for (name, frame) in fixtures {
            let PixelRect {
                x,
                y,
                width: w,
                height: h,
            } = grid_strip(frame.width, frame.height);
            let strip = row_profiles(&frame.view(), x, y, w, h);
            let at = label_anchors(strip.len());
            assert!(
                label_offset(&strip, at.strip_top, at.first_top, at.pitch, at.band).is_some(),
                "{name} must locate its label bands"
            );
        }
    }

    #[test]
    fn a_tall_text_panel_cannot_hide_the_unobscured_grid() {
        let mut frame = corpus_frame("kiosk-open.png");
        let PixelRect {
            x,
            y,
            width: w,
            height: h,
        } = grid_strip(frame.width, frame.height);
        let layout =
            hud_geometry::kiosk::Layout::new(crate::Interface::Full, frame.width, frame.height)
                .unwrap();
        let original = row_profiles_for(&frame.view(), &layout);
        let at = label_anchors(original.len());
        let before =
            label_offset(&original, at.strip_top, at.first_top, at.pitch, at.band).unwrap();
        // A tall panel obscures the right half. Dense short strokes have no grid pitch.
        for py in 260..960_u32 {
            for px in 720..1280_u32 {
                let bright = py % 37 < 13 && px % 8 < 2;
                let at = (py as usize * frame.width as usize + px as usize) * 4;
                let value = if bright { 230 } else { 12 };
                frame.rgba[at..at + 4].copy_from_slice(&[value, value, value, 255]);
            }
        }
        let left = row_profiles(&frame.view(), x, y, w / 2, h);
        let right = row_profiles(&frame.view(), x + w / 2, y, w / 2, h);
        let unfiltered: Vec<_> = left.iter().zip(right).map(|(a, b)| a + b).collect();
        assert!(label_offset(&unfiltered, at.strip_top, at.first_top, at.pitch, at.band).is_none());
        let profile = row_profiles_for(&frame.view(), &layout);
        let after = label_offset(&profile, at.strip_top, at.first_top, at.pitch, at.band).unwrap();
        assert!((before.dy - after.dy).abs() <= 8, "{before:?}, {after:?}");
        assert!(after.bands >= 2);
        assert_eq!(
            estimate_dy(&original, &profile, FRAME_DELTA_MAX, MIN_PEAK_RATIO),
            Some(0)
        );
        assert_eq!(
            estimate_dy(&profile, &original, FRAME_DELTA_MAX, MIN_PEAK_RATIO),
            Some(0)
        );
        let blank = TestFrame {
            width: frame.width,
            height: frame.height,
            rgba: [12, 12, 12, 255].repeat(frame.width as usize * frame.height as usize),
        };
        let dismissed = row_profiles_for(&blank.view(), &layout);
        assert!(label_offset(&dismissed, at.strip_top, at.first_top, at.pitch, at.band).is_none());
        let restored = row_profiles_for(&corpus_frame("kiosk-open.png").view(), &layout);
        assert_eq!(original, restored);
    }

    #[test]
    fn a_centered_panel_can_leave_only_one_third_of_the_grid_clear() {
        let mut frame = corpus_frame("kiosk-open.png");
        let PixelRect {
            x,
            y,
            width: w,
            height: h,
        } = grid_strip(frame.width, frame.height);
        let layout =
            hud_geometry::kiosk::Layout::new(crate::Interface::Full, frame.width, frame.height)
                .unwrap();
        let original = row_profiles_for(&frame.view(), &layout);
        let at = label_anchors(original.len());
        let before =
            label_offset(&original, at.strip_top, at.first_top, at.pitch, at.band).unwrap();
        for py in 260..960_u32 {
            for px in 450..1010_u32 {
                let value = if py % 37 < 13 && px % 8 < 2 { 230 } else { 12 };
                let pos = (py as usize * frame.width as usize + px as usize) * 4;
                frame.rgba[pos..pos + 4].copy_from_slice(&[value, value, value, 255]);
            }
        }
        for left in [x, x + w / 2] {
            let half: Vec<_> = row_profiles(&frame.view(), left, y, w / 2, h)
                .into_iter()
                .map(|value| value * 2.0)
                .collect();
            assert!(label_offset(&half, at.strip_top, at.first_top, at.pitch, at.band).is_none());
        }
        let profile = row_profiles_for(&frame.view(), &layout);
        let located =
            label_offset(&profile, at.strip_top, at.first_top, at.pitch, at.band).unwrap();
        assert!((before.dy - located.dy).abs() <= 8);
        assert_eq!(
            estimate_dy(&original, &profile, FRAME_DELTA_MAX, MIN_PEAK_RATIO),
            Some(0)
        );
        assert_eq!(
            estimate_dy(&profile, &original, FRAME_DELTA_MAX, MIN_PEAK_RATIO),
            Some(0)
        );
    }

    #[test]
    fn row_profiles_count_glyph_edges_not_brightness() {
        // 24px rows: a glyph row (bright 2px strokes on a dark field, like label text), a
        // smooth-gradient row (bright like card art but edgeless), a uniformly bright row
        // (the old metric's idea of a label, this metric's idea of nothing), and a dark
        // glyph row whose contrast is real but whose ceiling is under the presence floor.
        let mut pixels = vec![0_u8; 32 * 4];
        for column in 0..32_usize {
            pixels[column] = if column % 8 < 2 { 210 } else { 12 };
            pixels[32 + column] = (column as u8) * 6 + 40;
            pixels[64 + column] = 230;
            pixels[96 + column] = if column % 8 < 2 { 72 } else { 8 };
        }
        let gray = ImageView::gray(32, 4, &pixels).unwrap();
        let profile = row_profiles(&gray, 0, 0, 32, 4);
        assert!(profile[0] > 0.0, "strokes are text: {profile:?}");
        assert_eq!(profile[1], 0.0, "a gradient carries no text edges");
        assert_eq!(profile[2], 0.0, "uniform brightness is not text");
        assert!(
            profile[3] > 0.0,
            "dim glyphs in a lit strip are still text: {profile:?}"
        );
        // A whole strip below the presence floor (its brightest 0.5% under 140) holds no
        // readable text class: the profile stays zero and the locator answers nothing.
        let dark_pixels = vec![90_u8; 32 * 4];
        let dark = ImageView::gray(32, 4, &dark_pixels).unwrap();
        assert_eq!(row_profiles(&dark, 0, 0, 32, 4), vec![0.0; 4]);
        // Out-of-band requests clip rather than panic: a 1-row window over the gradient
        // row, and a window squeezed against the far edge.
        assert_eq!(row_profiles(&gray, 20, 1, 99, 1), vec![0.0]);
        assert_eq!(row_profiles(&gray, 30, 3, 99, 99), vec![0.0]);
        // A strip narrower than two edge spans cannot hold a glyph edge.
        assert_eq!(row_profiles(&gray, 0, 0, 5, 4), vec![0.0; 4]);
        // A window wholly outside the frame is as many silent rows as were asked for.
        assert_eq!(row_profiles(&gray, 40, 0, 8, 3), vec![0.0; 3]);
    }

    fn dimmed_fixture(dim: f32) -> TestFrame {
        let mut frame = corpus_frame("kiosk-open.png");
        for pixel in frame.rgba.as_chunks_mut::<4>().0 {
            for channel in &mut pixel[..3] {
                *channel = (f32::from(*channel) * dim) as u8;
            }
        }
        frame
    }

    fn locate(frame: &TestFrame) -> Option<LocatedLabels> {
        let PixelRect {
            x,
            y,
            width: w,
            height: h,
        } = grid_strip(frame.width, frame.height);
        let profile = row_profiles(&frame.view(), x, y, w, h);
        let at = label_anchors(profile.len());
        label_offset(&profile, at.strip_top, at.first_top, at.pitch, at.band)
    }

    /// The locator's phase must not depend on the capture pipeline's white ceiling:
    /// the same grid dimmed to 85% or 70% must fold to the identical answer, band
    /// count included.
    #[test]
    fn dimming_the_grid_does_not_move_the_fold() {
        let undisputed = locate(&dimmed_fixture(1.0));
        for dim in [0.85_f32, 0.7] {
            assert_eq!(locate(&dimmed_fixture(dim)), undisputed, "dim={dim}");
        }
    }

    #[test]
    fn a_pipeline_too_dark_to_hold_white_still_locates_nothing() {
        assert_eq!(locate(&dimmed_fixture(0.45)), None);
    }

    #[test]
    fn the_dim_evening_field_frame_folds() {
        let frame = corpus_frame("kiosk-dim-1440p.png");
        let located = locate(&frame).expect("a full grid on screen must locate");
        assert!(
            located.bands >= 3,
            "a four-row grid backs at least three bands, got {located:?}"
        );
    }

    #[test]
    fn the_selected_frame_folds_every_visible_band() {
        let frame = strip_frame("kiosk-selected-chips-1440p-strip.png");
        let located = locate(&frame).expect("a three-row pane must locate");
        assert_eq!(
            located.bands, 3,
            "every rendered label band counts: {located:?}"
        );
        assert!(
            (-10..=4).contains(&located.dy),
            "the named band must contain the glyph cores (y 461-522), got dy {}",
            located.dy
        );
    }
}
