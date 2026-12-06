//! The scrubbed captures contain only the regions the Full-interface reader samples.
#[expect(
    dead_code,
    reason = "the shared helpers also support other fixture suites"
)]
mod common;

use recognize::{
    Charset, ImageView, Interface, Layout, OcrRequest, PixelFormat, choice, models::PPOCR_V6_TINY,
    riven,
};
use std::path::Path;

#[test]
fn both_selections_read_both_rolls_and_other_cycle_stages_do_not() {
    let Some(model) = common::model_dir(PPOCR_V6_TINY.dir_name) else {
        return;
    };
    let chosen = choice::reward(&choice::Locations::with_models(model.parent().unwrap())).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/riven-cycle");
    for name in [
        "mods",
        "before",
        "before2",
        "confirm",
        "comparison",
        "comparison2",
        "after",
    ] {
        let data =
            corpus_test_data::decode_png(&std::fs::read(root.join(format!("{name}.png"))).unwrap())
                .unwrap();
        let rgba = data.rgba().unwrap();
        let frame = ImageView::new(
            data.width,
            data.height,
            data.width as usize * 4,
            PixelFormat::Rgba8,
            &rgba,
        )
        .unwrap();
        let result = riven::read(&mut *engine, frame, Interface::Full).unwrap();
        if name.starts_with("comparison") {
            let result = result.expect("comparison must contain two distinct rolls");
            assert_eq!(result.rank, Some(8));
            assert!(result.new_complete, "the new card must be fully covered");
            assert!(
                result.old_complete,
                "a calibrated line retry recovers the old shape"
            );
            assert!(!result.old.contains("Combo Count1"));
            assert!(result.old.contains("104.5% Critical Damage"));
            assert!(result.old.contains("178.8% Melee Damage"));
            assert!(result.old.contains("9.2s Combo Duration"));
            assert!(result.old.contains("-96.6% Chance to Gain"));
            assert!(result.new.contains("135.8%"));
            assert!(result.new.contains("x1.7 Damage to Grineer"));
            assert!(result.new.contains("x0.71 Damage to Infested"));
            if name == "comparison" {
                let crop = frame
                    .crop(riven::regions(data.width, data.height, Interface::Full).unwrap()[1])
                    .unwrap();
                let mut output = engine
                    .recognize_text(&OcrRequest {
                        image: crop,
                        layout: Layout::Block,
                        charset: Charset::Any,
                        max_choices: 0,
                    })
                    .unwrap();
                assert!(riven::complete_card(&crop, &output, 1));
                let line = output
                    .lines
                    .iter()
                    .position(|line| line.words.iter().any(|word| word.text.starts_with("-96.6")))
                    .unwrap();
                output.lines.remove(line);
                assert!(
                    !riven::complete_card(&crop, &output, 1),
                    "a physically visible but unread curse cannot determine the roll shape"
                );
            }
        } else {
            assert!(result.is_none(), "{name} is not a comparison");
        }
    }
}

#[test]
fn unknown_layouts_are_not_guessed() {
    assert!(riven::regions(2560, 1440, Interface::Full).is_some());
    assert!(riven::regions(1920, 1080, Interface::Full).is_some());
    assert!(riven::regions(2560, 1440, Interface::Legacy).is_none());
    assert!(riven::regions(1920, 1200, Interface::Full).is_none());
}

