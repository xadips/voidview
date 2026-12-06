//! Property-style checks of the buffer <-> logical mapping over many geometries and rectangles.

use capture::{
    BufferRect, BufferSize, FrameGeometry, LogicalRect, OutputInfo, Scale120, SourceKind, Transform,
};

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u32) -> u32 {
        (self.next() % u64::from(n)) as u32
    }

    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + self.below((hi - lo) as u32) as i32
    }
}

fn geometry(
    window: LogicalRect,
    output: LogicalRect,
    scale: Scale120,
    jitter: i32,
) -> FrameGeometry {
    let expect = |logical: u32| ((u64::from(logical) * u64::from(scale.get()) + 60) / 120) as i32;
    let buffer = BufferSize::new(
        (expect(window.width) + jitter).max(1) as u32,
        (expect(window.height) + jitter).max(1) as u32,
    );
    FrameGeometry::new(
        buffer,
        window,
        OutputInfo {
            name: "DP-1".into(),
            logical_rect: output,
            scale,
        },
        scale,
        Transform::Normal,
        SourceKind::Window,
    )
    .expect("generated geometry is valid")
}

fn random_geometry(rng: &mut Rng) -> FrameGeometry {
    let scales = [120, 150, 180, 192, 240, 300, 135, 121];
    let scale = Scale120::new(scales[rng.below(scales.len() as u32) as usize]).unwrap();
    let out = LogicalRect::new(rng.range(-4000, 4000), rng.range(-2000, 2000), 1600, 900);
    let (w, h) = (1 + rng.below(1600), 1 + rng.below(900));
    let window = LogicalRect::new(
        out.x + rng.range(-100, 100),
        out.y + rng.range(-100, 100),
        w,
        h,
    );
    geometry(window, out, scale, rng.range(-1, 2))
}

#[test]
fn full_buffer_maps_exactly_to_the_window_and_back() {
    let mut rng = Rng(0x1234_5678_9abc_def1);
    for _ in 0..2000 {
        let g = random_geometry(&mut rng);
        assert_eq!(
            g.buffer_to_logical(g.buffer_rect()),
            g.window_logical_rect()
        );
        assert_eq!(
            g.logical_to_buffer(g.window_logical_rect()),
            Some(g.buffer_rect())
        );
    }
}

#[test]
fn every_buffer_pixel_lies_inside_its_mapped_rect() {
    let mut rng = Rng(0x0bad_cafe_dead_beef);
    for _ in 0..300 {
        let g = random_geometry(&mut rng);
        let (bw, bh) = (g.buffer_px().width, g.buffer_px().height);
        let win = g.window_logical_rect();
        let r = BufferRect::new(
            rng.below(bw),
            rng.below(bh),
            1 + rng.below(40),
            1 + rng.below(40),
        );
        let mapped = g.buffer_to_logical(r);
        let clipped = r.clip(g.buffer_px()).unwrap();
        assert!(!mapped.is_empty());
        for y in clipped.y..clipped.y + clipped.height {
            for x in clipped.x..clipped.x + clipped.width {
                // Pixel [x, x+1) covers logical [x*ww/bw, (x+1)*ww/bw) from the window origin.
                let lo_x = i64::from(win.x) + i64::from(x) * i64::from(win.width) / i64::from(bw);
                let hi_x = i64::from(win.x)
                    + (i64::from(x) + 1) * i64::from(win.width) / i64::from(bw)
                    + i64::from(((i64::from(x) + 1) * i64::from(win.width)) % i64::from(bw) != 0);
                let lo_y = i64::from(win.y) + i64::from(y) * i64::from(win.height) / i64::from(bh);
                let hi_y = i64::from(win.y)
                    + (i64::from(y) + 1) * i64::from(win.height) / i64::from(bh)
                    + i64::from(((i64::from(y) + 1) * i64::from(win.height)) % i64::from(bh) != 0);
                assert!(
                    i64::from(mapped.x) <= lo_x && hi_x <= mapped.right(),
                    "x {x}: [{lo_x}, {hi_x}) outside {mapped:?}"
                );
                assert!(
                    i64::from(mapped.y) <= lo_y && hi_y <= mapped.bottom(),
                    "y {y}: [{lo_y}, {hi_y}) outside {mapped:?}"
                );
            }
        }
        assert!(
            win.intersect(&mapped) == Some(mapped),
            "{mapped:?} outside {win:?}"
        );
    }
}

#[test]
fn buffer_to_logical_to_buffer_never_shrinks() {
    let mut rng = Rng(0x5eed_5eed_5eed_5eed);
    for _ in 0..5000 {
        let g = random_geometry(&mut rng);
        let (bw, bh) = (g.buffer_px().width, g.buffer_px().height);
        let r = BufferRect::new(
            rng.below(bw),
            rng.below(bh),
            1 + rng.below(bw),
            1 + rng.below(bh),
        );
        let clipped = r.clip(g.buffer_px()).unwrap();
        let back = g
            .logical_to_buffer(g.buffer_to_logical(r))
            .expect("a non-empty rectangle maps back");
        assert!(
            back.x <= clipped.x
                && back.y <= clipped.y
                && back.right() >= clipped.right()
                && back.bottom() >= clipped.bottom(),
            "{clipped:?} shrank to {back:?}"
        );
    }
}

#[test]
fn logical_to_buffer_to_logical_never_shrinks() {
    let mut rng = Rng(0xfeed_f00d_0123_4567);
    for _ in 0..5000 {
        let g = random_geometry(&mut rng);
        let win = g.window_logical_rect();
        let r = LogicalRect::new(
            win.x + rng.range(-200, win.width as i32 + 200),
            win.y + rng.range(-200, win.height as i32 + 200),
            1 + rng.below(300),
            1 + rng.below(300),
        );
        let visible = win.intersect(&r);
        let buffer = g.logical_to_buffer(r);
        assert_eq!(visible.is_some(), buffer.is_some(), "{r:?} in {win:?}");
        if let (Some(visible), Some(buffer)) = (visible, buffer) {
            let back = g.buffer_to_logical(buffer);
            assert_eq!(
                back.intersect(&visible),
                Some(visible),
                "{visible:?} shrank to {back:?}"
            );
        }
    }
}

#[test]
fn output_local_round_trips_with_translate() {
    let mut rng = Rng(0x7777_1111_3333_5555);
    for _ in 0..500 {
        let g = random_geometry(&mut rng);
        let out = g.output().logical_rect;
        let r = LogicalRect::new(rng.range(-5000, 5000), rng.range(-3000, 3000), 5, 5);
        let local = g.output_local(r);
        assert_eq!(i64::from(local.x), i64::from(r.x) - i64::from(out.x));
        assert_eq!(i64::from(local.y), i64::from(r.y) - i64::from(out.y));
        assert_eq!(local.translate(out.x, out.y), r);
    }
}

#[test]
fn the_window_on_a_left_hand_monitor_maps_with_negative_coordinates() {
    let out = LogicalRect::new(-2560, 0, 2560, 1440);
    let window = LogicalRect::new(-2560, 0, 2560, 1440);
    let g = geometry(window, out, Scale120::ONE, 0);
    let r = g.buffer_to_logical(BufferRect::new(100, 200, 300, 40));
    assert_eq!(r, LogicalRect::new(-2460, 200, 300, 40));
    assert_eq!(g.output_local(r), LogicalRect::new(100, 200, 300, 40));
}
