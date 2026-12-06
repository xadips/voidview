use super::*;

// The first read uses the pinned model and the real card. The subsequent passes deliberately
// corrupt the Zoom label and suppress its row reread, as in the reported live observation.
struct WeakZoom {
    inner: Box<dyn recognize::OcrEngine>,
    weak_blocks: usize,
    drop_row: bool,
}

impl recognize::OcrEngine for WeakZoom {
    fn info(&self) -> &recognize::EngineInfo {
        self.inner.info()
    }

    fn recognize(
        &mut self,
        request: &recognize::OcrRequest<'_>,
    ) -> Result<recognize::OcrOutput, recognize::OcrError> {
        let mut output = self.inner.recognize(request)?;
        if request.image.width() == 450 && request.image.height() == 275 {
            if self.drop_row {
                let before = output.lines.len();
                output
                    .lines
                    .retain(|line| !line.words.iter().any(|word| word.text.contains("Zoom")));
                self.weak_blocks += before - output.lines.len();
                return Ok(output);
            }
            for line in &mut output.lines {
                for word in &mut line.words {
                    if word.text.contains("Zoom") {
                        word.text = word.text.replace("Zoom1", "Zoom").replace("Zoom", "Zoom1");
                        self.weak_blocks += 1;
                    }
                }
            }
        }
        Ok(output)
    }

    fn recognize_text(
        &mut self,
        request: &recognize::OcrRequest<'_>,
    ) -> Result<recognize::OcrOutput, recognize::OcrError> {
        if request.layout == recognize::Layout::Block {
            self.recognize(request)
        } else {
            Err(recognize::OcrError::Engine("simulated weak retry"))
        }
    }
}

#[test]
fn a_verified_cinta_roll_survives_weak_rereads_and_artwork_motion() {
    let Some(mut engine) = cycle_engine() else {
        return;
    };
    let frame = corpus_test_data::decode_png(include_bytes!(
        "../../recognize/tests/fixtures/riven-cycle/cinta-new-focused.png"
    ))
    .unwrap();
    let original = frame.rgba().unwrap();
    let image = ImageView::new(
        frame.width,
        frame.height,
        frame.width as usize * 4,
        PixelFormat::Rgba8,
        &original,
    )
    .unwrap();
    let (export, catalog) = cinta_data();
    let mut cache = RivenCache::default();
    let verified = cache
        .read(&image, &mut *engine, Some(&export), Some(&catalog), || {
            false
        })
        .unwrap()
        .expect("initial comparison");
    assert!(verified.new_complete, "initial read: {:?}", verified.new);
    assert_eq!(verified.new.len(), 2);
    assert_eq!(verified.new[0].text, "+111.1% Multishot");
    assert_eq!(verified.new[1].text, "+77.8% Zoom");
    assert!(
        verified
            .new
            .iter()
            .all(|stat| stat.grade.is_some() && stat.quality.is_some())
    );

    let mut weak = WeakZoom {
        inner: engine,
        weak_blocks: 0,
        drop_row: false,
    };
    for offset in [0, 3] {
        let mut changed = original.clone();
        // Copy a small artwork patch from the same captured card above the text. No
        // displayed title, value or rank pixel changes. The extra bright band defeats
        // the strict comparison ink match, as animation can do between captures.
        for row in 0..20 {
            let start = ((650 + row) * frame.width as usize + 1100) * 4;
            let end = start + 360 * 4;
            let destination = ((855 + offset + row) * frame.width as usize + 1100) * 4;
            changed[destination..destination + 360 * 4].copy_from_slice(&original[start..end]);
        }
        let changed_image = ImageView::new(
            frame.width,
            frame.height,
            frame.width as usize * 4,
            PixelFormat::Rgba8,
            &changed,
        )
        .unwrap();
        let prior_ink =
            super::super::super::cycle_fingerprint::CardInk::measure(&image, 1).unwrap();
        let next_ink =
            super::super::super::cycle_fingerprint::CardInk::measure(&changed_image, 1).unwrap();
        assert!(
            !prior_ink.same_comparison_card(&next_ink),
            "artwork must exercise failed ink match"
        );
        if let Some(current) = &mut cache.current {
            current.next_attempt = Instant::now();
        }
        cache.ambiguous_until = Some(Instant::now() - Duration::from_secs(3));
        let view = cache
            .read(
                &changed_image,
                &mut weak,
                Some(&export),
                Some(&catalog),
                || false,
            )
            .unwrap()
            .expect("verified roll remains visible beyond the ambiguity grace");
        assert!(
            view.new_complete,
            "weak reread must retain the complete roll: {:?}",
            view.new
        );
        assert_eq!(view.new, verified.new);
        assert_eq!(view.new_details.rank, verified.new_details.rank);
    }
    assert!(
        weak.weak_blocks > 0,
        "at least one weak reread was exercised"
    );

    // Start from a freshly verified roll and remove the entire Zoom OCR line on each
    // subsequent pass. Move the artwork band by dozens of pixels and then remove it,
    // while the actual printed title, both stat rows and rank stay untouched.
    let mut cache = RivenCache::default();
    let verified = cache
        .read(
            &image,
            &mut *weak.inner,
            Some(&export),
            Some(&catalog),
            || false,
        )
        .unwrap()
        .expect("initial comparison before dropped rows");
    assert!(verified.new_complete);
    weak.drop_row = true;
    weak.weak_blocks = 0;
    for artwork_y in [Some(855), Some(885), Some(950), None] {
        let mut changed = original.clone();
        if let Some(artwork_y) = artwork_y {
            for row in 0..20 {
                let start = ((650 + row) * frame.width as usize + 1100) * 4;
                let end = start + 360 * 4;
                let destination = ((artwork_y + row) * frame.width as usize + 1100) * 4;
                changed[destination..destination + 360 * 4].copy_from_slice(&original[start..end]);
            }
        }
        let changed_image = ImageView::new(
            frame.width,
            frame.height,
            frame.width as usize * 4,
            PixelFormat::Rgba8,
            &changed,
        )
        .unwrap();
        if let Some(current) = &mut cache.current {
            current.next_attempt = Instant::now();
        }
        cache.ambiguous_until = Some(Instant::now() - Duration::from_secs(3));
        let view = cache
            .read(
                &changed_image,
                &mut weak,
                Some(&export),
                Some(&catalog),
                || false,
            )
            .unwrap()
            .expect("verified roll remains visible while its OCR row is missing");
        assert!(
            view.new_complete,
            "missing OCR row must retain the complete roll: {:?}",
            view.new
        );
        assert_eq!(view.new, verified.new);
        assert_eq!(view.new_details.rank, verified.new_details.rank);
    }
    assert!(
        weak.weak_blocks >= 3,
        "multiple dropped row reads must be exercised"
    );
}
