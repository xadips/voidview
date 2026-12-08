use std::cell::Cell;
use std::time::Duration;

use recognize::riven_preview::{self, Observation};
use recognize::{
    Charset, FakeEngine, ImageView, Interface, Layout, OcrError, OcrLine, OcrOutput, OcrWord,
    PixelFormat, PixelRect,
};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;

fn rectangle(pixels: &mut [u8], x: u32, y: u32, width: u32, height: u32, rgb: [u8; 3]) {
    for y in y / 2..(y + height) / 2 {
        for x in x / 2..(x + width) / 2 {
            let at = ((y * WIDTH + x) * 3) as usize;
            pixels[at..at + 3].copy_from_slice(&rgb);
        }
    }
}

fn card() -> Vec<u8> {
    let mut pixels = vec![20; (WIDTH * HEIGHT * 3) as usize];
    rectangle(&mut pixels, 1263, 511, 34, 6, [245, 240, 250]);
    rectangle(&mut pixels, 1268, 520, 25, 6, [245, 240, 250]);
    rectangle(&mut pixels, 1276, 534, 9, 6, [245, 240, 250]);
    rectangle(&mut pixels, 1122, 725, 6, 10, [220, 210, 235]);
    rectangle(&mut pixels, 1432, 725, 6, 10, [220, 210, 235]);
    for i in 0..8 {
        rectangle(&mut pixels, 1218 + i * 17, 950, 5, 5, [145, 205, 240]);
    }
    pixels
}

fn view(pixels: &[u8]) -> ImageView<'_> {
    ImageView::new(WIDTH, HEIGHT, WIDTH as usize * 3, PixelFormat::Rgb8, pixels).unwrap()
}

fn output(lines: &[&str]) -> OcrOutput {
    OcrOutput {
        lines: lines
            .iter()
            .enumerate()
            .map(|(i, line)| {
                let bbox = PixelRect {
                    x: 2,
                    y: (25 + i * 14) as u32,
                    width: 100,
                    height: 10,
                };
                OcrLine {
                    words: vec![OcrWord {
                        text: (*line).into(),
                        confidence: 0.98,
                        bbox,
                        symbols: Vec::new(),
                    }],
                    confidence: 0.98,
                    bbox,
                }
            })
            .collect(),
        elapsed: Duration::ZERO,
    }
}

#[test]
fn accepts_measured_geometry_and_rejects_other_interfaces() {
    assert!(riven_preview::regions(2560, 1440, Interface::Full).is_some());
    assert!(riven_preview::regions(1920, 1080, Interface::Full).is_some());
    assert!(riven_preview::regions(1280, 720, Interface::Full).is_some());
    assert!(riven_preview::regions(1024, 576, Interface::Full).is_none());
    assert!(riven_preview::regions(1920, 1200, Interface::Full).is_none());
    assert!(riven_preview::regions(2560, 1440, Interface::Legacy).is_none());
}

#[test]
fn reads_three_and_four_stat_previews_with_bounded_crop() {
    let pixels = card();
    for lines in [
        vec![
            "Example Critadex",
            "+120.8% Status Chance",
            "+227% Critical Chance",
            "-55.6% Multishot",
        ],
        vec![
            "Example Crita-toxidex",
            "+101.5% Toxin",
            "+95.1% Status Chance",
            "+174.4% Critical Chance",
            "x0.63 Damage to Infested",
        ],
    ] {
        let mut fake = FakeEngine::always(Ok(output(&lines)));
        let Observation::Present { text, .. } =
            riven_preview::read_unless(&mut fake, view(&pixels), Interface::Full, || false)
                .unwrap()
        else {
            panic!("centered card was not detected");
        };
        assert_eq!(text.text(), lines.join("\n"));
        let requests = fake.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!((requests[0].width, requests[0].height), (145, 97));
        assert_eq!(requests[0].layout, Layout::Block);
        assert_eq!(requests[0].charset, Charset::Any);
    }
}

#[test]
fn ordinary_chat_and_a_non_riven_preview_do_not_trigger_ocr() {
    let chat = vec![20; (WIDTH * HEIGHT * 3) as usize];
    let mut non_riven = card();
    rectangle(&mut non_riven, 1250, 505, 60, 38, [20, 20, 20]);
    for pixels in [&chat, &non_riven] {
        let mut fake = FakeEngine::new();
        assert_eq!(
            riven_preview::read_unless(&mut fake, view(pixels), Interface::Full, || false).unwrap(),
            Observation::Absent
        );
        assert!(fake.requests().is_empty());
    }
}

