//! Renderer, text engine and layout behaviour (no goldens): damage-limited repaint equals a full
//! repaint, byte orders, whole-pixel text, geometry from the calibrated anchors, view semantics.

mod common;

use capture::{BufferRect, BufferSize};
use common::{display, kiosk_named, reward_named};
use overlay::{
    CopyError, CosmicText, Damage, DrawList, DrawListError, DrawOp, FontRole, Icon, KioskFrame,
    PixelOrder, PxPoint, PxRect, RenderError, Renderer, Rgba8, Stroke, TextStyle, Weight,
    kiosk_scene, reward_scene, strip_rect,
};

fn style(role: FontRole, weight: Weight, size: f32) -> TextStyle {
    TextStyle {
        role,
        weight,
        size_px: size,
        color: Rgba8::WHITE,
        letter_spacing_px: 0.0,
    }
}

fn texts(list: &DrawList) -> Vec<&str> {
    list.ops()
        .iter()
        .filter_map(|op| match op {
            // The kiosk chips' drop shadows repeat their text.
            DrawOp::Text(run) if run.style.color != Rgba8::new(0, 0, 0, 120) => {
                Some(run.text.as_str())
            }
            _ => None,
        })
        .collect()
}

fn rect_op(x: f32, y: f32, w: f32, h: f32, fill: Rgba8) -> DrawOp {
    DrawOp::Rect {
        rect: PxRect::new(x, y, w, h),
        radius: 0.0,
        fill: Some(fill),
        stroke: None,
    }
}

fn pixel(r: &Renderer, x: u32, y: u32) -> [u8; 4] {
    let size = r.size().expect("size");
    let i = ((y * size.width + x) * 4) as usize;
    r.rgba().expect("pixels")[i..i + 4]
        .try_into()
        .expect("pixel")
}

#[test]
fn currency_marks_at_scene_sizes_are_visible_faded_and_damage_safe() {
    let d = display("1080p");
    let mut renderer = Renderer::new();
    let reward = reward_scene(
        d.placement.buffer(),
        &d.placement.hud(),
        &reward_named("reward-1"),
        1.0,
        renderer.text(),
    );
    let (view, frame) = kiosk_named("kiosk-full");
    let kiosk = kiosk_scene(
        d.placement.buffer(),
        &d.placement.hud(),
        &view,
        frame,
        renderer.text(),
    );
    assert!(texts(&reward).contains(&"PLAT") && texts(&reward).contains(&"DUCATS"));
    assert!(
        texts(&kiosk)
            .iter()
            .any(|text| text.chars().all(|c| c.is_ascii_digit()))
    );

    for (scene, wanted) in [
        (&reward, Icon::Platinum),
        (&reward, Icon::Ducat),
        (&kiosk, Icon::Platinum),
    ] {
        let sizes: Vec<_> = scene
            .ops()
            .iter()
            .filter_map(|op| match op {
                DrawOp::Icon { icon, rect, .. } if *icon == wanted => {
                    Some((rect.width, rect.height))
                }
                _ => None,
            })
            .collect();
        assert!(!sizes.is_empty());
        for (width, height) in sizes {
            let rect = PxRect::new(8.0, 8.0, width, height);
            let icon = DrawOp::Icon {
                icon: wanted.clone(),
                rect,
                color: Rgba8::new(64, 160, 220, 255),
            };
            let mut full = DrawList::new(BufferSize::new(80, 80));
            full.push(icon.clone());
            renderer.render_full(&full).unwrap();
            let pixels = renderer.rgba().unwrap().to_vec();
            let peak = pixels
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| p[3])
                .max()
                .unwrap();
            assert!(
                peak > 80,
                "{wanted:?} at {width}x{height} has too little contrast"
            );
            assert!(pixels.as_chunks::<4>().0.iter().enumerate().all(|(i, p)| {
                let (x, y) = ((i % 80) as f32, (i / 80) as f32);
                p[3] == 0
                    || (x >= rect.x - 1.0
                        && x < rect.right() + 1.0
                        && y >= rect.y - 1.0
                        && y < rect.bottom() + 1.0)
            }));
            // A repaint through a small region crossing the mark must match the full frame.
            renderer
                .render(&full, Damage::Rect(BufferRect::new(10, 10, 3, 3)))
                .unwrap();
            if let Some((i, (actual, expected))) = renderer
                .rgba()
                .unwrap()
                .iter()
                .zip(&pixels)
                .enumerate()
                .find(|(_, (a, b))| a != b)
            {
                panic!(
                    "{wanted:?} {width}x{height} partial differs at ({}, {}) channel {}: {actual} != {expected}",
                    (i / 4) % 80,
                    (i / 4) / 80,
                    i % 4
                );
            }

            let mut faded = DrawList::new(BufferSize::new(80, 80));
            faded.layer(None, 0.5, |l| {
                l.layer(None, 0.5, |l| {
                    let mut op = icon.clone();
                    if let DrawOp::Icon { color, .. } = &mut op {
                        color.a = 128;
                    }
                    l.push(op);
                })
            });
            renderer.render_full(&faded).unwrap();
            for (a, b) in pixels
                .as_chunks::<4>()
                .0
                .iter()
                .zip(renderer.rgba().unwrap().as_chunks::<4>().0.iter())
            {
                assert!((i32::from(b[3]) - (f32::from(a[3]) / 8.0).round() as i32).abs() <= 3);
            }
        }
    }
}

