//! Derive overlay advice from the same recognized card and cached public grading data.

use overlay::RivenStatView;
use overlay::view::{RivenRecommendation, RivenRollDetails};
use riven::{Base, RivenClass, RivenExport, Shape, Sheet, cycle, formula, stat_name};

use super::{identified_weapon, stat_base};

/// Preserve only title text that follows a uniquely resolved weapon on the card.
fn title(text: &str, export: Option<&RivenExport>) -> (Option<String>, Option<String>) {
    let Some(export) = export else {
        return (None, None);
    };
    let Some((path, weapon)) = identified_weapon(export, text) else {
        return (None, None);
    };
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let Some((first, count)) = lines.find_map(|line| {
        let (found, _, count) = super::identify_weapon_prefix(export, line)?;
        (found == path).then_some((line, count))
    }) else {
        return (None, None);
    };
    let mut suffix = first
        .split_whitespace()
        .skip(count)
        .collect::<Vec<_>>()
        .join(" ");
    for line in lines {
        if line.starts_with(['+', '-', 'x', 'X'])
            || line.chars().any(|character| character.is_ascii_digit())
        {
            break;
        }
        if suffix.len() + line.len() > 100 {
            break;
        }
        if !suffix.is_empty() && !suffix.ends_with('-') {
            suffix.push(' ');
        }
        suffix.push_str(line);
    }
    (
        Some(weapon.name.clone()),
        (!suffix.is_empty()).then_some(suffix),
    )
}

fn label(abbreviation: &str, class: RivenClass) -> String {
    let names = riven::sheet::abbreviation_tags(abbreviation);
    if names.is_empty() {
        return abbreviation.to_owned();
    }
    let mut labels = Vec::new();
    for tag in names {
        let name = stat_name(tag, class.is_melee());
        if !labels.contains(&name) {
            labels.push(name);
        }
    }
    labels.join(" / ")
}

// Keep the OCR token and its precision intact while separating a joined label for display.
pub(super) fn display_stat(stat: &cycle::PrintedStat) -> String {
    let mut text = stat.text.clone();
    if let Some(at) = text.rfind(&stat.name)
        && at > 0
        && !text[..at].ends_with(char::is_whitespace)
    {
        text.insert(at, ' ');
    }
    text
}

/// The printed OCR evidence remains available until the overlay is drawn.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StatEvidence {
    pub(crate) printed: cycle::PrintedStat,
    pub(crate) text: String,
    pub(crate) identity: Option<String>,
    pub(crate) grade: Option<String>,
    pub(crate) range: Option<(String, String)>,
    pub(crate) curse: Option<bool>,
    pub(crate) quality: Option<u8>,
}

impl StatEvidence {
    pub(crate) fn new(printed: cycle::PrintedStat) -> Self {
        Self {
            text: display_stat(&printed),
            printed,
            identity: None,
            grade: None,
            range: None,
            curse: None,
            quality: None,
        }
    }

    pub(crate) fn view(&self) -> RivenStatView {
        RivenStatView {
            text: self.text.clone(),
            identity: self.identity.clone(),
            grade: self.grade.clone(),
            range: self.range.clone(),
            curse: self.curse,
            quality: self.quality,
        }
    }
}

type KnownStat<'a> = (&'a str, &'a Base, bool);

fn known_stats<'a>(
    stats: &[cycle::PrintedStat],
    export: &'a RivenExport,
    class: RivenClass,
) -> Option<Vec<KnownStat<'a>>> {
    stats
        .iter()
        .map(|stat| {
            let (tag, base) = stat_base(export, class, &stat.name)?;
            Some((tag, base, cycle::is_curse(stat, tag, base)?))
        })
        .collect()
}

