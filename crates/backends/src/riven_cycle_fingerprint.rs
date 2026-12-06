//! Pixel evidence for matching the printed part of a cycle card across focus layouts.

use recognize::{ImageView, PixelFormat};

const WIDTH: usize = 360;
const HEIGHT: usize = 255;

/// A colour-isolated, normalized view of the measured title and body region.
///
/// It represents only pixel evidence. The caller must also establish that the saved card
/// belongs to the same authorized visit and retain rank separately.
#[derive(Clone)]
pub(crate) struct CardInk {
    pixels: Vec<f32>,
    rows: Vec<(usize, usize)>,
    slot: usize,
}

impl CardInk {
    pub(super) fn centered(&self) -> bool {
        self.slot == 1
    }

    /// Capture the calibrated left, centre or right slot without performing OCR.
    pub(super) fn measure(image: &ImageView<'_>, slot: usize) -> Option<Self> {
        if image.width() < 1280
            || u64::from(image.width()) * 9 != u64::from(image.height()) * 16
            || slot > 2
            || image.format() == PixelFormat::Gray8
        {
            return None;
        }
        let scale = image.width() as f32 / 2560.0;
        let (factor, x_offset, threshold) = match slot {
            0 => (0.8, -225.0, 13.0),
            1 => (1.0, 0.0, 25.0),
            2 => (0.8, 738.0, 13.0),
            _ => return None,
        };
        let y_offset = if slot == 1 { 0.0 } else { 179.0 };
        let mut pixels = Vec::with_capacity(WIDTH * HEIGHT);
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let x = ((1100 + x) as f32 * factor + x_offset) * scale;
                let y = ((845 + y) as f32 * factor + y_offset) * scale;
                pixels.push((sample(image, x, y)? - threshold).max(0.0));
            }
        }
        let mut active = Vec::with_capacity(HEIGHT);
        for row in pixels.as_chunks::<WIDTH>().0 {
            active.push(row[..350].iter().filter(|value| **value > 6.0).count() >= 8);
        }
        for y in 1..HEIGHT - 1 {
            if active[y - 1] && active[y + 1] {
                active[y] = true;
            }
        }
        let mut rows = Vec::new();
        let mut start = None;
        for (y, is_active) in active.iter().copied().chain([false]).enumerate() {
            if is_active {
                start.get_or_insert(y);
            } else if let Some(first) = start.take()
                && y - first >= 10
            {
                rows.push((first, y));
            }
        }
        // A clipped first or last row cannot establish full card identity.
        if rows.len() < 3 || rows.first()?.0 == 0 || rows.last()?.1 == HEIGHT {
            return None;
        }
        Some(Self { pixels, rows, slot })
    }

    /// Recognize a dark confirmation panel over the same centred card.
    ///
    /// This preserves a visit's selected snapshot during the transition. It must not be used
    /// as identity evidence for a comparison or a player's choice.
    pub(super) fn dimmed_continuation(&self, image: &ImageView<'_>) -> bool {
        if self.slot != 1
            || image.width() < 1280
            || u64::from(image.width()) * 9 != u64::from(image.height()) * 16
            || image.format() == PixelFormat::Gray8
        {
            return false;
        }
        let scale = image.width() as f32 / 2560.0;
        let mut matched = 0;
        for &(top, bottom) in &self.rows {
            let mut reference = Vec::with_capacity((bottom - top) * WIDTH);
            let mut candidate = Vec::with_capacity((bottom - top) * WIDTH);
            for y in top..bottom {
                for x in 0..WIDTH {
                    let Some(value) =
                        sample(image, (1100 + x) as f32 * scale, (845 + y) as f32 * scale)
                    else {
                        return false;
                    };
                    reference.push(self.pixels[y * WIDTH + x]);
                    candidate.push(value);
                }
            }
            // The dark modal leaves the body text visible. Reject bright card layouts, and
            // ignore any band hidden by the panel instead of interpreting it as text.
            if candidate.iter().filter(|value| **value > 20.0).count() * 100 > candidate.len() {
                return false;
            }
            let count = reference.len() as f32;
            let reference_mean = reference.iter().sum::<f32>() / count;
            let candidate_mean = candidate.iter().sum::<f32>() / count;
            let mut dot = 0.0;
            let mut reference_energy = 0.0;
            let mut candidate_energy = 0.0;
            for (reference, candidate) in reference.iter().zip(&candidate) {
                let reference = reference - reference_mean;
                let candidate = candidate - candidate_mean;
                dot += reference * candidate;
                reference_energy += reference * reference;
                candidate_energy += candidate * candidate;
            }
            if reference_energy > 1000.0
                && candidate_energy > 100.0
                && dot > 0.85 * (reference_energy * candidate_energy).sqrt()
            {
                matched += 1;
            }
        }
        matched >= 4
    }

    /// Require every measured row and each independently separated ink segment to agree.
    pub(super) fn same_card(&self, other: &Self) -> bool {
        self.matches(other, false, false)
    }

    pub(super) fn same_comparison_card(&self, other: &Self) -> bool {
        self.matches(
            other,
            matches!((self.slot, other.slot), (1, 2) | (2, 1)),
            true,
        )
    }

    /// Compare a previously verified card against a fresh frame, allowing extra detected
    /// artwork bands only above the entire saved signature. Callers must also confirm the
    /// title and any surviving OCR values before reusing a complete roll.
    pub(super) fn same_comparison_card_allow_leading_art(&self, other: &Self) -> bool {
        let Some(extra) = other.rows.len().checked_sub(self.rows.len()) else {
            return false;
        };
        if extra > 0 && other.rows[extra - 1].1 >= self.rows[0].0 {
            return false;
        }
        self.matches_rows(
            other,
            &other.rows[extra..],
            matches!((self.slot, other.slot), (1, 2) | (2, 1)),
            true,
        )
    }

    fn matches(&self, other: &Self, allow_edge_tail: bool, comparison: bool) -> bool {
        self.matches_rows(other, &other.rows, allow_edge_tail, comparison)
    }

    fn matches_rows(
        &self,
        other: &Self,
        rows: &[(usize, usize)],
        allow_edge_tail: bool,
        comparison: bool,
    ) -> bool {
        if self.rows.len() != rows.len() {
            return false;
        }
        for (index, (&(a, b), &(c, d))) in self.rows.iter().zip(rows).enumerate() {
            let final_tail =
                allow_edge_tail && index + 1 == self.rows.len() && (4..=8).contains(&b.abs_diff(d));
            if a.abs_diff(c) > 3 || (b.abs_diff(d) > 3 && !final_tail) {
                return false;
            }
            let top = a.min(c).saturating_sub(1);
            let bottom = (b.max(d) + 1).min(HEIGHT);
            let overlap = final_tail.then_some((a.max(c).saturating_sub(1), b.min(d)));
            let isolated_speck = comparison
                && self.slot == 1
                && other.slot == 1
                && index + 1 == self.rows.len()
                && a == c
                && b == d;
            if !self.same_row(other, top, bottom, overlap, isolated_speck) {
                return false;
            }
        }
        true
    }

    fn same_row(
        &self,
        other: &Self,
        top: usize,
        bottom: usize,
        edge_overlap: Option<(usize, usize)>,
        isolated_speck: bool,
    ) -> bool {
        let mut columns = vec![false; WIDTH];
        for (x, column) in columns.iter_mut().enumerate() {
            let strength: f32 = (top..bottom)
                .map(|y| self.pixels[y * WIDTH + x] + other.pixels[y * WIDTH + x])
                .sum();
            *column = strength > 30.0;
        }
        let mut start = None;
        let mut segments = 0;
        for (x, is_active) in columns.iter().copied().chain([false]).enumerate() {
            if is_active {
                start.get_or_insert(x);
            } else if let Some(first) = start.take() {
                let left = first.saturating_sub(1);
                let right = (x + 1).min(WIDTH);
                let mut dot = 0.0;
                let mut a = 0.0;
                let mut b = 0.0;
                for y in top..bottom {
                    for col in left..right {
                        let lhs = self.pixels[y * WIDTH + col];
                        let rhs = other.pixels[y * WIDTH + col];
                        dot += lhs * rhs;
                        a += lhs * lhs;
                        b += rhs * rhs;
                    }
                }
                if a.max(b) > 200.0 {
                    segments += 1;
                    let min_score = if a.max(b) > 2000.0 { 0.84 } else { 0.70 };
                    if a.min(b) < 10.0 || dot < min_score * (a * b).sqrt() {
                        // A filmed card outline can leave one weak, isolated column well
                        // outside the centered final line. Never discard nearby printed ink.
                        if isolated_speck
                            && first <= 16
                            && x == first + 1
                            && a.min(b) < 10.0
                            && a.max(b) <= 1200.0
                            && !columns[x..(x + 64).min(WIDTH)].iter().any(|v| *v)
                        {
                            segments -= 1;
                            continue;
                        }
                        // The dim card's lower frame can overlap the left edge of the last
                        // line. Compare the shared row there; keep full-height checks for all
                        // other segments, including the printed digits and decimal points.
                        let Some((overlap_top, overlap_bottom)) =
                            edge_overlap.filter(|_| first == 0 && x <= 32)
                        else {
                            return false;
                        };
                        let (mut dot, mut a, mut b) = (0.0, 0.0, 0.0);
                        for y in overlap_top..overlap_bottom {
                            for col in left..right {
                                let lhs = self.pixels[y * WIDTH + col];
                                let rhs = other.pixels[y * WIDTH + col];
                                dot += lhs * rhs;
                                a += lhs * lhs;
                                b += rhs * rhs;
                            }
                        }
                        if a.min(b) < 10.0 || dot < min_score * (a * b).sqrt() {
                            return false;
                        }
                    }
                }
            }
        }
        segments >= 2
    }
}