#[test]
fn currency_scaled_art_matches_on_partial_repaints() {
    let mut list = DrawList::new(BufferSize::new(300, 300));
    list.push(DrawOp::Icon {
        icon: Icon::Ducat,
        rect: PxRect::new(4.25, 3.5, 260.0, 250.0),
        color: Rgba8::WHITE,
    });
    let mut renderer = Renderer::new();
    renderer.render_full(&list).unwrap();
    let full = renderer.rgba().unwrap().to_vec();
    renderer
        .render(&list, Damage::Rect(BufferRect::new(125, 124, 20, 20)))
        .unwrap();
    assert!(renderer.rgba().unwrap() == full);
}

#[test]
fn currency_art_uses_visible_svg_bounds_at_multiple_sizes() {
    for (icon, svg) in [
        (
            Icon::Platinum,
            &include_bytes!("../assets/platinum.svg")[..],
        ),
        (Icon::Ducat, &include_bytes!("../assets/ducats.svg")[..]),
    ] {
        let tree = resvg::usvg::Tree::from_data(svg, &resvg::usvg::Options::default()).unwrap();
        let bounds = tree.root().abs_layer_bounding_box();
        assert!(bounds.x() > 0.0 && bounds.width() < tree.size().width());
        for (width, height) in [(12, 12), (24, 23), (49, 46), (100, 100)] {
            let mut list = DrawList::new(BufferSize::new(width, height));
            list.push(DrawOp::Icon {
                icon: icon.clone(),
                rect: PxRect::new(0.0, 0.0, width as f32, height as f32),
                color: Rgba8::new(0, 0, 0, 255),
            });
            let mut renderer = Renderer::new();
            renderer.render_full(&list).unwrap();
            let scale = (width as f32 / bounds.width()).min(height as f32 / bounds.height());
            let x = (width as f32 - bounds.width() * scale) / 2.0 - bounds.x() * scale;
            let y = (height as f32 - bounds.height() * scale) / 2.0 - bounds.y() * scale;
            let mut expected = tiny_skia::Pixmap::new(width, height).unwrap();
            resvg::render(
                &tree,
                tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, x, y),
                &mut expected.as_mut(),
            );
            assert!(
                renderer.rgba().unwrap() == expected.data(),
                "{icon:?} at {width}x{height}"
            );
            assert!(
                expected
                    .data()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|p| p[3] > 128)
            );
        }
    }
}

#[test]
fn oversized_currency_applies_opacity_after_compositing_svg_paths() {
    let render = |alpha| {
        let mut list = DrawList::new(BufferSize::new(96, 96));
        list.push(DrawOp::Icon {
            icon: Icon::Platinum,
            rect: PxRect::new(-200.0, -200.0, 600.0, 600.0),
            color: Rgba8::new(255, 255, 255, alpha),
        });
        let mut renderer = Renderer::new();
        renderer.render_full(&list).unwrap();
        renderer.rgba().unwrap().to_vec()
    };
    let full = render(255);
    let half = render(128);
    assert!(full.as_chunks::<4>().0.iter().any(|p| p[3] > 128));
    for (a, b) in full
        .as_chunks::<4>()
        .0
        .iter()
        .zip(half.as_chunks::<4>().0.iter())
    {
        assert!((i32::from(b[3]) - (f32::from(a[3]) * 128.0 / 255.0).round() as i32).abs() <= 2);
    }
}

