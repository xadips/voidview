//! End to end over small synthetic data in the real formats: DE's two export documents (a few
//! tags per class, values as DE lists them) and invented sheet rows. Nothing here touches the
//! network.

use riven::formula::{self, Unit};
use riven::{
    Assessment, Context, Fit, Grade, NegativeFit, ParseError, Rating, Riven, RivenClass,
    RivenExport, Sheet, SheetTab, Ungraded, analyze, parse,
};

const UPGRADES: &str = include_str!("fixtures/export_upgrades.json");
const WEAPONS: &str = include_str!("fixtures/export_weapons.json");

const BRATON: &str = "/Lotus/Weapons/Tenno/Rifle/Rifle";
const BOAR: &str = "/Lotus/Weapons/Tenno/Shotgun/Shotgun";
const LEX: &str = "/Lotus/Weapons/Tenno/Pistol/LotusPistol";
const SKANA: &str = "/Lotus/Weapons/Tenno/Melee/Swords/Skana/Skana";
const CATCHMOON: &str = "/Lotus/Weapons/SolarisUnited/Secondary/SUModularSecondarySet1/Barrel/SUModularSecondaryBarrelAPart";
const BALLA: &str = "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipOne";
const GRATTLER: &str = "/Lotus/Weapons/Grineer/HeavyGunner/HeavyGunnerArchGun";
const VERGLAS: &str = "/Lotus/Weapons/Sentients/Sentinel/SentinelWeapons/Verglas";
const VULKLOK: &str = "/Lotus/Weapons/Sentients/Sentinel/SentinelWeapons/Vulklok";
const OBSCURE: &str = "/Lotus/Weapons/Tenno/Rifle/Obscure";
const UNLISTED: &str = "/Lotus/Weapons/Tenno/Pistol/Unlisted";

const CC: &str = "WeaponCritChanceMod";
const CD: &str = "WeaponCritDamageMod";
const DMG: &str = "WeaponDamageAmountMod";
const FR: &str = "WeaponFireRateMod";
const MS: &str = "WeaponFireIterationsMod";
const ZOOM: &str = "WeaponZoomFovMod";
const RECOIL: &str = "WeaponRecoilReductionMod";
const CORRO: &str = "WeaponCorrosiveDamageMod";
const SDMG: &str = "WeaponStatusDamage";
const PT: &str = "WeaponPunctureDepthMod";
const CORPUS: &str = "WeaponFactionDamageCorpus";
const INFESTED: &str = "WeaponFactionDamageInfested";

fn export() -> RivenExport {
    RivenExport::parse(UPGRADES.as_bytes(), WEAPONS.as_bytes()).expect("fixture export")
}

fn sheet() -> Sheet {
    Sheet::parse([
        (
            SheetTab::Primary,
            include_str!("fixtures/sheet_primary.csv"),
        ),
        (
            SheetTab::Secondary,
            include_str!("fixtures/sheet_secondary.csv"),
        ),
        (SheetTab::Melee, include_str!("fixtures/sheet_melee.csv")),
        (
            SheetTab::Archgun,
            include_str!("fixtures/sheet_archgun.csv"),
        ),
        (
            SheetTab::Companion,
            include_str!("fixtures/sheet_companion.csv"),
        ),
    ])
    .expect("fixture sheet")
}

/// One `UpgradeFingerprint` document: buffs and curses as `(tag, roll)`.
fn fingerprint(weapon: &str, rank: u8, buffs: &[(&str, f32)], curses: &[(&str, f32)]) -> String {
    let stat = |(tag, roll): &(&str, f32)| serde_json::json!({"Tag": tag, "Value": formula::raw_roll(*roll)});
    serde_json::json!({
        "compat": weapon, "lim": 0, "lvl": rank, "lvlReq": 12, "rerolls": 4, "pol": "AP_ATTACK",
        "buffs": buffs.iter().map(stat).collect::<Vec<_>>(),
        "curses": curses.iter().map(stat).collect::<Vec<_>>(),
    })
    .to_string()
}

