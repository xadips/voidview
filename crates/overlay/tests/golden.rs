//! Golden PNG tests: reward and kiosk scenes rendered at 1080p, 1440p, 4K (scale 1.0) and on a
//! 1.5-scale output with a windowed game (a fractional HUD frame).
//!
//! Each golden is the drawn bounds of the scene, cropped, with its offset in a PNG text chunk.
//! Pixels are compared premultiplied with a small tolerance (per-channel delta and a budget of
//! pixels that exceed it). `VOIDVIEW_BLESS=1` rewrites the goldens; a mismatch writes the actual
//! image and a diff to `target/overlay-golden/`. `VOIDVIEW_PREVIEW=<dir>` also writes every scene
//! full size there, for looking at.

mod common;

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use capture::BufferSize;
use common::{display, kiosk_named, reward_named};
use overlay::{DrawList, Renderer, kiosk_scene, reward_scene};

const GOLDEN_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden");
const OUT_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/overlay-golden");
/// Largest allowed per-channel difference (premultiplied) before a pixel counts as different.
const CHANNEL_TOLERANCE: u8 = 3;
/// Different pixels allowed, as a share of the cropped area.
const PIXEL_BUDGET: f64 = 0.0005;

struct Cropped {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    /// Premultiplied RGBA.
    rgba: Vec<u8>,
}

fn crop(list: &DrawList, rgba: &[u8], size: BufferSize) -> Cropped {
    let bounds = list
        .bounds()
        .and_then(|b| b.to_buffer_rect(size))
        .expect("scene draws something");
    let mut out = Vec::with_capacity(bounds.width as usize * bounds.height as usize * 4);
    for row in bounds.y..bounds.y + bounds.height {
        let start = (row as usize * size.width as usize + bounds.x as usize) * 4;
        out.extend_from_slice(&rgba[start..start + bounds.width as usize * 4]);
    }
    Cropped {
        x: bounds.x,
        y: bounds.y,
        width: bounds.width,
        height: bounds.height,
        rgba: out,
    }
}

fn straight(rgba: &[u8]) -> Vec<u8> {
    let mut out = rgba.to_vec();
    for p in out.as_chunks_mut::<4>().0 {
        let a = u32::from(p[3]);
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    out
}

fn premultiplied(rgba: &[u8]) -> Vec<u8> {
    let mut out = rgba.to_vec();
    for p in out.as_chunks_mut::<4>().0 {
        let a = u32::from(p[3]);
        if a != 255 {
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * a + 127) / 255) as u8;
            }
        }
    }
    out
}

fn write_png(path: &Path, c: &Cropped, size: Option<BufferSize>) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    let file = BufWriter::new(File::create(path).expect("create png"));
    let mut enc = png::Encoder::new(file, c.width, c.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::High);
    enc.add_text_chunk("voidview-offset".into(), format!("{},{}", c.x, c.y))
        .expect("text");
    if let Some(s) = size {
        enc.add_text_chunk(
            "voidview-buffer".into(),
            format!("{}x{}", s.width, s.height),
        )
        .expect("text");
    }
    let mut writer = enc.write_header().expect("png header");
    writer
        .write_image_data(&straight(&c.rgba))
        .expect("png data");
}

fn read_png(path: &Path) -> Cropped {
    let bytes = fs::read(path).expect("open png");
    let image = corpus_test_data::decode_png(&bytes).expect("png frame");
    let (x, y) = image
        .text
        .iter()
        .find(|(key, _)| key == "voidview-offset")
        .and_then(|(_, value)| value.split_once(','))
        .and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)))
        .expect("offset chunk");
    assert_eq!(image.color, png::ColorType::Rgba);
    Cropped {
        x,
        y,
        width: image.width,
        height: image.height,
        rgba: premultiplied(&image.pixels),
    }
}

