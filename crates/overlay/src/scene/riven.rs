//! Riven comparison panels stay beside the calibrated card-reading regions.

use capture::BufferSize;

use crate::draw::{DrawList, DrawOp};
use crate::layout::{HAlign, HudFrame, VAlign};
use crate::scene::theme::{GOLD, PLATE, PLATINUM, PLATINUM_DIM, RAISED};
use crate::scene::{Scene, wrap_balanced};
use crate::text::{FontRole, TextMeasure, TextStyle, Weight};
use crate::units::{PxPoint, PxRect, Rgba8};
use crate::view::{RivenRecommendation, RivenRollDetails, RivenStatView, RivenView};

const BUFF: Rgba8 = Rgba8::new(27, 67, 50, 255);
const CURSE: Rgba8 = Rgba8::new(89, 34, 36, 255);
const BUFF_ACCENT: Rgba8 = Rgba8::new(95, 191, 137, 255);
const CURSE_ACCENT: Rgba8 = Rgba8::new(212, 130, 115, 255);
const GRADE_BADGE: Rgba8 = Rgba8::new(19, 23, 27, 255);

/// Limit each line to the measured space, including single long OCR tokens.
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
    while !shortened.is_empty() {
        shortened.pop();
        let candidate = format!("{}…", shortened.trim_end());
        if scene.measure(&candidate, style).advance <= width {
            return candidate;
        }
    }
    String::new()
}

fn draw_stat<M: TextMeasure + ?Sized>(
    scene: &mut Scene<'_, M>,
    x: f32,
    y: f32,
    width: f32,
    stat: &RivenStatView,
    differs: bool,
    preview: bool,
) {
    let height = scene.len(if preview { 50.0 } else { 42.0 });
    let (background, accent) = match stat.curse {
        Some(false) => (BUFF, BUFF_ACCENT),
        Some(true) => (CURSE, CURSE_ACCENT),
        None => (RAISED, PLATINUM_DIM),
    };
    scene.plate(PxRect::new(x, y, width, height), scene.len(3.0), background);

    // A curse may have a positive printed value, so use the verified stat kind.
    let icon_x = x + scene.len(7.0);
    let icon_y = y + scene.len(10.0);
    if let Some(curse) = stat.curse {
        scene.plate(
            PxRect::new(icon_x, icon_y, scene.len(14.0), scene.len(14.0)),
            scene.len(7.0),
            accent,
        );
        scene.bar(
            icon_x + scene.len(3.0),
            icon_x + scene.len(11.0),
            icon_y + scene.len(6.0),
            scene.len(2.0),
            GRADE_BADGE,
        );
        if !curse {
            scene.plate(
                PxRect::new(
                    icon_x + scene.len(6.0),
                    icon_y + scene.len(3.0),
                    scene.len(2.0),
                    scene.len(8.0),
                ),
                0.0,
                GRADE_BADGE,
            );
        }
    }

    let body = scene.style(FontRole::Ui, Weight::Regular, 14.0, PLATINUM, 0.0);
    let grade_style = scene.style(FontRole::Figure, Weight::Bold, 15.0, PLATINUM, 0.0);
    let badge_width = 47.0;
    let grade_x = x + width - scene.len(badge_width + 9.0);
    let text_width = width - scene.len(badge_width + 45.0);
    let text = if differs {
        format!("Differs · {}", stat.text)
    } else {
        stat.text.clone()
    };
    let lines = crate::text::wrap_words(scene.measure, &text, &body, text_width);
    if preview
        && let Some(value) = stat.text.split_whitespace().next().filter(|value| {
            value.chars().any(|c| c.is_ascii_digit()) && value.starts_with(['+', '-', '−', 'x'])
        })
    {
        let value_width = scene.measure(value, &body).advance.min(text_width);
        scene.plate(
            PxRect::new(
                x + scene.len(25.0),
                y + scene.len(2.0),
                value_width + scene.len(4.0),
                scene.len(16.0),
            ),
            scene.len(2.0),
            Rgba8::new(0, 0, 0, 65),
        );
    }
    for (i, line) in lines.iter().take(2).enumerate() {
        let visible = if i == 1 && lines.len() > 2 {
            format!("{line} …")
        } else {
            line.clone()
        };
        let line = fit(scene, &visible, &body, text_width);
        scene.text(
            &line,
            &body,
            PxPoint::new(x + scene.len(27.0), y + scene.len(2.0 + i as f64 * 15.0)),
            HAlign::Start,
            VAlign::Top,
        );
    }
    scene.plate(
        PxRect::new(
            grade_x,
            y + scene.len(2.0),
            scene.len(badge_width),
            scene.len(20.0),
        ),
        scene.len(3.0),
        GRADE_BADGE,
    );
    let grade = stat.grade.as_deref().unwrap_or("?");
    scene.text(
        grade,
        &grade_style,
        PxPoint::new(grade_x + scene.len(badge_width / 2.0), y + scene.len(3.0)),
        HAlign::Centre,
        VAlign::Top,
    );
    draw_stat_range(
        scene,
        PxRect::new(x, y, width, height),
        stat,
        preview,
        accent,
    );
}

