use super::*;

pub(super) fn reward_read(
    engine: &mut dyn recognize::OcrEngine,
    image: &ImageView<'_>,
    entries: &[RewardEntry],
    base: ReadOptions,
) -> Result<Option<Read>, OverlayScanStatus> {
    let Some((interface, count)) = recognize::interface::search_reward(image) else {
        return Ok(None);
    };
    if !(2..=4).contains(&count) {
        return Ok(None);
    }
    let options = ReadOptions {
        interface,
        expected_cards: Some(count),
        ..base
    };
    if count == 2 {
        for slot in [0, 3] {
            match recognize::reward::read_slot(engine, image, 4, slot, options) {
                Ok(text) if text.trim().is_empty() => {}
                Ok(_) => return Ok(None),
                Err(error) => return reward_failure(error),
            }
        }
    }
    if count == 3 && !outside_three_is_empty(engine, image, options)? {
        return Ok(None);
    }
    let candidates = CardCandidates {
        pool: &[],
        catalog: entries,
    };
    match recognize::reward::read_cards_in(engine, image, candidates, options) {
        Ok(cards) => Ok(Some(Read::Reward(cards, interface))),
        Err(error) => reward_failure(error),
    }
}

pub(super) fn reward_failure(
    error: recognize::reward::ReadFailure,
) -> Result<Option<Read>, OverlayScanStatus> {
    use recognize::reward::ReadFailure;
    match error {
        ReadFailure::NoCandidates | ReadFailure::Blank { .. } | ReadFailure::NoMatch { .. } => {
            Ok(None)
        }
        ReadFailure::Crop(_) => Err(OverlayScanStatus::UnsupportedLayout),
        ReadFailure::Engine(_) => Err(OverlayScanStatus::ModelUnavailable),
    }
}

// Isolate the portions of four-card outer title bands that lie beyond the three-card block.
// A missing divider on a wider screen must not turn it into a complete narrower result.
fn outside_three_is_empty(
    engine: &mut dyn recognize::OcrEngine,
    image: &ImageView<'_>,
    options: ReadOptions,
) -> Result<bool, OverlayScanStatus> {
    for slot in [0, 3] {
        match recognize::reward::read_three_outer(engine, image, slot, options) {
            Ok(text) if text.trim().is_empty() => {}
            Ok(_) => return Ok(false),
            Err(error) => {
                return match reward_failure(error) {
                    Ok(_) => Ok(false),
                    Err(status) => Err(status),
                };
            }
        }
    }
    Ok(true)
}
