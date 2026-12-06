//! Builds model inputs by finding rows in the crop and resizing them to the recognition height.
//! Block and sparse layouts use a top-hat ink mask and profile peaks to separate touching kiosk
//! labels from item art; single-line and single-word layouts use the full crop.

use std::collections::VecDeque;

use crate::engine::{Layout, OcrError};
use crate::image::{ImageError, ImageView, PixelFormat, PixelRect};

/// Height every row is resized to, the recognition model's input height.
pub const MODEL_HEIGHT: usize = 48;

/// Widest model input; wider rows are squeezed to fit.
pub const MAX_MODEL_WIDTH: usize = 3200;

/// Narrowest model input.
pub const MIN_MODEL_WIDTH: usize = 16;

/// A row of text cut from the request image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Where the row lies in the request image's pixels.
    pub rect: PixelRect,
}

/// A row resized and normalised for the model: `3 x MODEL_HEIGHT x width`, channel first, values
/// in `-1.0..=1.0`.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelInput {
    pub width: usize,
    pub data: Vec<f32>,
}

/// Gray range below which a crop is blank: a uniform area has no text, and a recognition model
/// shown one invents some.
const MIN_CONTRAST: u8 = 24;

/// Stroke contrast below which a top-hat pixel is not ink (a grid line, noise).
const MIN_STROKE: u8 = 16;

/// How the rows of a block are found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RowFinder {
    /// [`rows`]: a top-hat ink mask and rows from the bodies of the ink profile.
    #[default]
    TopHat,
    /// [`projection_rows`]: reward-strip rows (Otsu mono at up to 720 px wide, ink
    /// projection, tall rows split at their valley).
    Projection,
}

impl RowFinder {
    pub const fn name(self) -> &'static str {
        match self {
            Self::TopHat => "tophat",
            Self::Projection => "projection",
        }
    }
}

/// The order the colour planes are handed to the model. PaddleOCR decodes images with OpenCV and
/// its `inference.yml` says `img_mode: BGR`; the first engine here passes RGB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ChannelOrder {
    #[default]
    Rgb,
    Bgr,
}

impl ChannelOrder {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rgb => "rgb",
            Self::Bgr => "bgr",
        }
    }
}

pub fn rows_with(image: &ImageView<'_>, layout: Layout, finder: RowFinder) -> Vec<Row> {
    match finder {
        RowFinder::TopHat => rows(image, layout),
        RowFinder::Projection => projection_rows(image, layout),
    }
}

/// The strip is resized to `min(3 x width, 720)` before rows are found; its constants are
/// in pixels of that size.
const PROJECTION_TARGET_WIDTH: u32 = 720;
const PROJECTION_UPSCALE: u32 = 3;
/// One game text line is about 17-22 px at 1080p, 51-66 px at the target width; taller rows are
/// two lines merged and are split at their ink valley.
const PROJECTION_MAX_LINE: usize = 72;
const PROJECTION_MIN_LINE: usize = 10;
const PROJECTION_GAP: usize = 2;

/// Resize the crop to at most 720 px wide, stretch contrast, and split it by Otsu into ink (the
/// minority class) and background. A scan line with at least `max(3, 1.5 % of the width)` ink
/// pixels is text. Gaps of up to two lines are bridged, and a row taller than 72 px is split at
/// its weakest scan line in the middle half when that is under 0.8 of its peak, rows under 10 px
/// are dropped, and each row is padded 4 px up and down and 8 px beyond its ink columns. The rows
/// are mapped back onto the request image, which is what the model reads.
pub fn projection_rows(image: &ImageView<'_>, layout: Layout) -> Vec<Row> {
    let gray = image.to_gray();
    let lowest = gray.data().iter().copied().min().unwrap_or(0);
    let highest = gray.data().iter().copied().max().unwrap_or(0);
    if highest - lowest < MIN_CONTRAST {
        return Vec::new();
    }
    let (src_w, src_h) = (image.width(), image.height());
    if matches!(layout, Layout::SingleLine | Layout::SingleWord) {
        return vec![Row {
            rect: PixelRect {
                x: 0,
                y: 0,
                width: src_w,
                height: src_h,
            },
        }];
    }
    let target_w = (src_w * PROJECTION_UPSCALE)
        .min(PROJECTION_TARGET_WIDTH)
        .max(src_w.min(8));
    let target_h = ((u64::from(src_h) * u64::from(target_w)).div_ceil(u64::from(src_w)) as u32)
        .clamp(1, 16_384);
    let stretched = crate::image::prep::normalize_contrast(gray.data());
    let scaled = if (target_w, target_h) == (src_w, src_h) {
        stretched
    } else {
        crate::image::prep::resize_catmull_rom(&stretched, src_w, src_h, target_w, target_h)
    };
    let (width, height) = (target_w as usize, target_h as usize);
    let threshold = otsu(&scaled);
    let bright = scaled.iter().filter(|&&v| v > threshold).count();
    let ink_is_bright = bright * 2 <= scaled.len();
    let ink: Vec<bool> = scaled
        .iter()
        .map(|&v| (v > threshold) == ink_is_bright)
        .collect();
    let profile: Vec<usize> = (0..height)
        .map(|y| {
            ink[y * width..(y + 1) * width]
                .iter()
                .filter(|&&on| on)
                .count()
        })
        .collect();
    let split = projection_segments(&profile, width, height);
    let back_x = |x: usize| (x as u64 * u64::from(src_w) / width as u64) as u32;
    let back_y = |y: usize| (y as u64 * u64::from(src_h) / height as u64) as u32;
    split
        .into_iter()
        .filter_map(|(top, bottom)| {
            let y0 = top.saturating_sub(4);
            let y1 = (bottom + 4).min(height - 1);
            let mut first = width;
            let mut last = 0;
            for y in y0..=y1 {
                let row = &ink[y * width..(y + 1) * width];
                if let Some(x) = row.iter().position(|&on| on) {
                    first = first.min(x);
                }
                if let Some(x) = row.iter().rposition(|&on| on) {
                    last = last.max(x);
                }
            }
            if first > last {
                return None;
            }
            let x0 = back_x(first.saturating_sub(8));
            let x1 = back_x((last + 8).min(width - 1) + 1).clamp(x0 + 1, src_w);
            let top = back_y(y0);
            let end = back_y(y1 + 1).clamp(top + 1, src_h);
            Some(Row {
                rect: PixelRect {
                    x: x0,
                    y: top,
                    width: x1 - x0,
                    height: end - top,
                },
            })
        })
        .collect()
}