fn draw_stat_range<M: TextMeasure + ?Sized>(
    scene: &mut Scene<'_, M>,
    row: PxRect,
    stat: &RivenStatView,
    preview: bool,
    accent: Rgba8,
) {
    if let Some((low, high)) = stat.range.as_ref().filter(|_| preview) {
        let style = scene.style(FontRole::Figure, Weight::Regular, 12.0, PLATINUM, 0.0);
        let label_y = row.y + scene.len(37.0);
        scene.text(
            low,
            &style,
            PxPoint::new(row.x + scene.len(27.0), label_y),
            HAlign::Start,
            VAlign::Top,
        );
        scene.text(
            high,
            &style,
            PxPoint::new(row.x + row.width - scene.len(9.0), label_y),
            HAlign::End,
            VAlign::Top,
        );
    }
    if let Some(quality) = stat.quality {
        let track_x = row.x + scene.len(27.0);
        let track_width = (row.width - scene.len(36.0)).max(0.0);
        let track_y = row.y + scene.len(33.0);
        let track_height = scene.len(if preview { 4.0 } else { 8.0 });
        let fraction = f32::from(quality.min(100)) / 100.0;
        scene.bar(track_x, track_x + track_width, track_y, track_height, PLATE);
        if quality > 0 {
            scene.bar(
                track_x,
                track_x + track_width * fraction,
                track_y,
                track_height,
                accent,
            );
        }
        let marker_width = scene.len(2.0).max(1.0);
        let marker_x = track_x + (track_width - marker_width) * fraction;
        scene.plate(
            PxRect::new(marker_x, track_y, marker_width, track_height),
            0.0,
            PLATINUM,
        );
    }
}

/// Align only unique, verified identities; unresolved and duplicate rows stay independent.
type CompareRow<'a> = (Option<&'a RivenStatView>, Option<&'a RivenStatView>, bool);

fn comparison_rows<'a>(old: &'a [RivenStatView], new: &'a [RivenStatView]) -> Vec<CompareRow<'a>> {
    let old = &old[..old.len().min(4)];
    let new = &new[..new.len().min(4)];
    let mut old_used = vec![false; old.len()];
    let mut new_used = vec![false; new.len()];
    let mut rows = Vec::new();
    for (i, stat) in old.iter().enumerate() {
        let Some(id) = stat.identity.as_deref().filter(|id| !id.is_empty()) else {
            continue;
        };
        if old
            .iter()
            .filter(|item| item.identity.as_deref() == Some(id))
            .count()
            != 1
        {
            continue;
        }
        let mut matching = new
            .iter()
            .enumerate()
            .filter(|(_, item)| item.identity.as_deref() == Some(id));
        let Some((j, other)) = matching.next() else {
            continue;
        };
        if matching.next().is_some() {
            continue;
        }
        old_used[i] = true;
        new_used[j] = true;
        rows.push((Some(stat), Some(other), stat.text != other.text));
    }
    let mut remaining_old = old
        .iter()
        .zip(old_used)
        .filter_map(|(stat, used)| (!used).then_some(stat));
    let mut remaining_new = new
        .iter()
        .zip(new_used)
        .filter_map(|(stat, used)| (!used).then_some(stat));
    loop {
        let left = remaining_old.next();
        let right = remaining_new.next();
        if left.is_none() && right.is_none() {
            break;
        }
        rows.push((left, right, false));
    }
    rows
}

/// Prepare the actual wrapped lines once, so panel sizing and drawing agree.
fn recommendation_lines<M: TextMeasure + ?Sized>(
    scene: &mut Scene<'_, M>,
    recommendations: &[RivenRecommendation],
    max_lines: usize,
) -> Vec<(String, bool)> {
    let mut rows = Vec::new();
    for (index, recommendation) in recommendations.iter().enumerate() {
        let style = scene.style(
            FontRole::Ui,
            if recommendation.matched {
                Weight::Bold
            } else {
                Weight::Regular
            },
            14.0,
            if recommendation.matched {
                GOLD
            } else {
                PLATINUM
            },
            0.0,
        );
        let text = format!(
            "{}{}",
            if recommendation.matched { "* " } else { "" },
            recommendation.text
        );
        let lines = crate::text::wrap_words(scene.measure, &text, &style, scene.len(378.0));
        for (line_index, line) in lines.iter().enumerate() {
            if rows.len() >= max_lines {
                return rows;
            }
            let more = index + 1 < recommendations.len() || line_index + 1 < lines.len();
            let mut visible = fit(scene, line, &style, scene.len(378.0));
            if more && rows.len() + 1 == max_lines {
                visible = fit(scene, &format!("{visible} …"), &style, scene.len(378.0));
            }
            rows.push((visible, recommendation.matched));
        }
    }
    rows
}

