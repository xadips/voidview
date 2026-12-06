//! Controlled comparison replays and center-clearance checks.
#[expect(
    dead_code,
    reason = "the shared fixture includes helpers for other tests"
)]
mod common;

use common::display;
use overlay::view::{RivenRecommendation, RivenRollDetails};
use overlay::{DrawOp, Renderer, Rgba8, RivenStatView, RivenView, riven_scene};
use std::path::PathBuf;

fn stat(
    text: &str,
    grade: Option<&str>,
    curse: Option<bool>,
    quality: Option<u8>,
) -> RivenStatView {
    RivenStatView {
        text: text.into(),
        grade: grade.map(str::to_owned),
        curse,
        quality,
        ..Default::default()
    }
}

fn example(case: &str) -> RivenView {
    let guidance = RivenRollDetails {
        weapon: Some("Ether Daggers".into()),
        suffix: Some("Acri-tempiata".into()),
        rank: Some(8),
        verdict: Some("Excellent".into()),
        build: Some("Build 1 of 2".into()),
        advice_available: true,
        positives: vec![
            RivenRecommendation {
                text: "Critical Damage / Critical Chance".into(),
                matched: true,
            },
            RivenRecommendation {
                text: "Damage to Grineer / Damage to Corrupted".into(),
                matched: false,
            },
            RivenRecommendation {
                text: "Attack Speed / Heavy Attack Efficiency".into(),
                matched: false,
            },
        ],
        negatives: vec![RivenRecommendation {
            text: "Damage to Infested / Weapon Recoil".into(),
            matched: true,
        }],
    };
    let old = vec![
        stat("+104.5% Critical Damage", Some("A+"), Some(false), Some(94)),
        stat("+178.8% Melee Damage", Some("B-"), Some(false), Some(52)),
        stat("+9.2s Combo Duration", Some("C"), Some(false), Some(35)),
        stat(
            "-96.6% Chance to Gain Combo Count",
            Some("A"),
            Some(true),
            Some(87),
        ),
    ];
    let new = vec![
        stat("+135.8% Heat", Some("B"), Some(false), Some(65)),
        stat("x1.7 Damage to Grineer", None, Some(false), None),
        stat(
            "x0.71 Damage to Infested",
            Some("A+"),
            Some(true),
            Some(100),
        ),
    ];
    let mut view = RivenView {
        old,
        new,
        old_complete: true,
        new_complete: true,
        old_details: Box::new(guidance.clone()),
        new_details: Box::new(guidance),
        ..Default::default()
    };
    if case == "matched" {
        view.old[0].identity = Some("critical_damage".into());
        view.old[1].identity = Some("damage".into());
        view.new = vec![
            view.old[1].clone(),
            view.old[0].clone(),
            view.new[0].clone(),
        ];
        view.new[1].text = "+120.0% Critical Damage".into();
        view.new[1].grade = None;
        view.new[1].quality = None;
    }
    if case == "partial" {
        view.new_complete = false;
        view.new_details.advice_available = false;
    }
    if case == "long" {
        for (i, row) in view.old.iter_mut().enumerate() {
            row.identity = Some(format!("old-{i}"));
        }
        view.new = (0..4).map(|i| stat(&format!("+123.4% Unusually Long Different Attribute Name {i} With Additional Descriptive Qualifier"),None,None,None)).collect();
        for (i, row) in view.new.iter_mut().enumerate() {
            row.identity = Some(format!("new-{i}"));
        }
        view.old_details.positives = (0..8).map(|i| RivenRecommendation { text: format!("Recommendation {i} with a long multiword explanation and alternative to be bounded"), matched: false }).collect();
        view.old_details.negatives = view.old_details.positives.clone();
        view.new_details = view.old_details.clone();
    }
    view
}

fn png(path: PathBuf, width: u32, height: u32, rgba: &[u8]) {
    let mut straight = rgba.to_vec();
    for p in straight.as_chunks_mut::<4>().0 {
        let a = u16::from(p[3]);
        for c in &mut p[..3] {
            if let Some(value) = (u16::from(*c) * 255 + a / 2).checked_div(a) {
                *c = value.min(255) as u8;
            }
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

#[test]
fn cycle_quality_draws_a_bar_even_without_preview_range_labels() {
    let d = display("1080p");
    let mut view = example("shared");
    view.new[1].grade = Some("C".into());
    view.new[1].quality = None;
    let mut renderer = Renderer::new();
    let without = riven_scene(
        d.placement.buffer(),
        &d.placement.hud(),
        &view,
        renderer.text(),
    );
    let count = without.ops().len();
    view.new[1].quality = Some(27);
    let with = riven_scene(
        d.placement.buffer(),
        &d.placement.hud(),
        &view,
        renderer.text(),
    );
    assert_eq!(
        with.ops().len(),
        count + 3,
        "track, fill and marker must be drawn"
    );
}

#[test]
fn replays_keep_the_game_center_clear() {
    for size_name in ["1080p", "1440p", "x1.5"] {
        let d = display(size_name);
        let size = d.placement.buffer();
        let hud = d.placement.hud();
        for case in ["shared", "partial", "long", "matched"] {
            let mut renderer = Renderer::new();
            let list = riven_scene(size, &hud, &example(case), renderer.text());
            list.validate().unwrap();
            let plates = list
                .ops()
                .iter()
                .filter_map(|op| match op {
                    DrawOp::Rect {
                        rect,
                        fill: Some(color),
                        ..
                    } if *color == Rgba8::new(19, 20, 23, 255)
                        && (rect.width - hud.len(410.0)).abs() < 1.0 =>
                    {
                        Some(*rect)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(plates.len(), 2);
            for p in &plates {
                assert!(
                    p.x >= 0.0
                        && p.y >= 0.0
                        && p.right() <= size.width as f32 + 1.0
                        && p.bottom() <= size.height as f32 + 1.0,
                    "panel outside display for {size_name} {case}: {p:?}"
                );
            }
            for text in list.ops().iter().filter_map(|op| match op {
                DrawOp::Text(run) => Some(run),
                _ => None,
            }) {
                let bounds = text.bounds();
                assert!(
                    plates.iter().any(|p| bounds.x >= p.x - 1.0
                        && bounds.right() <= p.right() + 1.0
                        && bounds.y >= p.y - 1.0
                        && bounds.bottom() <= p.bottom() + 1.0),
                    "text outside panel for {size_name} {case}: {text:?}"
                );
            }
            renderer.render_full(&list).unwrap();
            let rgba = renderer.rgba().unwrap();
            let left = hud.x_from_centre(430.0).ceil().max(0.0) as usize;
            let right = hud.x_from_centre(1490.0).floor().min(size.width as f32) as usize;
            for y in 0..size.height as usize {
                for x in left..right {
                    assert_eq!(
                        rgba[(y * size.width as usize + x) * 4 + 3],
                        0,
                        "center touched at {x},{y}: {size_name} {case}"
                    );
                }
            }
            if let Some(dir) = std::env::var_os("VOIDVIEW_RIVEN_REPLAY_DIR") {
                png(
                    PathBuf::from(dir).join(format!("{size_name}-{case}.png")),
                    size.width,
                    size.height,
                    rgba,
                );
            }
        }
    }
}
