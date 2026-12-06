//! `voidview-cli rivens` and the numbers behind `check riven-compat`.
//!
//! The command prints the owned rivens, graded, on the user's own terminal: weapon names may
//! appear there, fingerprints, riven keys and inventory ids never do. The check's summary holds
//! counts only, so its result file can be pasted anywhere.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use backends::Monitor;
use platform::paths::Paths;
use runtime::AccessMode;
use runtime::collection::CollectionIntent;
use runtime::rivens::data::{
    Assessment, Displayed, Fit, Graded, GradedStat, RivenClass, Ungraded, Unit,
};
use runtime::rivens::{DataStatus, OwnedRiven, RivensSlice, UnreadableRiven, VeiledCount};
#[cfg(feature = "live-checks")]
use serde::Serialize;

use crate::commands::{run_intent, with_session};
use crate::render;
use crate::session::{Session, ignore};

const INVENTORY_TIMEOUT: Duration = Duration::from_secs(180);
/// How long the export and the sheet may take after the inventory read, when the caches were stale.
const DATA_TIMEOUT: Duration = Duration::from_secs(90);

/// Whether one data source has said what it has: a copy is held or the last attempt failed, and
/// nothing is still loading.
fn source_settled(status: &DataStatus) -> bool {
    !status.loading && (status.fetched_unix.is_some() || status.error.is_some())
}

/// Whether the slice holds the inventory and both data sources have answered (with data or with
/// their errors).
pub fn settled(slice: &RivensSlice) -> bool {
    slice.inventory && source_settled(&slice.export) && source_settled(&slice.sheet)
}

/// Why the Full-mode commands refuse to start in another mode.
pub fn full_mode_message(command: &str) -> String {
    format!(
        "`{command}` needs Full access mode (it reads the inventory from the game); set it with: voidview-cli mode full"
    )
}

/// Reads the inventory, then waits for the rivens slice to hold it and for both data sources to
/// answer. The slice is returned even when `wait` ran out first (the second value says so).
pub fn read(
    session: &mut Session,
    command: &str,
    timeout: Option<Duration>,
) -> Result<(Arc<RivensSlice>, bool), String> {
    if session.slices().setup.mode != AccessMode::Full {
        return Err(full_mode_message(command));
    }
    println!("reading the inventory from the running game");
    run_intent(
        session,
        CollectionIntent::RefreshInventory,
        timeout.unwrap_or(INVENTORY_TIMEOUT),
    )
    .map_err(|error| {
        let stages = session.slices().health.acquisition_stages.clone();
        let mut text = error;
        for stage in &stages {
            text.push_str(&format!(
                "\n  {}: {} - {}",
                stage.stage,
                render::state_name(stage.state),
                stage.message
            ));
        }
        text
    })?;
    let deadline = Instant::now() + timeout.unwrap_or(DATA_TIMEOUT);
    loop {
        let slice = session.slices().rivens;
        if settled(&slice) {
            return Ok((slice, true));
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Ok((slice, false));
        };
        session.pump(remaining.min(Duration::from_millis(250)), &mut ignore);
    }
}

/// `voidview-cli rivens`.
pub fn run(paths: &Paths, offline: bool, timeout: Option<Duration>) -> Result<(), String> {
    with_session(paths, offline, Monitor::Idle, |session| {
        let (slice, settled) = read(session, "rivens", timeout)?;
        for line in lines(&slice, ::platform::unix_now().unwrap_or(0)) {
            println!("{line}");
        }
        if !settled {
            eprintln!(
                "voidview-cli: the riven data had not finished loading; this is what was ready"
            );
        }
        Ok(())
    })
}

fn state_text(status: &DataStatus, now: u64) -> String {
    let held = status
        .fetched_unix
        .map(|fetched| format!("fetched {} ago", render::age(now, fetched)));
    match (&status.error, status.loading, held) {
        (_, true, _) => "loading".to_owned(),
        (Some(error), false, Some(held)) => {
            format!("last refresh failed ({error}); using the copy {held}")
        }
        (Some(error), false, None) => format!("not loaded ({error})"),
        (None, false, Some(held)) => format!("ready, {} entries, {held}", status.entries),
        (None, false, None) => "not loaded".to_owned(),
    }
}

