use super::*;

// Missing calibrated ink only bypasses the changed-frame cooldown. OCR still decides whether
// a screen is supported; this measurement is never used to prove loss or authorize a grade.
pub(super) fn card_may_have_ink(image: &ImageView<'_>) -> bool {
    let bpp = match image.format() {
        PixelFormat::Rgb8 => 3,
        PixelFormat::Rgba8 => 4,
        PixelFormat::Gray8 => return true,
    };
    if recognize::riven::regions(image.width(), image.height(), Interface::Full).is_none() {
        return true;
    }
    let scale = |n: u32| (u64::from(n) * u64::from(image.width()) / 2560) as usize;
    let step = scale(4).max(1);
    for y in (scale(845)..scale(1100)).step_by(step) {
        let row = image.row(y as u32);
        for x in (scale(1100)..scale(1450)).step_by(step) {
            let at = x * bpp;
            let (r, g, b) = (row[at], row[at + 1], row[at + 2]);
            if r > 140 && r.saturating_sub(g) > 30 && b.saturating_sub(g) > 60 {
                return true;
            }
        }
    }
    false
}