fn advice(
    details: &mut RivenRollDetails,
    entry: &riven::SheetEntry,
    class: RivenClass,
    known: Option<&[KnownStat<'_>]>,
    complete: bool,
) {
    details.advice_available = true;
    let buffs: Vec<&str> = known
        .into_iter()
        .flatten()
        .filter_map(|(tag, _, curse)| (!curse).then_some(*tag))
        .collect();
    let curse = known
        .into_iter()
        .flatten()
        .find_map(|(tag, _, curse)| curse.then_some(*tag));
    let valid_shape = complete
        && known.is_some()
        && (2..=3).contains(&buffs.len())
        && known.is_some_and(|stats| stats.len() - buffs.len() <= 1);
    let verdict = valid_shape
        .then(|| riven::assess(entry, &buffs, curse))
        .flatten();
    let index = verdict.as_ref().map_or(0, |value| value.build);
    if let Some(verdict) = verdict {
        details.verdict = Some(verdict.rating.label().to_owned());
    }
    if let Some(build) = entry.builds.get(index) {
        details.build = Some(format!("Build {} of {}", index + 1, entry.builds.len()));
        details.positives = build
            .slots
            .iter()
            .map(|slot| RivenRecommendation {
                text: slot
                    .options
                    .iter()
                    .map(|option| label(option, class))
                    .collect::<Vec<_>>()
                    .join(" / "),
                matched: buffs.iter().any(|tag| slot.accepts(tag)),
            })
            .collect();
    }
    details.negatives = entry
        .harmless
        .iter()
        .map(|option| RivenRecommendation {
            text: label(option, class),
            matched: curse.is_some_and(|tag| riven::sheet::abbreviation_matches(option, tag)),
        })
        .collect();
}

pub(super) fn project(
    text: &str,
    complete: bool,
    rank: Option<u8>,
    weapon: Option<(&riven::Weapon, RivenClass)>,
    export: Option<&RivenExport>,
    sheet: Option<&Sheet>,
) -> (Vec<RivenStatView>, RivenRollDetails, bool) {
    let stats = cycle::parse_stats(text);
    let (rows, details, complete) = project_with_mode(
        CardEvidence {
            text,
            stats: &stats,
        },
        complete,
        rank,
        weapon,
        export,
        sheet,
        GradeMode::Cycle,
    );
    (
        rows.iter().map(StatEvidence::view).collect(),
        details,
        complete,
    )
}

#[cfg(test)]
pub(super) fn project_preview(
    text: &str,
    complete: bool,
    rank: Option<u8>,
    weapon: Option<(&riven::Weapon, RivenClass)>,
    export: Option<&RivenExport>,
) -> (Vec<RivenStatView>, RivenRollDetails, bool) {
    let stats = cycle::parse_stats(text);
    let (rows, details, complete) = project_with_mode(
        CardEvidence {
            text,
            stats: &stats,
        },
        complete,
        rank,
        weapon,
        export,
        None,
        GradeMode::Preview,
    );
    (
        rows.iter().map(StatEvidence::view).collect(),
        details,
        complete,
    )
}

pub(crate) fn project_preview_evidence(
    text: &str,
    stats: &[cycle::PrintedStat],
    rank: Option<u8>,
    weapon: Option<(&riven::Weapon, RivenClass)>,
    export: Option<&RivenExport>,
) -> Vec<StatEvidence> {
    project_with_mode(
        CardEvidence { text, stats },
        true,
        rank,
        weapon,
        export,
        None,
        GradeMode::Preview,
    )
    .0
}

#[derive(Clone, Copy)]
enum GradeMode {
    Cycle,
    Preview,
}

struct CardEvidence<'a> {
    text: &'a str,
    stats: &'a [cycle::PrintedStat],
}

