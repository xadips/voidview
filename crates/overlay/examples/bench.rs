//! Timing of layout, paint and copy for the overlay scenes. Run in release:
//! `cargo run --release -p overlay --example bench`.
//!
//! Prints median microseconds over many iterations, the text engine's measure cost and the memory
//! the font system takes (resident-set growth read from `/proc/self/statm`, Linux only).

#[path = "../tests/common/mod.rs"]
mod common;

use std::time::{Duration, Instant};

use capture::BufferSize;
use common::{display, kiosk_named, reward_named};
use overlay::{
    CosmicText, Damage, DrawList, FontRole, KioskFrame, PixelOrder, Renderer, TextMeasure,
    TextStyle, Weight, kiosk_scene, reward_scene,
};

fn rss_kib() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages * 4)
}

fn median(mut samples: Vec<Duration>) -> Duration {
    samples.sort();
    samples[samples.len() / 2]
}

fn time<T>(iterations: usize, mut f: impl FnMut() -> T) -> Duration {
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let start = Instant::now();
        let out = f();
        samples.push(start.elapsed());
        std::hint::black_box(out);
    }
    median(samples)
}

fn us(d: Duration) -> String {
    format!("{:>8.1} us", d.as_secs_f64() * 1e6)
}

fn style(size: f32) -> TextStyle {
    TextStyle {
        role: FontRole::Ui,
        weight: Weight::Bold,
        size_px: size,
        color: overlay::Rgba8::WHITE,
        letter_spacing_px: 0.0,
    }
}

fn text_and_fonts() {
    let before = rss_kib();
    let start = Instant::now();
    let mut text = CosmicText::new();
    let build = start.elapsed();
    let _ = text.measure("warm", &style(20.0));
    let after = rss_kib();
    println!(
        "font system: built in {:.1} ms, {} faces, {} KiB of font files, rss growth {} KiB",
        build.as_secs_f64() * 1e3,
        text.face_count(),
        overlay::fonts::BUNDLED_FONT_BYTES / 1024,
        match (before, after) {
            (Some(b), Some(a)) => format!("{}", a.saturating_sub(b)),
            _ => "n/a".to_owned(),
        }
    );
    // Cold: a string never seen at a size never seen.
    let mut n = 0u32;
    let cold = time(2000, || {
        n += 1;
        text.measure("LEX PRIME BARREL", &style(10.0 + n as f32 * 0.01))
    });
    let warm = time(20000, || text.measure("LEX PRIME BARREL", &style(20.0)));
    println!(
        "text measure: cold (shape) {} warm (cache hit) {}",
        us(cold),
        us(warm)
    );
}

fn bench_scene(
    name: &str,
    size: BufferSize,
    full: &DrawList,
    changed: &DrawList,
    renderer: &mut Renderer,
) {
    let full_paint = time(30, || renderer.render_full(full).expect("render"));
    // Typical damage: paint the previous list, then the changed one with only its damage.
    renderer.render_full(full).expect("render");
    let damage = overlay::damage::damage(Some(full), changed);
    let region = match damage {
        Damage::Rect(r) => format!(
            "{}x{} ({:.1}% of the buffer)",
            r.width,
            r.height,
            f64::from(r.width) * f64::from(r.height) * 100.0
                / (f64::from(size.width) * f64::from(size.height))
        ),
        other => format!("{other:?}"),
    };
    let mut flip = false;
    let partial = time(60, || {
        flip = !flip;
        let (to, from) = if flip {
            (changed, full)
        } else {
            (full, changed)
        };
        let d = overlay::damage::damage(Some(from), to);
        renderer.render(to, d).expect("render")
    });
    let stride = size.width as usize * 4;
    let mut buf = vec![0u8; stride * size.height as usize];
    let copy_full = time(30, || {
        renderer
            .copy_to(&mut buf, stride, PixelOrder::Bgra, size.full_rect())
            .expect("copy")
    });
    let copy_part = time(60, || {
        renderer
            .copy_damage(&mut buf, stride, PixelOrder::Bgra, damage)
            .expect("copy")
    });
    println!(
        "{name:<28} full repaint {} | typical damage {} [{region}] | copy full {} | copy damage {}",
        us(full_paint),
        us(partial),
        us(copy_full),
        us(copy_part),
    );
}

fn main() {
    text_and_fonts();
    println!();
    let mut renderer = Renderer::new();
    // Warm the glyph and shaping caches, as steady state has them.
    {
        let label = "reward 4 cards 1440p";
        let d = display("1440p");
        let (hud, size) = (d.placement.hud(), d.placement.buffer());
        let view = reward_named("reward-4-plain");
        let mut changed = view.clone();
        changed.cards[1].platinum = Some(77);
        let layout = time(200, || {
            reward_scene(size, &hud, &view, 1.0, renderer.text())
        });
        let a = reward_scene(size, &hud, &view, 1.0, renderer.text());
        let b = reward_scene(size, &hud, &changed, 1.0, renderer.text());
        println!("{label}: layout {} ({} ops)", us(layout), a.ops().len());
        bench_scene(label, size, &a, &b, &mut renderer);
    }
    for display_name in ["1440p", "4k"] {
        let d = display(display_name);
        let (hud, size) = (d.placement.hud(), d.placement.buffer());
        let (view, frame) = kiosk_named("kiosk-full");
        let layout = time(200, || {
            kiosk_scene(size, &hud, &view, frame, renderer.text())
        });
        let a = kiosk_scene(size, &hud, &view, frame, renderer.text());
        let scrolled = KioskFrame {
            scroll_dy: -3.5,
            ..frame
        };
        let b = kiosk_scene(size, &hud, &view, scrolled, renderer.text());
        println!(
            "kiosk full {display_name}: layout {} ({} ops)",
            us(layout),
            a.ops().len()
        );
        bench_scene(
            &format!("kiosk full {display_name} (scroll)"),
            size,
            &a,
            &b,
            &mut renderer,
        );
        let faded = kiosk_scene(
            size,
            &hud,
            &view,
            KioskFrame {
                opacity: 0.6,
                ..frame
            },
            renderer.text(),
        );
        bench_scene(
            &format!("kiosk full {display_name} (fade)"),
            size,
            &a,
            &faded,
            &mut renderer,
        );
    }
}
