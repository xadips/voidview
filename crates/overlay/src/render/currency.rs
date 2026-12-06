//! Currency mark rendering and caching (SVG artwork with vector fallback).

use tiny_skia::{FillRule, Pixmap, PixmapPaint, Transform};

use super::Renderer;
use super::composite::{IRect, IconPath, paint_of};
use crate::draw::Icon;
use crate::units::{PxRect, Rgba8};

pub(super) struct CurrencyArt {
    platinum: Option<CurrencyVector>,
    ducat: Option<CurrencyVector>,
}

type CurrencyVector = resvg::usvg::Tree;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct CurrencyCacheKey {
    icon: Icon,
    width: u32,
    height: u32,
    fx: u32,
    fy: u32,
    color: Option<Rgba8>,
}

impl CurrencyArt {
    fn parse(platinum: &[u8], ducat: &[u8]) -> Self {
        let options = resvg::usvg::Options::default();
        let parse = |data| {
            resvg::usvg::Tree::from_data(data, &options)
                .ok()
                .filter(|tree| !tree.root().children().is_empty())
        };
        Self {
            platinum: parse(platinum),
            ducat: parse(ducat),
        }
    }

    fn get(&self, icon: &Icon) -> Option<&CurrencyVector> {
        match icon {
            Icon::Platinum => self.platinum.as_ref(),
            Icon::Ducat => self.ducat.as_ref(),
            _ => None,
        }
    }
}

pub(super) fn currency_art() -> &'static CurrencyArt {
    static ART: std::sync::OnceLock<CurrencyArt> = std::sync::OnceLock::new();
    ART.get_or_init(|| {
        CurrencyArt::parse(
            include_bytes!("../../assets/platinum.svg"),
            include_bytes!("../../assets/ducats.svg"),
        )
    })
}

impl Renderer {
    pub(super) fn draw_currency(
        &mut self,
        icon: &Icon,
        rect: PxRect,
        color: Rgba8,
        target: &mut Pixmap,
        bounds: IRect,
    ) -> bool {
        if !matches!(icon, Icon::Platinum | Icon::Ducat) {
            return false;
        }
        let Some(path) = self.icons.get(icon) else {
            return false;
        };
        let art = self.currency_art.get(icon);
        let fx = rect.x - rect.x.floor();
        let fy = rect.y - rect.y.floor();
        let width = (fx + rect.width).ceil();
        let height = (fy + rect.height).ceil();
        // Cache normal-size marks in icon-local coordinates. This keeps sampling identical for
        // full and partial redraws and avoids repeating the scale in steady-state frames.
        if width <= 512.0 && height <= 512.0 {
            let key = CurrencyCacheKey {
                icon: icon.clone(),
                width: rect.width.to_bits(),
                height: rect.height.to_bits(),
                fx: fx.to_bits(),
                fy: fy.to_bits(),
                color: if art.is_some() { None } else { Some(color) },
            };
            if !self.currency_cache.contains_key(&key)
                && let Some(mut scaled) = Pixmap::new(width as u32, height as u32)
            {
                let local = PxRect::new(fx, fy, rect.width, rect.height);
                let cache_color = if art.is_some() { Rgba8::WHITE } else { color };
                paint_currency(&mut scaled, path, art, local, cache_color);
                if self.currency_cache.len() >= 32 {
                    self.currency_cache.clear();
                }
                self.currency_cache.insert(key.clone(), scaled);
            }
            if let Some(scaled) = self.currency_cache.get(&key) {
                let x = (rect.x.floor() as i32).saturating_sub(bounds.x0);
                let y = (rect.y.floor() as i32).saturating_sub(bounds.y0);
                let paint = PixmapPaint {
                    opacity: if art.is_some() {
                        f32::from(color.a) / 255.0
                    } else {
                        1.0
                    },
                    ..PixmapPaint::default()
                };
                target.draw_pixmap(x, y, scaled.as_ref(), &paint, Transform::identity(), None);
                return true;
            }
        }
        // Avoid large scratch allocations for outlier draw rectangles.
        let local = PxRect::new(
            rect.x - bounds.x0 as f32,
            rect.y - bounds.y0 as f32,
            rect.width,
            rect.height,
        );
        if let Some(art) = art {
            paint_large_currency(target, art, local, color.a);
            return true;
        }
        paint_currency(target, path, None, local, color);
        true
    }
}

