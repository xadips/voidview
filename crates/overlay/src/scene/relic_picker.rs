//! Compact recommendations for the fissure relic picker.

use capture::BufferSize;

use crate::draw::DrawList;
use crate::layout::{HAlign, HudFrame, VAlign};
use crate::scene::Scene;
use crate::scene::theme::{GOLD, PLATE, PLATINUM, PLATINUM_DIM, RAISED};
use crate::text::{FontRole, TextMeasure, TextStyle, Weight};
use crate::units::{PxPoint, PxRect};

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

/// Renders up to four owned recommendations in the upper-right of the game surface.
pub fn relic_picker_scene<M: TextMeasure + ?Sized>(
    size: BufferSize,
    hud: HudFrame,
    view: &RelicPickerView,
    measure: &mut M,
) -> DrawList {
    let mut scene = Scene::new(size, hud, measure);
    let width = scene.len(350.0);
    let gutter = hud.len(30.0);
    if width + 2.0 * gutter > hud.size.width {
        return scene.list;
    }
    let x = hud.origin.x + hud.size.width - width - gutter;
    let y = hud.y(80.0);
    let count = view.rows.len().min(4);
    let height =
        scene.len(48.0 + count as f64 * 46.0 + if view.note.is_some() { 26.0 } else { 0.0 });
    scene.plate(PxRect::new(x, y, width, height), scene.len(5.0), PLATE);
    let title = scene.style(FontRole::Ui, Weight::Bold, 16.0, PLATINUM, 0.0);
    let secondary = scene.style(FontRole::Ui, Weight::Regular, 12.0, PLATINUM_DIM, 0.0);
    let value = scene.style(FontRole::Figure, Weight::Bold, 16.0, GOLD, 0.0);
    let heading = fit(
        &mut scene,
        &format!("{} · Recommended relics", view.era),
        &title,
        width - hud.len(24.0),
    );
    scene.text(
        &heading,
        &title,
        PxPoint::new(x + hud.len(12.0), y + hud.len(10.0)),
        HAlign::Start,
        VAlign::Top,
    );
    for (index, row) in view.rows.iter().take(4).enumerate() {
        let top = y + hud.len(42.0 + index as f64 * 46.0);
        scene.plate(
            PxRect::new(x + hud.len(6.0), top, width - hud.len(12.0), hud.len(42.0)),
            hud.len(3.0),
            RAISED,
        );
        let name = fit(&mut scene, &row.name, &title, hud.len(222.0));
        scene.text(
            &name,
            &title,
            PxPoint::new(x + hud.len(14.0), top + hud.len(2.0)),
            HAlign::Start,
            VAlign::Top,
        );
        let detail = match &row.refinement {
            Some(refinement) => format!("{refinement} · ×{}", row.count),
            None => format!("×{}", row.count),
        };
        let detail = fit(&mut scene, &detail, &secondary, hud.len(222.0));
        scene.text(
            &detail,
            &secondary,
            PxPoint::new(x + hud.len(14.0), top + hud.len(23.0)),
            HAlign::Start,
            VAlign::Top,
        );
        scene.text(
            &format!("{:.2} p", row.platinum),
            &value,
            PxPoint::new(x + width - hud.len(14.0), top + hud.len(10.0)),
            HAlign::End,
            VAlign::Top,
        );
    }
    if let Some(note) = &view.note {
        let note = fit(&mut scene, note, &secondary, width - hud.len(24.0));
        scene.text(
            &note,
            &secondary,
            PxPoint::new(x + hud.len(12.0), y + hud.len(48.0 + count as f64 * 46.0)),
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
        assert!(texts.contains(&"3.25 p"));
        assert!(texts.contains(&"Saved inventory"));
        assert!(list.validate().is_ok());
    }
}