/// The two data sources' status lines.
pub fn data_lines(slice: &RivensSlice, now: u64) -> [String; 2] {
    [
        format!(
            "riven base values (DE's Public Export): {}",
            state_text(&slice.export, now)
        ),
        format!(
            "good-roll sheet (44bananas): {}",
            state_text(&slice.sheet, now)
        ),
    ]
}

fn class_name(class: Option<RivenClass>) -> &'static str {
    class.map_or("companion", RivenClass::label)
}

fn veiled_text(veiled: &[VeiledCount]) -> String {
    veiled
        .iter()
        .map(|stack| format!("{} {}", class_name(stack.class), stack.count))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `unreadable` grouped by why, as `2 x a stat has no tag or no roll`.
fn unreadable_text(unreadable: &[UnreadableRiven]) -> String {
    let mut reasons: BTreeMap<String, usize> = BTreeMap::new();
    for riven in unreadable {
        *reasons.entry(riven.error.to_string()).or_default() += 1;
    }
    reasons
        .into_iter()
        .map(|(reason, count)| format!("{count} x {reason}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// A stat as the card writes it: `+163.3%`, `+3.9`, `+48`, `x1.89`.
pub fn displayed_text(shown: &Displayed) -> String {
    match shown.unit {
        Unit::Percent => format!("{:+.1}%", shown.value),
        Unit::Flat => format!("{:+.1}", shown.value),
        Unit::Count => format!("{:+.0}", shown.value),
        Unit::Multiplier => format!("x{:.2}", shown.value),
    }
}

const fn fit_text(fit: Fit) -> &'static str {
    match fit {
        Fit::Wanted => "wanted",
        Fit::DeadWeight => "dead weight",
        Fit::Harmless => "harmless",
        Fit::Harmful => "harmful",
    }
}

fn stat_line(stat: &GradedStat) -> String {
    let shown = stat
        .displayed
        .as_ref()
        .map_or_else(|| "?".to_owned(), displayed_text);
    let mut line = format!(
        "  {shown} {}{}  roll {:.0}% grade {}",
        stat.name,
        if stat.curse { " (curse)" } else { "" },
        stat.roll * 100.0,
        stat.grade
    );
    if let Some(fit) = stat.fit {
        line.push_str(&format!(" [{}]", fit_text(fit)));
    }
    line
}

fn verdict_text(graded: &Graded) -> String {
    match &graded.assessment {
        Assessment::Graded(verdict) => {
            let mut text = format!(
                "sheet {} (build {} of {}, {} of {} slots filled)",
                verdict.rating.label(),
                verdict.build + 1,
                verdict.builds,
                verdict.matched,
                verdict.required
            );
            if !verdict.missing.is_empty() {
                text.push_str(&format!(", missing {}", verdict.missing.join(" ")));
            }
            text
        }
        Assessment::Ungraded(Ungraded::NoSheet) => "sheet not loaded".to_owned(),
        Assessment::Ungraded(Ungraded::UnknownWeapon) => {
            "sheet: weapon not in the export".to_owned()
        }
        Assessment::Ungraded(Ungraded::NotInSheet) => "sheet: no row for this weapon".to_owned(),
    }
}

fn riven_lines(owned: &OwnedRiven) -> Vec<String> {
    let graded = &owned.riven;
    let mut lines = vec![format!(
        "{} ({}) rank {}, {} rerolls, {}: roll {} ({:.0}%), {}",
        owned.weapon_label(),
        graded.class.label(),
        graded
            .rank
            .map_or_else(|| "unavailable".to_owned(), |rank| rank.to_string()),
        graded.rerolls,
        graded.polarity.label(),
        graded.roll_grade,
        graded.roll_average * 100.0,
        verdict_text(graded)
    )];
    lines.extend(graded.stats.iter().map(stat_line));
    lines
}

/// Everything `voidview-cli rivens` prints.
pub fn lines(slice: &RivensSlice, now: u64) -> Vec<String> {
    let mut lines: Vec<String> = data_lines(slice, now).into();
    let veiled: u32 = slice.veiled.iter().map(|stack| stack.count).sum();
    lines.push(format!(
        "rivens: {} graded, {} revealed (challenge running), {veiled} veiled, {} unreadable",
        slice.total,
        slice.revealed.len(),
        slice.unreadable.len()
    ));
    if !slice.veiled.is_empty() {
        lines.push(format!("veiled by class: {}", veiled_text(&slice.veiled)));
    }
    if !slice.unreadable.is_empty() {
        lines.push(format!(
            "unreadable: {}",
            unreadable_text(&slice.unreadable)
        ));
    }
    if slice.matching != slice.total {
        lines.push(format!(
            "{} of {} shown by the query",
            slice.matching, slice.total
        ));
    }
    for owned in slice.rows.iter() {
        lines.extend(riven_lines(owned));
    }
    lines
}

// ---------------------------------------------------------------------------------------------
// check riven-compat

/// What the check found. Never names a weapon, a path, a fingerprint or a key.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
#[cfg(feature = "live-checks")]
pub enum Compat {
    /// Every checked kitgun and zaw riven resolves to a weapon in the export.
    Ok,
    /// A kitgun or zaw riven does not resolve, or the check could not run.
    Failed,
    /// Nothing to judge: no readable unveiled kitgun or zaw riven was checked.
    Inconclusive,
}

/// Rivens of one class: those whose weapon the export names, those it does not, and those that
/// could not be read at all (counted by the class their item type names).
#[cfg(feature = "live-checks")]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub struct ClassCounts {
    pub total: usize,
    pub resolved: usize,
    pub unresolved: usize,
    pub unreadable: usize,
}

#[cfg(feature = "live-checks")]
#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct CompatReport {
    pub check: &'static str,
    pub schema: u32,
    pub unix: u64,
    pub outcome: Compat,
    /// A fixed word naming why it is not ok.
    pub reason: Option<&'static str>,
    pub export_entries: usize,
    pub sheet_entries: usize,
    /// By lowercase class name, every class.
    pub classes: BTreeMap<&'static str, ClassCounts>,
}

#[cfg(feature = "live-checks")]
fn class_key(class: RivenClass) -> &'static str {
    match class {
        RivenClass::Rifle => "rifle",
        RivenClass::Shotgun => "shotgun",
        RivenClass::Pistol => "pistol",
        RivenClass::Melee => "melee",
        RivenClass::Kitgun => "kitgun",
        RivenClass::Zaw => "zaw",
        RivenClass::Archgun => "archgun",
    }
}

