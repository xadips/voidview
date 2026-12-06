//! Optional preview labels stay independent from the card body.

use recognize::{ImageView, Interface, OcrEngine, riven_preview};

pub(super) fn side_labels(
    image: &ImageView<'_>,
    engine: &mut dyn OcrEngine,
    cancelled: impl Fn() -> bool,
) -> Option<riven_preview::SideLabels> {
    let side = riven_preview::side_labels_unless(engine, *image, Interface::Full, &cancelled);
    if cancelled() {
        None
    } else {
        side.unwrap_or_else(|_| Some(Default::default()))
    }
}
