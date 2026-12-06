use slint::{Model, ModelRc, VecModel};

use crate::CraftCard;

pub(super) const MAX_COLUMNS: usize = 16;

/// Place each visual row independently, with the tallest card setting only that row's height.
pub(super) fn place(cards: &mut [CraftCard]) {
    let mut full_y = vec![vec![0.0; MAX_COLUMNS]; cards.len()];
    let mut full_end = full_y.clone();
    let mut compact_y = full_y.clone();
    let mut compact_end = full_y.clone();
    for columns in 1..=MAX_COLUMNS {
        let (mut full, mut compact) = (0.0_f32, 0.0_f32);
        for (row, chunk) in cards.chunks(columns).enumerate() {
            let full_height = chunk
                .iter()
                .map(|card| card.full_height)
                .fold(0.0, f32::max);
            let compact_height = chunk
                .iter()
                .map(|card| card.compact_height)
                .fold(0.0, f32::max);
            for index in row * columns..row * columns + chunk.len() {
                full_y[index][columns - 1] = full;
                full_end[index][columns - 1] = full + full_height;
                compact_y[index][columns - 1] = compact;
                compact_end[index][columns - 1] = compact + compact_height;
            }
            full += full_height;
            compact += compact_height;
        }
    }
    for (index, card) in cards.iter_mut().enumerate() {
        card.full_y = ModelRc::new(VecModel::from(std::mem::take(&mut full_y[index])));
        card.full_end = ModelRc::new(VecModel::from(std::mem::take(&mut full_end[index])));
        card.compact_y = ModelRc::new(VecModel::from(std::mem::take(&mut compact_y[index])));
        card.compact_end = ModelRc::new(VecModel::from(std::mem::take(&mut compact_end[index])));
    }
}

/// Translate variable-height visual rows to the collection art cache's 190px row units.
pub(super) fn geometry(
    cards: &ModelRc<CraftCard>,
    columns: usize,
    height: f32,
    offset: f32,
    compact: bool,
) -> (f32, f32, f32) {
    let columns = columns.clamp(1, MAX_COLUMNS);
    if cards.row_count() == 0 || height <= 0.0 || !height.is_finite() || !offset.is_finite() {
        return (0.0, 0.0, 0.0);
    }
    let mut first = None;
    let mut last = 0;
    for (row, index) in (0..cards.row_count()).step_by(columns).enumerate() {
        let Some(card) = cards.row_data(index) else {
            break;
        };
        let (ys, ends) = if compact {
            (&card.compact_y, &card.compact_end)
        } else {
            (&card.full_y, &card.full_end)
        };
        let Some(y) = ys.row_data(columns - 1) else {
            return (0.0, 0.0, 0.0);
        };
        let Some(end) = ends.row_data(columns - 1) else {
            return (0.0, 0.0, 0.0);
        };
        if end > offset && y < offset + height {
            first.get_or_insert(row);
            last = row + 1;
        }
    }
    let Some(first) = first else {
        return (0.0, 0.0, 0.0);
    };
    (
        columns as f32 * 170.0,
        (last - first) as f32 * 190.0,
        first as f32 * 190.0,
    )
}