struct Guidance {
    available: bool,
    summary: String,
    positives: Vec<(String, bool)>,
    negatives: Vec<(String, bool)>,
}

impl Guidance {
    fn new<M: TextMeasure + ?Sized>(
        scene: &mut Scene<'_, M>,
        details: &RivenRollDetails,
        complete: bool,
    ) -> Self {
        let verdict = details.verdict.as_deref().unwrap_or(if complete {
            "No build verdict"
        } else {
            "Pending complete roll"
        });
        Self {
            available: details.advice_available,
            summary: format!(
                "{verdict} · {}",
                details.build.as_deref().unwrap_or("No build listed")
            ),
            positives: recommendation_lines(scene, &details.positives, 6),
            negatives: recommendation_lines(scene, &details.negatives, 3),
        }
    }
    fn height(&self) -> f64 {
        if !self.available {
            return 62.0;
        }
        75.0 + self.positives.len().max(1) as f64 * 18.0
            + 10.0
            + 20.0
            + self.negatives.len().max(1) as f64 * 18.0
            + 12.0
    }
}

fn same_guidance(
    a: &RivenRollDetails,
    a_complete: bool,
    b: &RivenRollDetails,
    b_complete: bool,
) -> bool {
    if a.advice_available != b.advice_available {
        return false;
    }
    if !a.advice_available {
        return true;
    }
    a.verdict == b.verdict
        && a.build == b.build
        && a.positives == b.positives
        && a.negatives == b.negatives
        && (a.verdict.is_some() || a_complete == b_complete)
}

fn draw_guidance<M: TextMeasure + ?Sized>(
    scene: &mut Scene<'_, M>,
    x: f32,
    y: f32,
    guidance: &Guidance,
    shared: bool,
) {
    let heading = scene.style(FontRole::Caps, Weight::Bold, 13.0, PLATINUM_DIM, 0.03);
    let small = scene.style(FontRole::Ui, Weight::Regular, 14.0, PLATINUM_DIM, 0.0);
    scene.bar(
        x + scene.len(16.0),
        x + scene.len(394.0),
        y,
        scene.len(1.0),
        RAISED,
    );
    scene.text(
        if shared {
            "44BANANAS · GUIDANCE FOR BOTH"
        } else {
            "44BANANAS · BUILD GUIDANCE"
        },
        &heading,
        PxPoint::new(x + scene.len(16.0), y + scene.len(10.0)),
        HAlign::Start,
        VAlign::Top,
    );
    if !guidance.available {
        scene.text(
            "Recommendations unavailable",
            &small,
            PxPoint::new(x + scene.len(16.0), y + scene.len(31.0)),
            HAlign::Start,
            VAlign::Top,
        );
        return;
    }
    let summary = fit(scene, &guidance.summary, &small, scene.len(378.0));
    scene.text(
        &summary,
        &small,
        PxPoint::new(x + scene.len(16.0), y + scene.len(31.0)),
        HAlign::Start,
        VAlign::Top,
    );
    scene.text(
        "RECOMMENDED",
        &heading,
        PxPoint::new(x + scene.len(16.0), y + scene.len(54.0)),
        HAlign::Start,
        VAlign::Top,
    );
    let draw_lines = |scene: &mut Scene<'_, M>, lines: &[(String, bool)], at: f32| {
        if lines.is_empty() {
            scene.text(
                "None listed",
                &small,
                PxPoint::new(x + scene.len(16.0), at),
                HAlign::Start,
                VAlign::Top,
            );
        }
        for (index, (text, matched)) in lines.iter().enumerate() {
            let style = scene.style(
                FontRole::Ui,
                if *matched {
                    Weight::Bold
                } else {
                    Weight::Regular
                },
                14.0,
                if *matched { GOLD } else { PLATINUM },
                0.0,
            );
            scene.text(
                text,
                &style,
                PxPoint::new(x + scene.len(16.0), at + scene.len(index as f64 * 18.0)),
                HAlign::Start,
                VAlign::Top,
            );
        }
    };
    draw_lines(scene, &guidance.positives, y + scene.len(75.0));
    let negatives_heading_y =
        y + scene.len(75.0 + guidance.positives.len().max(1) as f64 * 18.0 + 10.0);
    scene.text(
        "USEFUL NEGATIVES",
        &heading,
        PxPoint::new(x + scene.len(16.0), negatives_heading_y),
        HAlign::Start,
        VAlign::Top,
    );
    draw_lines(
        scene,
        &guidance.negatives,
        negatives_heading_y + scene.len(20.0),
    );
}