fn paint_currency(
    target: &mut Pixmap,
    path: &IconPath,
    art: Option<&CurrencyVector>,
    rect: PxRect,
    color: Rgba8,
) {
    if let Some(art) = art {
        paint_svg(target, art, rect);
        return;
    }
    let transform = Transform::from_row(
        rect.width / path.view_width,
        0.0,
        0.0,
        rect.height / path.view_height,
        rect.x,
        rect.y,
    );
    target.fill_path(
        &path.path,
        &paint_of(color),
        FillRule::EvenOdd,
        transform,
        None,
    );
}

fn paint_svg(target: &mut Pixmap, art: &CurrencyVector, rect: PxRect) {
    let bounds = art.root().abs_layer_bounding_box();
    let scale = (rect.width / bounds.width()).min(rect.height / bounds.height());
    let x = rect.x + (rect.width - bounds.width() * scale) / 2.0 - bounds.x() * scale;
    let y = rect.y + (rect.height - bounds.height() * scale) / 2.0 - bounds.y() * scale;
    resvg::render(
        art,
        Transform::from_row(scale, 0.0, 0.0, scale, x, y),
        &mut target.as_mut(),
    );
}

/// Paint oversized SVGs in bounded pieces so alpha is applied after all paths are composited.
fn paint_large_currency(target: &mut Pixmap, art: &CurrencyVector, rect: PxRect, alpha: u8) {
    const TILE: usize = 512;
    let x0 = rect.x.floor().clamp(0.0, target.width() as f32) as u32;
    let y0 = rect.y.floor().clamp(0.0, target.height() as f32) as u32;
    let x1 = rect.right().ceil().clamp(0.0, target.width() as f32) as u32;
    let y1 = rect.bottom().ceil().clamp(0.0, target.height() as f32) as u32;
    let paint = PixmapPaint {
        opacity: f32::from(alpha) / 255.0,
        ..PixmapPaint::default()
    };
    for y in (y0..y1).step_by(TILE) {
        for x in (x0..x1).step_by(TILE) {
            let Some(mut tile) = Pixmap::new((x1 - x).min(TILE as u32), (y1 - y).min(TILE as u32))
            else {
                continue;
            };
            paint_svg(
                &mut tile,
                art,
                PxRect::new(
                    rect.x - x as f32,
                    rect.y - y as f32,
                    rect.width,
                    rect.height,
                ),
            );
            target.draw_pixmap(
                x as i32,
                y as i32,
                tile.as_ref(),
                &paint,
                Transform::identity(),
                None,
            );
        }
    }
}

#[cfg(test)]
mod currency_tests {
    use super::*;
    use crate::draw::{DrawList, DrawOp};
    use capture::BufferSize;

    #[test]
    fn failed_parses_render_the_vector_fallback_independently() {
        let failed = CurrencyArt::parse(b"not an svg", b"also not an svg");
        assert!(failed.get(&Icon::Platinum).is_none());
        assert!(failed.get(&Icon::Ducat).is_none());
        static FAILED: std::sync::OnceLock<CurrencyArt> = std::sync::OnceLock::new();
        let mut renderer = Renderer::new();
        renderer.currency_art = FAILED.get_or_init(|| failed);
        let mut list = DrawList::new(BufferSize::new(80, 40));
        for (x, icon) in [(4.0, Icon::Platinum), (40.0, Icon::Ducat)] {
            list.push(DrawOp::Icon {
                icon,
                rect: PxRect::new(x, 4.0, 24.0, 24.0),
                color: Rgba8::WHITE,
            });
        }
        renderer.render_full(&list).unwrap();
        let pixels = renderer.rgba().unwrap();
        for (left, right) in [(4, 28), (40, 64)] {
            assert!((4..28).any(|y| (left..right).any(|x| pixels[(y * 80 + x) * 4 + 3] > 0)));
        }
        let partial = CurrencyArt::parse(include_bytes!("../../assets/platinum.svg"), b"bad");
        assert!(partial.get(&Icon::Platinum).is_some());
        assert!(partial.get(&Icon::Ducat).is_none());
    }
}
