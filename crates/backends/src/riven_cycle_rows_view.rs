//! Project a row session onto overlay rows: locked rows carry their real grade once the roll
//! shape is proven, pending rows show their best text and no grade.

use super::{Ctx, RowSession};
use crate::riven_overlay::*;

impl RowSession {
    /// Buff/curse flag of each stat, top to bottom, when the layout proves the stat count and
    /// every stat's sign is known: from the locked stat, or from a pending row's read sign and
    /// its best-read label.
    fn curse_flags(&self, ctx: Ctx<'_>) -> Option<Vec<bool>> {
        let export = ctx.export?;
        let (_, class) = self.weapon(ctx)?;
        if self.has_unknown() {
            return None;
        }
        let units = self.units();
        if !(2..=4).contains(&units.len()) {
            return None;
        }
        units
            .iter()
            .map(|&(head, _)| {
                if let Some(locked) = &self.rows[head].stat {
                    return locked.curse;
                }
                let text = recognize::riven::without_stray_glyphs(&self.rows[head].text);
                let stats = riven::cycle::parse_stats(&text);
                let [stat] = stats.as_slice() else {
                    return None;
                };
                let (tag, base) = stat_base(export, class, &stat.name)?;
                riven::cycle::is_curse(stat, tag, base)
            })
            .collect()
    }

    /// The card's stat rows for display, or `None` when the session has no stat rows.
    pub(in crate::riven_overlay) fn rows_view(
        &self,
        ctx: Ctx<'_>,
        rank: Option<u8>,
    ) -> Option<Vec<RivenStatView>> {
        let units = self.units();
        if units.is_empty() {
            return None;
        }
        let flags = self.curse_flags(ctx);
        let curses = flags
            .as_ref()
            .map(|flags| flags.iter().filter(|c| **c).count());
        let shape = curses
            .zip(rank.filter(|rank| *rank <= riven::formula::MAX_RANK))
            .and_then(|(curses, rank)| {
                let buffs = units.len() - curses;
                ((2..=3).contains(&buffs) && curses <= 1).then_some(riven::Shape {
                    disposition: riven::formula::DEFAULT_DISPOSITION,
                    rank,
                    buffs,
                    curses,
                })
            });
        let export = ctx.export;
        let class = self.weapon(ctx).map(|(_, class)| class);
        Some(
            units
                .iter()
                .map(|&(head, end)| {
                    let Some(locked) = &self.rows[head].stat else {
                        let text = self.rows[head..end]
                            .iter()
                            .map(|row| row.text.trim())
                            .collect::<Vec<_>>()
                            .join(" ");
                        // A candidate row shows its parsed stat and the exported stat it names,
                        // when its read is unambiguous.
                        let clean = recognize::riven::without_stray_glyphs(&text);
                        let stats = riven::cycle::parse_stats(&clean);
                        let [stat] = stats.as_slice() else {
                            return RivenStatView {
                                text,
                                ..Default::default()
                            };
                        };
                        let identity = export.zip(class).and_then(|(export, class)| {
                            stat_base(export, class, &stat.name).map(|(tag, _)| tag.to_owned())
                        });
                        return RivenStatView {
                            text: riven_details::display_stat(stat),
                            identity,
                            ..Default::default()
                        };
                    };
                    let mut row = RivenStatView {
                        text: riven_details::display_stat(&locked.stat),
                        identity: locked.tag.clone(),
                        ..Default::default()
                    };
                    if let (Some(shape), Some(export), Some(class), Some(tag), Some(curse)) = (
                        shape.as_ref(),
                        export,
                        class,
                        locked.tag.as_deref(),
                        locked.curse,
                    ) && let Some((_, base)) = stat_base(export, class, &locked.stat.name)
                    {
                        row.curse = Some(curse);
                        let grade =
                            riven_details::grade_cycle_row(&locked.stat, tag, base, curse, shape);
                        row.grade = grade.grade;
                        row.range = grade.range;
                        row.quality = grade.quality;
                    }
                    row
                })
                .collect(),
        )
    }
}