#[test]
fn every_op_paints() {
    let mut list = DrawList::new(BufferSize::new(120, 60));
    list.push(rect_op(0.0, 0.0, 20.0, 20.0, Rgba8::new(255, 0, 0, 255)));
    list.push(DrawOp::Rect {
        rect: PxRect::new(30.0, 0.0, 20.0, 20.0),
        radius: 6.0,
        fill: Some(Rgba8::new(0, 255, 0, 255)),
        stroke: Some(Stroke {
            color: Rgba8::new(0, 0, 255, 255),
            width: 4.0,
        }),
    });
    list.push(DrawOp::Line {
        from: PxPoint::new(0.0, 30.5),
        to: PxPoint::new(50.0, 30.5),
        stroke: Stroke {
            color: Rgba8::WHITE,
            width: 3.0,
        },
    });
    list.push(DrawOp::Icon {
        icon: Icon::Lozenge,
        rect: PxRect::new(60.0, 0.0, 24.0, 24.0),
        color: Rgba8::new(255, 255, 0, 255),
    });
    let mut r = Renderer::new();
    let run = overlay::place_text(
        r.text(),
        "Hi",
        &style(FontRole::Ui, Weight::Bold, 20.0),
        PxPoint::new(5.0, 55.0),
        overlay::HAlign::Start,
        overlay::VAlign::Baseline,
    );
    list.push(DrawOp::Text(run));
    r.render_full(&list).expect("render");
    assert_eq!(pixel(&r, 10, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&r, 40, 10), [0, 255, 0, 255]);
    assert_eq!(pixel(&r, 70, 12), [255, 255, 0, 255]);
    assert_eq!(pixel(&r, 25, 30)[3], 255, "line");
    assert_eq!(pixel(&r, 100, 40), [0, 0, 0, 0], "transparent clear");
    let text_ink: u32 = (35..60)
        .flat_map(|y| (0..40).map(move |x| (x, y)))
        .map(|(x, y)| u32::from(pixel(&r, x, y)[3]))
        .sum();
    assert!(text_ink > 1000, "text drew {text_ink}");
}

#[test]
fn layers_clip_and_fade() {
    let mut list = DrawList::new(BufferSize::new(100, 50));
    list.layer(Some(PxRect::new(10.0, 10.0, 30.0, 30.0)), 1.0, |l| {
        l.push(rect_op(
            0.0,
            0.0,
            100.0,
            50.0,
            Rgba8::new(255, 255, 255, 255),
        ));
    });
    list.layer(None, 0.5, |l| {
        l.push(rect_op(
            60.0,
            10.0,
            20.0,
            20.0,
            Rgba8::new(255, 255, 255, 255),
        ));
        l.push(rect_op(
            70.0,
            15.0,
            20.0,
            20.0,
            Rgba8::new(255, 255, 255, 255),
        ));
    });
    let mut r = Renderer::new();
    r.render_full(&list).expect("render");
    assert_eq!(pixel(&r, 20, 20), [255, 255, 255, 255]);
    assert_eq!(pixel(&r, 5, 20), [0, 0, 0, 0], "outside the clip");
    assert_eq!(pixel(&r, 50, 45), [0, 0, 0, 0], "outside the clip");
    // The group fades as one: the overlap of its two rectangles is not darker.
    let single = pixel(&r, 62, 12);
    let overlap = pixel(&r, 75, 20);
    assert!((i32::from(single[3]) - 128).abs() <= 1, "{single:?}");
    assert_eq!(single, overlap);
}

#[test]
fn invalid_lists_and_empty_sizes_are_errors() {
    let mut r = Renderer::new();
    let mut bad = DrawList::new(BufferSize::new(10, 10));
    bad.push(DrawOp::PopLayer);
    assert!(matches!(
        r.render(&bad, Damage::Full),
        Err(RenderError::Invalid(DrawListError::UnmatchedPop {
            index: 0
        }))
    ));
    assert!(matches!(
        r.render(&DrawList::new(BufferSize::new(0, 10)), Damage::Full),
        Err(RenderError::Invalid(DrawListError::EmptySize))
    ));
}

#[test]
fn damage_none_and_rect_results() {
    let mut r = Renderer::new();
    let mut a = DrawList::new(BufferSize::new(100, 100));
    a.push(rect_op(10.0, 10.0, 10.0, 10.0, Rgba8::WHITE));
    // The first render repaints everything whatever the damage says.
    assert_eq!(
        r.render(&a, Damage::None).expect("render"),
        Some(BufferRect::new(0, 0, 100, 100))
    );
    assert_eq!(r.render(&a, Damage::None).expect("render"), None);
    let mut b = a.clone();
    b.push(rect_op(50.0, 50.0, 10.0, 10.0, Rgba8::WHITE));
    // The contract's damage is the union of both bounds; the op-level one is the new rectangle.
    assert_eq!(
        b.damage(Some(&a)),
        Damage::Rect(BufferRect::new(10, 10, 50, 50))
    );
    let damage = overlay::damage::damage(Some(&a), &b);
    assert_eq!(damage, Damage::Rect(BufferRect::new(50, 50, 10, 10)));
    // The repainted region carries a one-pixel margin for antialiasing fringes.
    assert_eq!(
        r.render(&b, damage).expect("render"),
        Some(BufferRect::new(49, 49, 12, 12))
    );
    assert_eq!(pixel(&r, 55, 55), [255, 255, 255, 255]);
    // A size change repaints everything.
    let c = DrawList::new(BufferSize::new(50, 50));
    assert_eq!(
        r.render(&c, Damage::None).expect("render"),
        Some(BufferRect::new(0, 0, 50, 50))
    );
    assert_eq!(r.size(), Some(BufferSize::new(50, 50)));
}

