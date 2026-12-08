//! The PP-OCR engines on the pinned model, through the public contract. Skipped, with a printed
//! note, when the model has not been fetched (`cargo xtask fetch-models`); `cargo xtask verify`
//! fetches first and makes a missing model a failure.

#![cfg(feature = "rten")]

mod common;

use recognize::models::PPOCR_V6_TINY;
use recognize::ppocr::PpOcrModel;
use recognize::{
    CandidateSet, Charset, EngineFactory, ImageView, Layout, OcrError, OcrRequest, PixelFormat,
    PixelRect, ScoreSource, normalise,
};

use common::{fixture_gray, model_dir};

const TITLE: &str = "Dual Zoren Prime Handle";

fn model_of() -> Option<PpOcrModel> {
    let dir = model_dir(PPOCR_V6_TINY.dir_name)?;
    Some(PpOcrModel::verified(&dir).expect("the cached product model verifies"))
}

fn request(image: ImageView<'_>, layout: Layout, charset: Charset) -> OcrRequest<'_> {
    OcrRequest {
        image,
        layout,
        charset,
        max_choices: 0,
    }
}

/// Names a reward screen could show, including close neighbours of the true one.
fn vocabulary() -> CandidateSet {
    CandidateSet::new([
        TITLE,
        "Dual Zoren Prime Blade",
        "Dual Zoren Prime Blueprint",
        "Dual Kamas Prime Handle",
        "Dual Kamas Prime Blade",
        "Dual Cleavers Prime Handle",
        "Dual Cleavers Prime Blade",
        "Dual Ichor Prime Handle",
        "Dual Toxocyst Prime Blueprint",
        "Dual Keres Prime Blueprint",
        "Dual Ether Prime Handle",
        "Dual Raza Prime Blade",
        "Zoren Prime Handle",
        "Zorren Prime Handle",
        "Dual Zoren Handle",
        "Ash Prime Systems",
        "Ash Prime Chassis Blueprint",
        "Ash Prime Neuroptics",
        "Forma Blueprint",
        "2X Forma Blueprint",
        "Braton Prime Barrel",
        "Braton Prime Receiver",
        "Bo Prime Handle",
        "Bo Prime Ornament",
        "Boar Prime Barrel",
        "Boltor Prime Stock",
        "Octavia Prime Chassis Blueprint",
        "Nikana Prime Hilt",
        "Nikana Prime Blade",
        "Paris Prime Grip",
        "Paris Prime Lower Limb",
        "Soma Prime Barrel",
        "Spira Prime Pouch",
        "Tigris Prime Barrel",
        "Orthos Prime Handle",
        "Orthos Prime Blade",
        "Dual Heat Swords",
        "Dual Skana Blade",
        "Dual Zoren Prime Handle Blueprint",
        "Dual Zoren Primed Handle",
    ])
}

fn the_fixture_reads_as_its_title(factory: &dyn EngineFactory) {
    let gray = fixture_gray();
    let mut engine = factory.create().unwrap();
    for layout in [Layout::Sparse, Layout::Block] {
        let output = engine
            .recognize(&request(gray.view(), layout, Charset::Any))
            .unwrap();
        assert_eq!(
            normalise(&output.text()),
            normalise(TITLE),
            "{layout:?} read {:?}",
            output.text()
        );
        assert!(output.lines.iter().any(|line| line.words.len() > 1));
        for line in &output.lines {
            assert!((0.0..=1.0).contains(&line.confidence));
            assert!(line.confidence > 0.5, "confidence {}", line.confidence);
            for word in &line.words {
                assert!((0.0..=1.0).contains(&word.confidence));
                let b: PixelRect = word.bbox;
                assert!(b.width > 0 && b.height > 0);
                assert!(
                    b.x + b.width <= gray.width() && b.y + b.height <= gray.height(),
                    "{b:?}"
                );
            }
        }
    }
}

fn single_line_reads_the_title_row(factory: &dyn EngineFactory) {
    let gray = fixture_gray();
    let full = gray.view();
    // The title row alone, below the ornament.
    let crop = full
        .crop(PixelRect {
            x: 0,
            y: 70,
            width: gray.width(),
            height: gray.height() - 70,
        })
        .unwrap();
    let output = factory
        .create()
        .unwrap()
        .recognize(&request(crop, Layout::SingleLine, Charset::Any))
        .unwrap();
    assert_eq!(
        normalise(&output.text()),
        normalise(TITLE),
        "read {:?}",
        output.text()
    );
    assert_eq!(output.lines.len(), 1);
}

fn rgb_and_rgba_read_the_same_title(factory: &dyn EngineFactory) {
    let gray = fixture_gray();
    let mut engine = factory.create().unwrap();
    let rgb: Vec<u8> = gray.data().iter().flat_map(|&v| [v, v, v]).collect();
    let view = ImageView::new(
        gray.width(),
        gray.height(),
        gray.width() as usize * 3,
        PixelFormat::Rgb8,
        &rgb,
    )
    .unwrap();
    let a = engine
        .recognize(&request(view, Layout::Sparse, Charset::Any))
        .unwrap();
    let rgba: Vec<u8> = gray.data().iter().flat_map(|&v| [v, v, v, 255]).collect();
    let view = ImageView::new(
        gray.width(),
        gray.height(),
        gray.width() as usize * 4,
        PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let b = engine
        .recognize(&request(view, Layout::Sparse, Charset::Any))
        .unwrap();
    assert_eq!(normalise(&a.text()), normalise(TITLE));
    assert_eq!(a.text(), b.text());
}

fn choices_lead_with_the_read_character(factory: &dyn EngineFactory) {
    let gray = fixture_gray();
    let mut engine = factory.create().unwrap();
    assert!(engine.info().capabilities.choices);
    assert!(engine.info().capabilities.word_boxes);
    let mut asked = request(gray.view(), Layout::Sparse, Charset::Any);
    asked.max_choices = 3;
    let output = engine.recognize(&asked).unwrap();
    for word in output.lines.iter().flat_map(|l| &l.words) {
        assert_eq!(word.symbols.len(), word.text.chars().count());
        for (symbol, ch) in word.symbols.iter().zip(word.text.chars()) {
            assert!(!symbol.choices.is_empty() && symbol.choices.len() <= 3);
            assert_eq!(symbol.choices[0].text, ch.to_string());
            assert!(
                symbol
                    .choices
                    .windows(2)
                    .all(|w| w[0].confidence >= w[1].confidence)
            );
        }
    }
    asked.max_choices = 0;
    let none = engine.recognize(&asked).unwrap();
    assert!(
        none.lines
            .iter()
            .flat_map(|l| &l.words)
            .all(|w| w.symbols.is_empty())
    );
}

fn blank_frames_produce_nothing(factory: &dyn EngineFactory) {
    let mut engine = factory.create().unwrap();
    for value in [0_u8, 255] {
        let data = vec![value; 400 * 80];
        let view = ImageView::gray(400, 80, &data).unwrap();
        let output = engine
            .recognize(&request(view, Layout::Sparse, Charset::Any))
            .unwrap();
        assert!(output.is_empty(), "value {value} read {:?}", output.text());
    }
}

fn charset_restricts_and_does_not_stick(factory: &dyn EngineFactory) {
    let gray = fixture_gray();
    let mut engine = factory.create().unwrap();
    let digits = engine
        .recognize(&request(gray.view(), Layout::Sparse, Charset::Digits))
        .unwrap();
    assert!(
        !digits.text().chars().any(char::is_alphabetic),
        "read {:?}",
        digits.text()
    );
    let letters = engine
        .recognize(&request(
            gray.view(),
            Layout::Sparse,
            Charset::Allow("DualZorenPrimeHandle ".into()),
        ))
        .unwrap();
    assert_eq!(normalise(&letters.text()), normalise(TITLE));
    assert!(
        letters
            .text()
            .chars()
            .all(|c| "DualZorenPrimeHandle ".contains(c))
    );
    let any = engine
        .recognize(&request(gray.view(), Layout::Sparse, Charset::Any))
        .unwrap();
    assert_eq!(normalise(&any.text()), normalise(TITLE));
}

fn candidate_scoring_ranks_the_true_name_first(factory: &dyn EngineFactory) {
    let gray = fixture_gray();
    let mut engine = factory.create().unwrap();
    assert!(engine.info().capabilities.candidate_scoring);
    let set = vocabulary();
    let all: Vec<_> = set.ids().collect();
    // SingleLine reads the whole crop as one line, so it gets the title row without the ornament.
    let title_row = gray
        .view()
        .crop(PixelRect {
            x: 0,
            y: 70,
            width: gray.width(),
            height: gray.height() - 70,
        })
        .unwrap();
    for (layout, view) in [
        (Layout::Sparse, gray.view()),
        (Layout::Block, gray.view()),
        (Layout::SingleLine, title_row),
    ] {
        let scores = engine
            .score_candidates(&request(view, layout, Charset::Any), &set, &all)
            .unwrap()
            .expect("the engine scores candidates");
        assert_eq!(scores.len(), all.len());
        assert!(scores.iter().zip(&all).all(|(s, id)| s.id == *id));
        assert!(
            scores
                .iter()
                .all(|s| s.source == ScoreSource::EngineLikelihood)
        );
        let best = scores
            .iter()
            .max_by(|a, b| a.score.total_cmp(&b.score))
            .unwrap();
        assert_eq!(set.name(best.id), TITLE, "{layout:?}");
        let runner_up = scores
            .iter()
            .filter(|s| s.id != best.id)
            .map(|s| s.score)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            best.score > runner_up + 1.0,
            "{layout:?}: {} vs {runner_up}",
            best.score
        );
        assert!(best.score <= 0.0 && best.score > -5.0, "{}", best.score);
    }
}

fn scoring_a_blank_crop_spells_nothing(factory: &dyn EngineFactory) {
    let mut engine = factory.create().unwrap();
    let set = vocabulary();
    let all: Vec<_> = set.ids().collect();
    let data = vec![255_u8; 300 * 60];
    let view = ImageView::gray(300, 60, &data).unwrap();
    let scores = engine
        .score_candidates(&request(view, Layout::Sparse, Charset::Any), &set, &all)
        .unwrap()
        .unwrap();
    assert_eq!(scores.len(), all.len());
    assert!(
        scores
            .iter()
            .all(|s| s.score == recognize::ppocr::ctc::IMPOSSIBLE_SCORE)
    );
}

fn scoring_a_subset_returns_only_that_subset(factory: &dyn EngineFactory) {
    let gray = fixture_gray();
    let mut engine = factory.create().unwrap();
    let set = vocabulary();
    let true_id = set.find_exact(TITLE).unwrap();
    let other = set.find_exact("Dual Zoren Prime Blade").unwrap();
    let req = request(gray.view(), Layout::Sparse, Charset::Any);
    let scores = engine
        .score_candidates(&req, &set, &[other, true_id])
        .unwrap()
        .unwrap();
    assert_eq!(scores.len(), 2);
    assert_eq!(scores[0].id, other);
    assert_eq!(scores[1].id, true_id);
    assert!(scores[1].score > scores[0].score);
    let none = engine.score_candidates(&req, &set, &[]).unwrap().unwrap();
    assert!(none.is_empty());
}

mod requires_models_rten {
    use super::*;

    fn with_factory(run: fn(&dyn EngineFactory)) {
        if let Some(model) = model_of() {
            let factory = recognize::ppocr::rten::PpOcrRtenFactory::new(model);
            run(&factory);
        }
    }

    macro_rules! case {
        ($name:ident) => {
            #[test]
            fn $name() {
                with_factory(super::$name);
            }
        };
    }

    case!(the_fixture_reads_as_its_title);
    case!(single_line_reads_the_title_row);
    case!(rgb_and_rgba_read_the_same_title);
    case!(choices_lead_with_the_read_character);
    case!(blank_frames_produce_nothing);
    case!(charset_restricts_and_does_not_stick);
    case!(candidate_scoring_ranks_the_true_name_first);
    case!(scoring_a_blank_crop_spells_nothing);
    case!(scoring_a_subset_returns_only_that_subset);
}
#[test]
fn requires_models_a_tampered_or_missing_model_never_loads() {
    let Some(dir) = model_dir(PPOCR_V6_TINY.dir_name) else {
        return;
    };
    let copy = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(copy.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert_eq!(
        PpOcrModel::verified(copy.path()).unwrap_err(),
        OcrError::ModelMissing
    );
    for file in PPOCR_V6_TINY.files {
        std::fs::copy(dir.join(file.name), copy.path().join(file.name)).unwrap();
    }
    assert!(PpOcrModel::verified(copy.path()).is_ok());
    // One flipped bit in the dictionary: same size, wrong hash.
    let dict = copy.path().join("inference.yml");
    let mut bytes = std::fs::read(&dict).unwrap();
    bytes[100] ^= 1;
    std::fs::write(&dict, bytes).unwrap();
    assert_eq!(
        PpOcrModel::verified(copy.path()).unwrap_err(),
        OcrError::ModelRejected
    );
    // And one in the network.
    std::fs::copy(dir.join("inference.yml"), &dict).unwrap();
    let onnx = copy.path().join("inference.onnx");
    let mut bytes = std::fs::read(&onnx).unwrap();
    bytes[1000] ^= 1;
    std::fs::write(&onnx, bytes).unwrap();
    assert_eq!(
        PpOcrModel::verified(copy.path()).unwrap_err(),
        OcrError::ModelRejected
    );
}

#[cfg(unix)]
#[test]
fn requires_models_a_writable_model_directory_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let Some(dir) = model_dir(PPOCR_V6_TINY.dir_name) else {
        return;
    };
    let copy = tempfile::tempdir().unwrap();
    for file in PPOCR_V6_TINY.files {
        std::fs::copy(dir.join(file.name), copy.path().join(file.name)).unwrap();
    }
    std::fs::set_permissions(copy.path(), std::fs::Permissions::from_mode(0o775)).unwrap();
    assert_eq!(
        PpOcrModel::verified(copy.path()).unwrap_err(),
        OcrError::ModelRejected
    );
    std::fs::set_permissions(copy.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(PpOcrModel::verified(copy.path()).is_ok());
}

#[test]
fn requires_models_product_readers_use_the_verified_tiny_model_when_present() {
    use recognize::choice::{self, Locations};
    let Some(dir) = model_dir(PPOCR_V6_TINY.dir_name) else {
        return;
    };
    let at = Locations::with_models(dir.parent().unwrap());
    let reward = choice::reward(&at).unwrap();
    let kiosk = choice::kiosk(&at).unwrap();
    assert_eq!(reward.read.prep, recognize::reward::CropPrep::Raw);
    assert_eq!(kiosk.read.names, recognize::reward::CropPrep::Raw);
    let mut engine = reward.factory.create().unwrap();
    let gray = fixture_gray();
    let text = engine
        .recognize(&request(gray.view(), Layout::Sparse, Charset::Any))
        .unwrap()
        .text();
    assert_eq!(normalise(&text), normalise(TITLE));
}