fn grade(
    class: RivenClass,
    weapon: &str,
    rank: u8,
    buffs: &[(&str, f32)],
    curses: &[(&str, f32)],
) -> riven::Graded {
    let export = export();
    let sheet = sheet();
    let Ok(Riven::Unveiled(riven)) = parse(
        class.item_type(),
        Some(&fingerprint(weapon, rank, buffs, curses)),
    ) else {
        panic!("fixture riven must parse");
    };
    analyze(
        &riven,
        &Context {
            export: Some(&export),
            sheet: Some(&sheet),
        },
    )
}

fn verdict(graded: &riven::Graded) -> &riven::Verdict {
    graded
        .assessment
        .verdict()
        .expect("graded against the sheet")
}

/// The card value computed in `f64` from the public formula, for comparing the `f32` pipeline.
fn card_percent(
    base: f64,
    disposition: f64,
    buffs: usize,
    curses: usize,
    rank: u8,
    roll: f64,
    curse: bool,
) -> f64 {
    const BUFF: [f64; 4] = [0.0, 1.0, 0.66, 0.5];
    const CURSE: [f64; 4] = [0.0, 1.0, 0.33, 0.5];
    let w = 0.9 + 0.2 * roll;
    let drain = 15.0 * disposition * (f64::from(rank) + 1.0);
    let value = if curse {
        -base.signum() * base.abs() * drain * w * CURSE[buffs] * BUFF[curses]
    } else {
        base * drain * 1.25_f64.powi(curses as i32) * w * BUFF[buffs]
    };
    value * 100.0
}

#[test]
fn the_formula_reproduces_the_known_rifle_ceiling() {
    // A disposition-1.0 companion weapon with two buffs at the best roll shows the wiki's 163.3 %
    // Critical Chance at rank 8.
    let graded = grade(RivenClass::Pistol, VULKLOK, 8, &[(CC, 1.0), (CD, 0.5)], &[]);
    assert_eq!(graded.disposition, 1.0);
    let cc = &graded.stats[0];
    assert_eq!(cc.displayed.expect("shown").value, 163.3);
    assert_eq!(cc.displayed.expect("shown").unit, Unit::Percent);
    assert_eq!(cc.at_max_rank, cc.displayed, "already rank 8");
}

#[test]
fn positive_and_negative_stats_show_signed_values_and_grade_apart() {
    let graded = grade(
        RivenClass::Rifle,
        BRATON,
        8,
        &[(CC, 1.0), (FR, 0.1)],
        &[(ZOOM, 0.0)],
    );
    assert_eq!(graded.weapon.name.as_deref(), Some("Braton"));
    assert_eq!(graded.disposition, 1.2);
    assert!(graded.disposition_known);
    assert_eq!(
        (graded.rank, graded.mastery_req, graded.rerolls),
        (Some(8), 12, 4)
    );
    assert_eq!(graded.stats.len(), 3);

    let [cc, fr, zoom] = &graded.stats[..] else {
        panic!("three stats");
    };
    assert!(!cc.curse && !fr.curse && zoom.curse);
    assert_eq!(
        (cc.grade, fr.grade, zoom.grade),
        (Grade::S, Grade::CMinus, Grade::S)
    );
    let shown = cc.displayed.unwrap().value;
    let expected = card_percent(0.016_666_001, 1.2, 2, 1, 8, 1.0, false);
    assert!((shown - expected).abs() < 0.11, "{shown} vs {expected}");
    assert!(shown > 0.0);
    // A zoom curse is a plain negative percentage; its best roll is the smallest penalty.
    let curse = zoom.displayed.unwrap().value;
    assert!(curse < 0.0, "{curse}");
    let expected = card_percent(0.006_666, 1.2, 2, 1, 8, 0.0, true);
    assert!((curse - expected).abs() < 0.11, "{curse} vs {expected}");
    assert_eq!(
        graded.roll_grade,
        Grade::from_roll(graded.roll_average, false)
    );
    assert!(graded.roll_average > 0.5);
}