/// Paints `a` fully, then `b` with only its damage against `a`, and compares every byte with a
/// fresh full paint of `b`.
fn assert_damage_equals_full(name: &str, a: &DrawList, b: &DrawList) {
    let mut fresh = Renderer::new();
    fresh.render_full(b).expect("render b full");
    let fine = overlay::damage::damage(Some(a), b);
    for (kind, damage) in [("contract", b.damage(Some(a))), ("op-level", fine)] {
        assert_incremental_matches(&format!("{name} ({kind})"), a, b, damage, &fresh);
    }
    // Never larger than the contract's.
    if let (Damage::Rect(f), Damage::Rect(c)) = (fine, b.damage(Some(a))) {
        assert!(
            f.x >= c.x && f.y >= c.y && f.right() <= c.right() && f.bottom() <= c.bottom(),
            "{name}: {f:?} outside {c:?}"
        );
    }
}

fn assert_incremental_matches(
    name: &str,
    a: &DrawList,
    b: &DrawList,
    damage: Damage,
    fresh: &Renderer,
) {
    let mut incremental = Renderer::new();
    incremental.render_full(a).expect("render a");
    incremental.render(b, damage).expect("render b");
    if incremental.rgba() != fresh.rgba() {
        let (x, y) = (
            incremental.rgba().expect("pixels"),
            fresh.rgba().expect("pixels"),
        );
        let width = a.size().width as usize;
        let first = x.iter().zip(y).position(|(p, q)| p != q).expect("differs");
        let count = x.iter().zip(y).filter(|(p, q)| p != q).count();
        panic!(
            "{name}: damage {damage:?} repaint differs from a full repaint: {count} bytes, first at pixel ({}, {}): {:?} vs {:?}",
            (first / 4) % width,
            (first / 4) / width,
            &x[first / 4 * 4..first / 4 * 4 + 4],
            &y[first / 4 * 4..first / 4 * 4 + 4]
        );
    }
    assert_ne!(damage, Damage::None, "{name}: the lists should differ");
}

#[test]
fn damage_limited_repaint_equals_full_repaint() {
    for display_name in ["1080p", "1440p", "x1.5"] {
        let d = display(display_name);
        let hud = d.placement.hud();
        let size = d.placement.buffer();
        let mut text = CosmicText::new();

        // One reward card changes.
        let view = reward_named("reward-4-sets");
        let mut changed = view.clone();
        changed.cards[2].platinum = Some(999);
        changed.cards[2].confidence = 0.5;
        let a = reward_scene(size, &hud, &view, 1.0, &mut text);
        let b = reward_scene(size, &hud, &changed, 1.0, &mut text);
        assert_damage_equals_full(&format!("reward card@{display_name}"), &a, &b);
        // The strip fades in.
        let faded = reward_scene(size, &hud, &view, 0.4, &mut text);
        assert_damage_equals_full(&format!("reward fade@{display_name}"), &a, &faded);

        // The kiosk grid scrolls a little, then the whole overlay fades.
        let (kview, frame) = kiosk_named("kiosk-full");
        let a = kiosk_scene(size, &hud, &kview, frame, &mut text);
        let b = kiosk_scene(
            size,
            &hud,
            &kview,
            KioskFrame {
                scroll_dy: -37.25,
                ..frame
            },
            &mut text,
        );
        assert_damage_equals_full(&format!("kiosk scroll@{display_name}"), &a, &b);
        let c = kiosk_scene(
            size,
            &hud,
            &kview,
            KioskFrame {
                opacity: 0.35,
                ..frame
            },
            &mut text,
        );
        assert_damage_equals_full(&format!("kiosk fade@{display_name}"), &a, &c);
        let (scrolled, sframe) = kiosk_named("kiosk-scroll");
        let s1 = kiosk_scene(size, &hud, &scrolled, sframe, &mut text);
        let s2 = kiosk_scene(
            size,
            &hud,
            &scrolled,
            KioskFrame {
                scroll_dy: -61.0,
                ..sframe
            },
            &mut text,
        );
        assert_damage_equals_full(&format!("kiosk pane clip@{display_name}"), &s1, &s2);
    }
}

#[test]
fn an_unchanged_view_gives_no_damage_and_a_one_card_change_stays_inside_the_card() {
    let d = display("1440p");
    let hud = d.placement.hud();
    let size = d.placement.buffer();
    let mut text = CosmicText::new();
    let view = reward_named("reward-4-plain");
    let a = reward_scene(size, &hud, &view, 1.0, &mut text);
    let again = reward_scene(size, &hud, &view, 1.0, &mut text);
    assert_eq!(again.damage(Some(&a)), Damage::None);
    let mut changed = view.clone();
    changed.cards[1].platinum = Some(77);
    let b = reward_scene(size, &hud, &changed, 1.0, &mut text);
    let Damage::Rect(rect) = overlay::damage::damage(Some(&a), &b) else {
        panic!("expected a rect");
    };
    let strip = strip_rect(&hud, 4);
    let pitch = strip.width / 4.0;
    // Only the second card's figure column changed.
    assert!(f64::from(rect.width) < f64::from(pitch) * 0.6, "{rect:?}");
    assert!(rect.x as f32 >= strip.x + pitch - 2.0 && rect.right() as f32 <= strip.x + 2.0 * pitch);
}