#[test]
fn a_strong_tapered_marker_can_survive_one_bright_flank() {
    for (x, other) in [(1250, 1300), (1300, 1250)] {
        let mut pixels = card();
        rectangle(&mut pixels, x, 520, 10, 20, [245, 245, 245]);
        assert!(riven_preview::locate(&view(&pixels), Interface::Full).is_some());
        let mut weak_marker = pixels.clone();
        rectangle(&mut weak_marker, 1268, 520, 12, 6, [20, 20, 20]);
        assert!(riven_preview::locate(&view(&weak_marker), Interface::Full).is_none());
        rectangle(&mut pixels, other, 520, 10, 20, [245, 245, 245]);
        assert!(riven_preview::locate(&view(&pixels), Interface::Full).is_none());
    }
}

#[test]
fn cycle_screens_do_not_match_preview_geometry() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/riven-cycle");
    for name in ["before2", "comparison", "comparison2", "confirm"] {
        let image =
            corpus_test_data::decode_png(&std::fs::read(root.join(format!("{name}.png"))).unwrap())
                .unwrap();
        let rgba = image.rgba().unwrap();
        let frame = ImageView::new(
            image.width,
            image.height,
            image.width as usize * 4,
            PixelFormat::Rgba8,
            &rgba,
        )
        .unwrap();
        assert!(
            riven_preview::locate(&frame, Interface::Full).is_none(),
            "{name} is a cycle screen"
        );
    }
}

#[test]
fn present_with_no_ocr_text_remains_a_preview() {
    let pixels = card();
    let mut fake = FakeEngine::always(Ok(output(&[])));
    let Observation::Present { text, .. } =
        riven_preview::read_unless(&mut fake, view(&pixels), Interface::Full, || false).unwrap()
    else {
        panic!("unreadable card lost its layout evidence");
    };
    assert!(text.is_empty());
}

#[test]
fn fingerprint_tracks_text_and_rank_but_ignores_card_art() {
    let mut pixels = card();
    let before = riven_preview::locate(&view(&pixels), Interface::Full).unwrap();
    assert!(
        !before
            .fingerprint
            .same_text_from(&before.fingerprint, before.fingerprint.text.len())
    );
    rectangle(&mut pixels, 1190, 600, 20, 20, [100, 50, 170]);
    let artwork = riven_preview::locate(&view(&pixels), Interface::Full).unwrap();
    assert_eq!(before.fingerprint, artwork.fingerprint);
    rectangle(&mut pixels, 1180, 785, 4, 4, [200, 150, 240]);
    let edited = riven_preview::locate(&view(&pixels), Interface::Full).unwrap();
    assert_ne!(before.fingerprint.text, edited.fingerprint.text);
    assert!(before.fingerprint.matches(&edited.fingerprint));
    assert_eq!(before.fingerprint.rank, edited.fingerprint.rank);
    rectangle(&mut pixels, 1254, 950, 4, 5, [20, 20, 20]);
    let rank_changed = riven_preview::locate(&view(&pixels), Interface::Full).unwrap();
    assert_ne!(edited.fingerprint.rank, rank_changed.fingerprint.rank);
}

#[test]
fn only_proven_eight_pips_give_a_rank() {
    let mut pixels = card();
    assert_eq!(
        riven_preview::locate(&view(&pixels), Interface::Full)
            .unwrap()
            .rank,
        Some(8)
    );
    rectangle(&mut pixels, 1254, 950, 4, 5, [20, 20, 20]);
    assert_eq!(
        riven_preview::locate(&view(&pixels), Interface::Full)
            .unwrap()
            .rank,
        None
    );
}

#[test]
fn coverage_detects_an_unread_printed_stat() {
    let mut pixels = card();
    for i in 0..4 {
        rectangle(&mut pixels, 1145, 734 + i * 28, 180, 12, [190, 100, 210]);
    }
    let frame = view(&pixels);
    let located = riven_preview::locate(&frame, Interface::Full).unwrap();
    let mut text = output(&[
        "Xoris Critadex",
        "+120.8% Status Chance",
        "+227% Critical Chance",
        "-55.6% Multishot",
    ]);
    assert!(riven_preview::complete_card(&frame, &located, &text));
    text.lines.pop();
    assert!(!riven_preview::complete_card(&frame, &located, &text));
}