#[test]
fn a_lower_rank_shows_less_now_and_the_same_at_max_rank() {
    let rank_zero = grade(RivenClass::Rifle, BRATON, 0, &[(CC, 0.7), (CD, 0.7)], &[]);
    let maxed = grade(RivenClass::Rifle, BRATON, 8, &[(CC, 0.7), (CD, 0.7)], &[]);
    let (now, later) = (
        rank_zero.stats[0].displayed.unwrap().value,
        maxed.stats[0].displayed.unwrap().value,
    );
    assert!((later / now - 9.0).abs() < 0.1, "{later} / {now}");
    assert_eq!(rank_zero.stats[0].at_max_rank, maxed.stats[0].displayed);
    assert_eq!(
        rank_zero.stats[0].grade, maxed.stats[0].grade,
        "grades read the roll, not the rank"
    );
}

#[test]
fn every_weapon_class_is_graded_against_its_own_tab() {
    struct Case {
        class: RivenClass,
        weapon: &'static str,
        name: &'static str,
        buffs: &'static [(&'static str, f32)],
        curses: &'static [(&'static str, f32)],
        tab: SheetTab,
    }
    let cases = [
        Case {
            class: RivenClass::Rifle,
            weapon: BRATON,
            name: "Braton",
            buffs: &[(CD, 0.9), (CORRO, 0.8)],
            curses: &[(ZOOM, 0.3)],
            tab: SheetTab::Primary,
        },
        Case {
            class: RivenClass::Shotgun,
            weapon: BOAR,
            name: "Boar",
            buffs: &[(CD, 0.9), (SDMG, 0.8)],
            curses: &[(RECOIL, 0.3)],
            tab: SheetTab::Primary,
        },
        Case {
            class: RivenClass::Pistol,
            weapon: LEX,
            name: "Lex",
            buffs: &[(CD, 0.9), (CORRO, 0.8)],
            curses: &[(ZOOM, 0.3)],
            tab: SheetTab::Secondary,
        },
        Case {
            class: RivenClass::Melee,
            weapon: SKANA,
            name: "Skana",
            buffs: &[(CD, 0.9), (FR, 0.8), ("WeaponMeleeRangeIncMod", 0.6)],
            curses: &[("WeaponMeleeComboEfficiencyMod", 0.3)],
            tab: SheetTab::Melee,
        },
        Case {
            class: RivenClass::Kitgun,
            weapon: CATCHMOON,
            name: "Catchmoon",
            buffs: &[(CD, 0.9), (CORRO, 0.8)],
            curses: &[(ZOOM, 0.3)],
            tab: SheetTab::Secondary,
        },
        Case {
            class: RivenClass::Zaw,
            weapon: BALLA,
            name: "Balla",
            buffs: &[
                (CC, 0.9),
                (CD, 0.8),
                ("WeaponMeleeFactionDamageGrineer", 0.6),
            ],
            curses: &[("SlideAttackCritChanceMod", 0.3)],
            tab: SheetTab::Melee,
        },
        Case {
            class: RivenClass::Archgun,
            weapon: GRATTLER,
            name: "Grattler",
            buffs: &[(CD, 0.9), (MS, 0.8), (CC, 0.6)],
            curses: &[(ZOOM, 0.3)],
            tab: SheetTab::Archgun,
        },
        // Companion weapons unveil into the ordinary pools; the pistol one is graded on the
        // companion tab because the export says the weapon is a sentinel weapon.
        Case {
            class: RivenClass::Pistol,
            weapon: VERGLAS,
            name: "Verglas",
            buffs: &[(CC, 0.9), (MS, 0.8), (CD, 0.7)],
            curses: &[(INFESTED, 0.3)],
            tab: SheetTab::Companion,
        },
    ];
    for case in cases {
        let graded = grade(case.class, case.weapon, 8, case.buffs, case.curses);
        assert_eq!(
            graded.weapon.name.as_deref(),
            Some(case.name),
            "{:?}",
            case.class
        );
        assert!(
            graded.stats.iter().all(|stat| stat.displayed.is_some()),
            "{}: every stat has a base value in the fixture",
            case.name
        );
        let verdict = verdict(&graded);
        assert_eq!(
            verdict.rating,
            Rating::Excellent,
            "{} {:?}: {verdict:?}",
            case.name,
            case.tab
        );
        assert_eq!(verdict.negative, NegativeFit::Harmless, "{}", case.name);
        assert!(
            graded
                .stats
                .iter()
                .take(case.buffs.len())
                .all(|s| s.fit == Some(Fit::Wanted))
        );
        assert_eq!(graded.stats.last().unwrap().fit, Some(Fit::Harmless));
    }
}