fn check(name: &str, list: &DrawList, renderer: &mut Renderer) {
    assert_eq!(list.validate(), Ok(()), "{name}");
    renderer.render_full(list).expect("render");
    let size = renderer.size().expect("size");
    let rgba = renderer.rgba().expect("pixels");
    if let Ok(dir) = std::env::var("VOIDVIEW_PREVIEW") {
        let full = Cropped {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
            rgba: rgba.to_vec(),
        };
        write_png(&PathBuf::from(dir).join(format!("{name}.png")), &full, None);
    }
    let actual = crop(list, rgba, size);
    // Currency scenes use artwork-specific goldens.
    let suffix = if list.ops().iter().any(|op| {
        matches!(
            op,
            overlay::DrawOp::Icon {
                icon: overlay::Icon::Platinum | overlay::Icon::Ducat,
                ..
            }
        )
    }) {
        "-art"
    } else {
        ""
    };
    let golden_path = PathBuf::from(GOLDEN_DIR).join(format!("{name}{suffix}.png"));
    if std::env::var_os("VOIDVIEW_BLESS").is_some() {
        write_png(&golden_path, &actual, Some(size));
        return;
    }
    assert!(
        golden_path.exists(),
        "{name}: no golden at {}; run with VOIDVIEW_BLESS=1",
        golden_path.display()
    );
    let golden = read_png(&golden_path);
    let out = PathBuf::from(OUT_DIR);
    if (golden.x, golden.y, golden.width, golden.height)
        != (actual.x, actual.y, actual.width, actual.height)
    {
        write_png(&out.join(format!("{name}.actual.png")), &actual, Some(size));
        panic!(
            "{name}: drawn bounds changed: golden {}x{} at ({}, {}), actual {}x{} at ({}, {})",
            golden.width,
            golden.height,
            golden.x,
            golden.y,
            actual.width,
            actual.height,
            actual.x,
            actual.y
        );
    }
    let pixels = || {
        actual
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(golden.rgba.as_chunks::<4>().0)
    };
    let differs = |a: &[u8; 4], g: &[u8; 4]| {
        a.iter()
            .zip(g)
            .any(|(a, g)| a.abs_diff(*g) > CHANNEL_TOLERANCE)
    };
    let different = pixels().filter(|(a, g)| differs(a, g)).count();
    let budget = (f64::from(actual.width) * f64::from(actual.height) * PIXEL_BUDGET) as usize;
    if different > budget {
        write_png(&out.join(format!("{name}.actual.png")), &actual, Some(size));
        let mut diff = vec![0u8; actual.rgba.len()];
        for (i, (a, g)) in pixels().enumerate() {
            if differs(a, g) {
                diff[i * 4..i * 4 + 4].copy_from_slice(&[255, 0, 255, 255]);
            } else if a[3] > 0 {
                diff[i * 4..i * 4 + 4].copy_from_slice(&[40, 40, 40, 255]);
            }
        }
        write_png(
            &out.join(format!("{name}.diff.png")),
            &Cropped {
                rgba: diff,
                ..actual
            },
            None,
        );
        panic!(
            "{name}: {different} pixels differ by more than {CHANNEL_TOLERANCE} (budget {budget}); see {}",
            out.display()
        );
    }
}

fn reward_case(scene: &str, display_name: &str) {
    let d = display(display_name);
    let view = reward_named(scene);
    let mut r = Renderer::new();
    let list = reward_scene(
        d.placement.buffer(),
        &d.placement.hud(),
        &view,
        1.0,
        r.text(),
    );
    check(&format!("{scene}@{display_name}"), &list, &mut r);
}

fn kiosk_case(scene: &str, display_name: &str) {
    let d = display(display_name);
    let (view, frame) = kiosk_named(scene);
    let mut r = Renderer::new();
    let list = kiosk_scene(
        d.placement.buffer(),
        &d.placement.hud(),
        &view,
        frame,
        r.text(),
    );
    check(&format!("{scene}@{display_name}"), &list, &mut r);
}

macro_rules! cases {
    ($fn:ident: $($test:ident => ($scene:expr, $display:expr)),+ $(,)?) => {
        $(#[test] fn $test() { $fn($scene, $display); })+
    };
}

cases! { reward_case:
    reward_1_1080p => ("reward-1", "1080p"),
    reward_2_1080p => ("reward-2", "1080p"),
    reward_3_mastery_1080p => ("reward-3-mastery", "1080p"),
    reward_4_sets_1080p => ("reward-4-sets", "1080p"),
    reward_4_plain_1080p => ("reward-4-plain", "1080p"),
    reward_4_unverified_1080p => ("reward-4-unverified", "1080p"),
    reward_empty_1080p => ("reward-empty", "1080p"),
    reward_4_sets_1440p => ("reward-4-sets", "1440p"),
    reward_4_sets_4k => ("reward-4-sets", "4k"),
    reward_4_sets_x15 => ("reward-4-sets", "x1.5"),
}

cases! { kiosk_case:
    kiosk_grid_1080p => ("kiosk-grid", "1080p"),
    kiosk_full_1080p => ("kiosk-full", "1080p"),
    kiosk_note_1080p => ("kiosk-note", "1080p"),
    kiosk_scroll_1080p => ("kiosk-scroll", "1080p"),
    kiosk_fade_1080p => ("kiosk-fade", "1080p"),
    kiosk_full_1440p => ("kiosk-full", "1440p"),
    kiosk_full_4k => ("kiosk-full", "4k"),
    kiosk_full_x15 => ("kiosk-full", "x1.5"),
}
