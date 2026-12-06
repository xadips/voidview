//! One riven, fully graded: displayed stats, per-stat grades and the sheet verdict.

use crate::export::RivenExport;
use crate::formula::{self, Base, DEFAULT_DISPOSITION, Displayed, MAX_RANK, Shape};
use crate::grade::Grade;
use crate::model::{Polarity, RivenClass, Unveiled};
use crate::sheet::Sheet;
use crate::verdict::{self, NegativeFit, PositiveFit, Verdict};

/// What grading reads: DE's base values and the sheet. Either may be missing; the roll grades and
/// the stats that need only the other still come out.
#[derive(Clone, Copy, Debug)]
pub struct Context<'a> {
    pub export: Option<&'a RivenExport>,
    pub sheet: Option<&'a Sheet>,
}

/// The weapon a riven is for, as far as the export names it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WeaponRef {
    pub unique_name: String,
    pub name: Option<String>,
    /// `productCategory`: `SentinelWeapons` marks a companion weapon.
    pub category: Option<String>,
}

/// How a stat fits the weapon, when the sheet has a row for it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fit {
    Wanted,
    DeadWeight,
    Harmless,
    Harmful,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GradedStat {
    pub tag: String,
    pub name: String,
    pub curse: bool,
    /// The roll, 0 (worst possible) to 1 (best possible), whether the stat is a buff or a curse.
    /// For a curse the stored roll is the size of the penalty; see [`Grade::from_roll`].
    pub roll: f32,
    pub grade: Grade,
    /// As the card shows it at the riven's current rank; `None` without base values for it.
    pub displayed: Option<Displayed>,
    /// As it will show at rank 8.
    pub at_max_rank: Option<Displayed>,
    /// Against the sheet; `None` when the sheet gave no verdict.
    pub fit: Option<Fit>,
}

/// Why a riven has no sheet verdict.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ungraded {
    /// The sheet is not loaded.
    NoSheet,
    /// The weapon is not in the export, so there is no name to look up.
    UnknownWeapon,
    /// The sheet has no row for the weapon.
    NotInSheet,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Assessment {
    Graded(Verdict),
    Ungraded(Ungraded),
}