#[test]
fn cancellation_stops_before_ocr_and_discards_a_late_read() {
    let pixels = card();
    let mut fake = FakeEngine::always(Ok(output(&["Example Critadex"])));
    assert_eq!(
        riven_preview::read_unless(&mut fake, view(&pixels), Interface::Full, || true).unwrap(),
        Observation::Cancelled
    );
    assert!(fake.requests().is_empty());
    let calls = Cell::new(0);
    assert_eq!(
        riven_preview::read_unless(&mut fake, view(&pixels), Interface::Full, || {
            calls.set(calls.get() + 1);
            calls.get() >= 3
        })
        .unwrap(),
        Observation::Cancelled
    );
    assert_eq!(fake.requests().len(), 1);
    let mut failed = FakeEngine::always(Err(OcrError::Engine("test")));
    calls.set(0);
    assert_eq!(
        riven_preview::read_unless(&mut failed, view(&pixels), Interface::Full, || {
            calls.set(calls.get() + 1);
            calls.get() >= 3
        })
        .unwrap(),
        Observation::Cancelled
    );
}

#[test]
fn mixed_rank_requires_a_complete_ordered_row() {
    for rank in 0..=8 {
        let mut pixels = card();
        for i in 0..rank {
            rectangle(&mut pixels, 1218 + i * 17, 950, 5, 6, [145, 205, 240]);
        }
        for i in rank..8 {
            rectangle(&mut pixels, 1218 + i * 17, 950, 5, 6, [130, 128, 135]);
        }
        assert_eq!(
            riven_preview::locate(&view(&pixels), Interface::Full)
                .unwrap()
                .rank,
            Some(rank as u8)
        );
        if rank > 0 && rank < 8 {
            let mut damaged = pixels.clone();
            rectangle(&mut damaged, 1218 + rank * 17, 950, 5, 6, [20, 20, 20]);
            assert_eq!(
                riven_preview::locate(&view(&damaged), Interface::Full)
                    .unwrap()
                    .rank,
                None
            );
            let mut joined = pixels.clone();
            rectangle(
                &mut joined,
                1228 + (rank - 1) * 17,
                950,
                2,
                6,
                [130, 190, 220],
            );
            assert_eq!(
                riven_preview::locate(&view(&joined), Interface::Full)
                    .unwrap()
                    .rank,
                None
            );
        }
    }
    let mut discontinuous = card();
    for i in 0..8 {
        rectangle(
            &mut discontinuous,
            1218 + i * 17,
            950,
            5,
            6,
            [145, 205, 240],
        );
    }
    rectangle(&mut discontinuous, 1218, 950, 5, 6, [130, 128, 135]);
    assert_eq!(
        riven_preview::locate(&view(&discontinuous), Interface::Full)
            .unwrap()
            .rank,
        None
    );
    let mut one_line = card();
    for i in 0..3 {
        rectangle(&mut one_line, 1218 + i * 17, 950, 5, 6, [145, 205, 240]);
    }
    for i in 3..8 {
        rectangle(&mut one_line, 1218 + i * 17, 950, 5, 6, [130, 128, 135]);
    }
    rectangle(&mut one_line, 1218 + 4 * 17, 954, 5, 2, [145, 205, 240]);
    assert_eq!(
        riven_preview::locate(&view(&one_line), Interface::Full)
            .unwrap()
            .rank,
        None
    );
}

#[test]
fn native_rank_three_pixels_are_recognized() {
    let data =
        corpus_test_data::decode_png(include_bytes!("fixtures/riven-preview/rank-three.png"))
            .unwrap();
    let rgba = data.rgba().unwrap();
    let small = card();
    let mut pixels = vec![0; 2560 * 1440 * 3];
    for y in 0..1440 {
        for x in 0..2560 {
            let src = (y / 2 * WIDTH as usize + x / 2) * 3;
            let dst = (y * 2560 + x) * 3;
            pixels[dst..dst + 3].copy_from_slice(&small[src..src + 3]);
        }
    }
    for y in 0..data.height as usize {
        for x in 0..data.width as usize {
            let src = (y * data.width as usize + x) * 4;
            let dst = ((y + 948) * 2560 + x + 1215) * 3;
            pixels[dst..dst + 3].copy_from_slice(&rgba[src..src + 3]);
        }
    }
    let frame = ImageView::new(2560, 1440, 2560 * 3, PixelFormat::Rgb8, &pixels).unwrap();
    assert_eq!(
        riven_preview::locate(&frame, Interface::Full).unwrap().rank,
        Some(3)
    );
}