struct PanelHeading<'a> {
    text: &'a str,
    complete: bool,
}

fn panel<M: TextMeasure + ?Sized>(
    scene: &mut Scene<'_, M>,
    left: f64,
    heading: PanelHeading<'_>,
    rows: &[(Option<&RivenStatView>, bool)],
    details: &RivenRollDetails,
    guidance: Option<(&Guidance, bool)>,
    shared_elsewhere: bool,
) {
    let x = scene.hud.x_from_centre(left);
    let y = scene.hud.y(90.0);
    let width = scene.len(410.0);
    let guidance_top = 82.0 + rows.len() as f64 * 45.0 + 8.0;
    let height = if let Some((content, _)) = guidance {
        guidance_top + content.height()
    } else if shared_elsewhere {
        guidance_top + 35.0
    } else {
        guidance_top + 8.0
    };
    scene.plate(
        PxRect::new(x, y, width, scene.len(height)),
        scene.len(5.0),
        PLATE,
    );
    let heading_style = scene.style(FontRole::Caps, Weight::Bold, 13.0, PLATINUM_DIM, 0.03);
    let weapon_style = scene.style(FontRole::Ui, Weight::Bold, 17.0, PLATINUM, 0.0);
    let suffix_style = scene.style(FontRole::Ui, Weight::Regular, 16.0, PLATINUM, 0.0);
    let small_style = scene.style(FontRole::Ui, Weight::Regular, 14.0, PLATINUM_DIM, 0.0);
    let heading = if heading.complete {
        heading.text.to_owned()
    } else {
        format!("{} · PARTIAL", heading.text)
    };
    scene.text(
        &heading,
        &heading_style,
        PxPoint::new(x + scene.len(16.0), y + scene.len(11.0)),
        HAlign::Start,
        VAlign::Top,
    );
    let rank = details
        .rank
        .map_or_else(|| "Rank ?".to_owned(), |rank| format!("Rank {rank}"));
    scene.text(
        &rank,
        &small_style,
        PxPoint::new(x + scene.len(394.0), y + scene.len(12.0)),
        HAlign::End,
        VAlign::Top,
    );
    let weapon = details
        .weapon
        .as_deref()
        .unwrap_or("Riven title unavailable");
    let weapon = fit(scene, weapon, &weapon_style, scene.len(378.0));
    let name = scene.text(
        &weapon,
        &weapon_style,
        PxPoint::new(x + scene.len(16.0), y + scene.len(36.0)),
        HAlign::Start,
        VAlign::Top,
    );
    if let Some(suffix) = &details.suffix {
        let available = scene.len(378.0) - name.metrics.advance - scene.len(7.0);
        let inline = scene.measure(suffix, &suffix_style).advance <= available;
        let (suffix_x, suffix_y, suffix_width) = if inline {
            (
                x + scene.len(23.0) + name.metrics.advance,
                y + scene.len(37.0),
                available,
            )
        } else {
            (x + scene.len(16.0), y + scene.len(57.0), scene.len(378.0))
        };
        let suffix = fit(scene, suffix, &suffix_style, suffix_width);
        scene.text(
            &suffix,
            &suffix_style,
            PxPoint::new(suffix_x, suffix_y),
            HAlign::Start,
            VAlign::Top,
        );
    }
    for (index, (stat, differs)) in rows.iter().enumerate() {
        if let Some(stat) = stat {
            draw_stat(
                scene,
                x + scene.len(16.0),
                y + scene.len(82.0 + index as f64 * 45.0),
                scene.len(378.0),
                stat,
                *differs,
                false,
            );
        }
    }
    let guide_y = y + scene.len(guidance_top);
    if let Some((content, shared)) = guidance {
        draw_guidance(scene, x, guide_y, content, shared);
    } else if shared_elsewhere {
        scene.text(
            "Guidance shown with old roll",
            &small_style,
            PxPoint::new(x + scene.len(16.0), guide_y),
            HAlign::Start,
            VAlign::Top,
        );
    }
}