impl Assessment {
    pub fn verdict(&self) -> Option<&Verdict> {
        match self {
            Self::Graded(verdict) => Some(verdict),
            Self::Ungraded(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Graded {
    pub class: RivenClass,
    pub weapon: WeaponRef,
    /// Verified naming fragments, without the weapon.
    pub title_affix: Option<String>,
    pub rank: Option<u8>,
    pub mastery_req: u8,
    pub rerolls: u32,
    pub polarity: Polarity,
    /// The multiplier the weapon's attenuation contributed.
    pub disposition: f32,
    /// Whether the multiplier came from the weapon export rather than the default.
    pub disposition_known: bool,
    /// Buffs first, then the curse.
    pub stats: Vec<GradedStat>,
    /// The mean of the stats' rolls (a curse counts as one minus its penalty), in `[0, 1]`.
    pub roll_average: f32,
    pub roll_grade: Grade,
    pub assessment: Assessment,
}

/// Grades one unveiled riven.
pub fn analyze(riven: &Unveiled, context: &Context<'_>) -> Graded {
    let known = context
        .export
        .and_then(|export| export.weapon(&riven.weapon));
    let weapon = WeaponRef {
        unique_name: riven.weapon.clone(),
        name: known.map(|weapon| weapon.name.clone()),
        category: known.map(|weapon| weapon.category.clone()),
    };
    let attenuation = known.and_then(|weapon| weapon.attenuation);
    let disposition = attenuation.unwrap_or(DEFAULT_DISPOSITION);
    let shape = Shape {
        disposition,
        rank: riven.rank.unwrap_or(0),
        buffs: riven.buffs.len(),
        curses: riven.curses.len(),
    };
    let at_max = Shape {
        rank: MAX_RANK,
        ..shape
    };

    let mut stats: Vec<GradedStat> = riven
        .buffs
        .iter()
        .map(|stat| (stat, false))
        .chain(riven.curses.iter().map(|stat| (stat, true)))
        .map(|(stat, curse)| {
            let roll = formula::unit(stat.value);
            let base: Option<&Base> = context
                .export
                .and_then(|export| export.base(riven.class, &stat.tag));
            let show = |shape: &Shape| {
                base.map(|base| formula::display(&stat.tag, base, roll, curse, shape))
            };
            GradedStat {
                tag: stat.tag.clone(),
                name: stat_name(&stat.tag, riven.class.is_melee()),
                curse,
                roll,
                grade: Grade::from_roll(roll, curse),
                displayed: riven.rank.and_then(|_| show(&shape)),
                at_max_rank: show(&at_max),
                fit: None,
            }
        })
        .collect();

    let roll_average = stats
        .iter()
        .map(|stat| {
            if stat.curse {
                1.0 - stat.roll
            } else {
                stat.roll
            }
        })
        .sum::<f32>()
        / stats.len().max(1) as f32;

    let assessment = assess(riven, &weapon, context, &mut stats);
    Graded {
        class: riven.class,
        title_affix: known.and_then(|_| title_affix(riven, context.export?)),
        weapon,
        rank: riven.rank,
        mastery_req: riven.mastery_req,
        rerolls: riven.rerolls,
        polarity: riven.polarity.clone(),
        disposition,
        disposition_known: attenuation.is_some(),
        stats,
        roll_average,
        roll_grade: Grade::from_roll(roll_average, false),
        assessment,
    }
}

/// The game orders title fragments by descending raw buff roll. Equal rolls lack verified
/// tie-breaking evidence. The scrubbed comparison fixture contains both two- and three-buff
/// examples whose printed row order differs from their titles.
fn title_affix(riven: &Unveiled, export: &RivenExport) -> Option<String> {
    if !(2..=3).contains(&riven.buffs.len())
        || riven.curses.len() > 1
        || riven.curses.iter().any(|stat| {
            splice_only(&stat.tag) || riven.buffs.iter().any(|buff| buff.tag == stat.tag)
        })
    {
        return None;
    }
    let mut buffs: Vec<_> = riven.buffs.iter().collect();
    if buffs
        .iter()
        .any(|stat| stat.value > 0x3fff_ffff || splice_only(&stat.tag))
    {
        return None;
    }
    buffs.sort_by_key(|stat| std::cmp::Reverse(stat.value));
    if buffs.windows(2).any(|pair| pair[0].value == pair[1].value)
        || buffs
            .iter()
            .enumerate()
            .any(|(i, stat)| buffs[i + 1..].iter().any(|other| other.tag == stat.tag))
    {
        return None;
    }
    let entries = export.affixes.get(&riven.class)?;
    let fragments: Vec<_> = buffs
        .iter()
        .map(|stat| entries.get(&stat.tag))
        .collect::<Option<_>>()?;
    if fragments.iter().any(|part| {
        part.prefix.is_empty()
            || part.suffix.is_empty()
            || !part.prefix.bytes().all(|c| c.is_ascii_lowercase())
            || !part.suffix.bytes().all(|c| c.is_ascii_lowercase())
    }) {
        return None;
    }
    let first = &fragments[0].prefix;
    let mut title = first[..1].to_ascii_uppercase() + &first[1..];
    if fragments.len() == 3 {
        title.push('-');
        title.push_str(&fragments[1].prefix);
    }
    title.push_str(&fragments.last()?.suffix);
    Some(title)
}

// Outcomes introduced by DE's 44.1 Riven Splicing update need separate title evidence.
fn splice_only(tag: &str) -> bool {
    matches!(
        tag,
        "WeaponWeakpointDamage"
            | "WeaponWeakpointCriticalChance"
            | "WeaponAmmoEfficiency"
            | "WeaponMagazineReloadHolstered"
            | "WeaponStatusDamage"
            | "WeaponMeleeHeavyAttackDamageMod"
            | "WeaponMeleeHeavyAttackChargeMod"
            | "WeaponMeleeParryAngleMod"
            | "WeaponMeleeSlamDamageMod"
            | "WeaponGasDamageMod"
            | "WeaponCorrosiveDamageMod"
            | "WeaponViralDamageMod"
            | "WeaponRadiationDamageMod"
            | "WeaponBlastDamageMod"
            | "WeaponMagneticDamageMod"
            | "WeaponFactionDamageOrokin"
            | "WeaponFactionDamageTechrot"
            | "WeaponFactionDamageScaldra"
    )
}

fn assess(
    riven: &Unveiled,
    weapon: &WeaponRef,
    context: &Context<'_>,
    stats: &mut [GradedStat],
) -> Assessment {
    let Some(sheet) = context.sheet else {
        return Assessment::Ungraded(Ungraded::NoSheet);
    };
    let Some(name) = &weapon.name else {
        return Assessment::Ungraded(Ungraded::UnknownWeapon);
    };
    let Some(entry) = sheet.lookup(name, riven.class, weapon.category.as_deref()) else {
        return Assessment::Ungraded(Ungraded::NotInSheet);
    };
    let buffs: Vec<&str> = riven.buffs.iter().map(|stat| stat.tag.as_str()).collect();
    let curse = riven.curses.first().map(|stat| stat.tag.as_str());
    let Some(verdict) = verdict::assess(entry, &buffs, curse) else {
        return Assessment::Ungraded(Ungraded::NotInSheet);
    };
    for (stat, fit) in stats.iter_mut().zip(&verdict.positives) {
        stat.fit = Some(match fit {
            PositiveFit::Wanted => Fit::Wanted,
            PositiveFit::DeadWeight => Fit::DeadWeight,
        });
    }
    if let Some(stat) = stats.iter_mut().find(|stat| stat.curse) {
        stat.fit = match verdict.negative {
            NegativeFit::Harmless => Some(Fit::Harmless),
            NegativeFit::Harmful => Some(Fit::Harmful),
            NegativeFit::None => None,
        };
    }
    Assessment::Graded(verdict)
}

pub(crate) const DAMAGE_STATS: &[(&str, &str)] = &[
    ("WeaponImpactDamageMod", "Impact"),
    ("WeaponArmorPiercingDamageMod", "Puncture"),
    ("WeaponSlashDamageMod", "Slash"),
    ("WeaponFreezeDamageMod", "Cold"),
    ("WeaponFireDamageMod", "Heat"),
    ("WeaponElectricityDamageMod", "Electricity"),
    ("WeaponToxinDamageMod", "Toxin"),
    ("WeaponCorrosiveDamageMod", "Corrosive"),
    ("WeaponViralDamageMod", "Viral"),
    ("WeaponRadiationDamageMod", "Radiation"),
    ("WeaponGasDamageMod", "Gas"),
    ("WeaponBlastDamageMod", "Blast"),
    ("WeaponMagneticDamageMod", "Magnetic"),
];

pub fn stat_name(tag: &str, melee: bool) -> String {
    if let Some((_, name)) = DAMAGE_STATS.iter().find(|(known, _)| *known == tag) {
        return (*name).to_owned();
    }
    let known = match tag {
        "WeaponCritChanceMod" => "Critical Chance",
        "WeaponCritDamageMod" => "Critical Damage",
        "WeaponDamageAmountMod" => "Damage",
        "WeaponMeleeDamageMod" => "Melee Damage",
        "WeaponFireIterationsMod" => "Multishot",
        "WeaponFireRateMod" if melee => "Attack Speed",
        "WeaponFireRateMod" => "Fire Rate",
        "WeaponReloadSpeedMod" => "Reload Speed",
        "WeaponStunChanceMod" => "Status Chance",
        "WeaponProcTimeMod" => "Status Duration",
        "WeaponStatusDamage" => "Status Damage",
        "WeaponPunctureDepthMod" => "Punch Through",
        "WeaponClipMaxMod" => "Magazine Capacity",
        "WeaponAmmoMaxMod" => "Ammo Maximum",
        "WeaponAmmoEfficiency" => "Ammo Efficiency",
        "WeaponRecoilReductionMod" => "Weapon Recoil",
        "WeaponZoomFovMod" => "Zoom",
        "WeaponProjectileSpeedMod" => "Projectile Speed",
        "WeaponMagazineReloadHolstered" => "Holstered Reload",
        "WeaponWeakpointDamage" => "Weak Point Damage",
        "WeaponWeakpointCriticalChance" => "Weak Point Critical Chance",
        "WeaponFactionDamageGrineer" | "WeaponMeleeFactionDamageGrineer" => "Damage to Grineer",
        "WeaponFactionDamageCorpus" | "WeaponMeleeFactionDamageCorpus" => "Damage to Corpus",
        "WeaponFactionDamageInfested" | "WeaponMeleeFactionDamageInfested" => "Damage to Infested",
        "WeaponFactionDamageOrokin" => "Damage to Orokin",
        "WeaponFactionDamageScaldra" => "Damage to Scaldra",
        "WeaponFactionDamageTechrot" => "Damage to Techrot",
        "WeaponMeleeRangeIncMod" => "Range",
        "ComboDurationMod" => "Combo Duration",
        "SlideAttackCritChanceMod" => "Critical Chance on Slide Attack",
        "WeaponMeleeFinisherDamageMod" => "Finisher Damage",
        "WeaponMeleeComboEfficiencyMod" => "Heavy Attack Efficiency",
        "WeaponMeleeComboInitialBonusMod" => "Initial Combo",
        "WeaponMeleeComboPointsOnHitMod" => "Chance to Gain Combo Count",
        "WeaponMeleeComboBonusOnHitMod" => "Additional Combo Count Chance",
        "WeaponMeleeHeavyAttackDamageMod" => "Heavy Attack Damage",
        "WeaponMeleeHeavyAttackChargeMod" => "Heavy Attack Wind Up",
        "WeaponMeleeParryAngleMod" => "Parry Angle",
        "WeaponMeleeSlamDamageMod" => "Slam Attack Damage",
        _ => return spaced(tag),
    };
    known.to_owned()
}

/// A tag nobody has named yet, split at its capitals so it still reads.
fn spaced(tag: &str) -> String {
    let trimmed = tag.strip_suffix("Mod").unwrap_or(tag);
    let mut text = String::with_capacity(trimmed.len() + 4);
    for (i, c) in trimmed.chars().enumerate() {
        if i > 0 && c.is_uppercase() {
            text.push(' ');
        }
        text.push(c);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::RawStat;

    #[test]
    fn unnamed_tags_still_read() {
        assert_eq!(stat_name("WeaponNewThingMod", false), "Weapon New Thing");
        assert_eq!(stat_name("WeaponFireRateMod", true), "Attack Speed");
        assert_eq!(stat_name("WeaponFireRateMod", false), "Fire Rate");
    }

    #[test]
    fn grading_without_any_data_still_grades_the_rolls() {
        let riven = Unveiled {
            class: RivenClass::Rifle,
            weapon: "/Lotus/Weapons/Gone".into(),
            rank: Some(8),
            mastery_req: 10,
            rerolls: 3,
            polarity: Polarity::Madurai,
            buffs: vec![
                RawStat {
                    tag: "WeaponCritChanceMod".into(),
                    value: 1_073_741_823,
                },
                RawStat {
                    tag: "WeaponFireRateMod".into(),
                    value: 0,
                },
            ],
            curses: vec![RawStat {
                tag: "WeaponZoomFovMod".into(),
                value: 0,
            }],
        };
        let graded = analyze(
            &riven,
            &Context {
                export: None,
                sheet: None,
            },
        );
        assert_eq!(graded.disposition, DEFAULT_DISPOSITION);
        assert_eq!(graded.weapon.name, None);
        let grades: Vec<Grade> = graded.stats.iter().map(|s| s.grade).collect();
        assert_eq!(
            grades,
            [Grade::S, Grade::F, Grade::S],
            "a zero-size curse is the best curse"
        );
        assert!(
            graded
                .stats
                .iter()
                .all(|s| s.displayed.is_none() && s.fit.is_none())
        );
        assert!((graded.roll_average - 2.0 / 3.0).abs() < 1e-6);
        assert_eq!(graded.roll_grade, Grade::from_roll(2.0 / 3.0, false));
        assert_eq!(graded.assessment, Assessment::Ungraded(Ungraded::NoSheet));
    }
}