fn projection_segments(profile: &[usize], width: usize, height: usize) -> Vec<(usize, usize)> {
    let min_ink = (width * 15 / 1000).max(3);
    let mut segments: Vec<(usize, usize)> = Vec::new();
    let mut start: Option<usize> = None;
    let mut gap = 0;
    for (y, &count) in profile.iter().enumerate() {
        if count >= min_ink {
            start.get_or_insert(y);
            gap = 0;
        } else if let Some(top) = start {
            gap += 1;
            if gap > PROJECTION_GAP {
                segments.push((top, y - gap));
                start = None;
                gap = 0;
            }
        }
    }
    if let Some(top) = start {
        segments.push((top, height - 1));
    }
    let mut split = Vec::new();
    let mut queue: VecDeque<(usize, usize)> = segments.into();
    while let Some((top, bottom)) = queue.pop_front() {
        let tall = bottom - top + 1;
        if tall <= PROJECTION_MAX_LINE {
            split.push((top, bottom));
            continue;
        }
        let (from, to) = (top + tall / 4, top + tall * 3 / 4);
        let (valley, valley_ink) = (from..=to)
            .map(|y| (y, profile[y]))
            .min_by_key(|&(y, ink)| (ink, y))
            .unwrap_or((from, usize::MAX));
        let peak = profile[top..=bottom].iter().copied().max().unwrap_or(0);
        if valley_ink * 5 >= peak * 4 || valley <= top || valley >= bottom {
            split.push((top, bottom));
            continue;
        }
        queue.push_front((valley + 1, bottom));
        queue.push_front((top, valley - 1));
    }
    split.retain(|&(top, bottom)| bottom - top + 1 >= PROJECTION_MIN_LINE);
    split.sort_unstable();
    split
}

/// The rows to recognise, top to bottom; none for a blank crop.
pub fn rows(image: &ImageView<'_>, layout: Layout) -> Vec<Row> {
    let whole = Row {
        rect: PixelRect {
            x: 0,
            y: 0,
            width: image.width(),
            height: image.height(),
        },
    };
    let gray = image.to_gray();
    let lowest = gray.data().iter().copied().min().unwrap_or(0);
    let highest = gray.data().iter().copied().max().unwrap_or(0);
    if highest - lowest < MIN_CONTRAST {
        return Vec::new();
    }
    if matches!(layout, Layout::SingleLine | Layout::SingleWord) {
        return vec![whole];
    }
    let (width, height) = (gray.width() as usize, gray.height() as usize);
    let ink = ink_mask(gray.data(), width, height);
    let mut segments = row_segments(&ink, width, height);
    segments = drop_crumbs(segments, &ink, width, height);
    // A mark less than 1.5 times as wide as it is tall (an ornament, a speck) is not a line of
    // text, unless it is all there is.
    let lines: Vec<Segment> = segments
        .iter()
        .copied()
        .filter(|segment| segment.ink_width(&ink, width) * 2 >= segment.height() * 3)
        .collect();
    if !lines.is_empty() {
        segments = lines;
    }
    if segments.is_empty() {
        return vec![whole];
    }
    let bounds: Vec<(usize, usize)> = segments.iter().map(|s| (s.top, s.bottom)).collect();
    segments
        .iter()
        .enumerate()
        .map(|(index, segment)| {
            // Ascender tops and descender tails carry little ink, so the band is padded, but not
            // into the neighbouring row.
            let pad = (segment.height() / 4).max(2);
            let floor = match index.checked_sub(1) {
                Some(prev) => (bounds[prev].1 + 1 + segment.top) / 2,
                None => 0,
            };
            let ceiling = match bounds.get(index + 1) {
                Some(&(next_top, _)) => (segment.bottom + 1 + next_top).div_ceil(2),
                None => height,
            };
            let y0 = segment.top.saturating_sub(pad).max(floor);
            let y1 = (segment.bottom + 1 + pad).min(ceiling);
            let (x0, x1) = segment.ink_columns(&ink, width);
            // The model reads a row better with some margin: it drops a letter cut at the edge.
            let xpad = (segment.height() / 2).max(4);
            let x0 = x0.saturating_sub(xpad);
            let x1 = (x1 + xpad).min(width);
            Row {
                rect: PixelRect {
                    x: x0 as u32,
                    y: y0 as u32,
                    width: (x1 - x0) as u32,
                    height: (y1 - y0) as u32,
                },
            }
        })
        .collect()
}

/// Share of the ink of rows `top..=bottom` that lies in glyph-sized marks: connected, at least a
/// third of the row high, and not much wider than tall. Art's thin edges are long and low or tiny.
fn glyph_share(ink: &[bool], width: usize, segment: Segment) -> f32 {
    let rows = segment.height();
    let mut seen = vec![false; width * rows];
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let (mut total, mut glyph) = (0_usize, 0_usize);
    for y0 in 0..rows {
        for x0 in 0..width {
            if seen[y0 * width + x0] || !ink[(segment.top + y0) * width + x0] {
                continue;
            }
            seen[y0 * width + x0] = true;
            stack.push((x0, y0));
            let (mut x_min, mut x_max, mut y_min, mut y_max, mut area) = (x0, x0, y0, y0, 0_usize);
            while let Some((x, y)) = stack.pop() {
                area += 1;
                x_min = x_min.min(x);
                x_max = x_max.max(x);
                y_min = y_min.min(y);
                y_max = y_max.max(y);
                for ny in y.saturating_sub(1)..(y + 2).min(rows) {
                    for nx in x.saturating_sub(1)..(x + 2).min(width) {
                        if !seen[ny * width + nx] && ink[(segment.top + ny) * width + nx] {
                            seen[ny * width + nx] = true;
                            stack.push((nx, ny));
                        }
                    }
                }
            }
            total += area;
            let (w, h) = (x_max - x_min + 1, y_max - y_min + 1);
            if h * 3 >= rows && w <= h * 5 / 2 {
                glyph += area;
            }
        }
    }
    if total == 0 {
        0.0
    } else {
        glyph as f32 / total as f32
    }
}

