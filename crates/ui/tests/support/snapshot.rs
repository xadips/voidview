use i_slint_backend_testing::ElementHandle;
use slint::{Rgba8Pixel, SharedPixelBuffer};

/// Check a particular text descendant, including its placement and its actual painted glyphs.
/// `last_line` targets the bottom third of a multi-line label, such as the owned-relic route.
pub fn assert_text_ink(
    image: &SharedPixelBuffer<Rgba8Pixel>,
    card: &ElementHandle,
    index: usize,
    scale: f32,
    description: &str,
    last_line: bool,
) {
    let labels = card.query_descendants().match_id("Label::t").find_all();
    let text = labels
        .get(index)
        .unwrap_or_else(|| panic!("{description}: missing text {index}"));
    let (p, s) = (text.absolute_position(), text.size());
    let (cp, cs) = (card.absolute_position(), card.size());
    let epsilon = 1.0 / scale;
    assert!(
        s.width > 1.0
            && s.height > 1.0
            && p.x >= cp.x - epsilon
            && p.y >= cp.y - epsilon
            && p.x + s.width <= cp.x + cs.width + epsilon
            && p.y + s.height <= cp.y + cs.height + epsilon
            && p.x >= 0.0
            && p.y >= 0.0
            && (p.x + s.width) * scale <= image.width() as f32 + 1.0
            && (p.y + s.height) * scale <= image.height() as f32 + 1.0,
        "{description}: text {p:?} {s:?} is clipped by card {cp:?} {cs:?}"
    );
    let y = if last_line {
        p.y + s.height * 2.0 / 3.0
    } else {
        p.y
    };
    let x0 = (p.x * scale).floor().max(0.0) as usize;
    let x1 = ((p.x + s.width) * scale).ceil().min(image.width() as f32) as usize;
    let y0 = (y * scale).floor().max(0.0) as usize;
    let y1 = ((p.y + s.height) * scale).ceil().min(image.height() as f32) as usize;
    let ink = (y0..y1)
        .flat_map(|y| (x0..x1).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let pixel = image.as_slice()[y * image.width() as usize + x];
            pixel.r > 105 && pixel.g > 95 && pixel.b > 60
        })
        .count();
    assert!(
        ink >= 8,
        "{description}: only {ink} painted text pixels at scale {scale}"
    );
}