#[test]
fn bgra_copy_matches_rgba_and_touches_only_the_region() {
    let d = display("1080p");
    let mut r = Renderer::new();
    let view = reward_named("reward-3-mastery");
    let list = reward_scene(
        d.placement.buffer(),
        &d.placement.hud(),
        &view,
        1.0,
        r.text(),
    );
    r.render_full(&list).expect("render");
    let size = r.size().expect("size");
    let stride = size.width as usize * 4 + 64;
    let mut rgba = vec![0xAA; stride * size.height as usize];
    let mut bgra = vec![0xAA; stride * size.height as usize];
    let full = size.full_rect();
    r.copy_to(&mut rgba, stride, PixelOrder::Rgba, full)
        .expect("rgba");
    r.copy_to(&mut bgra, stride, PixelOrder::Bgra, full)
        .expect("bgra");
    assert_eq!(&rgba[..4], r.rgba().expect("pixels")[..4].as_ref());
    for y in 0..size.height as usize {
        for x in 0..size.width as usize {
            let i = y * stride + x * 4;
            assert_eq!(
                [rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]],
                [bgra[i], bgra[i + 1], bgra[i + 2], bgra[i + 3]]
            );
        }
        // The stride padding is untouched.
        assert!(
            bgra[y * stride + size.width as usize * 4..(y + 1) * stride]
                .iter()
                .all(|&b| b == 0xAA)
        );
    }
    // A partial copy writes the region and nothing else.
    let mut part = vec![0xAA; stride * size.height as usize];
    let region = BufferRect::new(500, 540, 40, 30);
    r.copy_to(&mut part, stride, PixelOrder::Bgra, region)
        .expect("part");
    for y in 0..size.height as usize {
        for x in 0..size.width as usize {
            let inside = (500..540).contains(&x) && (540..570).contains(&y);
            let i = y * stride + x * 4;
            if inside {
                assert_eq!(part[i..i + 4], bgra[i..i + 4]);
            } else {
                assert_eq!(part[i..i + 4], [0xAA; 4]);
            }
        }
    }
    // copy_damage maps the Damage values.
    let mut by_damage = vec![0xAA; stride * size.height as usize];
    r.copy_damage(&mut by_damage, stride, PixelOrder::Bgra, Damage::None)
        .expect("none");
    assert!(by_damage.iter().all(|&b| b == 0xAA));
    r.copy_damage(
        &mut by_damage,
        stride,
        PixelOrder::Bgra,
        Damage::Rect(region),
    )
    .expect("rect");
    // A damage rectangle copies the one-pixel margin `render` repainted around it.
    let mut grown = vec![0xAA; stride * size.height as usize];
    r.copy_to(
        &mut grown,
        stride,
        PixelOrder::Bgra,
        BufferRect::new(499, 539, 42, 32),
    )
    .expect("grown");
    assert_eq!(by_damage, grown);
}

#[test]
fn copy_errors() {
    let mut r = Renderer::new();
    let mut buf = vec![0; 4096];
    assert_eq!(
        r.copy_to(&mut buf, 40, PixelOrder::Rgba, BufferRect::new(0, 0, 1, 1)),
        Err(CopyError::NothingRendered)
    );
    let mut list = DrawList::new(BufferSize::new(10, 10));
    list.push(rect_op(0.0, 0.0, 10.0, 10.0, Rgba8::WHITE));
    r.render_full(&list).expect("render");
    assert!(matches!(
        r.copy_to(
            &mut buf,
            39,
            PixelOrder::Rgba,
            BufferRect::new(0, 0, 10, 10)
        ),
        Err(CopyError::StrideTooSmall { .. })
    ));
    let mut small = vec![0; 100];
    assert!(matches!(
        r.copy_to(
            &mut small,
            40,
            PixelOrder::Rgba,
            BufferRect::new(0, 0, 10, 10)
        ),
        Err(CopyError::BufferTooSmall { .. })
    ));
    // A region outside the buffer copies nothing and succeeds.
    assert_eq!(
        r.copy_to(
            &mut buf,
            40,
            PixelOrder::Rgba,
            BufferRect::new(50, 50, 5, 5)
        ),
        Ok(())
    );
}

#[test]
fn steady_state_repaint_reuses_its_buffers() {
    let d = display("1440p");
    let mut r = Renderer::new();
    let (view, frame) = kiosk_named("kiosk-full");
    let list = kiosk_scene(
        d.placement.buffer(),
        &d.placement.hud(),
        &view,
        frame,
        r.text(),
    );
    r.render_full(&list).expect("render");
    let glyphs = r.text().cached_glyphs();
    let lines = r.text().cached_lines();
    let faded = kiosk_scene(
        d.placement.buffer(),
        &d.placement.hud(),
        &view,
        KioskFrame {
            opacity: 0.5,
            ..frame
        },
        r.text(),
    );
    r.render_full(&faded).expect("render");
    r.render_full(&list).expect("render");
    assert_eq!(r.text().cached_glyphs(), glyphs, "no new glyphs rasterised");
    assert_eq!(r.text().cached_lines(), lines, "no new lines shaped");
}