#[test]
fn unlit_rank_requires_all_eight_separated_grey_pips() {
    let mut pixels = card();
    rectangle(&mut pixels, 1210, 945, 150, 18, [20, 20, 20]);
    for i in 0..8 {
        rectangle(&mut pixels, 1218 + i * 17, 950, 5, 6, [130, 128, 135]);
    }
    let located = riven_preview::locate(&view(&pixels), Interface::Full).unwrap();
    assert_eq!(located.rank, Some(0));
    rectangle(&mut pixels, 1252, 950, 5, 6, [20, 20, 20]);
    assert_eq!(
        riven_preview::locate(&view(&pixels), Interface::Full)
            .unwrap()
            .rank,
        None
    );
    rectangle(&mut pixels, 1210, 945, 150, 18, [130, 128, 135]);
    assert_eq!(
        riven_preview::locate(&view(&pixels), Interface::Full)
            .unwrap()
            .rank,
        None
    );
}

#[test]
fn coverage_requires_both_rows_of_a_wrapped_title() {
    let mut pixels = card();
    for i in 0..6 {
        rectangle(&mut pixels, 1145, 704 + i * 28, 180, 12, [190, 100, 210]);
    }
    let frame = view(&pixels);
    let located = riven_preview::locate(&frame, Interface::Full).unwrap();
    let mut text = output(&[
        "Example Long-",
        "suffix",
        "+1% A",
        "+2% B",
        "+3% C",
        "-4% D",
    ]);
    for line in &mut text.lines {
        line.bbox.y -= 15;
    }
    assert!(riven_preview::complete_card(&frame, &located, &text));
    text.lines.remove(1);
    assert!(!riven_preview::complete_card(&frame, &located, &text));
}

#[test]
fn dense_preview_extends_text_crop_only_when_upper_ink_and_backing_support_it() {
    let ordinary = card();
    let original = riven_preview::locate(&view(&ordinary), Interface::Full).unwrap();
    assert_eq!(original.regions.text.y, 340);
    let mut dense = ordinary.clone();
    let starts = [636, 674, 702, 732, 753, 778, 804, 829, 855];
    for y in starts {
        rectangle(&mut dense, 1160, y, 170, 12, [190, 100, 210]);
    }
    let frame = view(&dense);
    let located = riven_preview::locate(&frame, Interface::Full).unwrap();
    assert_eq!(located.regions.text.y, 300);
    assert!(!original.fingerprint.same_text(&located.fingerprint));
    let mut text = output(&[
        "Example Parci-",
        "toxitin",
        "+51.4% Magazine",
        "Capacity",
        "+105.6% Magazine",
        "Reloaded/s when",
        "Holstered",
        "+102% Toxin",
        "-38.4% Zoom",
    ]);
    for (line, y) in text.lines.iter_mut().zip(starts) {
        line.bbox.y = (y - 600) / 2 - 1;
        line.bbox.height = 10;
        line.words[0].bbox = line.bbox;
    }
    assert!(riven_preview::complete_card(&frame, &located, &text));
    let mut missing = text.clone();
    missing.lines.remove(4);
    assert!(!riven_preview::complete_card(&frame, &located, &missing));

    // A short card's purple artwork alone must not switch its crop or fingerprint.
    let mut artwork = ordinary.clone();
    rectangle(&mut artwork, 1160, 636, 170, 12, [190, 100, 210]);
    let unchanged = riven_preview::locate(&view(&artwork), Interface::Full).unwrap();
    assert_eq!(unchanged.regions.text, original.regions.text);
    assert!(unchanged.fingerprint.same_text(&original.fingerprint));

    // Multiple colored bands over a bright picture are not a dark text panel.
    let mut bright = dense.clone();
    rectangle(&mut bright, 1135, 600, 290, 80, [240, 240, 240]);
    rectangle(&mut bright, 1160, 636, 170, 12, [190, 100, 210]);
    assert_eq!(
        riven_preview::locate(&view(&bright), Interface::Full)
            .unwrap()
            .regions
            .text
            .y,
        340
    );
}

