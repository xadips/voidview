use super::*;
use recognize::{OcrWord, PixelRect};
use riven::{Base, RivenClass, Unit};
use std::collections::BTreeMap;

fn data(tags: &[(&str, Unit)]) -> RivenExport {
    let bases = tags
        .iter()
        .map(|(tag, unit)| {
            (
                (*tag).to_owned(),
                Base {
                    value: 1.0,
                    unit: *unit,
                    reverse: false,
                },
            )
        })
        .collect();
    RivenExport {
        classes: BTreeMap::from([(RivenClass::Shotgun, bases)]),
        ..Default::default()
    }
}

fn line(text: &str) -> OcrLine {
    let bbox = PixelRect {
        x: 1,
        y: 2,
        width: 100,
        height: 10,
    };
    OcrLine {
        words: text
            .split(' ')
            .map(|text| OcrWord {
                text: text.to_owned(),
                confidence: 0.98,
                bbox,
                symbols: Vec::new(),
            })
            .collect(),
        bbox,
        confidence: 0.98,
    }
}

fn text(line: &OcrLine) -> String {
    line.words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn fixes_one_missing_extra_or_wrong_letter_without_changing_numbers_or_boxes() {
    let export = data(&[("WeaponStatusDamage", Unit::Percent)]);
    for (before, after) in [
        ("+111% Status Damaqe", "+111% Status Damage"),
        ("-111.0% Status Damge", "-111.0% Status Damage"),
        ("+111.00% Status Damaage", "+111.00% Status Damage"),
        ("+111.23% Statu Damage", "+111.23% Status Damage"),
    ] {
        let mut actual = line(before);
        let original = actual.clone();
        repair(&mut actual, &export);
        assert_eq!(text(&actual), after);
        assert_eq!(actual.bbox, original.bbox);
        assert!(actual.words.iter().zip(original.words).all(|(a, b)| {
            a.bbox == b.bbox && a.confidence == b.confidence && a.symbols == b.symbols
        }));
    }
}

#[test]
fn leaves_exact_ambiguous_short_low_confidence_and_damaged_numbers_unknown() {
    assert!(one_letter_edit("Hea", "Heat"));
    assert!(one_letter_edit("Heaat", "Heat"));
    let export = data(&[
        ("WeaponStatusDamage", Unit::Percent),
        ("WeaponStunChanceMod", Unit::Percent),
    ]);
    for value in [
        "+111% Status Damage",
        "+111% Unrelated",
        "+111% Status Damaqf",
        "111% Status Damaqe",
        "++111% Status Damaqe",
        "+111..0% Status Damaqe",
        "+111 Status Damaqe",
        "+111% Stat1s Damage",
        "+111% Heta",
    ] {
        let mut actual = line(value);
        repair(&mut actual, &export);
        assert_eq!(text(&actual), value);
    }
    let ambiguous = data(&[("Gagaa", Unit::Percent), ("Qaqaa", Unit::Percent)]);
    let mut actual = line("+1% Qagaa");
    repair(&mut actual, &ambiguous);
    assert_eq!(text(&actual), "+1% Qagaa");
    let exact = data(&[("Gagaa", Unit::Percent), ("Qagaa", Unit::Percent)]);
    repair(&mut actual, &exact);
    assert_eq!(text(&actual), "+1% Qagaa");
    let exact_other_unit = data(&[("Gagaa", Unit::Percent), ("Qagaa", Unit::Count)]);
    repair(&mut actual, &exact_other_unit);
    assert_eq!(text(&actual), "+1% Qagaa");
    let mut low = line("+111% Status Damaqe");
    low.words[1].confidence = 0.89;
    repair(&mut low, &export);
    assert_eq!(text(&low), "+111% Status Damaqe");
    low.words[1].confidence = 0.98;
    low.confidence = 0.89;
    repair(&mut low, &export);
    assert_eq!(text(&low), "+111% Status Damaqe");
}

#[test]
fn short_exported_labels_and_digit_lookalikes_preserve_the_signed_number() {
    let export = data(&[
        ("WeaponFireDamageMod", Unit::Percent),
        ("WeaponFreezeDamageMod", Unit::Percent),
        ("WeaponZoomFovMod", Unit::Percent),
        ("WeaponImpactDamageMod", Unit::Percent),
        ("WeaponToxinDamageMod", Unit::Percent),
        ("WeaponSlashDamageMod", Unit::Percent),
    ]);
    for (before, after) in [
        ("+8.00% Hea", "+8.00% Heat"),
        ("-6%Z0om", "-6%Zoom"),
        ("+8% C0ld", "+8% Cold"),
        ("+8% Cld", "+8% Cold"),
        ("+12% 1mpact", "+12% Impact"),
        ("-4% Tox1n", "-4% Toxin"),
        ("-4% S1ash", "-4% Slash"),
    ] {
        let mut actual = line(before);
        repair(&mut actual, &export);
        assert_eq!(text(&actual), after, "{before}");
    }
    for value in ["8% 1mpact", "+8..0% 1mpact", "+8% 2mpact", "+8 1mpact"] {
        let mut actual = line(value);
        repair(&mut actual, &export);
        assert_eq!(text(&actual), value);
    }
    let tied = data(&[("Heat", Unit::Percent), ("Heal", Unit::Percent)]);
    let mut actual = line("+8% Hea");
    repair(&mut actual, &tied);
    assert_eq!(text(&actual), "+8% Hea");
    let wrong_unit = data(&[("WeaponZoomFovMod", Unit::Count)]);
    let mut actual = line("-6%Z0om");
    repair(&mut actual, &wrong_unit);
    assert_eq!(text(&actual), "-6%Z0om");
}

#[test]
fn unitless_flat_stat_can_be_identified_without_reinterpreting_a_missing_percent() {
    let export = data(&[
        ("WeaponPunctureDepthMod", Unit::Flat),
        ("WeaponStatusDamage", Unit::Percent),
    ]);
    let mut flat = line("+0.3 Punch Throuqh");
    repair(&mut flat, &export);
    assert_eq!(text(&flat), "+0.3 Punch Through");
    assert_eq!(cycle::parse_stats(&text(&flat))[0].unit, Unit::Flat);
    let mut missing_percent = line("+111 Status Damaqe");
    repair(&mut missing_percent, &export);
    assert_eq!(text(&missing_percent), "+111 Status Damaqe");
}

#[test]
fn repairs_wrapped_stat_without_moving_rows_or_changing_boxes() {
    let export = data(&[("WeaponClipMaxMod", Unit::Percent)]);
    let mut rows = [line("+56.6% Magazine"), line("Capacily"), line("-10% Zoom")];
    let original = rows.clone();
    repair_lines(&mut rows, &export);
    assert_eq!(text(&rows[0]), "+56.6% Magazine");
    assert_eq!(text(&rows[1]), "Capacity");
    assert_eq!(text(&rows[2]), "-10% Zoom");
    assert!(rows.iter().zip(original).all(|(a, b)| a.bbox == b.bbox));
}

#[test]
fn inline_damage_icons_and_one_letter_errors_recover_only_unique_names() {
    let export = data(&[
        ("WeaponFireDamageMod", Unit::Percent),
        ("WeaponToxinDamageMod", Unit::Percent),
        ("WeaponFreezeDamageMod", Unit::Percent),
        ("WeaponSlashDamageMod", Unit::Percent),
        ("WeaponBlastDamageMod", Unit::Percent),
    ]);
    for (before, after, name) in [
        ("+17.2% （Heet", "+17.2% （Heat", "Heat"),
        ("-105.20% *Toxln", "-105.20% *Toxin", "Toxin"),
        ("+7% W Heet", "+7% W Heat", "Heat"),
        ("+7% >Col", "+7% >Cold", "Cold"),
        ("+11.2%（síash", "+11.2%（Slash", "Slash"),
    ] {
        let mut actual = line(before);
        let original = actual.clone();
        repair(&mut actual, &export);
        assert_eq!(text(&actual), after);
        let parsed = cycle::parse_stats(&text(&actual));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, name);
        assert_eq!(actual.bbox, original.bbox);
        assert!(
            actual
                .words
                .iter()
                .zip(original.words)
                .all(|(a, b)| a.bbox == b.bbox)
        );
    }
    for input in [
        "+17.2% （Heat",
        "+17.2% （Blash",
        "+17.2% （Unknown",
        "+11..2%（síash",
        "+11.2%（síašh",
        "+17.2% （Haet",
        "+17.2% 8Heet",
        "+17.2% 9Heet",
        "+17.2% -Heet",
        "+17.2% .Heet",
        "+17.2%%（Heet",
        "+17..2% （Heet",
        "17.2% （Heet",
        "+17.2 （Heet",
        "+17.2% WHeet",
        "+17.2% （Hee1",
        "+17.2% （Heet Extra",
    ] {
        let mut actual = line(input);
        repair(&mut actual, &export);
        assert_eq!(text(&actual), input);
    }
    let also_exact = data(&[
        ("WeaponFireDamageMod", Unit::Percent),
        ("Heet", Unit::Count),
    ]);
    let mut exact = line("+17.2% （Heet");
    repair(&mut exact, &also_exact);
    assert_eq!(text(&exact), "+17.2% （Heet");
    let mut weak = line("+17.2% （Heet");
    weak.words[1].confidence = 0.89;
    repair(&mut weak, &export);
    assert_eq!(text(&weak), "+17.2% （Heet");

    let mut rows = [
        line("Example Test"),
        line("+17.2% （Heet"),
        line("-105.20% *Toxln"),
    ];
    repair_lines(&mut rows, &export);
    let body = rows.iter().map(text).collect::<Vec<_>>().join("\n");
    let preview = super::super::super::project(&body, Some(8), true, Some(&export), None).unwrap();
    assert!(preview.complete);
    assert_eq!(preview.stats[0].text, "+17.2% Heat");
    assert_eq!(preview.stats[1].text, "-105.20% Toxin");
}