#[test]
fn a_harmful_negative_and_a_dead_weight_stat_show_on_their_stats() {
    // Braton: ZOOM, REC and PUNC are harmless, IMP is not; FR is a wanted option and PT is not.
    let graded = grade(
        RivenClass::Rifle,
        BRATON,
        8,
        &[(CD, 0.9), (CORRO, 0.9), (PT, 0.9)],
        &[("WeaponImpactDamageMod", 0.5)],
    );
    let verdict = verdict(&graded);
    assert_eq!(verdict.rating, Rating::Mixed);
    assert_eq!(verdict.negative, NegativeFit::Harmful);
    let fits: Vec<_> = graded.stats.iter().map(|s| s.fit).collect();
    assert_eq!(
        fits,
        [
            Some(Fit::Wanted),
            Some(Fit::Wanted),
            Some(Fit::DeadWeight),
            Some(Fit::Harmful)
        ]
    );
    assert!(verdict.notes.as_deref().unwrap().contains("breakpoint"));
}

#[test]
fn a_weapon_missing_from_the_sheet_is_ungraded_but_keeps_its_stats() {
    let graded = grade(
        RivenClass::Pistol,
        UNLISTED,
        8,
        &[(CC, 0.99), (CD, 0.2)],
        &[(ZOOM, 0.6)],
    );
    assert_eq!(graded.weapon.name.as_deref(), Some("Unlisted Pistol"));
    assert_eq!(
        graded.assessment,
        Assessment::Ungraded(Ungraded::NotInSheet)
    );
    assert!(
        graded
            .stats
            .iter()
            .all(|s| s.displayed.is_some() && s.fit.is_none())
    );
    assert_eq!(graded.stats[0].grade, Grade::S);
    assert_eq!(graded.stats[1].grade, Grade::C);
    assert_eq!(
        graded.stats[2].grade,
        Grade::BMinus,
        "a curse at 0.6 is a 0.4 roll"
    );
}

#[test]
fn a_weapon_missing_from_the_export_still_grades_its_rolls_at_the_default_disposition() {
    let graded = grade(
        RivenClass::Rifle,
        "/Lotus/Weapons/Tenno/Rifle/NewNextYear",
        8,
        &[(CC, 1.0), (CD, 1.0)],
        &[],
    );
    assert_eq!(graded.weapon.name, None);
    assert_eq!(graded.disposition, formula::DEFAULT_DISPOSITION);
    assert!(!graded.disposition_known);
    assert_eq!(
        graded.assessment,
        Assessment::Ungraded(Ungraded::UnknownWeapon)
    );
    assert!(
        graded.stats[0].displayed.is_some(),
        "base values depend on the class, not the weapon"
    );
    // A weapon the export names but gives no attenuation falls back the same way.
    let obscure = grade(RivenClass::Rifle, OBSCURE, 8, &[(CC, 1.0), (CD, 1.0)], &[]);
    assert_eq!(obscure.disposition, formula::DEFAULT_DISPOSITION);
    assert!(!obscure.disposition_known);
    assert_eq!(obscure.weapon.name.as_deref(), Some("Obscure Rifle"));
}

#[test]
fn the_weapons_attenuation_scales_every_stat() {
    let at = |weapon| {
        grade(RivenClass::Pistol, weapon, 8, &[(CC, 0.5), (CD, 0.5)], &[]).stats[0]
            .displayed
            .unwrap()
            .value
    };
    let (full, low) = (at(LEX), at(VULKLOK));
    assert!((full / low - 1.2).abs() < 0.01, "{full} / {low}");
}

