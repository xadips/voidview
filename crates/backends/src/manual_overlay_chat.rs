//! Preview-only capture for correlated chat links.

use super::*;

/// Preview-only capture. A cue sequence invalidates in-flight OCR immediately on replacement.
pub(in crate::riven_overlay) fn run(
    config: &Config,
    feed: &OverlayFeed,
    run: &CaptureRun,
    engine: &mut dyn recognize::OcrEngine,
    export: Option<&RivenExport>,
    sheet: Option<Arc<Sheet>>,
) {
    let Some(sequence) = run.chat else {
        return;
    };
    let permitted = || {
        let snapshot = feed.snapshot();
        run.permitted(feed)
            && snapshot.slices.setup.preferences.riven_overlay
            && snapshot.slices.riven_chat.sequence == sequence
            && snapshot.slices.riven_chat.observed_at.is_some()
    };
    let mut cache = crate::riven_chat_preview::Cache::default();
    cache.set_sheet(sheet.clone());
    let mut pixels = Vec::new();
    let mut missing_since = None;
    while permitted() {
        let Some(Ok(frame)) = config
            .screen
            .grab_unless(crate::screen::GRAB_TIMEOUT, || !permitted())
        else {
            break;
        };
        let geometry = frame.geometry().clone();
        let size = geometry.buffer_px();
        let Ok(size) = frame.rgba8(BufferRect::new(0, 0, size.width, size.height), &mut pixels)
        else {
            break;
        };
        let Ok(image) = ImageView::new(
            size.width,
            size.height,
            size.width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        ) else {
            break;
        };
        let snapshot = feed.snapshot();
        cache.set_sheet(overlay_sheet(&snapshot, sheet.as_ref()));
        let result = cache.read(
            &image,
            engine,
            export,
            snapshot.slices.collection.overlay_data.catalog.as_ref(),
            || !permitted(),
        );
        if !permitted() {
            break;
        }
        match result {
            Ok(crate::riven_chat_preview::Look::Present(Some(view))) => {
                missing_since = None;
                let _ = run
                    .send
                    .send(Message::Manual(Read::Preview(view), geometry));
            }
            Ok(crate::riven_chat_preview::Look::Present(None)) => {
                let _ = run.send.send(Message::ManualStatus(
                    OverlayScanStatus::Scanning,
                    ManualEvidence::PreviewChanged,
                ));
                if !cache.retry_remaining() {
                    missing_since.get_or_insert_with(Instant::now);
                }
            }
            Ok(crate::riven_chat_preview::Look::Cancelled) => break,
            _ => {
                let _ = run.send.send(Message::ManualStatus(
                    OverlayScanStatus::NoSupportedScreen,
                    ManualEvidence::ValidatedLoss,
                ));
                missing_since.get_or_insert_with(Instant::now);
            }
        }
        if missing_since.is_some_and(|at: Instant| at.elapsed() >= Duration::from_secs(4)) {
            break;
        }
        if !CancelToken::sleep_any(&[&run.outer, &run.worker_cancel], RETRY) {
            break;
        }
    }
}