/// Least share of the ink of a row at the edge of the crop in glyph-sized marks for it to be text.
const MIN_GLYPH_SHARE: f32 = 0.5;

/// Rows much fainter than the strongest one are the art's crumbs, not text: a row that has less
/// than a fifth of its ink, or less than two fifths when it touches the top or bottom of the crop
/// (the art runs off the crop, a line of text sits inside it).
fn drop_crumbs(segments: Vec<Segment>, ink: &[bool], width: usize, height: usize) -> Vec<Segment> {
    let weights: Vec<usize> = segments
        .iter()
        .map(|segment| {
            ink[segment.top * width..(segment.bottom + 1) * width]
                .iter()
                .filter(|&&on| on)
                .count()
        })
        .collect();
    let strongest = weights.iter().copied().max().unwrap_or(0);
    let faint_free: Vec<Segment> = segments
        .into_iter()
        .zip(weights)
        .filter(|(segment, weight)| {
            let edge = segment.top == 0 || segment.bottom + 1 == height;
            let share = if edge { 40 } else { 20 };
            weight * 100 >= strongest * share
        })
        .map(|(segment, _)| segment)
        .collect();
    let text: Vec<Segment> = faint_free
        .iter()
        .copied()
        .filter(|&segment| {
            // Art runs off the crop, so a row at its edge must be mostly letters; elsewhere a row
            // is dropped only when hardly a letter is in it, since art overlapping text breaks
            // its letters into odd shapes too.
            let edge = segment.top == 0 || segment.bottom + 1 == height;
            let least = if edge {
                MIN_GLYPH_SHARE
            } else {
                MIN_GLYPH_SHARE / 3.0
            };
            glyph_share(ink, width, segment) >= least
        })
        .collect();
    if text.is_empty() { faint_free } else { text }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Segment {
    top: usize,
    bottom: usize,
}

impl Segment {
    fn height(&self) -> usize {
        self.bottom - self.top + 1
    }

    /// First and one past the last column holding ink inside the band.
    fn ink_columns(&self, ink: &[bool], width: usize) -> (usize, usize) {
        let mut first = width;
        let mut last = 0;
        for y in self.top..=self.bottom {
            let row = &ink[y * width..(y + 1) * width];
            if let Some(x) = row.iter().position(|&on| on) {
                first = first.min(x);
            }
            if let Some(x) = row.iter().rposition(|&on| on) {
                last = last.max(x + 1);
            }
        }
        if first >= last {
            (0, width)
        } else {
            (first, last)
        }
    }

    fn ink_width(&self, ink: &[bool], width: usize) -> usize {
        let (first, last) = self.ink_columns(ink, width);
        last - first
    }
}

/// The strokes of the crop: a top-hat over the polarity of the minority class of an Otsu split
/// (light text on dark and dark text on light both work; ink is the minority either way).
fn ink_mask(gray: &[u8], width: usize, height: usize) -> Vec<bool> {
    let threshold = otsu(gray);
    let above = gray.iter().filter(|&&v| v > threshold).count();
    let ink_is_bright = above * 2 < gray.len();
    let base: Vec<u8> = if ink_is_bright {
        gray.to_vec()
    } else {
        gray.iter().map(|&v| 255 - v).collect()
    };
    // Wider than any stroke (a tenth of the crop height; a stroke is about a tenth of a line),
    // narrower than the art.
    let window = (height / 10).max(5).min((height / 2).max(3));
    let eroded = rect_filter(&base, width, height, window, true);
    let opened = rect_filter(&eroded, width, height, window, false);
    let hat: Vec<u8> = base
        .iter()
        .zip(&opened)
        .map(|(&v, &o)| v.saturating_sub(o))
        .collect();
    let cut = otsu(&hat).max(MIN_STROKE);
    let mut ink: Vec<bool> = hat.iter().map(|&v| v > cut).collect();
    clear_rules(&mut ink, width, height);
    ink
}

/// Clears the ink runs no letter has: a vertical one most of the crop high (the border of a tile)
/// and a horizontal one as long as the crop is high (the edge of the art).
fn clear_rules(ink: &mut [bool], width: usize, height: usize) {
    let tall = (height * 3 / 4).max(8);
    let long = height.max(24);
    for x in 0..width {
        let mut y = 0;
        while y < height {
            if !ink[y * width + x] {
                y += 1;
                continue;
            }
            let start = y;
            while y < height && ink[y * width + x] {
                y += 1;
            }
            if y - start >= tall {
                for cleared in start..y {
                    ink[cleared * width + x] = false;
                }
            }
        }
    }
    for y in 0..height {
        let row = &mut ink[y * width..(y + 1) * width];
        let mut x = 0;
        while x < width {
            if !row[x] {
                x += 1;
                continue;
            }
            let start = x;
            while x < width && row[x] {
                x += 1;
            }
            if x - start >= long {
                row[start..x].fill(false);
            }
        }
    }
}

/// Minimum (`take_min`) or maximum over a `window x window` square, separable, edges clamped.
fn rect_filter(data: &[u8], width: usize, height: usize, window: usize, take_min: bool) -> Vec<u8> {
    let mut queue = VecDeque::new();
    let mut horizontal = vec![0_u8; data.len()];
    for y in 0..height {
        slide(
            &data[y * width..(y + 1) * width],
            &mut horizontal[y * width..(y + 1) * width],
            window,
            take_min,
            &mut queue,
        );
    }
    let mut out = vec![0_u8; data.len()];
    let mut column = vec![0_u8; height];
    let mut filtered = vec![0_u8; height];
    for x in 0..width {
        for y in 0..height {
            column[y] = horizontal[y * width + x];
        }
        slide(&column, &mut filtered, window, take_min, &mut queue);
        for y in 0..height {
            out[y * width + x] = filtered[y];
        }
    }
    out
}

/// Sliding minimum or maximum of `line` over `window` samples centred on each, in linear time.
fn slide(line: &[u8], out: &mut [u8], window: usize, take_min: bool, queue: &mut VecDeque<usize>) {
    let n = line.len();
    let back = window / 2;
    let forward = window - 1 - back;
    queue.clear();
    let mut next = 0;
    for i in 0..n {
        let last = (i + forward).min(n - 1);
        while next <= last {
            while let Some(&tail) = queue.back() {
                let dominated = if take_min {
                    line[tail] >= line[next]
                } else {
                    line[tail] <= line[next]
                };
                if dominated {
                    queue.pop_back();
                } else {
                    break;
                }
            }
            queue.push_back(next);
            next += 1;
        }
        let first = i.saturating_sub(back);
        while queue.front().is_some_and(|&f| f < first) {
            queue.pop_front();
        }
        out[i] = line[queue.front().copied().unwrap_or(i)];
    }
}

/// Otsu's threshold: pixels `<= threshold` form the lower class.
pub fn otsu(gray: &[u8]) -> u8 {
    let mut histogram = [0_u64; 256];
    for &value in gray {
        histogram[value as usize] += 1;
    }
    let total = gray.len() as f64;
    let sum_all: f64 = histogram
        .iter()
        .enumerate()
        .map(|(level, &count)| level as f64 * count as f64)
        .sum();
    let (mut weight_low, mut sum_low) = (0.0_f64, 0.0_f64);
    let (mut best_variance, mut best) = (-1.0_f64, 0_u8);
    for (level, &count) in histogram.iter().enumerate() {
        weight_low += count as f64;
        if weight_low == 0.0 {
            continue;
        }
        let weight_high = total - weight_low;
        if weight_high == 0.0 {
            break;
        }
        sum_low += level as f64 * count as f64;
        let mean_low = sum_low / weight_low;
        let mean_high = (sum_all - sum_low) / weight_high;
        let variance = weight_low * weight_high * (mean_low - mean_high).powi(2);
        if variance > best_variance {
            best_variance = variance;
            best = level as u8;
        }
    }
    best
}

/// Share of a band's typical (upper quartile) scan line below which a scan line is not the body of a text line.
const BODY_PERCENT: usize = 35;

/// Text rows from the ink profile: bands of ink, each cut into the lines whose bodies it holds.
fn row_segments(ink: &[bool], width: usize, height: usize) -> Vec<Segment> {
    let min_ink = (width / 100).max(2);
    let gap_tolerance = (height / 40).max(1);
    let profile: Vec<usize> = (0..height)
        .map(|y| {
            ink[y * width..(y + 1) * width]
                .iter()
                .filter(|&&on| on)
                .count()
        })
        .collect();
    let mut bands = Vec::new();
    let mut start: Option<usize> = None;
    let mut gap = 0;
    for (y, &count) in profile.iter().enumerate() {
        if count >= min_ink {
            start.get_or_insert(y);
            gap = 0;
        } else if let Some(top) = start {
            gap += 1;
            if gap > gap_tolerance {
                bands.push(Segment {
                    top,
                    bottom: y - gap,
                });
                start = None;
                gap = 0;
            }
        }
    }
    if let Some(top) = start {
        bands.push(Segment {
            top,
            bottom: height - 1 - gap,
        });
    }
    let mut segments = Vec::new();
    for band in bands {
        segments.extend(split_band(&profile, band, min_ink));
    }
    // One or two rows of ink are a rule or a speck, not a line.
    segments.retain(|segment| segment.height() >= 4);
    segments
}

/// The lines in one band of ink: runs of scan lines dense enough to be line bodies (merged over
/// the dips inside a line), each grown over the thinner scan lines around it (ascenders,
/// descenders) up to half-way to the next body.
fn split_band(profile: &[usize], band: Segment, min_ink: usize) -> Vec<Segment> {
    // A high quantile of the band's scan lines stands for a line body: the densest one is a bar
    // of a letter, and a short line beside a long one would fall under a share of it.
    let mut inked: Vec<usize> = profile[band.top..=band.bottom]
        .iter()
        .copied()
        .filter(|&count| count >= min_ink)
        .collect();
    inked.sort_unstable();
    let typical = inked.get(inked.len() * 3 / 4).copied().unwrap_or(0);
    let body_min = (typical * BODY_PERCENT / 100).max(min_ink);
    let mut bodies: Vec<Segment> = Vec::new();
    let mut y = band.top;
    while y <= band.bottom {
        if profile[y] < body_min {
            y += 1;
            continue;
        }
        let top = y;
        while y <= band.bottom && profile[y] >= body_min {
            y += 1;
        }
        let run = Segment { top, bottom: y - 1 };
        match bodies.last_mut() {
            Some(last)
                if run.top - last.bottom - 1 <= (last.height().min(run.height()) / 5).max(1) =>
            {
                last.bottom = run.bottom;
            }
            _ => bodies.push(run),
        }
    }
    if bodies.is_empty() {
        return vec![band];
    }
    // A sliver of body is the art's crumb, unless nothing else is left.
    let tallest = bodies.iter().map(Segment::height).max().unwrap_or(0);
    let solid: Vec<Segment> = bodies
        .iter()
        .copied()
        .filter(|body| body.height() * 3 >= tallest)
        .collect();
    let bodies = solid;
    let mut lines = Vec::with_capacity(bodies.len());
    for (index, body) in bodies.iter().enumerate() {
        let reach = body.height() / 2 + 1;
        let upper = match index.checked_sub(1) {
            Some(prev) => (bodies[prev].bottom + 1 + body.top) / 2,
            None => band.top,
        };
        let lower = match bodies.get(index + 1) {
            Some(next) => (body.bottom + next.top) / 2,
            None => band.bottom,
        };
        let mut top = body.top;
        while top > upper && body.top - top < reach && profile[top - 1] >= min_ink {
            top -= 1;
        }
        let mut bottom = body.bottom;
        while bottom < lower && bottom - body.bottom < reach && profile[bottom + 1] >= min_ink {
            bottom += 1;
        }
        lines.push(Segment { top, bottom });
    }
    lines
}

/// Resize `rect` of `image` to the model height, normalised as PP-OCR expects (`x / 127.5 - 1`),
/// RGB channel first. The width keeps the aspect ratio, within [`MIN_MODEL_WIDTH`] and
/// [`MAX_MODEL_WIDTH`].
#[cfg(test)]
fn model_input(image: &ImageView<'_>, rect: PixelRect) -> Result<ModelInput, OcrError> {
    model_input_with(image, rect, ChannelOrder::Rgb)
}

/// Prepare input with the planes in `order`.
pub fn model_input_with(
    image: &ImageView<'_>,
    rect: PixelRect,
    order: ChannelOrder,
) -> Result<ModelInput, OcrError> {
    let crop = image.crop(rect)?;
    let (sw, sh) = (crop.width() as usize, crop.height() as usize);
    if sw == 0 || sh == 0 {
        return Err(OcrError::Image(ImageError::Empty));
    }
    let width = (MODEL_HEIGHT * sw)
        .div_ceil(sh)
        .clamp(MIN_MODEL_WIDTH, MAX_MODEL_WIDTH);
    let rgb = to_rgb_f32(&crop);
    let resized = resize_triangle(&rgb, sw, sh, width, MODEL_HEIGHT);
    let plane = MODEL_HEIGHT * width;
    let mut data = vec![0.0_f32; 3 * plane];
    for (index, pixel) in resized.as_chunks::<3>().0.iter().enumerate() {
        for (channel, &value) in pixel.iter().enumerate() {
            let plane_index = match order {
                ChannelOrder::Rgb => channel,
                ChannelOrder::Bgr => 2 - channel,
            };
            data[plane_index * plane + index] = value / 127.5 - 1.0;
        }
    }
    Ok(ModelInput { width, data })
}

/// Interleaved RGB as floats; gray is replicated, alpha ignored.
fn to_rgb_f32(view: &ImageView<'_>) -> Vec<f32> {
    let mut out = Vec::with_capacity(view.width() as usize * view.height() as usize * 3);
    for y in 0..view.height() {
        let row = view.row(y);
        match view.format() {
            PixelFormat::Gray8 => out.extend(row.iter().flat_map(|&v| [f32::from(v); 3])),
            PixelFormat::Rgb8 => out.extend(row.iter().map(|&v| f32::from(v))),
            PixelFormat::Rgba8 => out.extend(
                row.as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [f32::from(p[0]), f32::from(p[1]), f32::from(p[2])]),
            ),
        }
    }
    out
}