#[test]
fn boar_missing_stat_and_seven_line_bubonico_are_complete() {
    let export = data(&[
        ("WeaponStatusDamage", Unit::Percent),
        ("WeaponCritChanceMod", Unit::Percent),
        ("WeaponCritDamageMod", Unit::Percent),
        ("WeaponFireIterationsMod", Unit::Percent),
        ("WeaponClipMaxMod", Unit::Percent),
        ("WeaponZoomFovMod", Unit::Percent),
        ("WeaponSlashDamageMod", Unit::Percent),
    ]);
    let mut rows = [
        line("Boar Plaga-saticron"),
        line("+146.7% Multishot"),
        line("+111% Status Damaqe"),
        line("+93.3% Critical Chance"),
        line("-38.7% Zoom"),
    ];
    repair_lines(&mut rows, &export);
    let body = rows.iter().map(text).collect::<Vec<_>>().join("\n");
    let preview = super::super::super::project(&body, Some(8), true, Some(&export), None).unwrap();
    assert!(preview.complete);
    assert_eq!(preview.stats.len(), 4);
    assert_eq!(preview.stats[1].text, "+111% Status Damage");

    let body = "Bubonico Sati-\narmatis\n+95.3% Critical Damage\n+148% Multishot\n+56.6% Magazine\nCapacity\n-105.2%（Šlash";
    let preview = super::super::super::project(body, Some(8), true, Some(&export), None).unwrap();
    assert!(preview.complete);
    assert_eq!(preview.title, "Bubonico Sati-armatis");
    assert_eq!(preview.stats.len(), 4);
    assert_eq!(preview.stats[2].text, "+56.6% Magazine Capacity");
    assert_eq!(preview.stats[3].text, "-105.2% Slash");
}