#[test]
fn measured_cycle_screens_distinguish_a_selected_card_from_two_rolls() {
    let Some(model) = common::model_dir(PPOCR_V6_TINY.dir_name) else {
        return;
    };
    let chosen = choice::reward(&choice::Locations::with_models(model.parent().unwrap())).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/riven-cycle");
    let mut selected_output = None;
    for name in ["before2", "after", "comparison", "comparison2"] {
        let data =
            corpus_test_data::decode_png(&std::fs::read(root.join(format!("{name}.png"))).unwrap())
                .unwrap();
        let rgba = data.rgba().unwrap();
        let frame = ImageView::new(
            data.width,
            data.height,
            data.width as usize * 4,
            PixelFormat::Rgba8,
            &rgba,
        )
        .unwrap();
        let screen = riven::read_screen_unless(&mut *engine, frame, Interface::Full, || false)
            .unwrap()
            .expect(name);
        match (name, screen) {
            ("before2", riven::Screen::Current(card)) => {
                assert_eq!(card.rank, Some(8));
                assert!(card.text.contains("104.5% Critical Damage"));
                assert!(card.complete);
            }
            ("after", riven::Screen::Current(card)) => {
                assert_eq!(card.rank, Some(8));
                assert!(card.text.contains("135.8%"));
                assert!(card.complete);
                let crop = frame
                    .crop(riven::regions(data.width, data.height, Interface::Full).unwrap()[1])
                    .unwrap();
                selected_output = Some(
                    engine
                        .recognize_text(&OcrRequest {
                            image: crop,
                            layout: Layout::Block,
                            charset: Charset::Any,
                            max_choices: 0,
                        })
                        .unwrap(),
                );
            }
            ("comparison" | "comparison2", riven::Screen::Comparison(card)) => {
                assert!(card.old.contains("104.5% Critical Damage"));
                assert!(card.new.contains("135.8%"));
            }
            _ => panic!("unexpected screen type for {name}"),
        }
    }

    // Deliberately lose both side OCR reads. Their card pixels must still reject a comparison as
    // a single card. The other frames also reject a spurious center read.
    let empty = recognize::OcrOutput {
        lines: Vec::new(),
        elapsed: std::time::Duration::ZERO,
    };
    let data =
        corpus_test_data::decode_png(&std::fs::read(root.join("before2.png")).unwrap()).unwrap();
    let rgba = data.rgba().unwrap();
    for width in [1280u32, 1920, 2560] {
        let height = width * 9 / 16;
        let mut scaled = vec![0; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let src = (((y * 1440 / height) * 2560 + x * 2560 / width) * 4) as usize;
                let dst = ((y * width + x) * 4) as usize;
                scaled[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
            }
        }
        // An unreadable rank must remain unknown even when the card is otherwise recognized.
        let y = 1184 * width / 2560;
        for i in 0..8 {
            let x = (1210 + i * 21) * width / 2560;
            let at = ((y * width + x) * 4) as usize;
            scaled[at..at + 3].fill(0);
        }
        let frame = ImageView::new(
            width,
            height,
            width as usize * 4,
            PixelFormat::Rgba8,
            &scaled,
        )
        .unwrap();
        let mut fake = recognize::fake::FakeEngine::new();
        // Row rereads of the scripted centre read also reach the engine; an empty answer
        // never replaces a line.
        fake.script()
            .set_default(Ok(empty.clone()))
            .push(Ok(empty.clone()))
            .push(Ok(selected_output.clone().unwrap()))
            .push(Ok(empty.clone()));
        let Some(riven::Screen::Current(card)) =
            riven::read_screen_unless(&mut fake, frame, Interface::Full, || false).unwrap()
        else {
            panic!("selected card at {width}px was not recognized");
        };
        assert_eq!(card.rank, None);
    }
    for name in ["before", "confirm", "mods", "comparison", "comparison2"] {
        let data =
            corpus_test_data::decode_png(&std::fs::read(root.join(format!("{name}.png"))).unwrap())
                .unwrap();
        let rgba = data.rgba().unwrap();
        let frame = ImageView::new(
            data.width,
            data.height,
            data.width as usize * 4,
            PixelFormat::Rgba8,
            &rgba,
        )
        .unwrap();
        let mut fake = recognize::fake::FakeEngine::new();
        // Row rereads of the scripted centre read also reach the engine; an empty answer
        // never replaces a line.
        fake.script()
            .set_default(Ok(empty.clone()))
            .push(Ok(empty.clone()))
            .push(Ok(selected_output.clone().unwrap()))
            .push(Ok(empty.clone()));
        let read = riven::read_screen_unless(&mut fake, frame, Interface::Full, || false).unwrap();
        if name.starts_with("comparison") {
            assert!(
                matches!(read, Some(riven::Screen::Comparison(_))),
                "{name} remains a comparison with partial OCR"
            );
        } else {
            assert!(
                read.is_none(),
                "ambiguous {name} must not become a single card"
            );
        }
    }
}