/// Evidence already validated for a single Riven opened from a chat link.
#[derive(Clone, Copy, Debug)]
pub struct RivenPreview<'a> {
    pub title: Option<&'a str>,
    pub rank: Option<u8>,
    pub stats: &'a [RivenStatView],
    pub complete: bool,
    pub verdict: Option<&'a str>,
}

/// Draw a single preview above the game's centered card.
pub fn riven_preview_scene<M: TextMeasure + ?Sized>(
    size: BufferSize,
    hud: &HudFrame,
    view: &RivenPreview<'_>,
    measure: &mut M,
) -> DrawList {
    let mut s = Scene::new(size, *hud, measure);
    let x = s.hud.x_from_centre(720.0);
    let y = s.hud.y(20.0);
    let width = s.len(480.0);
    let height = s.len(326.0);
    let radius = s.len(5.0);
    let plate = s.plate(PxRect::new(x, y, width, height), radius, PLATE);
    s.list.push(DrawOp::PushLayer {
        clip: Some(plate),
        opacity: 1.0,
    });
    let heading = s.style(FontRole::Caps, Weight::Bold, 15.0, PLATINUM_DIM, 0.03);
    let name = s.style(FontRole::Ui, Weight::Bold, 16.0, PLATINUM, 0.0);
    let heading_text = if view.complete {
        "RIVEN PREVIEW"
    } else {
        "RIVEN PREVIEW · PARTIAL"
    };
    s.text(
        heading_text,
        &heading,
        PxPoint::new(x + s.len(12.0), y + s.len(10.0)),
        HAlign::Start,
        VAlign::Top,
    );
    let rank = view
        .rank
        .map_or_else(|| "RANK ?".to_owned(), |rank| format!("RANK {rank}"));
    s.text(
        &rank,
        &heading,
        PxPoint::new(x + width - s.len(12.0), y + s.len(10.0)),
        HAlign::End,
        VAlign::Top,
    );
    if let Some(title) = view.title {
        let available = width - s.len(24.0);
        let lines = wrap_balanced(s.measure, title, &name, available, 2);
        for (index, line) in lines.iter().enumerate() {
            s.text(
                line,
                &name,
                PxPoint::new(x + s.len(12.0), y + s.len(36.0 + index as f64 * 20.0)),
                HAlign::Start,
                VAlign::Top,
            );
        }
    }
    for (index, stat) in view.stats.iter().take(4).enumerate() {
        draw_stat(
            &mut s,
            x + hud.len(12.0),
            y + hud.len(80.0 + index as f64 * 53.0),
            hud.len(456.0),
            stat,
            false,
            true,
        );
    }
    if let Some(verdict) = view.verdict {
        s.text(
            &format!("COMMUNITY: {verdict}"),
            &heading,
            PxPoint::new(x + s.len(12.0), y + s.len(295.0)),
            HAlign::Start,
            VAlign::Top,
        );
    }
    s.list.push(DrawOp::PopLayer);
    s.list
}

pub fn riven_scene<M: TextMeasure + ?Sized>(
    size: BufferSize,
    hud: &HudFrame,
    view: &RivenView,
    measure: &mut M,
) -> DrawList {
    let mut scene = Scene::new(size, *hud, measure);
    let rows = if view.single {
        view.old
            .iter()
            .take(4)
            .map(|stat| (Some(stat), None, false))
            .collect::<Vec<_>>()
    } else {
        comparison_rows(&view.old, &view.new)
    };
    let left_rows = rows
        .iter()
        .map(|(left, _, differs)| (*left, *differs))
        .collect::<Vec<_>>();
    let right_rows = rows
        .iter()
        .map(|(_, right, differs)| (*right, *differs))
        .collect::<Vec<_>>();
    let shared = !view.single
        && same_guidance(
            &view.old_details,
            view.old_complete,
            &view.new_details,
            view.new_complete,
        );
    let left_guidance = Guidance::new(&mut scene, &view.old_details, view.old_complete);
    panel(
        &mut scene,
        20.0,
        PanelHeading {
            text: if view.single {
                "CURRENT ROLL"
            } else {
                "OLD ROLL"
            },
            complete: view.old_complete,
        },
        &left_rows,
        &view.old_details,
        Some((&left_guidance, shared)),
        false,
    );
    if !view.single {
        let right_guidance =
            (!shared).then(|| Guidance::new(&mut scene, &view.new_details, view.new_complete));
        panel(
            &mut scene,
            1490.0,
            PanelHeading {
                text: "NEW ROLL",
                complete: view.new_complete,
            },
            &right_rows,
            &view.new_details,
            right_guidance.as_ref().map(|value| (value, false)),
            shared,
        );
    }
    scene.list
}
