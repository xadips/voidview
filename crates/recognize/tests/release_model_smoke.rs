use recognize::reward::{CardCandidates, RewardEntry, read_cards_in};
use recognize::{ImageView, OcrError, PixelFormat, choice};

#[test]
#[ignore = "run beside the extracted release binaries with cargo xtask package smoke"]
fn packaged_reward_model() {
    assert!(std::env::var_os("VOIDVIEW_MODELS_DIR").is_none());
    let exe = std::env::current_exe().unwrap();
    let bundle = exe.parent().unwrap().join(if cfg!(windows) {
        "share/voidview/models"
    } else {
        "../share/voidview/models"
    });
    let paths = platform::paths::Paths::resolve().unwrap();
    assert!(!paths.models_dir().exists());
    let at = recognize::locations::ocr_locations(&paths.models_dir());
    assert_eq!(
        at.models.canonicalize().unwrap(),
        bundle.canonicalize().unwrap()
    );
    let choice = choice::reward(&at);
    match std::env::var("VOIDVIEW_RELEASE_MODEL_SMOKE").as_deref() {
        Ok("valid") => verify_reward(choice.unwrap()),
        Ok("missing") => assert_eq!(choice.unwrap_err(), OcrError::ModelMissing),
        Ok("tampered" | "group-writable" | "group-writable-dir") => {
            assert_eq!(choice.unwrap_err(), OcrError::ModelRejected);
        }
        other => panic!("unknown smoke case {other:?}"),
    }
}

fn verify_reward(chosen: choice::Chosen<recognize::reward::ReadOptions>) {
    const EXPECTED: [&str; 4] = [
        "Braton Prime Blueprint",
        "2 X Forma Blueprint",
        "Burston Prime Stock",
        "Trumna Prime Blueprint",
    ];
    let png = corpus_test_data::decode_png(include_bytes!(
        "../../corpus/data/reward-title-bands/frames/reward-4card-1080p.png"
    ))
    .unwrap();
    let rgba = png.rgba().unwrap();
    let frame = ImageView::new(
        png.width,
        png.height,
        4 * png.width as usize,
        PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let entries = EXPECTED.map(|name| RewardEntry::new(name, 0));
    let candidates = CardCandidates {
        pool: &entries,
        catalog: &[],
    };
    let mut engine = chosen.factory.create().unwrap();
    let observations = read_cards_in(engine.as_mut(), &frame, candidates, chosen.read).unwrap();
    let names: Vec<_> = observations.iter().map(|card| card.name.as_str()).collect();
    assert_eq!(names, EXPECTED);
}