#[test]
fn comparison_geometry_uses_pixels_without_ocr() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/riven-cycle");
    for (name, expected) in [
        ("comparison", Some([false, true, true])),
        ("comparison2", Some([true, true, false])),
        ("before", None),
        ("before2", None),
        ("after", None),
        ("confirm", None),
        ("mods", None),
    ] {
        let data =
            corpus_test_data::decode_png(&std::fs::read(root.join(format!("{name}.png"))).unwrap())
                .unwrap();
        let rgba = data.rgba().unwrap();
        let frame = ImageView::new(
            data.width,
            data.height,
            data.width as usize * 4,
            PixelFormat::Rgba8,
            &rgba,
        )
        .unwrap();
        assert_eq!(
            riven::comparison_occupancy(&frame, Interface::Full),
            expected,
            "{name}"
        );
    }
}

#[test]
fn single_slot_read_requests_only_that_slot() {
    let pixels = vec![0; 1280 * 720 * 3];
    let frame = ImageView::new(1280, 720, 1280 * 3, PixelFormat::Rgb8, &pixels).unwrap();
    let output = recognize::OcrOutput {
        lines: vec![],
        elapsed: std::time::Duration::ZERO,
    };
    for slot in 0..3 {
        let mut engine = recognize::fake::FakeEngine::always(Ok(output.clone()));
        let script = engine.script().clone();
        assert!(
            riven::read_slot_unless(&mut engine, frame, Interface::Full, slot, || false)
                .unwrap()
                .is_some()
        );
        assert_eq!(script.requests().len(), 1);
        assert_eq!(
            script.requests()[0].width,
            riven::regions(1280, 720, Interface::Full).unwrap()[slot].width
        );
    }
}

#[test]
fn pixel_confirmed_comparison_retains_readable_side_when_other_ocr_fails() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/riven-cycle");
    let output = |text: &[&str]| recognize::OcrOutput {
        lines: text
            .iter()
            .enumerate()
            .map(|(i, value)| {
                let bbox = recognize::PixelRect {
                    x: 100,
                    y: 30 + i as u32 * 30,
                    width: 120,
                    height: 20,
                };
                recognize::OcrLine {
                    words: vec![recognize::OcrWord {
                        text: (*value).into(),
                        confidence: 1.0,
                        bbox,
                        symbols: vec![],
                    }],
                    bbox,
                    confidence: 1.0,
                }
            })
            .collect(),
        elapsed: std::time::Duration::ZERO,
    };
    for (name, occupied) in [
        ("comparison", [false, true, true]),
        ("comparison2", [true, true, false]),
    ] {
        let data =
            corpus_test_data::decode_png(&std::fs::read(root.join(format!("{name}.png"))).unwrap())
                .unwrap();
        let rgba = data.rgba().unwrap();
        let frame = ImageView::new(
            data.width,
            data.height,
            data.width as usize * 4,
            PixelFormat::Rgba8,
            &rgba,
        )
        .unwrap();
        for readable in 0..3 {
            if !occupied[readable] {
                continue;
            }
            let mut engine = recognize::fake::FakeEngine::new();
            for slot in 0..3 {
                engine.script().push(Ok(if slot == readable {
                    output(&["Ether Daggers", "+100% Damage", "+100% Heat"])
                } else {
                    output(&[])
                }));
            }
            let found = riven::read_located_unless(&mut engine, frame, Interface::Full, || false)
                .unwrap()
                .unwrap();
            assert_eq!(found.occupied, occupied);
            let riven::Screen::Comparison(pair) = found.screen else {
                panic!("expected comparison")
            };
            assert_ne!(pair.old.is_empty(), pair.new.is_empty());
        }
    }
}

#[test]
fn slot_rank_uses_only_the_center_card_pips() {
    let mut pixels = vec![0; 2560 * 1440 * 3];
    for i in 0..8 {
        let at = (1184 * 2560 + 1210 + i * 21) * 3;
        pixels[at..at + 3].copy_from_slice(&[158, 210, 243]);
    }
    for i in 0..7 {
        let at = (1184 * 2560 + 1220 + i * 21) * 3;
        pixels[at..at + 3].copy_from_slice(&[65, 120, 162]);
    }
    let frame = ImageView::new(2560, 1440, 2560 * 3, PixelFormat::Rgb8, &pixels).unwrap();
    for (slot, expected) in [(0, None), (1, Some(8)), (2, None)] {
        let mut engine = recognize::fake::FakeEngine::always(Ok(recognize::OcrOutput {
            lines: vec![],
            elapsed: std::time::Duration::ZERO,
        }));
        let observation =
            riven::observe_slot_unless(&mut engine, frame, Interface::Full, slot, || false)
                .unwrap()
                .unwrap();
        assert_eq!(observation.rank, expected);
        assert_eq!(engine.script().requests().len(), 1);
    }
}

