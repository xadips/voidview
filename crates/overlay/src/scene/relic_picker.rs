//! Compact recommendations for the fissure relic picker.

use capture::BufferSize;

use crate::draw::{DrawList, DrawOp, Icon};
use crate::icon;
use crate::layout::{HAlign, HudFrame, VAlign};
use crate::scene::Scene;
use crate::scene::theme::{GOLD, PLATINUM, PLATINUM_DIM};
use crate::text::{FontRole, TextMeasure, TextStyle, Weight};
use crate::units::{PxPoint, PxRect, Rgba8};

#[derive(Clone, Debug, PartialEq)]
pub struct RelicPickerRow {
    pub name: String,
    pub refinement: Option<String>,
    pub count: u32,
    pub platinum: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RelicPickerView {
    pub era: String,
    pub rows: Vec<RelicPickerRow>,
    pub note: Option<String>,
}

fn fit<M: TextMeasure + ?Sized>(
    scene: &mut Scene<'_, M>,
    text: &str,
    style: &TextStyle,
    width: f32,
) -> String {
    if scene.measure(text, style).advance <= width {
        return text.to_owned();
    }
    let mut shortened = text.to_owned();
    while shortened.pop().is_some() {
        let candidate = format!("{}…", shortened.trim_end());
        if scene.measure(&candidate, style).advance <= width {
            return candidate;
        }
    }
    String::new()
}

fn draw_header<M: TextMeasure + ?Sized>(
    scene: &mut Scene<'_, M>,
    x: f32,
    y: f32,
    width: f32,
    era: &str,
    badge: Rgba8,
    border: Rgba8,
) {
    let hud = scene.hud;
    let title = scene.style(FontRole::Ui, Weight::Bold, 19.0, PLATINUM, 0.0);
    let era_style = scene.style(FontRole::Ui, Weight::Bold, 12.0, GOLD, 0.0);
    scene.text(
        "Recommended relics",
        &title,
        PxPoint::new(x + hud.len(17.0), y + hud.len(16.0)),
        HAlign::Start,
        VAlign::Top,
    );
    let era = fit(scene, era, &era_style, hud.len(78.0));
    scene.plate(
        PxRect::new(
            x + width - hud.len(106.0),
            y + hud.len(12.0),
            hud.len(90.0),
            hud.len(24.0),
        ),
        hud.len(4.0),
        badge,
    );
    scene.text(
        &era,
        &era_style,
        PxPoint::new(x + width - hud.len(61.0), y + hud.len(17.0)),
        HAlign::Centre,
        VAlign::Top,
    );
    scene.bar(
        x + hud.len(12.0),
        x + width - hud.len(12.0),
        y + hud.len(48.0),
        hud.len(1.0),
        border,
    );
}

/// Renders up to four owned recommendations in the upper-right of the game surface.
pub fn relic_picker_scene<M: TextMeasure + ?Sized>(
    size: BufferSize,
    hud: HudFrame,
    view: &RelicPickerView,
    measure: &mut M,
) -> DrawList {
    let mut scene = Scene::new(size, hud, measure);
    let width = scene.len(380.0);
    if width > hud.size.width {
        return scene.list;
    }
    let gutter = hud.len(30.0).min((hud.size.width - width) / 2.0);
    let x = hud.origin.x + hud.size.width - width - gutter;
    let y = hud.y(80.0);
    let count = view.rows.len().min(4);
    let height = hud.len(57.0 + count as f64 * 53.0 + if view.note.is_some() { 30.0 } else { 6.0 });
    let border = Rgba8::new(108, 92, 63, 235);
    let panel = Rgba8::new(17, 19, 22, 248);
    let row_bg = Rgba8::new(29, 31, 35, 255);
    let first_bg = Rgba8::new(48, 41, 31, 255);
    let badge = Rgba8::new(54, 46, 34, 255);
    scene.plate(PxRect::new(x, y, width, height), hud.len(7.0), border);
    scene.plate(
        PxRect::new(
            x + hud.len(1.0),
            y + hud.len(1.0),
            width - hud.len(2.0),
            height - hud.len(2.0),
        ),
        hud.len(6.0),
        panel,
    );

    let body = scene.style(FontRole::Ui, Weight::Bold, 16.0, PLATINUM, 0.0);
    let secondary = scene.style(FontRole::Ui, Weight::Regular, 12.0, PLATINUM_DIM, 0.0);
    let rank = scene.style(FontRole::Figure, Weight::Bold, 13.0, PLATINUM_DIM, 0.0);
    let first_rank = scene.style(FontRole::Figure, Weight::Bold, 13.0, GOLD, 0.0);
    let value = scene.style(FontRole::Figure, Weight::Bold, 17.0, PLATINUM, 0.0);
    draw_header(&mut scene, x, y, width, &view.era, badge, border);

    let icon_height = hud.len(18.0);
    let icon_width = icon_height * icon::aspect(&Icon::Platinum);
    let icon_x = x + width - hud.len(22.0) - icon_width;
    for (index, row) in view.rows.iter().take(4).enumerate() {
        let top = y + hud.len(57.0 + index as f64 * 53.0);
        scene.plate(
            PxRect::new(x + hud.len(8.0), top, width - hud.len(16.0), hud.len(48.0)),
            hud.len(4.0),
            if index == 0 { first_bg } else { row_bg },
        );
        if index == 0 {
            scene.plate(
                PxRect::new(
                    x + hud.len(8.0),
                    top + hud.len(5.0),
                    hud.len(2.0),
                    hud.len(38.0),
                ),
                hud.len(1.0),
                GOLD,
            );
        }
        scene.text(
            &(index + 1).to_string(),
            if index == 0 { &first_rank } else { &rank },
            PxPoint::new(x + hud.len(25.0), top + hud.len(24.0)),
            HAlign::Centre,
            VAlign::Centre,
        );
        let name = fit(&mut scene, &row.name, &body, hud.len(178.0));
        scene.text(
            &name,
            &body,
            PxPoint::new(x + hud.len(43.0), top + hud.len(4.0)),
            HAlign::Start,
            VAlign::Top,
        );
        let detail = match &row.refinement {
            Some(refinement) => format!("{refinement} · ×{}", row.count),
            None => format!("×{}", row.count),
        };
        let detail = fit(&mut scene, &detail, &secondary, hud.len(178.0));
        scene.text(
            &detail,
            &secondary,
            PxPoint::new(x + hud.len(43.0), top + hud.len(26.0)),
            HAlign::Start,
            VAlign::Top,
        );
        let amount = fit(
            &mut scene,
            &format!("{:.2}", row.platinum),
            &value,
            hud.len(86.0),
        );
        scene.text(
            &amount,
            &value,
            PxPoint::new(icon_x - hud.len(6.0), top + hud.len(24.0)),
            HAlign::End,
            VAlign::Centre,
        );
        scene.list.push(DrawOp::Icon {
            icon: Icon::Platinum,
            rect: PxRect::new(icon_x, top + hud.len(15.0), icon_width, icon_height),
            color: PLATINUM,
        });
    }
    if let Some(note) = &view.note {
        let note = fit(&mut scene, note, &secondary, width - hud.len(30.0));
        scene.text(
            &note,
            &secondary,
            PxPoint::new(x + hud.len(16.0), y + hud.len(60.0 + count as f64 * 53.0)),
            HAlign::Start,
            VAlign::Top,
        );
    }
    scene.list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DrawOp, FixedMeasure, PxSize};