// ---- layout --------------------------------------------------------------------------------

#[test]
fn crowning_follows_the_view_rules() {
    let mut text = CosmicText::new();
    let d = display("1080p");
    let (hud, size) = (d.placement.hud(), d.placement.buffer());
    // reward-2: card 1 is uncertain and best on platinum: nobody is crowned on platinum, card 0
    // is crowned on ducats.
    let list = reward_scene(size, &hud, &reward_named("reward-2"), 1.0, &mut text);
    let t = texts(&list);
    assert!(!t.contains(&"TOP PLAT"));
    assert_eq!(t.iter().filter(|s| **s == "TOP DUCATS").count(), 1);
    assert!(t.contains(&"UNCERTAIN · 64%"));
    assert!(t.contains(&"NOT OWNED"));
    assert!(t.contains(&"OWNED ×2"));
    // A trusted best platinum is crowned.
    let list = reward_scene(size, &hud, &reward_named("reward-1"), 1.0, &mut text);
    let t = texts(&list);
    assert!(t.contains(&"TOP PLAT") && t.contains(&"TOP DUCATS"));
}

#[test]
fn a_mastery_mark_replaces_the_ownership_line_and_unverified_says_so() {
    let mut text = CosmicText::new();
    let d = display("1080p");
    let (hud, size) = (d.placement.hud(), d.placement.buffer());
    let list = reward_scene(
        size,
        &hud,
        &reward_named("reward-3-mastery"),
        1.0,
        &mut text,
    );
    let t = texts(&list);
    assert!(t.contains(&"MASTERED") && t.contains(&"IN FOUNDRY"));
    assert!(
        t.iter()
            .any(|s| s.starts_with("BUILT") && s.ends_with("R3/5"))
    );
    assert!(!t.iter().any(|s| s.contains("OWNED")));
    let list = reward_scene(
        size,
        &hud,
        &reward_named("reward-4-unverified"),
        1.0,
        &mut text,
    );
    let t = texts(&list);
    assert_eq!(t.iter().filter(|s| **s == "OWNERSHIP UNKNOWN").count(), 4);
    assert!(!t.iter().any(|s| s.contains("OWNED")));
}

#[test]
fn rules_follow_the_ledger_state() {
    let mut text = CosmicText::new();
    let d = display("1080p");
    let list = reward_scene(
        d.placement.buffer(),
        &d.placement.hud(),
        &reward_named("reward-4-sets"),
        1.0,
        &mut text,
    );
    // Platinum-stroked frames: card 1 (missing) has one, card 2 (completes) three rings of
    // which two are platinum; the unruled cards have only the faint frame.
    let strokes: Vec<Rgba8> = list
        .ops()
        .iter()
        .filter_map(|op| match op {
            DrawOp::Rect {
                stroke: Some(s), ..
            } => Some(s.color),
            _ => None,
        })
        .collect();
    let platinum = Rgba8::from_hex("#e8ebef").expect("hex");
    assert_eq!(strokes.iter().filter(|c| **c == platinum).count(), 3);
    let faint = strokes.iter().filter(|c| c.a == 41).count();
    assert_eq!(faint, 2);
}

#[test]
fn kiosk_grid_rides_the_scroll_and_clips_to_the_pane() {
    let mut text = CosmicText::new();
    let d = display("1080p");
    let (hud, size) = (d.placement.hud(), d.placement.buffer());
    let (view, _) = kiosk_named("kiosk-scroll");
    let mut at = |dy: f32| {
        kiosk_scene(
            size,
            &hud,
            &view,
            KioskFrame {
                scroll_dy: dy,
                opacity: 1.0,
            },
            &mut text,
        )
    };
    let plates = |list: &DrawList| -> Vec<f32> {
        list.ops()
            .iter()
            .filter_map(|op| match op {
                DrawOp::Rect {
                    rect,
                    fill: Some(_),
                    stroke: None,
                    ..
                } => Some(rect.y),
                _ => None,
            })
            .collect()
    };
    let rest = plates(&at(0.0));
    let moved = plates(&at(-60.0));
    // Chips of the first row (top 199) ride 60 px up and leave the pane (top 193) entirely; the
    // basket's five rows and total stay.
    assert!(rest.contains(&199.0));
    assert!(
        !moved.iter().any(|y| (*y - 139.0).abs() < 1.0),
        "scrolled out of the pane"
    );
    assert!(
        moved
            .iter()
            .any(|y| (*y - 161.0 - 60.0).abs() < 1.0 || (*y - 361.0).abs() < 1.0)
    );
    // The basket does not move.
    let basket_rest: Vec<f32> = rest
        .iter()
        .copied()
        .filter(|y| *y < 180.0 || *y > 990.0)
        .collect();
    let basket_moved: Vec<f32> = moved
        .iter()
        .copied()
        .filter(|y| *y < 180.0 || *y > 990.0)
        .collect();
    assert_eq!(basket_rest, basket_moved);
    // A non-finite offset behaves as no scroll.
    let nan = at(f32::NAN);
    assert_eq!(nan, at(0.0));
}