#[test]
fn weak_capitalized_wrapped_title_retains_only_a_fully_covered_body() {
    let mut pixels = card();
    for i in 0..6 {
        rectangle(&mut pixels, 1145, 704 + i * 28, 180, 12, [190, 100, 210]);
    }
    let frame = view(&pixels);
    let located = riven_preview::locate(&frame, Interface::Full).unwrap();
    let mut text = output(&[
        "Example Cari-",
        "Visican",
        "+1% A",
        "+2% B",
        "+3% C",
        "-4% D",
    ]);
    for line in &mut text.lines {
        line.bbox.y -= 15;
        line.words[0].bbox.y -= 15;
    }
    text.lines[1].bbox.x = 50;
    text.lines[1].bbox.width = 40;
    text.lines[1].words[0].bbox = text.lines[1].bbox;
    text.lines[1].confidence = 0.88;
    text.lines[1].words[0].confidence = 0.88;
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &text),
        Some(2)
    );
    let mut missing = text.clone();
    missing.lines.remove(1);
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &missing),
        Some(1)
    );
    let mut unread = text.clone();
    unread.lines[4].confidence = 0.6;
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &unread),
        None
    );
    let mut signed = text.clone();
    signed.lines[1].words[0].text = "+3%".into();
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &signed),
        None
    );
    // A detected suffix is optional even on a short roll. A missing row on
    // this sparse layout cannot be safely assigned to either title or body.
    for i in 4..6 {
        rectangle(&mut pixels, 1145, 704 + i * 28, 180, 12, [20, 20, 20]);
    }
    let frame = view(&pixels);
    let located = riven_preview::locate(&frame, Interface::Full).unwrap();
    let mut short = text;
    short.lines.truncate(4);
    short.lines[1].words[0].text = "vIsI:cAn".into();
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &short),
        Some(2)
    );
    short.lines.insert(1, short.lines[1].clone());
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &short),
        Some(3)
    );
    let mut missing_stat = short.clone();
    missing_stat.lines.remove(3);
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &missing_stat),
        None
    );
    short.lines.drain(1..3);
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &short),
        None
    );
}

#[test]
fn wrapped_title_artifact_does_not_hide_missing_or_weak_stats() {
    let mut pixels = card();
    for i in 0..7 {
        rectangle(&mut pixels, 1145, 704 + i * 24, 180, 12, [190, 100, 210]);
    }
    let frame = view(&pixels);
    let located = riven_preview::locate(&frame, Interface::Full).unwrap();
    let mut clean = output(&[
        "Example Eni-",
        "satitis",
        "+104% Critical Damage",
        "+277% Weak Point",
        "Damage",
        "+141% Multishot",
        "-80% Ammo Maximum",
    ]);
    for (i, line) in clean.lines.iter_mut().enumerate() {
        line.bbox.y = 10 + i as u32 * 12;
        line.words[0].bbox.y = line.bbox.y;
    }
    assert!(riven_preview::complete_card(&frame, &located, &clean));
    for fragment in ["....", "weakduplicate"] {
        let mut dirty = clean.clone();
        let mut artifact = output(&[fragment]).lines.remove(0);
        artifact.bbox.y = 18;
        artifact.words[0].bbox.y = 18;
        artifact.confidence = 0.6;
        artifact.words[0].confidence = 0.6;
        dirty.lines.insert(1, artifact);
        let filtered = riven_preview::remove_off_band_noise(&frame, &located, dirty.clone());
        assert_eq!(filtered, clean);

        let mut signed = dirty.clone();
        signed.lines[1].words[0].text = "+12%".into();
        assert_eq!(
            riven_preview::remove_off_band_noise(&frame, &located, signed.clone()),
            signed
        );
        let mut absent = dirty.clone();
        absent.lines.remove(5);
        assert_eq!(
            riven_preview::remove_off_band_noise(&frame, &located, absent.clone()),
            absent
        );
        let mut weak = dirty.clone();
        weak.lines[4].words[0].confidence = 0.89;
        assert_eq!(
            riven_preview::remove_off_band_noise(&frame, &located, weak.clone()),
            weak
        );
        let mut separate = dirty.clone();
        separate.lines[1].bbox.y = 20;
        separate.lines[1].bbox.height = 2;
        separate.lines[1].words[0].bbox = separate.lines[1].bbox;
        assert_eq!(
            riven_preview::remove_off_band_noise(&frame, &located, separate.clone()),
            separate
        );
    }
}

