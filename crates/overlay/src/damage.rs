//! Fine-grained damage between two draw lists.
//!
//! [`DrawList::damage`] is the contract's answer: the union of both lists' bounds. That is right
//! for showing and hiding, but a reward strip where one card's price changed, or a kiosk grid
//! that scrolled while the basket stood still, would repaint far more than moved. [`damage`]
//! compares the ops: everything before the first difference and after the last is identical and
//! painted identically (same enclosing layers), so only the union of what the differing ops can
//! show needs repainting. When the clips of the layers around the unchanged tail differ, it falls back
//! to [`DrawList::damage`]. The result is never larger than that.

use capture::BufferSize;

use crate::draw::{Damage, DrawList, DrawOp, op_extent};
use crate::units::PxRect;

/// What to repaint when `next` replaces `previous`; see the [module documentation](self).
pub fn damage(previous: Option<&DrawList>, next: &DrawList) -> Damage {
    let coarse = next.damage(previous);
    let Some(previous) = previous else {
        return coarse;
    };
    if coarse == Damage::Full || coarse == Damage::None {
        return coarse;
    }
    let (a, b) = (previous.ops(), next.ops());
    let prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let room = a.len().min(b.len()) - prefix;
    let suffix = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(room)
        .take_while(|(x, y)| x == y)
        .count();
    let (a_end, b_end) = (a.len() - suffix, b.len() - suffix);
    if layer_stack(a, a_end) != layer_stack(b, b_end) {
        return coarse;
    }
    let (fa, fb) = (footprints(previous), footprints(next));
    let mut total: Option<PxRect> = None;
    for rect in fa[prefix..a_end].iter().chain(&fb[prefix..b_end]).flatten() {
        total = Some(total.map_or(*rect, |t| t.union(rect)));
    }
    let size: BufferSize = next.size();
    match total.and_then(|r| r.to_buffer_rect(size)) {
        Some(rect) => Damage::Rect(rect),
        None => Damage::None,
    }
}

/// The clips of the layers open before op `end`. Opacity is left out on purpose: a layer whose
/// opacity changed was opened by a differing op (everything before the first difference is
/// identical), and that op's footprint is the whole layer.
fn layer_stack(ops: &[DrawOp], end: usize) -> Vec<Option<PxRect>> {
    let mut stack = Vec::new();
    for op in &ops[..end] {
        match op {
            DrawOp::PushLayer { clip, .. } => stack.push(*clip),
            DrawOp::PopLayer => {
                stack.pop();
            }
            _ => {}
        }
    }
    stack
}

/// For every op, what it can show in surface pixels: a drawing op's extent clipped by every
/// enclosing layer and the surface, a `PushLayer`'s the union of everything inside it. `None`
/// when nothing shows (and for `PopLayer`). The list must be valid.
pub(crate) fn footprints(list: &DrawList) -> Vec<Option<PxRect>> {
    let surface = PxRect::from_buffer_size(list.size());
    let mut out = vec![None; list.ops().len()];
    let mut clips: Vec<Option<PxRect>> = vec![Some(surface)];
    let mut open: Vec<(usize, Option<PxRect>)> = Vec::new();
    for (index, op) in list.ops().iter().enumerate() {
        let current = *clips.last().unwrap_or(&None);
        match op {
            DrawOp::PushLayer { clip, opacity } => {
                let hidden = *opacity <= 0.0 || opacity.is_nan();
                let next = match (current, clip) {
                    (None, _) => None,
                    _ if hidden => None,
                    (Some(c), None) => Some(c),
                    (Some(c), Some(k)) => c.intersect(k),
                };
                clips.push(next);
                open.push((index, None));
            }
            DrawOp::PopLayer => {
                if clips.len() > 1 {
                    clips.pop();
                }
                if let Some((idx, content)) = open.pop() {
                    out[idx] = content;
                    if let (Some(c), Some(parent)) = (content, open.last_mut()) {
                        parent.1 = Some(parent.1.map_or(c, |p| p.union(&c)));
                    }
                }
            }
            _ => {
                let (Some(clip), Some(extent)) = (current, op_extent(op)) else {
                    continue;
                };
                if let Some(visible) = extent.intersect(&clip) {
                    out[index] = Some(visible);
                    if let Some(top) = open.last_mut() {
                        top.1 = Some(top.1.map_or(visible, |t| t.union(&visible)));
                    }
                }
            }
        }
    }
    out
}