#[test]
fn inline_damage_icon_can_precede_a_pipe_read_for_capital_i() {
    let impact = data(&[("WeaponImpactDamageMod", Unit::Percent)]);
    let mut row = line("+115.10%入|mpact");
    repair(&mut row, &impact);
    assert_eq!(text(&row), "+115.10%入Impact");
    assert_eq!(cycle::parse_stats(&text(&row))[0].text, "+115.10% Impact");
    for raw in [
        "+115.10% |mpact",
        "+115.10% 入|mpacq",
        "+115.10% 8|mpact",
        "115.10% 入|mpact",
        "+115..10% 入|mpact",
    ] {
        let mut row = line(raw);
        repair(&mut row, &impact);
        assert_eq!(text(&row), raw);
    }
    let mut row = line("+115.10%入|mpact");
    repair(
        &mut row,
        &data(&[("WeaponImpactDamageMod", Unit::Multiplier)]),
    );
    assert_eq!(text(&row), "+115.10%入|mpact");
}

#[test]
fn label_crop_candidate_requires_an_exact_signed_percent_and_unique_damage_name() {
    let export = data(&[
        ("WeaponBlastDamageMod", Unit::Percent),
        ("WeaponSlashDamageMod", Unit::Percent),
        ("WeaponElectricityDamageMod", Unit::Percent),
        ("WeaponToxinDamageMod", Unit::Count),
    ]);
    assert_eq!(
        unresolved_inline_damage(&line("+105.30% 4Électricity"), &export),
        Some(("Électricity".into(), "Electricity".into()))
    );
    for raw in [
        "+105.30% @Blash",
        "+105.30% @Toxín",
        "105.30% 4Électricity",
        "+105..30% 4Électricity",
        "+105.30%% 4Électricity",
        "+105.30 4Électricity",
        "x1.05 4Électricity",
    ] {
        assert!(
            unresolved_inline_damage(&line(raw), &export).is_none(),
            "{raw}"
        );
    }
}