#[test]
fn intermediate_crop_requires_clipped_title_and_dark_backing() {
    let mut pixels = card();
    rectangle(&mut pixels, 1135, 600, 290, 50, [240, 240, 240]);
    for y in [666, 710, 745, 780, 815, 850] {
        rectangle(&mut pixels, 1160, y, 90, 24, [190, 100, 210]);
    }
    let located = riven_preview::locate(&view(&pixels), Interface::Full).unwrap();
    assert_eq!(located.regions.text.y, 325);

    let mut bright = pixels.clone();
    rectangle(&mut bright, 1135, 657, 290, 23, [240, 240, 240]);
    assert_eq!(
        riven_preview::locate(&view(&bright), Interface::Full)
            .unwrap()
            .regions
            .text
            .y,
        340
    );

    // A band continuing into the candidate top may be artwork, not a fully bounded title.
    let mut artwork = card();
    rectangle(&mut artwork, 1135, 600, 290, 50, [240, 240, 240]);
    for y in [650, 710, 745, 780, 815, 850] {
        rectangle(&mut artwork, 1160, y, 90, 24, [190, 100, 210]);
    }
    assert_eq!(
        riven_preview::locate(&view(&artwork), Interface::Full)
            .unwrap()
            .regions
            .text
            .y,
        340
    );

    let mut uncut = card();
    for y in [690, 720, 750, 780, 810, 840] {
        rectangle(&mut uncut, 1160, y, 170, 12, [190, 100, 210]);
    }
    assert_eq!(
        riven_preview::locate(&view(&uncut), Interface::Full)
            .unwrap()
            .regions
            .text
            .y,
        340
    );
}

#[test]
fn requires_models_supplied_preview_cards_read_all_visible_text() {
    let Some(model) = common::model_dir(recognize::models::PPOCR_V6_TINY.dir_name) else {
        return;
    };
    let chosen = recognize::choice::reward(&recognize::choice::Locations::with_models(
        model.parent().unwrap(),
    ))
    .unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/riven-preview");
    for name in ["akarius", "hate", "laetum", "xoris"] {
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
        let Observation::Present { located, text } =
            riven_preview::read_unless(&mut *engine, frame, Interface::Full, || false).unwrap()
        else {
            panic!("preview {name} was not located");
        };
        let read = text.text();
        let expected = match name {
            "akarius" => [
                "Akarius Visi-acripia",
                "+267.3% Damage",
                "+107.8% Critical Damage",
                "+52.2% Ammo Efficiency",
                "-111.2%",
            ]
            .as_slice(),
            "hate" => [
                "Hate Crita-acridra",
                "+97.3% Critical Damage",
                "+217.6% Critical Chance",
                "(x2 for Heavy Attacks)",
                "+58% Attack Speed",
                "-105.3% Critical Chance",
                "for Slide Attack",
            ]
            .as_slice(),
            "xoris" => [
                "Xoris Laci-forticron",
                "+9.4% Heavy Attack",
                "+7.8% Additional Combo",
                "+21.4% Critical Chance",
                "x0.95 Damage to Infested",
            ]
            .as_slice(),
            "laetum" => ["+16.2%", "Heat", "Damage to Infested", "Damage to Grineer"].as_slice(),
            _ => unreachable!(),
        };
        for expected in expected {
            assert!(
                read.contains(expected),
                "{name}: missing {expected:?} from {read:?}"
            );
        }
        assert!(
            riven_preview::complete_card(&frame, &located, &text),
            "{name} incomplete"
        );
        let mut truncated = text.clone();
        truncated.lines.pop();
        assert!(!riven_preview::complete_card(&frame, &located, &truncated));
    }
}

#[expect(dead_code, reason = "the shared helpers support other fixture suites")]
mod common;