fn sample(image: &ImageView<'_>, x: f32, y: f32) -> Option<f32> {
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    if x0 + 1 >= image.width() || y0 + 1 >= image.height() {
        return None;
    }
    let energy = |x: u32, y: u32| {
        let bpp = image.format().bytes_per_pixel();
        let row = image.row(y);
        let at = x as usize * bpp;
        let red = f32::from(row[at]);
        let green = f32::from(row[at + 1]);
        let blue = f32::from(row[at + 2]);
        (red - green).max(0.0).min((blue - green).max(0.0) / 1.5)
    };
    let dx = x - x0 as f32;
    let dy = y - y0 as f32;
    let top = energy(x0, y0) * (1.0 - dx) + energy(x0 + 1, y0) * dx;
    let bottom = energy(x0, y0 + 1) * (1.0 - dx) + energy(x0 + 1, y0 + 1) * dx;
    Some(top * (1.0 - dy) + bottom * dy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn pixels(name: &str) -> (u32, u32, Vec<u8>) {
        let root =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../recognize/tests/fixtures/riven-cycle");
        let png =
            corpus_test_data::decode_png(&std::fs::read(root.join(format!("{name}.png"))).unwrap())
                .unwrap();
        (png.width, png.height, png.rgba().unwrap())
    }

    fn ink(name: &str, slot: usize) -> CardInk {
        let (width, height, data) = pixels(name);
        let image =
            ImageView::new(width, height, width as usize * 4, PixelFormat::Rgba8, &data).unwrap();
        CardInk::measure(&image, slot).unwrap()
    }

    #[test]
    fn compares_real_current_through_both_focus_positions() {
        let current = ink("before2", 1);
        assert!(current.same_card(&ink("comparison", 1)));
        assert!(current.same_card(&ink("comparison2", 0)));
        assert!(!current.same_card(&ink("comparison2", 1)));
    }

    #[test]
    fn leading_art_keeps_every_verified_cinta_printed_row() {
        let (width, height, original) = pixels("cinta-new-focused");
        fn view(data: &[u8], width: u32, height: u32) -> ImageView<'_> {
            ImageView::new(width, height, width as usize * 4, PixelFormat::Rgba8, data).unwrap()
        }
        let saved = CardInk::measure(&view(&original, width, height), 1).unwrap();
        let mut animated = original.clone();
        for row in 0..20 {
            let start = ((650 + row) * width as usize + 1100) * 4;
            let end = start + 360 * 4;
            let destination = ((855 + row) * width as usize + 1100) * 4;
            animated[destination..destination + 360 * 4].copy_from_slice(&original[start..end]);
        }
        let observed = CardInk::measure(&view(&animated, width, height), 1).unwrap();
        assert!(!saved.same_comparison_card(&observed));
        assert!(saved.same_comparison_card_allow_leading_art(&observed));
        assert!(!observed.same_comparison_card_allow_leading_art(&saved));

        let mut changed_digit = animated.clone();
        for y in 1063..1085 {
            for x in 1215..1226 {
                let offset = (y * width as usize + x) * 4;
                changed_digit[offset..offset + 3].fill(0);
            }
        }
        let changed = CardInk::measure(&view(&changed_digit, width, height), 1).unwrap();
        assert!(!saved.same_comparison_card_allow_leading_art(&changed));

        let mut missing = observed.clone();
        missing.rows.pop();
        assert!(!saved.same_comparison_card_allow_leading_art(&missing));
        let mut extra_body = observed.clone();
        extra_body.rows.push((240, 250));
        assert!(!saved.same_comparison_card_allow_leading_art(&extra_body));
        let mut added_intermediate = observed.clone();
        added_intermediate.rows.insert(2, (175, 185));
        assert!(!saved.same_comparison_card_allow_leading_art(&added_intermediate));
    }

    #[test]
    fn comparison_new_edge_glow_preserves_multiplier_and_digits() {
        let centered = ink("comparison2", 1);
        let dimmed = ink("comparison", 2);
        assert!(centered.same_comparison_card(&dimmed));
        let mut missing_multiplier = dimmed.clone();
        for y in 218..238 {
            for x in 12..23 {
                missing_multiplier.pixels[y * WIDTH + x] = 0.0;
            }
        }
        assert!(!centered.same_comparison_card(&missing_multiplier));
        let mut missing_digit = dimmed;
        for y in 218..238 {
            for x in 30..45 {
                missing_digit.pixels[y * WIDTH + x] = 0.0;
            }
        }
        assert!(!centered.same_comparison_card(&missing_digit));
    }

    #[test]
    fn compares_the_selected_new_card_after_choice() {
        assert!(ink("comparison2", 1).same_card(&ink("after", 1)));
    }

    #[test]
    fn centered_comparison_ignores_only_isolated_weak_final_outline() {
        let mut original = ink("before2", 1);
        let (top, bottom) = *original.rows.last().unwrap();
        // Remove the fixture's peripheral frame, leaving its real centered line intact.
        for y in top.saturating_sub(1)..(bottom + 1).min(HEIGHT) {
            for x in 0..80 {
                original.pixels[y * WIDTH + x] = 0.0;
            }
        }
        // A shared peripheral outline may precede the isolated changing column.
        for y in top..top + 4 {
            for x in 0..11 {
                original.pixels[y * WIDTH + x] = 15.5;
            }
        }
        let mut filmed = original.clone();
        for y in top..top + 4 {
            filmed.pixels[y * WIDTH + 12] = 15.5;
        }
        assert!(original.same_comparison_card(&filmed));
        assert!(filmed.same_comparison_card(&original));
        assert!(!original.same_card(&filmed));

        let mut changed_outline = filmed.clone();
        for y in top..top + 4 {
            for x in 0..11 {
                changed_outline.pixels[y * WIDTH + x] = 0.0;
            }
        }
        assert!(!original.same_comparison_card(&changed_outline));

        let mut nearby = filmed.clone();
        for y in top..top + 4 {
            nearby.pixels[y * WIDTH + 13] = 15.5;
        }
        assert!(!original.same_comparison_card(&nearby));
        let mut strong = filmed.clone();
        strong.pixels[top * WIDTH + 12] = 40.0;
        assert!(!original.same_comparison_card(&strong));
        let mut shifted_row = filmed.clone();
        shifted_row.rows.last_mut().unwrap().1 += 1;
        assert!(!original.same_comparison_card(&shifted_row));
        let mut changed = filmed.clone();
        for y in 91..112 {
            for x in 49..64 {
                changed.pixels[y * WIDTH + x] = changed.pixels[y * WIDTH + x + 17];
            }
        }
        assert!(!original.same_comparison_card(&changed));
        let mut missing_continuation = filmed.clone();
        for y in top..bottom {
            for x in 100..180 {
                missing_continuation.pixels[y * WIDTH + x] = 0.0;
            }
        }
        assert!(!original.same_comparison_card(&missing_continuation));
    }

    #[test]
    fn rejects_changed_digit_and_missing_rows() {
        let original = ink("before2", 1);
        let mut changed = ink("comparison2", 0);
        // Replace a printed digit with its neighbouring digit in the same measured row.
        for y in 91..112 {
            for x in 49..64 {
                changed.pixels[y * WIDTH + x] = changed.pixels[y * WIDTH + x + 17];
            }
        }
        assert!(!original.same_card(&changed));

        let mut changed_decimal = ink("comparison2", 0);
        for y in 91..112 {
            for x in 84..88 {
                changed_decimal.pixels[y * WIDTH + x] = 0.0;
            }
        }
        assert!(!original.same_card(&changed_decimal));

        let mut edge = ink("comparison2", 0);
        for y in 91..112 {
            for x in 350..355 {
                edge.pixels[y * WIDTH + x] = 0.0;
            }
        }
        assert!(!original.same_card(&edge));

        let mut obscured = ink("comparison2", 0);
        for y in 218..239 {
            for x in 0..10 {
                obscured.pixels[y * WIDTH + x] = if y % 3 == 0 { 180.0 } else { 0.0 };
            }
        }
        assert!(
            !original.same_card(&obscured),
            "changed edge evidence must not be ignored"
        );

        let mut missing = ink("comparison2", 0);
        missing.rows.pop();
        assert!(!original.same_card(&missing));
    }

    #[test]
    fn confirmation_preserves_only_the_matching_selected_card() {
        let current = ink("before2", 1);
        for (name, expected) in [
            ("confirm", true),
            ("mods", false),
            ("before2", false),
            ("comparison", false),
            ("comparison2", false),
            ("after", false),
        ] {
            let (width, height, data) = pixels(name);
            let image =
                ImageView::new(width, height, width as usize * 4, PixelFormat::Rgba8, &data)
                    .unwrap();
            assert_eq!(current.dimmed_continuation(&image), expected, "{name}");
        }
        let (width, height, data) = pixels("confirm");
        let image =
            ImageView::new(width, height, width as usize * 4, PixelFormat::Rgba8, &data).unwrap();
        assert!(!ink("after", 1).dimmed_continuation(&image));
        assert!(!ink("comparison2", 0).dimmed_continuation(&image));
    }

    #[test]
    fn confirmation_and_unsupported_geometry_provide_no_identity() {
        let (width, height, data) = pixels("confirm");
        let image =
            ImageView::new(width, height, width as usize * 4, PixelFormat::Rgba8, &data).unwrap();
        assert!(CardInk::measure(&image, 1).is_none());
        assert!(CardInk::measure(&image, 3).is_none());
    }
}
