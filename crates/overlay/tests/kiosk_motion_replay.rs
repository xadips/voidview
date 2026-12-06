//! Synthetic rapid-scroll replay through the production motion, scene and renderer.
#[expect(
    dead_code,
    reason = "the shared fixture module serves other overlay tests"
)]
mod common;

use common::{display, kiosk_named};
use overlay::{
    DrawList, DrawOp, Icon, KioskMastery, KioskMasteryStatus, KioskMotion, Renderer, kiosk_scene,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn save_png(path: PathBuf, width: u32, height: u32, rgba: &[u8]) {
    let mut straight = rgba.to_vec();
    for p in straight.as_chunks_mut::<4>().0 {
        let a = u16::from(p[3]);
        for c in &mut p[..3] {
            *c = (u16::from(*c) * 255 + a / 2)
                .checked_div(a)
                .unwrap_or(0)
                .min(255) as u8;
        }
    }
    let mut e = png::Encoder::new(std::fs::File::create(path).unwrap(), width, height);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.write_header()
        .unwrap()
        .write_image_data(&straight)
        .unwrap();
}

fn texts(list: &DrawList) -> Vec<&str> {
    list.ops()
        .iter()
        .filter_map(|op| match op {
            DrawOp::Text(run) => Some(run.text.as_str()),
            _ => None,
        })
        .collect()
}

// Every chip begins with its filled plate. Text appears twice (shadow and foreground),
// while its currency mark must appear exactly once.
fn chip_ops(list: &DrawList) -> Vec<&[DrawOp]> {
    let ops = list.ops();
    let starts: Vec<_> = ops
        .iter()
        .enumerate()
        .filter_map(|(index, op)| match op {
            DrawOp::Rect { fill: Some(_), .. } => Some(index),
            _ => None,
        })
        .collect();
    starts
        .iter()
        .enumerate()
        .map(|(index, start)| &ops[*start..starts.get(index + 1).copied().unwrap_or(ops.len())])
        .collect()
}

fn assert_marked_chip(ops: &[DrawOp], expected: &str) {
    assert_eq!(
        ops.iter()
            .filter(|op| matches!(
                op,
                DrawOp::Icon {
                    icon: Icon::Platinum,
                    ..
                }
            ))
            .count(),
        1,
        "one platinum symbol per chip"
    );
    assert!(!ops.iter().any(|op| matches!(
        op,
        DrawOp::Icon {
            icon: Icon::Ducat,
            ..
        }
    )));
    assert_eq!(
        ops.iter()
            .filter(|op| matches!(op, DrawOp::Text(run) if run.text == expected))
            .count(),
        2,
        "one value plus its text shadow"
    );
}

#[test]
fn fast_scroll_clips_grid_keeps_basket_and_repaints_every_frame() {
    for display_name in ["1080p", "1440p", "x1.5"] {
        let d = display(display_name);
        let (hud, size) = (d.placement.hud(), d.placement.buffer());
        let (mut view, _) = kiosk_named("kiosk-scroll");
        view.scroll_dy = 0.0;
        view.cells[0].platinum = Some(42);
        view.cells[1].platinum = None;
        view.cells[2].platinum = None;
        view.cells[2].mastery = Some(KioskMastery { held: 12, uses: 2 });
        view.mastery = KioskMasteryStatus::Live;
        view.basket[0].platinum = Some(42);
        view.basket[3].platinum = None;
        view.validate().unwrap();
        let start = Instant::now();
        let mut motion = KioskMotion::new();
        motion.show(&view, start);
        motion.step(start + Duration::from_millis(200));
        let mut incremental = Renderer::new();
        let mut full = Renderer::new();
        let mut previous: Option<DrawList> = None;
        let mut basket: Option<Vec<u8>> = None;
        let mut rendered = 0;
        let mut record = |label: &str, motion: &KioskMotion| {
            let frame = motion.frame();
            let list = kiosk_scene(size, &hud, &view, frame, full.text());
            list.validate().unwrap();
            if label == "00-start" {
                let chips = chip_ops(&list);
                let priced: Vec<_> = chips
                    .iter()
                    .filter(|chip| {
                        chip.iter()
                            .any(|op| matches!(op, DrawOp::Text(run) if run.text == "42"))
                    })
                    .collect();
                assert_eq!(priced.len(), 2, "grid and basket each show 42");
                assert_eq!(priced.iter().filter(|chip| matches!(chip.first(), Some(DrawOp::Rect { rect, .. }) if rect.x >= hud.x_from_centre(1310.0))).count(), 1, "one price is in the basket");
                for chip in &priced {
                    assert_marked_chip(chip, "42");
                }
                assert!(!texts(&list).contains(&"42p"));
                let basket_unknown: Vec<_> = chips.iter().filter(|chip| {
                    matches!(chip.first(), Some(DrawOp::Rect { rect, .. }) if rect.x >= hud.x_from_centre(1310.0))
                        && chip.iter().any(|op| matches!(op, DrawOp::Text(run) if run.text == "—"))
                }).collect();
                assert_eq!(
                    basket_unknown.len(),
                    2,
                    "unknown basket row and matched total"
                );
                for chip in &basket_unknown {
                    assert_marked_chip(chip, "—");
                }
                assert_eq!(
                    basket_unknown
                        .iter()
                        .filter(|chip| chip
                            .iter()
                            .any(|op| matches!(op, DrawOp::Text(run) if run.text == "MATCHED")))
                        .count(),
                    1
                );
                assert!(texts(&list).contains(&"UNMASTERED"));
            }
            let damage = overlay::damage::damage(previous.as_ref(), &list);
            incremental.render(&list, damage).unwrap();
            full.render_full(&list).unwrap();
            assert_eq!(
                incremental.rgba(),
                full.rgba(),
                "incremental mismatch {display_name} {label}"
            );
            let rgba = full.rgba().unwrap();
            let width = size.width as usize;
            let (x0, x1) = (
                hud.x_from_centre(70.0).ceil().max(0.0) as usize,
                hud.x_from_centre(1310.0).floor().min(size.width as f32) as usize,
            );
            let (top, bottom) = (
                hud.y(193.0).floor().max(0.0) as usize,
                hud.y(983.0).ceil().min(size.height as f32) as usize,
            );
            if label == "01-edge" {
                assert!(199.0 + frame.scroll_dy < 193.0);
                assert!(
                    rgba[(top * width + x0) * 4..(top * width + x1) * 4]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|p| p[3] != 0),
                    "expected a partially clipped chip"
                );
            }
            for y in (0..top).chain(bottom..size.height as usize) {
                assert!(
                    rgba[(y * width + x0) * 4..(y * width + x1) * 4]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|p| p[3] == 0),
                    "grid escaped clip {display_name} {label} y={y}"
                );
            }
            // Basket is right of the grid and stays pixel-identical while visible at full opacity.
            let bx = hud.x_from_centre(1400.0).floor().max(0.0) as usize;
            let ex = hud.x_from_centre(1920.0).ceil().min(size.width as f32) as usize;
            let mut region = Vec::new();
            for y in 0..size.height as usize {
                region.extend_from_slice(&rgba[(y * width + bx) * 4..(y * width + ex) * 4]);
            }
            if frame.opacity == 1.0 {
                if let Some(first) = &basket {
                    assert_eq!(&region, first, "basket moved {display_name} {label}");
                } else {
                    assert!(region.as_chunks::<4>().0.iter().any(|p| p[3] != 0));
                    basket = Some(region);
                }
            }
            if let Some(dir) = std::env::var_os("VOIDVIEW_KIOSK_REPLAY_DIR") {
                std::fs::create_dir_all(&dir).unwrap();
                save_png(
                    PathBuf::from(dir).join(format!("{display_name}-{label}.png")),
                    size.width,
                    size.height,
                    rgba,
                );
            }
            eprintln!(
                "{display_name} {label}: offset {:.2}, opacity {:.3}",
                frame.scroll_dy, frame.opacity
            );
            previous = Some(list);
            rendered += 1;
        };
        record("00-start", &motion);
        let mut target = 0.0;
        let mut prior_offset = 0.0;
        for (label, at, delta, frame_at) in [
            ("01-edge", 200, -32.0, 210),
            ("02-fast", 210, -78.0, 230),
            ("03-fast", 230, -95.0, 250),
            ("04-fast", 250, -125.0, 270),
            ("05-fast", 270, -95.0, 290),
        ] {
            motion.scroll(view.session, Some(delta), start + Duration::from_millis(at));
            motion.step(start + Duration::from_millis(frame_at));
            target += delta;
            assert!(motion.frame().scroll_dy < prior_offset && motion.frame().scroll_dy > target);
            prior_offset = motion.frame().scroll_dy;
            record(label, &motion);
        }
        for (label, at, frame_at) in [
            ("06-null", 290, 310),
            ("07-null", 310, 330),
            ("08-null", 330, 350),
        ] {
            motion.scroll(view.session, None, start + Duration::from_millis(at));
            motion.step(start + Duration::from_millis(frame_at));
            record(label, &motion);
        }
        motion.step(start + Duration::from_millis(450));
        assert_eq!(motion.frame().opacity, 0.0);
        record("09-unreadable", &motion);
        let mut settled = view.clone();
        settled.scroll_dy = -425.0;
        motion.show(&settled, start + Duration::from_millis(450));
        motion.step(start + Duration::from_millis(650));
        assert_eq!(motion.frame().opacity, 1.0);
        assert!((motion.frame().scroll_dy + 425.0).abs() < 0.05);
        record("10-recovered", &motion);
        assert_eq!(rendered, 11);
    }
}
