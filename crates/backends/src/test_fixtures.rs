//! Shared pixel fixtures for tests.

use recognize::ImageView;

pub(crate) fn rectangle(pixels: &mut [u8], x: u32, y: u32, width: u32, height: u32, rgb: [u8; 3]) {
    for y in y / 2..(y + height) / 2 {
        for x in x / 2..(x + width) / 2 {
            let at = ((y * 1280 + x) * 3) as usize;
            pixels[at..at + 3].copy_from_slice(&rgb);
        }
    }
}

pub(crate) fn card() -> Vec<u8> {
    let mut pixels = vec![20; 1280 * 720 * 3];
    rectangle(&mut pixels, 1263, 511, 34, 6, [245, 240, 250]);
    rectangle(&mut pixels, 1268, 520, 25, 6, [245, 240, 250]);
    rectangle(&mut pixels, 1276, 534, 9, 6, [245, 240, 250]);
    rectangle(&mut pixels, 1122, 725, 6, 10, [220, 210, 235]);
    rectangle(&mut pixels, 1432, 725, 6, 10, [220, 210, 235]);
    for i in 0..8 {
        rectangle(&mut pixels, 1218 + i * 17, 950, 5, 5, [145, 205, 240]);
    }
    for i in 0..4 {
        rectangle(&mut pixels, 1145, 734 + i * 28, 180, 12, [190, 100, 210]);
    }
    pixels
}

pub(crate) fn frame(pixels: &[u8]) -> ImageView<'_> {
    ImageView::new(1280, 720, 1280 * 3, recognize::PixelFormat::Rgb8, pixels).unwrap()
}