/// Separable triangle-filter resize of interleaved RGB; the filter widens when shrinking, so
/// downscaling averages instead of dropping pixels.
fn resize_triangle(src: &[f32], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<f32> {
    let horizontal = weights(sw, dw);
    let mut mid = vec![0.0_f32; dw * sh * 3];
    for y in 0..sh {
        let row = &src[y * sw * 3..(y + 1) * sw * 3];
        for (x, taps) in horizontal.iter().enumerate() {
            let mut acc = [0.0_f32; 3];
            for &(index, weight) in &taps.taps {
                let p = &row[index * 3..index * 3 + 3];
                acc[0] += p[0] * weight;
                acc[1] += p[1] * weight;
                acc[2] += p[2] * weight;
            }
            mid[(y * dw + x) * 3..(y * dw + x) * 3 + 3].copy_from_slice(&acc);
        }
    }
    let vertical = weights(sh, dh);
    let mut out = vec![0.0_f32; dw * dh * 3];
    for (y, taps) in vertical.iter().enumerate() {
        for x in 0..dw {
            let mut acc = [0.0_f32; 3];
            for &(index, weight) in &taps.taps {
                let p = &mid[(index * dw + x) * 3..(index * dw + x) * 3 + 3];
                acc[0] += p[0] * weight;
                acc[1] += p[1] * weight;
                acc[2] += p[2] * weight;
            }
            out[(y * dw + x) * 3..(y * dw + x) * 3 + 3].copy_from_slice(&acc);
        }
    }
    out
}

struct Taps {
    taps: Vec<(usize, f32)>,
}

fn weights(src: usize, dst: usize) -> Vec<Taps> {
    let scale = src as f32 / dst as f32;
    let support = scale.max(1.0);
    (0..dst)
        .map(|i| {
            let center = (i as f32 + 0.5) * scale;
            let lo = ((center - support).floor().max(0.0)) as usize;
            let hi = (((center + support).ceil()) as usize).min(src);
            let mut taps: Vec<(usize, f32)> = (lo..hi)
                .filter_map(|x| {
                    let weight = 1.0 - ((x as f32 + 0.5 - center) / support).abs();
                    (weight > 0.0).then_some((x, weight))
                })
                .collect();
            let sum: f32 = taps.iter().map(|&(_, w)| w).sum();
            if taps.is_empty() {
                taps.push((((center as usize).min(src - 1)), 1.0));
            } else {
                for tap in &mut taps {
                    tap.1 /= sum;
                }
            }
            Taps { taps }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::GrayImage;

    fn gray_view(width: u32, height: u32, data: &[u8]) -> ImageView<'_> {
        ImageView::gray(width, height, data).unwrap()
    }

    /// A white canvas with black bars: `(x, y, w, h)`.
    fn canvas(width: usize, height: usize, bars: &[(usize, usize, usize, usize)]) -> Vec<u8> {
        let mut data = vec![255_u8; width * height];
        for &(x, y, w, h) in bars {
            for row in y..y + h {
                for col in x..x + w {
                    data[row * width + col] = 0;
                }
            }
        }
        data
    }

    #[test]
    fn otsu_splits_two_levels() {
        let mut data = vec![20_u8; 100];
        data.extend(vec![220_u8; 100]);
        let t = otsu(&data);
        assert!((20..220).contains(&t), "{t}");
        assert_eq!(otsu(&[7; 10]), 0);
    }

    #[test]
    fn single_line_layouts_use_the_whole_crop() {
        let data = canvas(100, 40, &[(10, 10, 60, 15)]);
        for layout in [Layout::SingleLine, Layout::SingleWord] {
            let found = rows(&gray_view(100, 40, &data), layout);
            assert_eq!(found.len(), 1);
            assert_eq!(
                found[0].rect,
                PixelRect {
                    x: 0,
                    y: 0,
                    width: 100,
                    height: 40
                }
            );
        }
    }

    fn fill(data: &mut [u8], width: usize, rect: (usize, usize, usize, usize), value: u8) {
        let (x, y, w, h) = rect;
        for row in y..y + h {
            data[row * width + x..row * width + x + w].fill(value);
        }
    }

    /// A line of stand-in text at `(x, y)`: `count` letters shaped like an H (two 2 px stems and
    /// a bar), `size` high, painted `ink`.
    fn text_line(
        data: &mut [u8],
        width: usize,
        (x, y): (usize, usize),
        count: usize,
        size: usize,
        ink: u8,
    ) {
        let letter = size * 2 / 3;
        for i in 0..count {
            let left = x + i * (letter + size / 3);
            fill(data, width, (left, y, 2, size), ink);
            fill(data, width, (left + letter - 2, y, 2, size), ink);
            fill(data, width, (left, y + size / 2 - 1, letter, 2), ink);
        }
    }

    /// Dark text on a white canvas; the strokes of `lines` are `(x, y, letters, size)`.
    fn page(width: usize, height: usize, lines: &[(usize, usize, usize, usize)]) -> Vec<u8> {
        let mut data = vec![255_u8; width * height];
        for &(x, y, count, size) in lines {
            text_line(&mut data, width, (x, y), count, size, 0);
        }
        data
    }

    fn bottom(row: &Row) -> u32 {
        row.rect.y + row.rect.height
    }

    #[test]
    fn bands_of_ink_become_rows_top_to_bottom() {
        let data = page(200, 100, &[(20, 10, 11, 14), (20, 60, 8, 14)]);
        let found = rows(&gray_view(200, 100, &data), Layout::Sparse);
        assert_eq!(found.len(), 2);
        assert!(found[0].rect.y <= 10 && bottom(&found[0]) >= 24);
        assert!(found[1].rect.y <= 60 && bottom(&found[1]) >= 74);
        assert!(found[0].rect.x <= 20 && found[0].rect.x + found[0].rect.width >= 155);
        assert!(found[1].rect.width < found[0].rect.width);
    }

    #[test]
    fn a_single_line_is_one_row() {
        let data = page(200, 40, &[(20, 12, 11, 14)]);
        let found = rows(&gray_view(200, 40, &data), Layout::Block);
        assert_eq!(found.len(), 1);
        assert!(found[0].rect.y <= 12 && bottom(&found[0]) >= 26);
    }

    #[test]
    fn lines_with_only_descenders_between_them_still_split() {
        // The gap rows carry two stems, as the tails of a `p` and a `y` would: no scan line is
        // empty, yet the lines are two.
        let mut data = page(200, 60, &[(20, 10, 11, 14), (30, 28, 9, 14)]);
        fill(&mut data, 200, (60, 24, 2, 4), 0);
        fill(&mut data, 200, (100, 24, 2, 4), 0);
        let found = rows(&gray_view(200, 60, &data), Layout::Block);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].rect.y <= 10 && bottom(&found[0]) >= 24);
        assert!(found[1].rect.y <= 28 && bottom(&found[1]) >= 42);
        // Neither row reaches deep into the other line.
        assert!(bottom(&found[0]) <= 30 && found[1].rect.y >= 22);
    }

    /// Light text on a mid-gray crop with a bright, broad blob of art over its top.
    fn over_art(lines: &[(usize, usize, usize, usize)]) -> Vec<u8> {
        let mut data = vec![60_u8; 200 * 80];
        fill(&mut data, 200, (20, 0, 90, 30), 200);
        for &(x, y, count, size) in lines {
            text_line(&mut data, 200, (x, y), count, size, 240);
        }
        data
    }

    #[test]
    fn a_two_line_label_over_art_keeps_both_lines_and_not_the_art() {
        let data = over_art(&[(30, 34, 10, 14), (50, 56, 7, 14)]);
        let found = rows(&gray_view(200, 80, &data), Layout::Block);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].rect.y >= 30, "{found:?}");
        assert!(found[0].rect.y <= 34 && bottom(&found[0]) >= 48);
        assert!(found[1].rect.y <= 56 && bottom(&found[1]) >= 70);
        assert!(found[1].rect.width < found[0].rect.width);
    }

    #[test]
    fn a_one_line_label_over_art_is_one_row() {
        let data = over_art(&[(30, 44, 10, 14)]);
        let found = rows(&gray_view(200, 80, &data), Layout::Block);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].rect.y >= 30 && bottom(&found[0]) >= 58);
    }

    #[test]
    fn thin_art_edges_on_the_crop_edge_are_not_a_row() {
        let mut data = over_art(&[(30, 34, 10, 14), (50, 56, 7, 14)]);
        // Two slanting 2 px strokes off the top edge, as a barrel's edges look after the top-hat.
        for step in 0..14 {
            fill(&mut data, 200, (130 + step * 3, step, 2, 2), 220);
            fill(&mut data, 200, (150 + step * 3, step + 3, 2, 2), 220);
        }
        let found = rows(&gray_view(200, 80, &data), Layout::Block);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].rect.y >= 28, "{found:?}");
    }

    #[test]
    fn a_tile_border_beside_the_text_does_not_widen_its_row() {
        let mut data = over_art(&[]);
        fill(&mut data, 200, (0, 0, 200, 30), 60);
        text_line(&mut data, 200, (60, 30), 6, 14, 240);
        // A 2 px light rule down the right edge of the crop, as the border of a tile.
        fill(&mut data, 200, (197, 0, 2, 80), 230);
        let found = rows(&gray_view(200, 80, &data), Layout::Block);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].rect.x + found[0].rect.width < 190, "{found:?}");
    }

    #[test]
    fn a_squarish_mark_is_dropped_beside_a_line() {
        // Three stems 40 wide by 30 tall are under 1.5 times as wide as tall.
        let mut data = page(300, 120, &[(20, 80, 14, 20)]);
        for stem in 0..3 {
            fill(&mut data, 300, (40 + stem * 18, 5, 4, 30), 0);
        }
        let found = rows(&gray_view(300, 120, &data), Layout::Block);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].rect.y >= 60);
    }

    #[test]
    fn a_lone_narrow_mark_is_kept() {
        let data = canvas(100, 100, &[(40, 20, 8, 40)]);
        let found = rows(&gray_view(100, 100, &data), Layout::Sparse);
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn a_blank_crop_has_no_rows() {
        for value in [0_u8, 128, 255] {
            let data = vec![value; 64 * 32];
            for layout in [
                Layout::Sparse,
                Layout::Block,
                Layout::SingleLine,
                Layout::SingleWord,
            ] {
                assert!(rows(&gray_view(64, 32, &data), layout).is_empty());
            }
        }
        // Faint noise is still blank.
        let noise: Vec<u8> = (0..64 * 32).map(|i| 100 + (i % 7) as u8).collect();
        assert!(rows(&gray_view(64, 32, &noise), Layout::Sparse).is_empty());
    }

    #[test]
    fn light_text_on_dark_is_found_too() {
        let mut data = page(200, 60, &[(20, 20, 11, 16)]);
        for v in &mut data {
            *v = 255 - *v;
        }
        let found = rows(&gray_view(200, 60, &data), Layout::Sparse);
        assert_eq!(found.len(), 1);
        assert!(found[0].rect.y <= 20 && bottom(&found[0]) >= 36);
        assert!(found[0].rect.width < 200);
    }

    #[test]
    fn sliding_extremes_match_a_direct_scan() {
        let line: Vec<u8> = (0..40_u32).map(|i| ((i * 37 + 11) % 101) as u8).collect();
        let mut queue = VecDeque::new();
        for window in [1_usize, 2, 3, 5, 8, 41] {
            for take_min in [true, false] {
                let mut out = vec![0_u8; line.len()];
                slide(&line, &mut out, window, take_min, &mut queue);
                for (i, &got) in out.iter().enumerate() {
                    let back = window / 2;
                    let from = i.saturating_sub(back);
                    let to = (i + window - 1 - back).min(line.len() - 1);
                    let span = &line[from..=to];
                    let want = if take_min {
                        span.iter().min()
                    } else {
                        span.iter().max()
                    };
                    assert_eq!(Some(&got), want, "window {window} at {i}");
                }
            }
        }
    }

    #[test]
    fn the_top_hat_keeps_strokes_and_drops_broad_marks() {
        let mut data = vec![40_u8; 120 * 60];
        fill(&mut data, 120, (5, 5, 40, 30), 220);
        text_line(&mut data, 120, (55, 20), 4, 14, 220);
        let ink = ink_mask(&data, 120, 60);
        let on = |x: usize, y: usize| ink[y * 120 + x];
        // The blob's interior is not ink; the stem of the first letter is.
        assert!(!on(25, 20));
        assert!(on(55, 25) || on(56, 25));
    }

    fn crop(name: &str) -> (u32, u32, Vec<u8>) {
        let path = corpus_test_data::corpus_data_dir()
            .join("kiosk-calibration/crops")
            .join(name);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        let image = corpus_test_data::decode_png(&bytes).unwrap();
        assert_eq!(image.color, png::ColorType::Rgb);
        (image.width, image.height, image.pixels)
    }

    fn crop_rows(name: &str) -> (u32, Vec<Row>) {
        let (width, height, data) = crop(name);
        let view =
            ImageView::new(width, height, width as usize * 3, PixelFormat::Rgb8, &data).unwrap();
        (height, rows(&view, Layout::Block))
    }

    #[test]
    fn real_kiosk_labels_split_into_their_lines_and_skip_the_art() {
        // (crop, lines of text, first scan line of the text; the art fills the rows above it)
        for (name, lines, text_top) in [
            ("kiosk-quantity-c3r1.png", 2, 15),
            ("kiosk-open-c3r0.png", 2, 15),
            ("kiosk-open-c2r1.png", 1, 38),
            ("kiosk-quantity-c2r1.png", 3, 0),
            ("kiosk-hover-c0r0.png", 1, 35),
        ] {
            let (height, found) = crop_rows(name);
            assert_eq!(found.len(), lines, "{name}: {found:?}");
            assert!(found[0].rect.y >= text_top, "{name}: {found:?}");
            for pair in found.windows(2) {
                // Rows follow one another without overlapping by more than a sliver.
                assert!(bottom(&pair[0]) <= pair[1].rect.y + 2, "{name}: {found:?}");
            }
            assert!(bottom(found.last().unwrap()) <= height, "{name}");
        }
    }

    #[test]
    fn projection_rows_split_a_two_line_strip_and_map_back_onto_the_crop() {
        // 240 px wide at 1080p scale: 720 px at the projection width, so 3x.
        let data = page(240, 60, &[(10, 6, 14, 14), (30, 32, 9, 14)]);
        let found = projection_rows(&gray_view(240, 60, &data), Layout::Sparse);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].rect.y <= 6 && bottom(&found[0]) >= 20, "{found:?}");
        assert!(
            found[1].rect.y <= 32 && bottom(&found[1]) >= 46,
            "{found:?}"
        );
        for row in &found {
            assert!(row.rect.x + row.rect.width <= 240 && bottom(row) <= 60);
        }
        // Padded 8 projection pixels (about 3 crop pixels) beyond the ink.
        assert!(found[0].rect.x < 10 && found[0].rect.x >= 6, "{found:?}");
    }

    #[test]
    fn projection_rows_split_merged_lines_at_the_valley() {
        // Two 30 px lines 3 px apart at the projection width merge into one 63+ px band only
        // when the gap is bridged; at 1x they are bridged by the two-line tolerance.
        let mut data = vec![255_u8; 720 * 100];
        text_line(&mut data, 720, (60, 10), 12, 40, 0);
        text_line(&mut data, 720, (60, 52), 12, 40, 0);
        // A stem through the gap keeps every scan line inked.
        fill(&mut data, 720, (5, 10, 40, 82), 0);
        let found = projection_rows(&gray_view(720, 100, &data), Layout::Block);
        assert_eq!(found.len(), 2, "{found:?}");
    }

    #[test]
    fn projection_rows_drop_slivers_and_blanks() {
        let data = canvas(240, 60, &[(10, 30, 200, 2)]);
        assert!(projection_rows(&gray_view(240, 60, &data), Layout::Sparse).is_empty());
        let flat = vec![90_u8; 240 * 60];
        assert!(projection_rows(&gray_view(240, 60, &flat), Layout::Sparse).is_empty());
    }

    #[test]
    fn bgr_swaps_the_outer_planes() -> Result<(), OcrError> {
        let rgb: Vec<u8> = [255_u8, 0, 0].repeat(16 * 4);
        let view = ImageView::new(16, 4, 48, PixelFormat::Rgb8, &rgb)?;
        let rect = PixelRect {
            x: 0,
            y: 0,
            width: 16,
            height: 4,
        };
        let a = model_input_with(&view, rect, ChannelOrder::Rgb)?;
        let b = model_input_with(&view, rect, ChannelOrder::Bgr)?;
        let plane = MODEL_HEIGHT * a.width;
        assert!(a.data[0] > 0.99 && a.data[2 * plane] < -0.99);
        assert!(b.data[0] < -0.99 && b.data[2 * plane] > 0.99);
        assert_eq!(a.data[plane..2 * plane], b.data[plane..2 * plane]);
        Ok(())
    }

    #[test]
    fn rows_lie_inside_the_image() {
        let data = canvas(80, 30, &[(0, 0, 80, 30)]);
        for layout in [Layout::Block, Layout::Sparse] {
            for row in rows(&gray_view(80, 30, &data), layout) {
                assert!(row.rect.x + row.rect.width <= 80);
                assert!(row.rect.y + row.rect.height <= 30);
            }
        }
    }

    #[test]
    fn model_input_has_the_model_height_and_normalised_values() -> Result<(), OcrError> {
        let data = canvas(200, 24, &[(0, 0, 100, 24)]);
        let view = gray_view(200, 24, &data);
        let input = model_input(
            &view,
            PixelRect {
                x: 0,
                y: 0,
                width: 200,
                height: 24,
            },
        )?;
        assert_eq!(input.width, 400);
        assert_eq!(input.data.len(), 3 * MODEL_HEIGHT * 400);
        assert!(input.data.iter().all(|v| (-1.0..=1.0).contains(v)));
        // Left half black (-1), right half white (+1), all channels alike.
        let plane = MODEL_HEIGHT * 400;
        assert!(input.data[10 * 400 + 20] < -0.99);
        assert!(input.data[10 * 400 + 380] > 0.99);
        assert_eq!(input.data[10 * 400 + 20], input.data[plane + 10 * 400 + 20]);
        Ok(())
    }

    #[test]
    fn model_input_width_is_clamped() -> Result<(), OcrError> {
        let data = vec![128_u8; 4000 * 2];
        let wide = model_input(
            &gray_view(4000, 2, &data),
            PixelRect {
                x: 0,
                y: 0,
                width: 4000,
                height: 2,
            },
        )?;
        assert_eq!(wide.width, MAX_MODEL_WIDTH);
        let data = vec![128_u8; 2 * 100];
        let narrow = model_input(
            &gray_view(2, 100, &data),
            PixelRect {
                x: 0,
                y: 0,
                width: 2,
                height: 100,
            },
        )?;
        assert_eq!(narrow.width, MIN_MODEL_WIDTH);
        Ok(())
    }

    #[test]
    fn model_input_rejects_out_of_bounds_and_empty_crops() {
        let data = vec![128_u8; 20 * 10];
        let view = gray_view(20, 10, &data);
        let out_of_bounds = PixelRect {
            x: 10,
            y: 0,
            width: 20,
            height: 10,
        };
        assert_eq!(
            model_input(&view, out_of_bounds),
            Err(OcrError::Image(ImageError::CropOutOfBounds))
        );
        let zero_height = PixelRect {
            x: 0,
            y: 0,
            width: 10,
            height: 0,
        };
        assert_eq!(
            model_input(&view, zero_height),
            Err(OcrError::Image(ImageError::CropOutOfBounds))
        );
        let zero_width = PixelRect {
            x: 0,
            y: 0,
            width: 0,
            height: 5,
        };
        assert_eq!(
            model_input(&view, zero_width),
            Err(OcrError::Image(ImageError::CropOutOfBounds))
        );
    }

    #[test]
    fn rgb_and_rgba_match_gray() -> Result<(), OcrError> {
        let gray = GrayImage::clone(
            &gray_view(8, 4, &[10, 20, 30, 40, 50, 60, 70, 80].repeat(4)).to_gray(),
        );
        let rgb: Vec<u8> = gray.data().iter().flat_map(|&v| [v, v, v]).collect();
        let rgba: Vec<u8> = gray.data().iter().flat_map(|&v| [v, v, v, 9]).collect();
        let rect = PixelRect {
            x: 0,
            y: 0,
            width: 8,
            height: 4,
        };
        let a = model_input(&gray.view(), rect)?;
        let b = model_input(&ImageView::new(8, 4, 24, PixelFormat::Rgb8, &rgb)?, rect)?;
        let c = model_input(&ImageView::new(8, 4, 32, PixelFormat::Rgba8, &rgba)?, rect)?;
        assert_eq!(a, b);
        assert_eq!(a, c);
        Ok(())
    }

    #[test]
    fn downscaling_averages_a_checkerboard() {
        // 1-pixel stripes shrunk 4x average to mid gray rather than aliasing to black or white.
        let src: Vec<f32> = (0..64)
            .flat_map(|x| {
                let v = if x % 2 == 0 { 0.0 } else { 255.0 };
                [v; 3]
            })
            .collect();
        let out = resize_triangle(&src, 64, 1, 16, 1);
        for pixel in out.as_chunks::<3>().0.iter().skip(1).take(14) {
            assert!((pixel[0] - 127.5).abs() < 20.0, "{}", pixel[0]);
        }
    }
}