fn ether_daggers_frame(name: &str) -> (Vec<u8>, u32, u32) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/riven-cycle");
    let data =
        corpus_test_data::decode_png(&std::fs::read(root.join(format!("{name}.png"))).unwrap())
            .unwrap();
    (data.rgba().unwrap().to_vec(), data.width, data.height)
}

#[test]
fn split_descenders_and_ornament_glyphs_do_not_hide_a_complete_card() {
    let Some(model) = common::model_dir(PPOCR_V6_TINY.dir_name) else {
        return;
    };
    let chosen = choice::reward(&choice::Locations::with_models(model.parent().unwrap())).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let read = |engine: &mut dyn recognize::OcrEngine, name: &str| {
        let (pixels, width, height) = ether_daggers_frame(name);
        let frame = ImageView::new(
            width,
            height,
            width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        riven::read_screen_unless(engine, frame, Interface::Full, || false)
            .unwrap()
            .expect(name)
    };

    let riven::Screen::Current(card) = read(&mut *engine, "ether-daggers-argipha-single") else {
        panic!("a lone selected card is a current card");
    };
    assert!(card.complete);
    for row in [
        "+135.8%",
        "x1.7 Damage to Grineer",
        "x0.71 Damage to Infested",
    ] {
        assert!(card.text.contains(row), "{row} in {:?}", card.text);
    }

    // The "gg" descenders of "Exi-" and the ornaments beside "Finisher Damage" used to break the
    // row accounting although every printed row was read.
    let riven::Screen::Comparison(pair) = read(&mut *engine, "ether-daggers-exi-comparison") else {
        panic!("a card beside another is a comparison");
    };
    assert!(pair.new_complete);
    for row in ["+80.7%", "+81.8%", "+112.1%"] {
        assert!(pair.new.contains(row), "{row} in {:?}", pair.new);
    }
    assert!(pair.new.contains("Finisher"));

    let riven::Screen::Current(card) = read(&mut *engine, "ether-daggers-exi-single-a") else {
        panic!("a lone selected card is a current card");
    };
    assert!(card.complete);
    for row in ["+80.7%", "+81.8%", "+112.1%", "ignido"] {
        assert!(card.text.contains(row), "{row} in {:?}", card.text);
    }

    // In this capture OCR never reads the "ignido" title row and puts a stray "1" before the
    // first stat. The ornament reread cannot invent the missing row, so the card stays
    // incomplete and no roll shape may be graded from it.
    let riven::Screen::Current(card) = read(&mut *engine, "ether-daggers-exi-single-b") else {
        panic!("a lone selected card is a current card");
    };
    assert!(
        !card.complete,
        "a card with a missing printed row must stay incomplete: {:?}",
        card.text
    );
    assert!(!card.text.contains("ignido"));
}

#[test]
fn deleting_any_read_line_keeps_the_card_incomplete_after_band_merging() {
    let Some(model) = common::model_dir(PPOCR_V6_TINY.dir_name) else {
        return;
    };
    let chosen = choice::reward(&choice::Locations::with_models(model.parent().unwrap())).unwrap();
    let mut engine = chosen.factory.create().unwrap();
    for name in ["ether-daggers-exi-single-a", "ether-daggers-exi-comparison"] {
        let (pixels, width, height) = ether_daggers_frame(name);
        let frame = ImageView::new(
            width,
            height,
            width as usize * 4,
            PixelFormat::Rgba8,
            &pixels,
        )
        .unwrap();
        let observation =
            riven::observe_slot_unless(&mut *engine, frame, Interface::Full, 1, || false)
                .unwrap()
                .unwrap();
        assert!(observation.complete, "{name}");
        let crop = frame.crop(observation.region).unwrap();
        assert!(riven::complete_card(&crop, &observation.output, 1));
        for missing in 0..observation.output.lines.len() {
            let mut output = observation.output.clone();
            output.lines.remove(missing);
            assert!(
                !riven::complete_card(&crop, &output, 1),
                "{name}: deleting line {missing} must not leave a complete card"
            );
        }
    }
}