#[test]
fn kiosk_mastery_strips_need_live_inventory_and_notes_say_so() {
    let mut text = CosmicText::new();
    let d = display("1080p");
    let (hud, size) = (d.placement.hud(), d.placement.buffer());
    let (full, frame_) = kiosk_named("kiosk-full");
    let live = kiosk_scene(size, &hud, &full, frame_, &mut text);
    assert_eq!(
        texts(&live).iter().filter(|t| **t == "UNMASTERED").count(),
        4
    );
    assert!(texts(&live).contains(&"0/2"));
    assert!(!texts(&live).contains(&"MASTERY: NO LIVE INVENTORY"));
    let (note, frame_) = kiosk_named("kiosk-note");
    let unavailable = kiosk_scene(size, &hud, &note, frame_, &mut text);
    assert_eq!(
        texts(&unavailable)
            .iter()
            .filter(|t| **t == "UNMASTERED")
            .count(),
        0
    );
    assert!(texts(&unavailable).contains(&"MASTERY: NO LIVE INVENTORY"));
    // A cell with neither price nor mastery draws nothing.
    let mut empty = full.clone();
    empty.mastery = overlay::KioskMasteryStatus::Off;
    empty.basket.clear();
    for c in &mut empty.cells {
        c.platinum = None;
    }
    assert!(kiosk_scene(size, &hud, &empty, frame_, &mut text).is_blank());
    // Rows past the basket's sixteen are not drawn.
    let mut deep = full;
    deep.cells.clear();
    deep.basket.truncate(1);
    deep.basket[0].index = 16;
    deep.total_platinum = Some(0);
    let list = kiosk_scene(size, &hud, &deep, frame_, &mut text);
    assert_eq!(texts(&list), vec!["MATCHED", "0"], "only the total");
    deep.total_platinum = None;
    let unknown = kiosk_scene(size, &hud, &deep, frame_, &mut text);
    assert_eq!(texts(&unknown), vec!["MATCHED", "—"], "unknown total");
}

#[test]
fn opacity_zero_is_blank_and_partial_opacity_is_one_layer() {
    let mut text = CosmicText::new();
    let d = display("1080p");
    let (hud, size) = (d.placement.hud(), d.placement.buffer());
    let (view, frame_) = kiosk_named("kiosk-full");
    let hidden = kiosk_scene(
        size,
        &hud,
        &view,
        KioskFrame {
            opacity: 0.0,
            ..frame_
        },
        &mut text,
    );
    assert!(hidden.is_blank());
    let half = kiosk_scene(
        size,
        &hud,
        &view,
        KioskFrame {
            opacity: 0.5,
            ..frame_
        },
        &mut text,
    );
    assert!(
        matches!(half.ops().first(), Some(DrawOp::PushLayer { clip: None, opacity }) if *opacity == 0.5)
    );
    assert_eq!(half.validate(), Ok(()));
    let rv = reward_scene(size, &hud, &reward_named("reward-1"), 0.0, &mut text);
    assert!(rv.is_blank());
}

#[test]
fn motion_drives_the_scene_to_the_settled_frame() {
    use overlay::KioskMotion;
    use std::time::{Duration, Instant};
    let t0 = Instant::now();
    let mut text = CosmicText::new();
    let d = display("1080p");
    let (hud, size) = (d.placement.hud(), d.placement.buffer());
    let (view, _) = kiosk_named("kiosk-grid");
    let mut motion = KioskMotion::new();
    motion.show(&view, t0);
    // Mid-fade the scene is a layer; at the end it is the settled list.
    motion.step(t0 + Duration::from_millis(40));
    let mid = kiosk_scene(size, &hud, &view, motion.frame(), &mut text);
    assert!(matches!(mid.ops().first(), Some(DrawOp::PushLayer { .. })));
    motion.scroll(view.session, Some(-30.0), t0 + Duration::from_millis(40));
    let mut now = t0 + Duration::from_millis(40);
    let mut frames = 0;
    while motion.is_animating() {
        now += Duration::from_millis(7);
        motion.step(now);
        frames += 1;
        assert!(frames < 200, "never settled");
    }
    let end = kiosk_scene(size, &hud, &view, motion.frame(), &mut text);
    let expected = kiosk_scene(
        size,
        &hud,
        &view,
        KioskFrame {
            scroll_dy: view.scroll_dy - 30.0,
            opacity: 1.0,
        },
        &mut text,
    );
    assert_eq!(end, expected);
    // Hiding fades to a blank list, which tells the surface to unmap.
    motion.hide(now);
    while motion.is_animating() {
        now += Duration::from_millis(7);
        motion.step(now);
    }
    assert!(!motion.is_visible());
    assert!(kiosk_scene(size, &hud, &view, motion.frame(), &mut text).is_blank());
}