#[test]
fn spliced_traits_are_ordinary_buffs() {
    // Boar's first build is `CD/MS/DMG/CC/FR SDMG`: Status Damage is a slot of its own.
    let graded = grade(RivenClass::Shotgun, BOAR, 8, &[(CD, 0.9), (SDMG, 0.9)], &[]);
    let verdict = verdict(&graded);
    assert_eq!((verdict.matched, verdict.required), (2, 2));
    assert!(graded.stats[1].displayed.is_some());
    assert_eq!(graded.stats[1].name, "Status Damage");
    // The sheet's WeakDMG maps to the weak-point tag even where the export fixture has no base
    // value for it: the verdict does not need one.
    let weak = grade(
        RivenClass::Rifle,
        BRATON,
        8,
        &[(CD, 0.9), ("WeaponWeakpointDamage", 0.9)],
        &[],
    );
    assert_eq!(verdict_of(&weak).matched, 2);
    assert!(weak.stats[1].displayed.is_none());
    assert_eq!(weak.stats[1].grade, Grade::APlus, "the roll still grades");
}

fn verdict_of(graded: &riven::Graded) -> &riven::Verdict {
    verdict(graded)
}

#[test]
fn the_second_alternative_build_counts() {
    // Boar: `CD/MS/DMG/CC/FR SDMG or DMG/MS/SC CORRO/VIRAL`.
    let graded = grade(
        RivenClass::Shotgun,
        BOAR,
        8,
        &[(DMG, 0.9), (CORRO, 0.9)],
        &[],
    );
    let verdict = verdict(&graded);
    assert_eq!((verdict.build, verdict.builds), (1, 2));
    assert_eq!(verdict.rating, Rating::Excellent);
}

#[test]
fn faction_and_flat_stats_use_their_own_units() {
    let faction = grade(
        RivenClass::Rifle,
        BRATON,
        8,
        &[(CORPUS, 1.0), (CD, 0.5)],
        &[(ZOOM, 0.5)],
    );
    let shown = faction.stats[0].displayed.unwrap();
    assert_eq!(shown.unit, Unit::Multiplier);
    assert!(shown.value > 1.0 && shown.value < 3.0, "{shown:?}");
    assert!(
        ((shown.value * 100.0).round() - shown.value * 100.0).abs() < 1e-6,
        "two decimals"
    );

    let curse = grade(
        RivenClass::Rifle,
        BRATON,
        8,
        &[(CD, 0.5), (CC, 0.5)],
        &[(CORPUS, 0.5)],
    );
    let shown = curse.stats[2].displayed.unwrap();
    assert!(
        shown.value < 1.0 && shown.value > 0.0,
        "a faction curse reads x0.something: {shown:?}"
    );

    let flat = grade(RivenClass::Rifle, BRATON, 8, &[(PT, 1.0), (CD, 0.5)], &[]);
    let shown = flat.stats[0].displayed.unwrap();
    assert_eq!(shown.unit, Unit::Flat);
    assert_eq!(shown.value, (shown.value * 10.0).round() / 10.0);

    let melee = grade(
        RivenClass::Melee,
        SKANA,
        8,
        &[("WeaponMeleeRangeIncMod", 1.0), (CD, 0.5)],
        &[],
    );
    assert_eq!(melee.stats[0].displayed.unwrap().unit, Unit::Flat);

    let combo = grade(
        RivenClass::Melee,
        SKANA,
        8,
        &[("WeaponMeleeComboInitialBonusMod", 1.0), (CD, 0.5)],
        &[],
    );
    let shown = combo.stats[0].displayed.unwrap();
    assert_eq!(shown.unit, Unit::Count);
    assert_eq!(
        shown.value,
        shown.value.round(),
        "initial combo is a whole number: {shown:?}"
    );
    assert!(shown.value > 10.0);
}