fn project_with_mode(
    evidence: CardEvidence<'_>,
    complete: bool,
    rank: Option<u8>,
    weapon: Option<(&riven::Weapon, RivenClass)>,
    export: Option<&RivenExport>,
    sheet: Option<&Sheet>,
    mode: GradeMode,
) -> (Vec<StatEvidence>, RivenRollDetails, bool) {
    let CardEvidence { text, stats } = evidence;
    let mut rows: Vec<_> = stats.iter().cloned().map(StatEvidence::new).collect();
    let duplicate = stats.iter().enumerate().any(|(i, stat)| {
        stats[..i].iter().any(|other| {
            cycle::canonical_stat_name(&stat.name)
                .eq_ignore_ascii_case(cycle::canonical_stat_name(&other.name))
        })
    });
    let body_complete = complete && !duplicate && !cycle::has_unread_card_stat(text);
    let (title, suffix) = title(text, export);
    let mut details = RivenRollDetails {
        weapon: title,
        suffix,
        rank,
        ..Default::default()
    };
    let Some((weapon, class)) = weapon else {
        return (rows, details, body_complete);
    };
    let Some(export) = export else {
        return (rows, details, body_complete);
    };
    // Identity is useful for alignment even when the roll is partial or rank is unknown.
    // Resolve each row independently; ambiguous names remain unpaired.
    for (row, stat) in rows.iter_mut().zip(stats) {
        row.identity = stat_base(export, class, &stat.name).map(|(tag, _)| tag.to_owned());
    }
    let known = known_stats(stats, export, class);
    let complete = body_complete && (2..=4).contains(&stats.len());
    if let Some(entry) = sheet
        .and_then(|sheet| sheet.lookup(&weapon.name, class, Some(&weapon.category)))
        .filter(|entry| crate::riven_chat_preview::expected_sheet_entry(weapon, class, entry))
    {
        advice(
            &mut details,
            entry,
            class,
            if complete && rank.is_some() {
                known.as_deref()
            } else {
                None
            },
            complete && rank.is_some(),
        );
    }
    let Some(known) = known else {
        return (rows, details, body_complete);
    };
    let curses = known.iter().filter(|(_, _, curse)| *curse).count();
    let buffs = known.len() - curses;
    if !(2..=3).contains(&buffs) || curses > 1 || !complete {
        return (rows, details, body_complete);
    }
    let Some(rank) = rank.filter(|rank| *rank <= formula::MAX_RANK) else {
        return (rows, details, body_complete);
    };
    for (row, (_, _, curse)) in rows.iter_mut().zip(&known) {
        row.curse = Some(*curse);
    }
    let shape = Shape {
        disposition: formula::DEFAULT_DISPOSITION,
        rank,
        buffs,
        curses,
    };
    for ((stat, (tag, base, curse)), row) in stats.iter().zip(known).zip(&mut rows) {
        grade_row(row, stat, tag, base, curse, &shape, mode);
    }
    (rows, details, body_complete)
}

// Cycle and chat cards share the same printed-value grading and range calculation.
fn grade_row(
    row: &mut StatEvidence,
    stat: &cycle::PrintedStat,
    tag: &str,
    base: &Base,
    curse: bool,
    shape: &Shape,
    mode: GradeMode,
) {
    let Some(band) = cycle::valid_roll_band(stat, tag, base, shape) else {
        return;
    };
    let estimate = band.estimate();
    row.grade = Some(riven::Grade::from_roll(estimate, curse).label().to_owned());
    let a = formula::display(tag, base, 0.0, curse, shape).value;
    let b = formula::display(tag, base, 1.0, curse, shape).value;
    let format_value = |value: f64| match base.unit {
        formula::Unit::Percent => format!("{value:+.1}%"),
        formula::Unit::Flat => format!("{value:+.1}"),
        formula::Unit::Count => format!("{value:+.0}"),
        formula::Unit::Multiplier => format!("x{value:.2}"),
    };
    row.range = Some((format_value(a.min(b)), format_value(a.max(b))));
    if matches!(mode, GradeMode::Cycle) || band.high - band.low <= 0.15 {
        let quality = if curse { 1.0 - estimate } else { estimate };
        row.quality = Some((quality.clamp(0.0, 1.0) * 100.0).round() as u8);
    }
}

pub(super) fn grade_cycle_row(
    stat: &cycle::PrintedStat,
    tag: &str,
    base: &Base,
    curse: bool,
    shape: &Shape,
) -> StatEvidence {
    let mut evidence = StatEvidence::new(stat.clone());
    grade_row(
        &mut evidence,
        stat,
        tag,
        base,
        curse,
        shape,
        GradeMode::Cycle,
    );
    evidence
}

#[cfg(test)]
mod tests {
    use super::*;
    use riven::{SheetTab, Unit};