    #[test]
    fn displays_four_rows_and_inventory_note() {
        let rows = (0..5)
            .map(|i| RelicPickerRow {
                name: format!("Lith A{i}"),
                refinement: Some("Intact".into()),
                count: 2,
                platinum: 3.25,
            })
            .collect();
        let view = RelicPickerView {
            era: "Lith".into(),
            rows,
            note: Some("Saved inventory".into()),
        };
        let hud = HudFrame::new(PxPoint::new(0.0, 0.0), PxSize::new(1920.0, 1080.0));
        let list = relic_picker_scene(
            BufferSize::new(1920, 1080),
            hud,
            &view,
            &mut FixedMeasure::default(),
        );
        let texts: Vec<_> = list
            .ops()
            .iter()
            .filter_map(|op| match op {
                DrawOp::Text(run) => Some(run.text.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"Lith A3"));
        assert!(!texts.contains(&"Lith A4"));
        assert!(texts.contains(&"3.25"));
        assert!(texts.contains(&"Recommended relics"));
        assert!(texts.contains(&"Lith"));
        assert_eq!(
            list.ops()
                .iter()
                .filter(|op| matches!(
                    op,
                    DrawOp::Icon {
                        icon: Icon::Platinum,
                        ..
                    }
                ))
                .count(),
            4
        );
        assert!(texts.contains(&"Saved inventory"));
        assert!(list.validate().is_ok());
        let narrow_hud = HudFrame::new(PxPoint::new(0.0, 0.0), PxSize::new(420.0, 1080.0));
        let narrow = relic_picker_scene(
            BufferSize::new(420, 1080),
            narrow_hud,
            &view,
            &mut FixedMeasure::default(),
        );
        assert!(!narrow.is_blank());
        assert!(narrow.validate().is_ok());
    }
}
