use super::*;
use corpus::pipelines::reward::load_default_frames;
use recognize::engine::{OcrLine, OcrOutput, OcrWord};
use recognize::fake::{FakeEngine, FakeScript};
use recognize::image::PixelRect;

#[test]
fn reward_engine_and_crop_failures_do_not_become_screen_loss() {
    use recognize::engine::OcrError;
    use recognize::reward::ReadFailure;
    let cases =
        load_default_frames(&["reward-masked-2card-tooltip", "reward-masked-4card-fps"]).unwrap();
    for case in &cases {
        let id = &case.id;
        let mut engine = FakeEngine::always(Err(OcrError::Engine("fixture failure")));
        assert!(
            matches!(
                reward_read(
                    &mut engine,
                    &case.view(),
                    &case.catalog,
                    ReadOptions::default()
                ),
                Err(OverlayScanStatus::ModelUnavailable)
            ),
            "{id}"
        );
    }
    assert!(matches!(
        reward_failure(ReadFailure::Crop(
            recognize::image::ImageError::CropOutOfBounds
        )),
        Err(OverlayScanStatus::UnsupportedLayout)
    ));
    assert!(matches!(
        reward_failure(ReadFailure::NoCandidates),
        Ok(None)
    ));
    assert!(matches!(
        reward_failure(ReadFailure::Blank { slot: 0 }),
        Ok(None)
    ));
    assert!(matches!(
        reward_failure(ReadFailure::NoMatch { slot: 0 }),
        Ok(None)
    ));
}

fn text(value: &str) -> Result<OcrOutput, recognize::OcrError> {
    let bbox = PixelRect {
        x: 0,
        y: 0,
        width: 10,
        height: 10,
    };
    Ok(OcrOutput {
        lines: vec![OcrLine {
            words: vec![OcrWord {
                text: value.to_owned(),
                confidence: 1.0,
                bbox,
                symbols: vec![],
            }],
            bbox,
            confidence: 1.0,
        }],
        elapsed: Duration::ZERO,
    })
}

pub(crate) fn with_three_bars(case: &corpus::pipelines::reward::FrameCase) -> Vec<u8> {
    let mut pixels = case.image.data().to_vec();
    let width = case.image.width() as usize;
    for card in 0..3 {
        for y in 478..481 {
            for x in 599 + 242 * card..837 + 242 * card {
                let at = (y * width + x) * 4;
                pixels[at..at + 3].fill(200);
            }
        }
    }
    pixels
}

#[test]
fn reward_requires_proven_count_and_every_title() {
    let cases = load_default_frames(&[
        "reward-masked-2card-tooltip",
        "reward-masked-4card-fps",
        "reward-3card-1080p",
        "reward-4card-1080p",
    ])
    .unwrap();
    let [tooltip, fps, three, four] = cases.as_slice() else {
        panic!("expected all four reward fixtures");
    };
    for (case, count) in [(tooltip, 2), (fps, 4)] {
        let id = &case.id;
        assert_eq!(
            recognize::interface::search_reward(&case.view()).map(|(_, n)| n),
            Some(count),
            "{id}"
        );
        let script = FakeScript::new();
        if count == 2 {
            script.push(text(""));
            script.push(text(""));
        }
        for name in &case.expected {
            script.push(text(name));
        }
        let mut engine = FakeEngine::with_script(script);
        let Some(Read::Reward(cards, _)) = reward_read(
            &mut engine,
            &case.view(),
            &case.catalog,
            ReadOptions::default(),
        )
        .unwrap() else {
            panic!("{id} must publish exactly {count} validated cards");
        };
        assert_eq!(
            cards.iter().map(|c| &c.name).collect::<Vec<_>>(),
            case.expected.iter().collect::<Vec<_>>(),
            "{id}"
        );
    }
    let pixels = with_three_bars(three);
    let view = ImageView::new(1920, 1080, 1920 * 4, PixelFormat::Rgba8, &pixels).unwrap();
    assert_eq!(
        recognize::interface::search_reward(&view).map(|(_, n)| n),
        Some(3)
    );
    let script = FakeScript::new();
    script.push(text(""));
    script.push(text(""));
    for name in &three.expected {
        script.push(text(name));
    }
    let mut engine = FakeEngine::with_script(script);
    let Some(Read::Reward(cards, _)) =
        reward_read(&mut engine, &view, &three.catalog, ReadOptions::default()).unwrap()
    else {
        panic!("expected three complete cards")
    };
    assert_eq!(
        cards.iter().map(|c| &c.name).collect::<Vec<_>>(),
        three.expected.iter().collect::<Vec<_>>()
    );
    let script = FakeScript::new();
    script.push(text(""));
    for name in &four.expected {
        script.push(text(name));
    }
    let mut engine = FakeEngine::with_script(script);
    assert!(
        reward_read(
            &mut engine,
            &four.view(),
            &four.catalog,
            ReadOptions::default()
        )
        .unwrap()
        .is_none(),
        "a missing side cannot become a three-card result"
    );
}

#[test]
fn requires_models_damaged_four_does_not_publish_three() {
    let Some(mut engine) = crate::test_models::model() else {
        return;
    };
    let cases = load_default_frames(&["reward-4card-1080p"]).unwrap();
    let case = &cases[0];
    let pixels = with_three_bars(case);
    let image = ImageView::new(1920, 1080, 1920 * 4, PixelFormat::Rgba8, &pixels).unwrap();
    assert_eq!(
        recognize::interface::search_reward(&image).map(|(_, n)| n),
        Some(3)
    );
    assert!(
        reward_read(
            engine.as_mut(),
            &image,
            &case.catalog,
            ReadOptions::default()
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn requires_models_real_model_reads_proven_reward_corpus_frames() {
    let Some(models) = std::env::var_os("VOIDVIEW_MODELS_DIR") else {
        assert!(std::env::var_os("VOIDVIEW_REQUIRE_MODELS").is_none());
        return;
    };
    let chosen =
        recognize::choice::reward(&recognize::choice::Locations::with_models(models)).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let cases = load_default_frames(&[
        "reward-masked-2card-tooltip",
        "reward-masked-4card-fps",
        "reward-3card-1080p",
    ])
    .unwrap();
    for case in &cases {
        let id = &case.id;
        let pixels = (case.id == "reward-3card-1080p").then(|| with_three_bars(case));
        let view = pixels.as_ref().map_or_else(
            || case.view(),
            |p| ImageView::new(1920, 1080, 1920 * 4, PixelFormat::Rgba8, p).unwrap(),
        );
        let Some(Read::Reward(cards, _)) =
            reward_read(engine.as_mut(), &view, &case.catalog, chosen.read).unwrap()
        else {
            panic!("{id} must produce a complete validated reward read");
        };
        assert_eq!(
            cards.iter().map(|c| &c.name).collect::<Vec<_>>(),
            case.expected.iter().collect::<Vec<_>>(),
            "{id}"
        );
    }
}
