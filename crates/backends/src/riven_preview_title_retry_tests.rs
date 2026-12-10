use super::*;

struct DropFirstTitle {
    inner: Box<dyn recognize::OcrEngine>,
    dropped: bool,
}
impl recognize::OcrEngine for DropFirstTitle {
    fn info(&self) -> &recognize::EngineInfo {
        self.inner.info()
    }
    fn recognize(
        &mut self,
        request: &recognize::OcrRequest<'_>,
    ) -> Result<recognize::OcrOutput, recognize::OcrError> {
        let mut output = self.inner.recognize_text(request)?;
        if !self.dropped && request.layout == recognize::Layout::Block {
            self.dropped = true;
            let index = output
                .lines
                .iter()
                .position(|line| line.words.iter().any(|w| w.text == "Shildeg"))
                .unwrap();
            output.lines.remove(index);
        }
        Ok(output)
    }
}

#[test]
fn requires_models_missing_title_retries_one_measured_band_after_complete_body() {
    let Some(mut engine) = model() else { return };
    let (width, height, rgba) = fixture(include_bytes!(
        "../../recognize/tests/fixtures/riven-preview/shildeg-title-retry.png"
    ));
    let image = ImageView::new(
        width,
        height,
        width as usize * 4,
        recognize::PixelFormat::Rgba8,
        &rgba,
    )
    .unwrap();
    let riven_preview::Observation::Present { located, mut text } =
        riven_preview::read_unless(engine.as_mut(), image, Interface::Full, || false).unwrap()
    else {
        panic!("missing preview")
    };
    assert!(text.text().contains("Kuva Shildeg"));
    let title = text
        .lines
        .iter()
        .position(|line| line.words.iter().any(|w| w.text == "Shildeg"))
        .unwrap();
    text.lines.remove(title);
    let data = RivenExport {
        affixes: BTreeMap::new(),
        classes: BTreeMap::from([(
            RivenClass::Melee,
            BTreeMap::from([(
                "WeaponMeleeComboEfficiencyMod".into(),
                Base {
                    value: 0.00816,
                    unit: Unit::Percent,
                    reverse: false,
                },
            )]),
        )]),
        weapons: BTreeMap::from([(
            "/Lotus/Shildeg".into(),
            riven::Weapon {
                name: "Kuva Shildeg".into(),
                category: "Melee".into(),
                attenuation: Some(1.2),
            },
        )]),
    };
    let mut full_data = data.clone();
    full_data
        .classes
        .get_mut(&RivenClass::Melee)
        .unwrap()
        .insert(
            "WeaponMeleeFactionDamageGrineer".into(),
            Base {
                value: 0.005,
                unit: Unit::Multiplier,
                reverse: false,
            },
        );
    let mut dropping = DropFirstTitle {
        inner: model().unwrap(),
        dropped: false,
    };
    let Look::Present(Some(view)) = Cache::default()
        .read(&image, &mut dropping, Some(&full_data), None, || false)
        .unwrap()
    else {
        panic!("missing projected preview")
    };
    assert!(view.complete, "{view:?}");
    assert_eq!(view.title, "Kuva Shildeg");
    assert_eq!(view.rank, Some(0));
    assert_eq!(
        view.stats
            .iter()
            .map(|s| s.grade.as_deref())
            .collect::<Vec<_>>(),
        [Some("B"), Some("B")]
    );
    let mut data = data;
    data.weapons.insert(
        "/Lotus/Other".into(),
        riven::Weapon {
            name: "Other".into(),
            category: "Melee".into(),
            attenuation: Some(1.2),
        },
    );
    let side = riven_preview::side_labels_unless(engine.as_mut(), image, Interface::Full, || false)
        .unwrap()
        .unwrap();
    let repaired = title_retry::repair_unless(
        &image,
        &located,
        text.clone(),
        engine.as_mut(),
        Some(&data),
        (&side, None),
        || false,
    )
    .unwrap();
    assert!(
        repaired.text().starts_with("Kuva Shildeg"),
        "{:?}",
        repaired.text()
    );
    assert!(riven_preview::complete_card(&image, &located, &repaired));
    let (projected, covered, _) =
        preview_text(&image, &located, repaired.clone(), Some(&data), &side);
    assert!(covered);
    assert!(projected.contains("x1.06 Damage to Grineer"));
    let unchanged = title_retry::repair_unless(
        &image,
        &located,
        repaired.clone(),
        engine.as_mut(),
        Some(&data),
        (&side, None),
        || false,
    )
    .unwrap();
    assert_eq!(unchanged, repaired);
    let mut missing = text.clone();
    missing.lines.pop();
    assert_eq!(
        title_retry::repair_unless(
            &image,
            &located,
            missing.clone(),
            engine.as_mut(),
            Some(&data),
            (&side, None),
            || false
        )
        .unwrap(),
        missing
    );
    let mut wrong = side.clone();
    wrong.fits_in = Some("Other".into());
    assert_eq!(
        title_retry::repair_unless(
            &image,
            &located,
            text.clone(),
            engine.as_mut(),
            Some(&data),
            (&wrong, None),
            || false
        )
        .unwrap(),
        text
    );
    let mut conflicting = text.clone();
    conflicting.lines[0].confidence = 0.99;
    conflicting.lines[0].words[0].confidence = 0.99;
    conflicting.lines[0].words[0].text = "Other".into();
    assert_eq!(
        title_retry::repair_unless(
            &image,
            &located,
            conflicting.clone(),
            engine.as_mut(),
            Some(&data),
            (&side, None),
            || false
        )
        .unwrap(),
        conflicting
    );
    let mut wrong_class = side.clone();
    wrong_class.card_type = Some("Pistol Riven Mod".into());
    assert_eq!(
        title_retry::repair_unless(
            &image,
            &located,
            text.clone(),
            engine.as_mut(),
            Some(&data),
            (&wrong_class, None),
            || false
        )
        .unwrap(),
        text
    );
    assert!(
        title_retry::repair_unless(
            &image,
            &located,
            text,
            engine.as_mut(),
            Some(&data),
            (&side, None),
            || true
        )
        .is_none()
    );
}