#[test]
fn requires_models_overlapping_or_weak_wrapped_title_keeps_only_fully_covered_body() {
    let Some(model) = common::model_dir(recognize::models::PPOCR_V6_TINY.dir_name) else {
        return;
    };
    let chosen = recognize::choice::reward(&recognize::choice::Locations::with_models(
        model.parent().unwrap(),
    ))
    .unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let data =
        corpus_test_data::decode_png(include_bytes!("fixtures/riven-preview/dual-ichor.png"))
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
    let Observation::Present { located, text } =
        riven_preview::read_unless(&mut *engine, frame, Interface::Full, || false).unwrap()
    else {
        panic!("preview not found")
    };
    assert_eq!(located.rank, Some(8));
    assert!(!riven_preview::complete_card(&frame, &located, &text));
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &text),
        Some(3)
    );
    assert!(text.text().contains("+111% Electricity"));
    assert!(text.text().contains("-111.7% Finisher Damage"));
    let (tight, prefix) = riven_preview::tight_title_bands(&frame, &located, &text).unwrap();
    assert_eq!((tight.len(), prefix), (2, 3));
    // A standalone affix on its own row needs no trailing hyphen on the weapon.
    let mut unhyphenated = text.clone();
    let word = unhyphenated.lines[0].words.last_mut().unwrap();
    word.text = word.text.trim_end_matches('-').into();
    assert_eq!(
        riven_preview::tight_title_bands(&frame, &located, &unhyphenated)
            .unwrap()
            .0
            .len(),
        2
    );
    assert!(tight[0].y + tight[0].height <= tight[1].y);
    assert!(
        tight
            .iter()
            .all(|rect| rect.width < located.regions.text.width)
    );

    // The same row geometry at the smallest supported 16:9 resolution.
    let mut half = vec![0; 1280 * 720 * 4];
    for y in 0..720_usize {
        for x in 0..1280_usize {
            let src = ((y * 2 * 2560) + x * 2) * 4;
            let dst = (y * 1280 + x) * 4;
            half[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    let small = ImageView::new(1280, 720, 1280 * 4, PixelFormat::Rgba8, &half).unwrap();
    let small_located = riven_preview::locate(&small, Interface::Full).unwrap();
    let mut small_text = text.clone();
    let halve = |rect: &mut PixelRect| {
        rect.x /= 2;
        rect.y /= 2;
        rect.width = rect.width.div_ceil(2);
        rect.height = rect.height.div_ceil(2);
    };
    for line in &mut small_text.lines {
        halve(&mut line.bbox);
        for word in &mut line.words {
            halve(&mut word.bbox);
        }
    }
    assert_eq!(
        riven_preview::uncertain_title_rows(&small, &small_located, &small_text),
        Some(3)
    );
    let (small_tight, small_prefix) =
        riven_preview::tight_title_bands(&small, &small_located, &small_text).unwrap();
    assert_eq!((small_tight.len(), small_prefix), (2, 3));
    for (large, small) in tight.iter().zip(small_tight) {
        assert!((large.x as i32 - 2 * small.x as i32).abs() <= 4);
        assert!((large.y as i32 - 2 * small.y as i32).abs() <= 4);
    }

    // One OCR observation spanning both bands cannot prove a continuation.
    let mut spanning = text.clone();
    let end = spanning.lines[2].bbox.y + spanning.lines[2].bbox.height;
    spanning.lines[0].bbox.height = end - spanning.lines[0].bbox.y;
    spanning.lines.drain(1..3);
    assert!(riven_preview::tight_title_bands(&frame, &located, &spanning).is_none());

    let mut weak = text.clone();
    weak.lines.remove(1);
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &weak),
        Some(2)
    );
    let mut no_title_row = weak.clone();
    no_title_row.lines.remove(1);
    assert!(riven_preview::tight_title_bands(&frame, &located, &no_title_row).is_none());
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &no_title_row),
        Some(1)
    );
    let mut signed = weak.clone();
    signed.lines[1].words[0].text = "-123%".into();
    assert!(riven_preview::tight_title_bands(&frame, &located, &signed).is_none());
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &signed),
        None
    );
    let mut low_body = weak.clone();
    low_body.lines[3].confidence = 0.89;
    assert!(riven_preview::tight_title_bands(&frame, &located, &low_body).is_some());
    let mut low_word = text.clone();
    low_word.lines[3].words[0].confidence = 0.1;
    assert!(riven_preview::tight_title_bands(&frame, &located, &low_word).is_some());
    let mut spanning_body = text.clone();
    let next = spanning_body.lines[4].bbox.y + spanning_body.lines[4].bbox.height / 2;
    spanning_body.lines[3].bbox.height = next - spanning_body.lines[3].bbox.y + 1;
    assert!(riven_preview::tight_title_bands(&frame, &located, &spanning_body).is_none());
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &low_body),
        None
    );
    let mut missing_body = weak.clone();
    missing_body.lines.pop();
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &missing_body),
        None
    );
    let mut extra = weak.clone();
    extra.lines.insert(3, extra.lines[3].clone());
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &extra),
        None
    );
}

