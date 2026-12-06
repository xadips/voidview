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
    // The bar detector's three-card count has only synthetic evidence. A missing outer bar can
    // otherwise turn a four-card screen into a confidently wrong narrower result.
    if count != 2 && count != 4 {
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