#[test]
fn settled_kiosk_draw_ops_fit_the_historical_grid_masks() {
    use hud_geometry::kiosk::{PRICE_CHIP_W_1080, grid_chip_mask, strip_mask_width_1080};
    let mut text = CosmicText::new();
    for display_name in ["1080p", "1440p", "4k"] {
        let d = display(display_name);
        for mastery in [None, Some(overlay::KioskMastery { held: 12, uses: 2 })] {
            let (mut view, _) = kiosk_named("kiosk-grid");
            view.cells.truncate(1);
            view.cells[0].mastery = mastery;
            view.mastery = if mastery.is_some() {
                overlay::KioskMasteryStatus::Live
            } else {
                overlay::KioskMasteryStatus::Off
            };
            let size = d.placement.buffer();
            let mask = grid_chip_mask(
                size.width,
                size.height,
                0,
                0,
                0,
                mastery.map_or(PRICE_CHIP_W_1080, |m| strip_mask_width_1080(m.held)),
            )
            .unwrap();
            let list = kiosk_scene(
                size,
                &d.placement.hud(),
                &view,
                KioskFrame::settled(&view),
                &mut text,
            );
            let contains = |x: f32, y: f32| {
                x >= mask.x as f32
                    && y >= mask.y as f32
                    && x <= (mask.x + mask.width) as f32
                    && y <= (mask.y + mask.height) as f32
            };
            let mut plates = 0;
            for op in list.ops() {
                match op {
                    DrawOp::Rect {
                        rect,
                        fill: Some(_),
                        stroke: None,
                        ..
                    }
                    | DrawOp::Icon { rect, .. } => {
                        assert!(
                            contains(rect.x, rect.y) && contains(rect.right(), rect.bottom()),
                            "{display_name} {mastery:?}: {rect:?} vs {mask:?}"
                        );
                        if matches!(op, DrawOp::Rect { .. }) {
                            plates += 1;
                        }
                    }
                    DrawOp::Text(run) => assert!(
                        contains(run.origin.x, run.origin.y),
                        "{display_name} {mastery:?}: {run:?} vs {mask:?}"
                    ),
                    _ => {}
                }
            }
            assert_eq!(plates, 1);
        }
    }
}

#[test]
fn clipped_grid_and_basket_draw_ops_expose_historical_mask_edges() {
    use hud_geometry::kiosk::{
        PRICE_CHIP_W_1080, basket_chip_mask, grid_chip_mask, total_chip_mask,
    };
    let d = display("1080p");
    let size = d.placement.buffer();
    let mut text = CosmicText::new();
    let (mut view, _) = kiosk_named("kiosk-grid");
    view.cells.truncate(1);
    view.scroll_dy = -10.0;
    let list = kiosk_scene(
        size,
        &d.placement.hud(),
        &view,
        KioskFrame::settled(&view),
        &mut text,
    );
    let clip = list
        .ops()
        .iter()
        .find_map(|op| match op {
            DrawOp::PushLayer { clip: Some(r), .. } => Some(*r),
            _ => None,
        })
        .unwrap();
    let plate = list
        .ops()
        .iter()
        .find_map(|op| match op {
            DrawOp::Rect {
                rect,
                fill: Some(_),
                stroke: None,
                ..
            } => Some(*rect),
            _ => None,
        })
        .unwrap();
    assert_eq!(clip.y, 193.0);
    assert_eq!(plate.y, 189.0);
    assert_eq!(plate.bottom(), 210.0);
    assert!(grid_chip_mask(size.width, size.height, 0, 0, -10, PRICE_CHIP_W_1080).is_none());

    let (mut view, _) = kiosk_named("kiosk-full");
    view.cells.clear();
    view.basket.truncate(1);
    let list = kiosk_scene(
        size,
        &d.placement.hud(),
        &view,
        KioskFrame::settled(&view),
        &mut text,
    );
    let plates: Vec<_> = list
        .ops()
        .iter()
        .filter_map(|op| match op {
            DrawOp::Rect {
                rect,
                fill: Some(_),
                stroke: None,
                ..
            } => Some(*rect),
            _ => None,
        })
        .collect();
    assert_eq!(plates.len(), 2);
    assert_eq!(plates[0].bottom(), 246.0);
    assert_eq!(plates[1].bottom(), 878.0);
    let row = basket_chip_mask(size.width, size.height, 0).unwrap();
    let total = total_chip_mask(size.width, size.height);
    assert_eq!(row.y + row.height, 245);
    assert_eq!(total.y + total.height, 877);
}