#[test]
fn requires_models_boar_inline_qualifier_and_overlapping_title_are_distinct_rows() {
    let Some(model) = common::model_dir(recognize::models::PPOCR_V6_TINY.dir_name) else {
        return;
    };
    let chosen = recognize::choice::reward(&recognize::choice::Locations::with_models(
        model.parent().unwrap(),
    ))
    .unwrap();
    let mut engine = chosen.factory.create().unwrap();
    let data =
        corpus_test_data::decode_png(include_bytes!("fixtures/riven-preview/boar.png")).unwrap();
    let rgba = data.rgba().unwrap();
    let frame = ImageView::new(
        data.width,
        data.height,
        data.width as usize * 4,
        PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let Observation::Present { located, text } =
        riven_preview::read_unless(&mut *engine, frame, Interface::Full, || false).unwrap()
    else {
        panic!("preview not found")
    };
    assert_eq!(located.rank, Some(8));
    assert!(!riven_preview::complete_card(&frame, &located, &text));
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &text),
        Some(2)
    );
    assert!(text.text().contains("+105.8% Fire Rate (x2 for\nBows)"));
    let mut missing = text.clone();
    missing.lines.remove(3);
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &missing),
        None
    );
    let mut overlap_stat = text.clone();
    overlap_stat.lines[1].words[0].text = "+12%".into();
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &overlap_stat),
        None
    );
    let mut weak_body = text.clone();
    weak_body.lines[2].words[0].confidence = 0.5;
    assert_eq!(
        riven_preview::uncertain_title_rows(&frame, &located, &weak_body),
        None
    );
}

#[test]
fn requires_models_intermediate_wrapped_title_replay_preserves_body_and_side_labels() {
    let Some(model) = common::model_dir(recognize::models::PPOCR_V6_TINY.dir_name) else {
        return;
    };
    let chosen = recognize::choice::reward(&recognize::choice::Locations::with_models(
        model.parent().unwrap(),
    ))
    .unwrap();
    let mut engine = chosen.factory.create().unwrap();
    for (bytes, expected) in [
        (
            include_bytes!("fixtures/riven-preview/magistar.png").as_slice(),
            [
                "Maqistar Laci-",
                "paracron",
                "+26.6 Initial Combo",
                "+136% Slam Attack",
                "Damage",
                "+193.9% Critical Chance",
                "-75.3% Status Chance",
            ]
            .as_slice(),
        ),
        (
            include_bytes!("fixtures/riven-preview/magistar-acri.png").as_slice(),
            [
                "Maqistar Acri-",
                "critanus",
                "+215.3% Critical Chance",
                "(x2 for Heavy Attacks)",
                "+134.8% Slam Attack",
                "+110.2% Critical Damage",
                "-109% Finisher Damage",
            ]
            .as_slice(),
        ),
    ] {
        let data = corpus_test_data::decode_png(bytes).unwrap();
        let rgba = data.rgba().unwrap();
        let frame = ImageView::new(
            data.width,
            data.height,
            data.width as usize * 4,
            PixelFormat::Rgba8,
            &rgba,
        )
        .unwrap();
        let Observation::Present { located, text } =
            riven_preview::read_unless(&mut *engine, frame, Interface::Full, || false).unwrap()
        else {
            panic!("preview missing")
        };
        assert_eq!(located.regions.text.y, 650);
        assert_eq!(located.rank, Some(8));
        let read = text.text();
        for expected in expected {
            assert!(
                read.contains(expected),
                "missing {expected:?} from {read:?}"
            );
        }
        assert!(riven_preview::complete_card(&frame, &located, &text));
        let side =
            riven_preview::side_labels_unless(&mut *engine, frame, Interface::Full, || false)
                .unwrap()
                .unwrap();
        assert_eq!(side.fits_in.as_deref(), Some("Magistar"));
        assert_eq!(side.card_type.as_deref(), Some("Melee Riven Mod"));
    }
}