/// Counts the owned rivens by class and judges the kitgun and zaw ones.
///
/// A riven resolves when the export names its weapon (`Graded::weapon.name`): for a kitgun the
/// chamber, for a zaw the strike. Revealed rivens have no weapon yet and are not counted. An
/// unreadable riven is counted under its class when the item type names one, and does not change
/// the verdict.
#[cfg(feature = "live-checks")]
pub fn compat_report(slice: &RivensSlice, unix: u64) -> CompatReport {
    let mut classes: BTreeMap<&'static str, ClassCounts> = RivenClass::ALL
        .into_iter()
        .map(|class| (class_key(class), ClassCounts::default()))
        .collect();
    for owned in slice.rows.iter() {
        let counts = classes.entry(class_key(owned.riven.class)).or_default();
        counts.total += 1;
        if owned.riven.weapon.name.is_some() {
            counts.resolved += 1;
        } else {
            counts.unresolved += 1;
        }
    }
    for riven in slice.unreadable.iter() {
        if let Some(class) = riven.class {
            let counts = classes.entry(class_key(class)).or_default();
            counts.total += 1;
            counts.unreadable += 1;
        }
    }
    let modular = |key| classes.get(key).copied().unwrap_or_default();
    let (kitgun, zaw) = (modular("kitgun"), modular("zaw"));
    let (outcome, reason) = if !slice.inventory {
        (Compat::Failed, Some("no_inventory"))
    } else if slice.export.entries == 0 {
        (Compat::Failed, Some("no_export"))
    } else if kitgun.unresolved + zaw.unresolved > 0 {
        (Compat::Failed, Some("unresolved"))
    } else if kitgun.resolved + zaw.resolved == 0 {
        (Compat::Inconclusive, Some("none_owned"))
    } else {
        (Compat::Ok, None)
    };
    CompatReport {
        check: "riven-compat",
        schema: crate::check::SCHEMA,
        unix,
        outcome,
        reason,
        export_entries: slice.export.entries,
        sheet_entries: slice.sheet.entries,
        classes,
    }
}