    fn sheet() -> Sheet {
        Sheet::parse([(
            SheetTab::Melee,
            "WEAPON,POSITIVE,NEGATIVE\nEther Daggers,HEAT DTG,DTI/REC\n",
        )])
        .unwrap()
    }

    #[test]
    fn fulmin_rank_three_projects_ranges_and_grade_evidence() {
        let mut export = super::super::tests::export();
        let bases = [
            ("WeaponStunChanceMod", 0.01, Unit::Percent),
            ("WeaponToxinDamageMod", 0.01, Unit::Percent),
            ("WeaponCritChanceMod", 0.016666, Unit::Percent),
            ("WeaponFactionDamageInfested", 0.005, Unit::Multiplier),
        ];
        export.classes.insert(
            RivenClass::Rifle,
            bases
                .into_iter()
                .map(|(tag, value, unit)| {
                    (
                        tag.to_owned(),
                        Base {
                            value,
                            unit,
                            reverse: false,
                        },
                    )
                })
                .collect(),
        );
        let weapon = export.weapons.values_mut().next().unwrap();
        weapon.name = "Fulmin".into();
        weapon.category = "Rifle".into();
        let weapon = export.weapons.values().next().unwrap();
        let text = "Fulmin Test\n+40.7% Status Chance\n+48.5% Toxin\n+78.8% Critical Chance\nx0.83 Damage to Infested";
        let project_rank = |rank| {
            project_preview(
                text,
                true,
                rank,
                Some((weapon, RivenClass::Rifle)),
                Some(&export),
            )
            .0
        };
        let strict = project(
            text,
            true,
            Some(3),
            Some((weapon, RivenClass::Rifle)),
            Some(&export),
            None,
        )
        .0;
        assert_eq!(strict[0].grade.as_deref(), Some("F"));
        assert_eq!(strict[3].grade.as_deref(), Some("A"));
        let invalid = text.replace("+40.7%", "+900.0%");
        let invalid_rows = project_preview(
            &invalid,
            true,
            Some(3),
            Some((weapon, RivenClass::Rifle)),
            Some(&export),
        )
        .0;
        assert!(invalid_rows[0].grade.is_none() && invalid_rows[0].range.is_none());
        let rows = project_rank(Some(3));
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].grade.as_deref(), Some("F"));
        assert_eq!(rows[1].grade.as_deref(), Some("A+"));
        assert_eq!(rows[2].grade.as_deref(), Some("A-"));
        assert_eq!(rows[3].grade.as_deref(), Some("A"));
        assert_eq!(
            rows[2].range.as_ref().unwrap(),
            &("+67.5%".into(), "+82.5%".into())
        );
        assert!(
            rows.iter()
                .all(|row| row.range.is_some() && row.grade.is_some())
        );
        assert_eq!(
            rows[0].range.as_ref().unwrap(),
            &("+40.5%".into(), "+49.5%".into())
        );
        assert_eq!(
            rows[3].range.as_ref().unwrap(),
            &("x0.80".into(), "x0.84".into())
        );
        assert!(
            project_rank(None)
                .iter()
                .all(|row| row.range.is_none() && row.grade.is_none())
        );
        assert!(project_rank(Some(9)).iter().all(|row| row.range.is_none()));
    }

    #[test]
    fn recommendations_and_verdict_do_not_depend_on_numerical_grade() {
        let export = super::super::tests::export();
        let weapon = export.weapons.values().next().unwrap();
        let text = "Ether Daggers Argi-vex\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested";
        let (stats, details, _) = project(
            text,
            true,
            Some(8),
            Some((weapon, RivenClass::Melee)),
            Some(&export),
            Some(&sheet()),
        );
        assert_eq!(details.weapon.as_deref(), Some("Ether Daggers"));
        assert_eq!(details.suffix.as_deref(), Some("Argi-vex"));
        assert_eq!(details.verdict.as_deref(), Some("Excellent"));
        assert!(stats.iter().all(|stat| stat.grade.is_some()));
        assert!(details.positives.iter().all(|item| item.matched));
        assert!(
            details
                .negatives
                .iter()
                .any(|item| item.matched && item.text == "Damage to Infested")
        );
        assert_eq!(stats[2].curse, Some(true));
    }

    #[test]
    fn advice_requires_exact_weapon_and_correct_tab_including_companions() {
        let export = super::super::tests::export();
        let base = export.weapons.values().next().unwrap();
        let text =
            "Ether Daggers Test\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested";
        let csv = "WEAPON,POSITIVE,NEGATIVE\nEther Daggers,HEAT DTG,DTI/REC\n";
        let check = |weapon: &riven::Weapon, sheet: &Sheet| {
            project(
                text,
                true,
                Some(8),
                Some((weapon, RivenClass::Melee)),
                Some(&export),
                Some(sheet),
            )
            .1
        };
        for tab in [SheetTab::Primary, SheetTab::Companion] {
            let wrong = Sheet::parse([(tab, csv)]).unwrap();
            let result = check(base, &wrong);
            assert!(!result.advice_available);
            assert!(
                result.verdict.is_none()
                    && result.positives.is_empty()
                    && result.negatives.is_empty()
            );
        }
        let correct = Sheet::parse([(SheetTab::Melee, csv)]).unwrap();
        let result = check(base, &correct);
        assert!(result.advice_available);
        assert_eq!(result.verdict.as_deref(), Some("Excellent"));
        let mut variant = base.clone();
        variant.name = "Ether Daggers Prime".into();
        assert!(!check(&variant, &correct).advice_available);

        let mut companion = base.clone();
        companion.category = "SentinelWeapons".into();
        assert!(!check(&companion, &correct).advice_available);
        let companion_sheet = Sheet::parse([(SheetTab::Companion, csv)]).unwrap();
        assert_eq!(
            check(&companion, &companion_sheet).verdict.as_deref(),
            Some("Excellent")
        );
    }

    #[test]
    fn partial_missing_sheet_and_unknown_rank_preserve_uncertainty() {
        let export = super::super::tests::export();
        let weapon = export.weapons.values().next().unwrap();
        let text = "Ether Daggers Acri-\ntempiata\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested";
        let (partial, details, _) = project(
            text,
            false,
            Some(8),
            Some((weapon, RivenClass::Melee)),
            Some(&export),
            Some(&sheet()),
        );
        assert_eq!(details.suffix.as_deref(), Some("Acri-tempiata"));
        assert!(
            partial.iter().all(|stat| stat.identity.is_some()),
            "known rows can align despite partial roll and unknown grades"
        );
        assert_eq!(details.verdict, None);
        assert!(
            details
                .positives
                .iter()
                .chain(&details.negatives)
                .all(|item| !item.matched)
        );
        assert!(
            partial
                .iter()
                .all(|stat| stat.grade.is_none() && stat.quality.is_none())
        );
        let (unknown_rank, details, _) = project(
            text,
            true,
            None,
            Some((weapon, RivenClass::Melee)),
            Some(&export),
            Some(&sheet()),
        );
        assert!(details.advice_available);
        assert_eq!(details.verdict, None);
        assert!(
            details
                .positives
                .iter()
                .chain(&details.negatives)
                .all(|item| !item.matched)
        );
        assert!(
            unknown_rank
                .iter()
                .all(|stat| stat.grade.is_none() && stat.quality.is_none() && stat.curse.is_none())
        );

        let (mixed, _, _) = project(
            "Ether Daggers Test\n+135.8% Heat\n+12.3% Unrecognized Attribute\nx1.7 Damage to Grineer",
            false,
            Some(8),
            Some((weapon, RivenClass::Melee)),
            Some(&export),
            None,
        );
        assert_eq!(mixed.len(), 3);
        assert!(mixed[0].identity.is_some());
        assert!(mixed[1].identity.is_none());
        assert!(mixed[2].identity.is_some());
        assert!(
            mixed
                .iter()
                .all(|stat| stat.grade.is_none() && stat.quality.is_none())
        );
    }

    #[test]
    fn sign_reversal_and_multiplier_use_curse_evidence() {
        let mut export = super::super::tests::export();
        export.classes.get_mut(&RivenClass::Melee).unwrap().insert(
            "WeaponRecoilReductionMod".into(),
            Base {
                value: -0.01,
                unit: Unit::Percent,
                reverse: false,
            },
        );
        let weapon = export.weapons.values().next().unwrap();
        let card = |recoil| {
            format!(
                "Ether Daggers Test\n+104.5% Critical Damage\n+178.8% Melee Damage\n{recoil}% Weapon Recoil"
            )
        };
        let (buff, _, _) = project(
            &card("-20.0"),
            true,
            Some(8),
            Some((weapon, RivenClass::Melee)),
            Some(&export),
            None,
        );
        let (curse, _, _) = project(
            &card("+20.0"),
            true,
            Some(8),
            Some((weapon, RivenClass::Melee)),
            Some(&export),
            None,
        );
        assert_eq!(buff[2].curse, Some(false));
        assert_eq!(curse[2].curse, Some(true));

        let text =
            "Ether Daggers Test\n+135.8% Heat\nx1.7 Damage to Grineer\nx0.71 Damage to Infested";
        let (stats, _, _) = project(
            text,
            true,
            Some(8),
            Some((weapon, RivenClass::Melee)),
            Some(&export),
            Some(&sheet()),
        );
        assert_eq!(stats[1].curse, Some(false));
        assert_eq!(stats[2].curse, Some(true));
    }

    #[test]
    fn conflicting_weapon_titles_do_not_keep_build_advice() {
        let mut export = super::super::tests::export();
        let mut other = export.weapons.values().next().unwrap().clone();
        other.name = "Other Daggers".into();
        export.weapons.insert("/Lotus/Other".into(), other);
        let cards = recognize::riven::Comparison {
            old: "Ether Daggers Test\n+135.8% Heat\nx1.7 Damage to Grineer".into(),
            new: "Other Daggers Test\n+135.8% Heat\nx1.7 Damage to Grineer".into(),
            rank: Some(8),
            old_complete: true,
            new_complete: true,
        };
        let (view, identity) =
            super::super::view_with_identity(&cards, Some(&export), None, Some(&sheet()));
        assert_eq!(identity, super::super::ComparisonIdentity::Conflict);
        assert!(!view.old_details.advice_available && !view.new_details.advice_available);
        assert!(view.old_details.weapon.is_none() && view.new_details.weapon.is_none());
        assert!(
            view.old
                .iter()
                .chain(&view.new)
                .all(|stat| stat.grade.is_none())
        );
    }
    #[test]
    fn title_ignores_non_word_prefix_before_the_real_card_name() {
        let export = super::super::tests::export();
        let text = "Ether DaggersFake
Ether Daggers Argi-vex
+135.8% Heat";
        let (weapon, suffix) = title(text, Some(&export));
        assert_eq!(weapon.as_deref(), Some("Ether Daggers"));
        assert_eq!(suffix.as_deref(), Some("Argi-vex"));
    }

    #[test]
    fn joined_stat_labels_are_spaced_for_display_only() {
        for (input, expected) in [
            ("+1.6Range", "+1.6 Range"),
            (
                "+63%Heavy Attack Efficiency",
                "+63% Heavy Attack Efficiency",
            ),
            ("x1.44Damage to Corpus", "x1.44 Damage to Corpus"),
            ("+9.2sCombo Duration", "+9.2s Combo Duration"),
        ] {
            let parsed = cycle::parse_stats(input);
            assert_eq!(parsed[0].text, input);
            assert_eq!(display_stat(&parsed[0]), expected);
        }
    }

    #[test]
    fn rounded_nami_skyla_cycle_uses_one_midpoint_for_grade_and_bar() {
        let mut export = super::super::tests::export();
        let bases = export.classes.get_mut(&RivenClass::Melee).unwrap();
        for (tag, value, unit) in [
            ("WeaponMeleeFactionDamageCorpus", 0.005, Unit::Multiplier),
            ("WeaponMeleeRangeIncMod", 0.02158, Unit::Flat),
            ("WeaponMeleeComboEfficiencyMod", 0.00816, Unit::Percent),
        ] {
            bases.insert(
                tag.into(),
                Base {
                    value,
                    unit,
                    reverse: false,
                },
            );
        }
        export.weapons.values_mut().next().unwrap().name = "Nami Skyla".into();
        let weapon = export.weapons.values().next().unwrap();
        let text =
            "Nami Skyla Test\nx1.44 Damage to Corpus\n+1.6 Range\n+63% Heavy Attack Efficiency";
        let (rows, _, complete) = project(
            text,
            true,
            Some(8),
            Some((weapon, RivenClass::Melee)),
            Some(&export),
            None,
        );
        assert!(complete);
        assert_eq!(
            rows.iter()
                .map(|row| (row.grade.as_deref(), row.quality, row.range.clone()))
                .collect::<Vec<_>>(),
            vec![
                (Some("A+"), Some(93), Some(("x1.36".into(), "x1.45".into()))),
                (Some("C-"), Some(11), Some(("+1.6".into(), "+1.9".into()))),
                (
                    Some("C+"),
                    Some(27),
                    Some(("+59.5%".into(), "+72.7%".into()))
                ),
            ]
        );
        let shape = Shape {
            disposition: formula::DEFAULT_DISPOSITION,
            rank: 8,
            buffs: 3,
            curses: 0,
        };
        for (stat, row) in cycle::parse_stats(text).iter().zip(&rows) {
            let (tag, base) = stat_base(&export, RivenClass::Melee, &stat.name).unwrap();
            let band = cycle::valid_roll_band(stat, tag, base, &shape).unwrap();
            assert_eq!(
                row.grade.as_deref(),
                Some(riven::Grade::from_roll(band.estimate(), false).label())
            );
            assert_eq!(row.quality, Some((band.estimate() * 100.0).round() as u8));
            assert!(row.range.is_some());
        }
        assert!(
            rows.iter()
                .all(|row| row.quality.is_some() && row.curse == Some(false)),
            "{rows:?}"
        );
        let invalid = text.replace("+1.6 Range", "+99.0 Range");
        let invalid = project(
            &invalid,
            true,
            Some(8),
            Some((weapon, RivenClass::Melee)),
            Some(&export),
            None,
        )
        .0;
        assert!(
            invalid[1].grade.is_none()
                && invalid[1].quality.is_none()
                && invalid[1].range.is_none()
        );
    }

    #[test]
    fn roll_quality_reverses_curse_strength() {
        let export = super::super::tests::export();
        let weapon = export.weapons.values().next().unwrap();
        let shape = Shape {
            disposition: formula::DEFAULT_DISPOSITION,
            rank: 8,
            buffs: 2,
            curses: 1,
        };
        let classes = &export.classes[&RivenClass::Melee];
        let make = |buff_roll: f32, curse_roll: f32| {
            let value = |tag: &str, roll, curse| {
                formula::display(tag, &classes[tag], roll, curse, &shape).value
            };
            format!(
                "Ether Daggers Test\n{:+.1}% Critical Damage\n{:+.1}% Melee Damage\n{:+.1}% Chance to Gain Combo Count",
                value("WeaponCritDamageMod", buff_roll, false),
                value("WeaponMeleeDamageMod", buff_roll, false),
                value("WeaponMeleeComboPointsOnHitMod", curse_roll, true)
            )
        };
        let (good, _, _) = project(
            &make(0.9, 0.1),
            true,
            Some(8),
            Some((weapon, RivenClass::Melee)),
            Some(&export),
            None,
        );
        let (poor, _, _) = project(
            &make(0.1, 0.9),
            true,
            Some(8),
            Some((weapon, RivenClass::Melee)),
            Some(&export),
            None,
        );
        assert!(
            good.iter().all(|s| s.quality.is_some_and(|q| q > 80)),
            "{good:?}"
        );
        assert!(
            poor.iter().all(|s| s.quality.is_some_and(|q| q < 20)),
            "{poor:?}"
        );
    }
}