#[test]
fn sign_reversed_stats_read_as_the_card_writes_them() {
    // Recoil: the buff is a reduction (negative on the card), the curse an increase.
    let buff = grade(
        RivenClass::Rifle,
        BRATON,
        8,
        &[(RECOIL, 0.5), (CD, 0.5)],
        &[],
    );
    assert!(buff.stats[0].displayed.unwrap().value < 0.0);
    let curse = grade(
        RivenClass::Rifle,
        BRATON,
        8,
        &[(CD, 0.5), (CC, 0.5)],
        &[(RECOIL, 0.5)],
    );
    assert!(curse.stats[2].displayed.unwrap().value > 0.0);
    // Ammo efficiency and the melee combo chance are negative in the export and read as a plus.
    let ammo = grade(
        RivenClass::Rifle,
        BRATON,
        8,
        &[("WeaponAmmoEfficiency", 0.5), (CD, 0.5)],
        &[],
    );
    assert!(ammo.stats[0].displayed.unwrap().value > 0.0);
    let combo = grade(
        RivenClass::Melee,
        SKANA,
        8,
        &[("WeaponMeleeComboPointsOnHitMod", 0.5), (CD, 0.5)],
        &[],
    );
    assert!(combo.stats[0].displayed.unwrap().value > 0.0);
    let combo_curse = grade(
        RivenClass::Melee,
        SKANA,
        8,
        &[(CD, 0.5), (CC, 0.5)],
        &[("WeaponMeleeComboPointsOnHitMod", 0.5)],
    );
    assert!(combo_curse.stats[2].displayed.unwrap().value < 0.0);
}

#[test]
fn what_the_card_shows_maps_back_to_the_roll() {
    let export = export();
    type Rolls = &'static [(&'static str, f32)];
    let cases: &[(RivenClass, &str, Rolls, Rolls)] = &[
        (
            RivenClass::Rifle,
            BRATON,
            &[(CC, 0.83), (CORPUS, 0.12), (PT, 0.4)],
            &[(RECOIL, 0.61)],
        ),
        (
            RivenClass::Melee,
            SKANA,
            &[
                ("WeaponMeleeRangeIncMod", 0.9),
                (CD, 0.3),
                ("WeaponMeleeComboPointsOnHitMod", 0.77),
            ],
            &[("WeaponMeleeFactionDamageGrineer", 0.25)],
        ),
        (RivenClass::Pistol, LEX, &[(CC, 0.0), (CD, 1.0)], &[]),
    ];
    for &(class, weapon, buffs, curses) in cases {
        for rank in [0, 5, 8] {
            let graded = grade(class, weapon, rank, buffs, curses);
            for (stat, &(tag, roll)) in graded.stats.iter().zip(buffs.iter().chain(curses)) {
                let base = export.base(class, tag).expect("fixture base");
                let shape = formula::Shape {
                    disposition: graded.disposition,
                    rank,
                    buffs: buffs.len(),
                    curses: curses.len(),
                };
                let shown = stat.displayed.expect("shown").value;
                let band = formula::reverse(base, stat.curse, &shape, shown)
                    .unwrap_or_else(|| panic!("{tag} shows {shown}"));
                assert!(
                    band.contains(roll),
                    "{tag} rank {rank}: roll {roll} not in {band:?} (shown {shown})"
                );
                assert!((0.0..=1.0).contains(&band.estimate()));
            }
        }
    }
}

#[test]
fn parsing_feeds_grading_and_tolerates_the_odd_rows() {
    let rows = [
        (
            RivenClass::Rifle.item_type(),
            Some(fingerprint(BRATON, 8, &[(CC, 0.5), (CD, 0.5)], &[])),
        ),
        (RivenClass::Rifle.item_type(), Some("{not json".to_owned())),
        (RivenClass::Rifle.item_type(), None),
        (
            "/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare",
            Some(
                r#"{"challenge":{"Type":"/x/RandomizedKill","Progress":0,"Required":4}}"#
                    .to_owned(),
            ),
        ),
        ("/Lotus/Upgrades/Mods/Randomized/RawRifleRandomMod", None),
    ];
    let parsed: Vec<_> = rows
        .iter()
        .map(|(item_type, text)| parse(item_type, text.as_deref()))
        .collect();
    assert!(matches!(parsed[0], Ok(Riven::Unveiled(_))));
    assert_eq!(parsed[1], Err(ParseError::NotJson));
    assert_eq!(parsed[2], Err(ParseError::NoFingerprint));
    assert!(matches!(parsed[3], Ok(Riven::Revealed(_))));
    assert_eq!(parsed[4], Err(ParseError::UnknownClass));
}