/// The report as the terminal shows it (counts only, like the file).
#[cfg(feature = "live-checks")]
pub fn compat_lines(report: &CompatReport, revealed: usize) -> Vec<String> {
    let mut lines = vec![format!(
        "export: {} weapons, sheet: {} rows",
        report.export_entries, report.sheet_entries
    )];
    for (class, counts) in &report.classes {
        let status = if counts.resolved + counts.unresolved == 0 {
            " · untested"
        } else {
            ""
        };
        lines.push(format!(
            "  {class}: {} total, {} resolved, {} unresolved, {} unreadable{status}",
            counts.total, counts.resolved, counts.unresolved, counts.unreadable
        ));
    }
    if revealed > 0 {
        lines.push(format!(
            "{revealed} revealed rivens (challenge running) have no weapon yet and are not counted"
        ));
    }
    lines.push(match (report.outcome, report.reason) {
        (Compat::Ok, _) => {
            "ok: every checked kitgun or zaw riven resolves to a weapon in the export".to_owned()
        }
        (Compat::Inconclusive, _) => {
            "inconclusive: no readable unveiled kitgun or zaw riven was checked".to_owned()
        }
        (Compat::Failed, Some("no_inventory")) => {
            "failed: the inventory was not read into the rivens slice".to_owned()
        }
        (Compat::Failed, Some("no_export")) => {
            "failed: DE's export is not loaded, so nothing could resolve".to_owned()
        }
        (Compat::Failed, _) => {
            "failed: a kitgun or zaw riven's weapon is not in the export".to_owned()
        }
    });
    lines
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use runtime::rivens::data::{
        Base, Context, ParseError, Polarity, RawStat, RivenExport, RivenKey, Unveiled, Weapon,
        analyze,
    };

    use super::*;

    const CHAMBER: &str = "/Lotus/Weapons/SolarisUnited/Secondary/SUModularSecondarySet1/Barrel/SUModularSecondaryBarrelAPart";
    const STRIKE: &str = "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipOne";
    const RIFLE: &str = "/Lotus/Weapons/Tenno/Rifle/Rifle";
    const NO_SUCH: &str = "/Lotus/Weapons/Secret/NoSuchChamber";

    fn export() -> RivenExport {
        let mut classes = BTreeMap::new();
        for class in RivenClass::ALL {
            let mut bases = BTreeMap::new();
            bases.insert(
                "WeaponCritChanceMod".to_owned(),
                Base {
                    value: 1.5,
                    unit: Unit::Percent,
                    reverse: false,
                },
            );
            bases.insert(
                "WeaponZoomFovMod".to_owned(),
                Base {
                    value: 0.5,
                    unit: Unit::Percent,
                    reverse: false,
                },
            );
            classes.insert(class, bases);
        }
        let weapon = |name: &str| Weapon {
            name: name.to_owned(),
            attenuation: Some(1.0),
            category: "Pistols".to_owned(),
        };
        RivenExport {
            affixes: BTreeMap::new(),
            classes,
            weapons: BTreeMap::from([
                (CHAMBER.to_owned(), weapon("Catchmoon")),
                (STRIKE.to_owned(), weapon("Balla")),
                (RIFLE.to_owned(), weapon("Braton")),
            ]),
        }
    }

    fn unveiled(class: RivenClass, weapon: &str) -> Unveiled {
        Unveiled {
            class,
            weapon: weapon.to_owned(),
            rank: Some(8),
            mastery_req: 12,
            rerolls: 3,
            polarity: Polarity::Madurai,
            buffs: vec![RawStat {
                tag: "WeaponCritChanceMod".to_owned(),
                value: 0x3FFF_FFFF,
            }],
            curses: vec![RawStat {
                tag: "WeaponZoomFovMod".to_owned(),
                value: 0x1FFF_FFFF,
            }],
        }
    }

    fn owned(class: RivenClass, weapon: &str, occurrence: u32) -> OwnedRiven {
        let export = export();
        let context = Context {
            export: Some(&export),
            sheet: None,
        };
        OwnedRiven {
            key: RivenKey::new("item", weapon, occurrence),
            riven: analyze(&unveiled(class, weapon), &context),
        }
    }

    fn slice(rows: Vec<OwnedRiven>, unreadable: Vec<UnreadableRiven>) -> RivensSlice {
        let status = |entries| DataStatus {
            fetched_unix: Some(1_000),
            loading: false,
            error: None,
            entries,
            ..DataStatus::default()
        };
        RivensSlice {
            total: rows.len(),
            matching: rows.len(),
            rows: rows.into(),
            unreadable: unreadable.into(),
            inventory: true,
            export: status(3),
            sheet: DataStatus {
                error: Some("this run is offline".to_owned()),
                fetched_unix: None,
                ..status(0)
            },
            ..RivensSlice::default()
        }
    }

    fn unreadable(class: Option<RivenClass>) -> UnreadableRiven {
        UnreadableRiven {
            key: RivenKey::new("item", "bad", 0),
            class,
            error: ParseError::BadStat,
        }
    }

    #[test]
    fn the_data_is_settled_when_the_inventory_is_held_and_both_sources_answered() {
        let mut slice = slice(vec![], vec![]);
        assert!(settled(&slice));
        slice.sheet.error = None;
        assert!(
            !settled(&slice),
            "a source with nothing and no error has not answered"
        );
        slice.sheet.fetched_unix = Some(5);
        assert!(settled(&slice));
        slice.export.loading = true;
        assert!(!settled(&slice));
        slice.export.loading = false;
        slice.inventory = false;
        assert!(!settled(&slice));
    }

    #[test]
    fn the_listing_shows_weapons_grades_and_counts_but_no_keys_or_paths() {
        let mut slice = slice(
            vec![
                owned(RivenClass::Kitgun, CHAMBER, 0),
                owned(RivenClass::Rifle, RIFLE, 0),
                owned(RivenClass::Zaw, NO_SUCH, 0),
            ],
            vec![unreadable(Some(RivenClass::Melee)), unreadable(None)],
        );
        slice.veiled = vec![
            VeiledCount {
                class: Some(RivenClass::Rifle),
                count: 2,
            },
            VeiledCount {
                class: None,
                count: 1,
            },
        ]
        .into();
        let text = lines(&slice, 4_600).join("\n");

        assert!(
            text.contains(
                "riven base values (DE's Public Export): ready, 3 entries, fetched 1h 00m ago"
            ),
            "{text}"
        );
        assert!(
            text.contains("good-roll sheet (44bananas): not loaded (this run is offline)"),
            "{text}"
        );
        assert!(
            text.contains(
                "rivens: 3 graded, 0 revealed (challenge running), 3 veiled, 2 unreadable"
            ),
            "{text}"
        );
        assert!(
            text.contains("veiled by class: Rifle 2, companion 1"),
            "{text}"
        );
        assert!(
            text.contains("unreadable: 2 x a stat has no tag or no roll"),
            "{text}"
        );
        assert!(
            text.contains("Catchmoon (Kitgun) rank 8, 3 rerolls, Madurai: roll "),
            "{text}"
        );
        assert!(text.contains("sheet not loaded"), "{text}");
        // The unresolved zaw falls back to the last path segment, as the page does.
        assert!(text.contains("NoSuchChamber (Zaw)"), "{text}");
        assert!(
            text.contains("Critical Chance  roll 100% grade S"),
            "{text}"
        );
        assert!(text.contains(" (curse)  roll 50% grade B"), "{text}");
        for banned in ["/Lotus", "SUModular", "item", "RivenKey"] {
            assert!(!text.contains(banned), "{banned} leaked: {text}");
        }
    }

    #[test]
    fn stats_are_written_as_the_card_writes_them() {
        let shown = |value, unit| displayed_text(&Displayed { value, unit });
        assert_eq!(shown(163.34, Unit::Percent), "+163.3%");
        assert_eq!(shown(-14.2, Unit::Percent), "-14.2%");
        assert_eq!(shown(3.9, Unit::Flat), "+3.9");
        assert_eq!(shown(48.0, Unit::Count), "+48");
        assert_eq!(shown(1.894, Unit::Multiplier), "x1.89");
    }

    #[test]
    fn an_empty_inventory_still_prints_the_status_and_zero_counts() {
        let slice = slice(vec![], vec![]);
        let text = lines(&slice, 2_000).join("\n");
        assert!(
            text.contains(
                "rivens: 0 graded, 0 revealed (challenge running), 0 veiled, 0 unreadable"
            ),
            "{text}"
        );
        assert!(!text.contains("veiled by class"), "{text}");
        assert!(!text.contains("unreadable:"), "{text}");
    }

    #[test]
    fn a_failed_refresh_with_a_held_copy_says_it_is_using_the_copy() {
        let mut slice = slice(vec![], vec![]);
        slice.export.error = Some("no route".to_owned());
        let text = lines(&slice, 1_060).join("\n");
        assert!(
            text.contains("last refresh failed (no route); using the copy fetched 1m 00s ago"),
            "{text}"
        );
    }

    #[test]
    fn the_modes_other_than_full_are_refused_with_the_fix() {
        let message = full_mode_message("rivens");
        assert!(message.contains("needs Full access mode"));
        assert!(message.contains("voidview-cli mode full"));
    }

    #[cfg(feature = "live-checks")]
    #[test]
    fn compat_is_ok_when_every_kitgun_and_zaw_resolves() {
        let slice = slice(
            vec![
                owned(RivenClass::Kitgun, CHAMBER, 0),
                owned(RivenClass::Kitgun, CHAMBER, 1),
                owned(RivenClass::Zaw, STRIKE, 0),
                owned(RivenClass::Rifle, NO_SUCH, 0),
            ],
            vec![unreadable(Some(RivenClass::Kitgun)), unreadable(None)],
        );
        let report = compat_report(&slice, 77);

        assert_eq!(report.outcome, Compat::Ok);
        assert_eq!(report.reason, None);
        assert_eq!((report.export_entries, report.sheet_entries), (3, 0));
        assert_eq!(
            report.classes["kitgun"],
            ClassCounts {
                total: 3,
                resolved: 2,
                unresolved: 0,
                unreadable: 1
            }
        );
        assert_eq!(report.classes["zaw"].resolved, 1);
        // Context: a rifle that does not resolve is counted but does not fail the check.
        assert_eq!(report.classes["rifle"].unresolved, 1);
        assert_eq!(report.classes.len(), RivenClass::ALL.len());
    }

    #[cfg(feature = "live-checks")]
    #[test]
    fn compat_fails_on_an_unresolved_kitgun_or_zaw() {
        let report = compat_report(
            &slice(
                vec![
                    owned(RivenClass::Kitgun, CHAMBER, 0),
                    owned(RivenClass::Zaw, NO_SUCH, 0),
                ],
                vec![],
            ),
            1,
        );
        assert_eq!(report.outcome, Compat::Failed);
        assert_eq!(report.reason, Some("unresolved"));
        assert_eq!(report.classes["zaw"].unresolved, 1);
        let lines = compat_lines(&report, 0).join("\n");
        assert!(lines.contains("zaw: 1 total, 0 resolved, 1 unresolved, 0 unreadable\n"));
        assert!(lines.contains("failed: a kitgun or zaw riven's weapon is not in the export"));
    }

    #[cfg(feature = "live-checks")]
    #[test]
    fn compat_marks_absent_and_unreadable_only_classes_untested() {
        let report = compat_report(
            &slice(
                vec![owned(RivenClass::Zaw, STRIKE, 0)],
                vec![unreadable(Some(RivenClass::Kitgun))],
            ),
            1,
        );
        assert_eq!(report.outcome, Compat::Ok);
        assert_eq!(report.reason, None);
        let lines = compat_lines(&report, 0).join("\n");
        assert!(
            lines.contains("kitgun: 1 total, 0 resolved, 0 unresolved, 1 unreadable · untested")
        );
        assert!(
            lines.contains("rifle: 0 total, 0 resolved, 0 unresolved, 0 unreadable · untested")
        );
        assert!(lines.contains("zaw: 1 total, 1 resolved, 0 unresolved, 0 unreadable\n"));
        assert!(lines.contains("ok: every checked kitgun or zaw riven resolves"));
    }

    #[cfg(feature = "live-checks")]
    #[test]
    fn compat_is_inconclusive_with_no_kitgun_or_zaw() {
        let report = compat_report(&slice(vec![owned(RivenClass::Rifle, RIFLE, 0)], vec![]), 1);
        assert_eq!(report.outcome, Compat::Inconclusive);
        assert_eq!(report.reason, Some("none_owned"));
        let lines = compat_lines(&report, 0).join("\n");
        assert!(
            lines.contains("inconclusive: no readable unveiled kitgun or zaw riven was checked"),
            "{lines}"
        );
        // Unreadable ones alone are not evidence either way.
        let report = compat_report(&slice(vec![], vec![unreadable(Some(RivenClass::Zaw))]), 1);
        assert_eq!(report.outcome, Compat::Inconclusive);
        let lines = compat_lines(&report, 0).join("\n");
        assert!(lines.contains("zaw: 1 total, 0 resolved, 0 unresolved, 1 unreadable · untested"));
    }

    #[cfg(feature = "live-checks")]
    #[test]
    fn compat_cannot_run_without_the_inventory_or_the_export() {
        let mut held = slice(vec![owned(RivenClass::Kitgun, CHAMBER, 0)], vec![]);
        held.inventory = false;
        let report = compat_report(&held, 1);
        assert_eq!(
            (report.outcome, report.reason),
            (Compat::Failed, Some("no_inventory"))
        );

        let mut held = slice(vec![owned(RivenClass::Kitgun, CHAMBER, 0)], vec![]);
        held.export.entries = 0;
        let report = compat_report(&held, 1);
        assert_eq!(
            (report.outcome, report.reason),
            (Compat::Failed, Some("no_export"))
        );
    }

    #[cfg(feature = "live-checks")]
    #[test]
    fn the_result_json_has_counts_only_and_leaks_no_name_path_or_key() {
        let rows = vec![
            owned(RivenClass::Kitgun, CHAMBER, 0),
            owned(RivenClass::Zaw, STRIKE, 0),
            owned(RivenClass::Zaw, NO_SUCH, 0),
            owned(RivenClass::Rifle, RIFLE, 0),
        ];
        let keys: Vec<String> = rows.iter().map(|row| row.key.to_string()).collect();
        let report = compat_report(
            &slice(rows, vec![unreadable(Some(RivenClass::Kitgun))]),
            1_700_000_000,
        );
        let json = serde_json::to_string_pretty(&report).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();

        // The shape: exactly these fields, and per class exactly these counters.
        let mut fields: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                "check",
                "classes",
                "export_entries",
                "outcome",
                "reason",
                "schema",
                "sheet_entries",
                "unix"
            ]
        );
        assert_eq!(value["check"], "riven-compat");
        assert_eq!(value["outcome"], "failed");
        assert_eq!(value["reason"], "unresolved");
        assert_eq!(value["unix"], 1_700_000_000_u64);
        assert_eq!(value["export_entries"], 3);
        let kitgun = value["classes"]["kitgun"].as_object().unwrap();
        let mut counters: Vec<&str> = kitgun.keys().map(String::as_str).collect();
        counters.sort_unstable();
        assert_eq!(counters, ["resolved", "total", "unreadable", "unresolved"]);
        assert_eq!(value["classes"]["zaw"]["unresolved"], 1);

        // Nothing identifying: no weapon name, no unique name or path, no riven key.
        for banned in [
            "Catchmoon",
            "Balla",
            "Braton",
            "Lotus",
            "Weapons",
            "Chamber",
            "SUModular",
            "TipOne",
            "NoSuch",
            "/",
        ] {
            assert!(!json.contains(banned), "{banned} leaked: {json}");
        }
        for key in keys {
            assert!(!json.contains(&key), "a riven key leaked: {json}");
        }
        let terminal = compat_lines(&report, 2).join("\n");
        for banned in ["Catchmoon", "Balla", "Lotus", "NoSuch"] {
            assert!(!terminal.contains(banned), "{banned} leaked: {terminal}");
        }
        assert!(terminal.contains("2 revealed rivens"), "{terminal}");
    }
}
