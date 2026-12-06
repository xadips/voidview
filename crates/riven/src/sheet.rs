//! The community's good-roll sheet (44bananas) as data.
//!
//! One CSV tab per weapon family. A row is `WEAPON, POSITIVE STATS:, ..., NEGATIVE STATS:, ...,
//! Notes:` with the columns found by header text, since their positions differ per tab. A
//! positive cell lists alternative builds separated by `or`; inside one build, whitespace
//! separates required slots and `/` separates the stats that can fill a slot. The negative cell
//! lists the curses that are *harmless* on that weapon, not the harmful ones. Notes are kept
//! verbatim.
//!
//! The sheet has no licence, so nothing of it is vendored: the runtime fetches the tabs and caches
//! them on disk, and tests use invented rows in the same format.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::model::RivenClass;

pub const SHEET_ID: &str = "1zbaeJBuBn44cbVKzJins_E3hTDpnmvOk8heYN-G8yy8";

/// The cap on rows read from one tab; the real tabs have a few hundred.
const MAX_ROWS: usize = 5_000;
const MAX_CELL: usize = 4_096;

/// The five tabs that hold weapons. Primary covers shotguns and secondary covers kitguns; the
/// "other" tab holds companion weapons.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub enum SheetTab {
    Primary,
    Secondary,
    Melee,
    Archgun,
    Companion,
}

impl SheetTab {
    pub const ALL: [Self; 5] = [
        Self::Primary,
        Self::Secondary,
        Self::Melee,
        Self::Archgun,
        Self::Companion,
    ];

    pub const fn gid(self) -> u64 {
        match self {
            Self::Primary => 0,
            Self::Secondary => 1_505_239_276,
            Self::Melee => 1_413_904_270,
            Self::Archgun => 289_737_427,
            Self::Companion => 965_095_749,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Primary => "Primary",
            Self::Secondary => "Secondary",
            Self::Melee => "Melee",
            Self::Archgun => "Archgun",
            Self::Companion => "Companion",
        }
    }

    /// The tab a riven class is listed on.
    pub const fn of_class(class: RivenClass) -> Self {
        match class {
            RivenClass::Rifle | RivenClass::Shotgun => Self::Primary,
            RivenClass::Pistol | RivenClass::Kitgun => Self::Secondary,
            RivenClass::Melee | RivenClass::Zaw => Self::Melee,
            RivenClass::Archgun => Self::Archgun,
        }
    }

    /// The CSV export of this tab.
    pub fn csv_url(self) -> String {
        format!(
            "https://docs.google.com/spreadsheets/d/{SHEET_ID}/export?format=csv&gid={}",
            self.gid()
        )
    }
}

/// One slot of a build: a riven stat fills it when it is any of the options.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Slot {
    /// Upper-case sheet abbreviations (`CD`, `CORRO`, ...) in the order the sheet gives them.
    pub options: Vec<String>,
}

impl Slot {
    /// Whether a rolled stat can fill this slot.
    pub fn accepts(&self, tag: &str) -> bool {
        self.options
            .iter()
            .any(|option| abbreviation_matches(option, tag))
    }

    pub fn label(&self) -> String {
        self.options.join("/")
    }
}

/// One way to build the weapon: every slot must be filled.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Build {
    pub slots: Vec<Slot>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SheetEntry {
    /// The row's name as the sheet writes it, trimmed.
    pub weapon: String,
    pub tab: SheetTab,
    pub builds: Vec<Build>,
    /// The curses that do not hurt this weapon.
    pub harmless: Vec<String>,
    /// The row's notes, verbatim.
    pub notes: Option<String>,
}

impl SheetEntry {
    /// Whether the sheet lists `tag` as a harmless curse for this weapon.
    pub fn tolerates(&self, tag: &str) -> bool {
        self.harmless
            .iter()
            .any(|abbreviation| abbreviation_matches(abbreviation, tag))
    }
}

#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum SheetError {
    #[error("no tab of the sheet had weapon rows")]
    NoRows,
}

/// The parsed sheet: every tab's rows, looked up by weapon name.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Sheet {
    entries: Vec<SheetEntry>,
    by_name: HashMap<String, Vec<usize>>,
}

impl Sheet {
    /// Parses the tabs. A tab that is not the sheet's format (an HTML error page, a login wall)
    /// is skipped; the sheet is an error only when no tab yields a row.
    pub fn parse<'a>(
        tabs: impl IntoIterator<Item = (SheetTab, &'a str)>,
    ) -> Result<Self, SheetError> {
        let mut sheet = Self::default();
        for (tab, csv) in tabs {
            for entry in parse_tab(tab, csv) {
                let index = sheet.entries.len();
                sheet
                    .by_name
                    .entry(normalize_name(&entry.weapon))
                    .or_default()
                    .push(index);
                sheet.entries.push(entry);
            }
        }
        if sheet.entries.is_empty() {
            return Err(SheetError::NoRows);
        }
        Ok(sheet)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[SheetEntry] {
        &self.entries
    }

    /// The row for a weapon: the exact name first (`Kuva Bramma` and `Tenet Envoy` have rows of
    /// their own), then the name with variant words removed (`Braton Prime` is `braton`). On a
    /// tab clash the class's own tab wins, and a companion weapon prefers the companion tab.
    pub fn lookup(
        &self,
        weapon: &str,
        class: RivenClass,
        category: Option<&str>,
    ) -> Option<&SheetEntry> {
        let exact = normalize_name(weapon);
        let mut candidates = vec![exact.clone()];
        for stripped in strip_variants(&exact) {
            if !candidates.contains(&stripped) {
                candidates.push(stripped);
            }
        }
        let preferred = if category == Some("SentinelWeapons") {
            SheetTab::Companion
        } else {
            SheetTab::of_class(class)
        };
        let order = |tab: SheetTab| {
            if tab == preferred {
                0
            } else if tab == SheetTab::of_class(class) {
                1
            } else {
                2
            }
        };
        candidates.iter().find_map(|name| {
            self.by_name
                .get(name)?
                .iter()
                .map(|&i| &self.entries[i])
                .min_by_key(|entry| order(entry.tab))
        })
    }
}

/// Lower case, markup like `<ARCHWING>` dropped, everything but letters and digits a single
/// space.
pub fn normalize_name(name: &str) -> String {
    let mut cleaned = String::with_capacity(name.len());
    let mut in_markup = false;
    for c in name.chars() {
        match c {
            '<' => in_markup = true,
            '>' => in_markup = false,
            _ if in_markup => {}
            c if c.is_alphanumeric() => cleaned.extend(c.to_lowercase()),
            _ => cleaned.push(' '),
        }
    }
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Words that mark a variant of a base weapon, in either position.
const VARIANT_WORDS: [&str; 18] = [
    "prime", "prisma", "kuva", "tenet", "coda", "vandal", "wraith", "mk1", "dex", "rakta",
    "sancti", "synoid", "secura", "telos", "vaykor", "mara", "carmine", "ceti",
];

/// The names a variant could be listed under: leading variant words removed, trailing ones
/// removed, both removed. `name` must already be passed through [`normalize_name`].
pub fn strip_variants(name: &str) -> Vec<String> {
    let words: Vec<&str> = name.split(' ').collect();
    let is_variant = |word: &&str| VARIANT_WORDS.contains(word);
    let mut start = 0;
    while words.len() - start > 1 && is_variant(&words[start]) {
        start += 1;
    }
    let mut end = words.len();
    while end - start > 1 && is_variant(&words[end - 1]) {
        end -= 1;
    }
    let mut tail = words.len();
    while tail > 1 && is_variant(&words[tail - 1]) {
        tail -= 1;
    }
    [(start, words.len()), (0, tail), (start, end)]
        .into_iter()
        .map(|(from, to)| words[from..to].join(" "))
        .collect()
}

/// Reads one tab. Rows without a weapon or without any stat are skipped.
fn parse_tab(tab: SheetTab, csv: &str) -> Vec<SheetEntry> {
    let rows = parse_csv(csv.strip_prefix('\u{feff}').unwrap_or(csv));
    let Some(header) = rows.first() else {
        return Vec::new();
    };
    let column = |wanted: &str| {
        header
            .iter()
            .position(|cell| cell.trim().to_ascii_lowercase().starts_with(wanted))
    };
    let (Some(weapon), Some(positive), Some(negative)) =
        (column("weapon"), column("positive"), column("negative"))
    else {
        return Vec::new();
    };
    let notes = column("note");
    rows.iter()
        .skip(1)
        .filter_map(|row| {
            let name = row.get(weapon)?.trim();
            if name.is_empty() {
                return None;
            }
            let builds = parse_builds(row.get(positive).map_or("", String::as_str));
            let harmless = parse_harmless(row.get(negative).map_or("", String::as_str));
            // A row with no build cannot judge a roll.
            if builds.is_empty() {
                return None;
            }
            let notes = notes
                .and_then(|column| row.get(column))
                .map(|text| text.trim())
                .filter(|text| !text.is_empty())
                .map(str::to_owned);
            Some(SheetEntry {
                weapon: name.to_owned(),
                tab,
                builds,
                harmless,
                notes,
            })
        })
        .collect()
}

/// `CD/MS/DMG CORRO/VIRAL or CD MS DMG` into builds of slots.
fn parse_builds(cell: &str) -> Vec<Build> {
    let cell = without_parentheses(cell);
    let mut builds = Vec::new();
    for alternative in split_or(&cell) {
        let slots: Vec<Slot> = alternative
            .split_whitespace()
            .filter_map(|token| {
                let options = abbreviations(token.split('/'));
                (!options.is_empty()).then_some(Slot { options })
            })
            .collect();
        if !slots.is_empty() {
            builds.push(Build { slots });
        }
    }
    builds
}

fn parse_harmless(cell: &str) -> Vec<String> {
    let cell = without_parentheses(cell);
    abbreviations(cell.split(|c: char| c == '/' || c == ',' || c.is_whitespace()))
}

fn abbreviations<'a>(tokens: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for token in tokens {
        if let Some(abbreviation) = canonical(token)
            && !out.contains(&abbreviation)
        {
            out.push(abbreviation);
        }
    }
    out
}

/// A case-insensitive ` or ` split.
fn split_or(text: &str) -> Vec<&str> {
    let lower = text.to_ascii_lowercase();
    let mut parts = Vec::new();
    let mut from = 0;
    let mut search = 0;
    while let Some(found) = lower[search..].find(" or ") {
        let at = search + found;
        parts.push(&text[from..at]);
        from = at + 4;
        search = from;
    }
    parts.push(&text[from..]);
    parts
}

fn without_parentheses(text: &str) -> String {
    let mut depth = 0_u32;
    text.chars()
        .filter(|&c| match c {
            '(' => {
                depth += 1;
                false
            }
            ')' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0,
        })
        .collect()
}

/// The sheet abbreviation a token stands for, upper case, with the spellings the sheet is known
/// to mix (`RECOIL` for `REC`). Unknown tokens stay as they are, so a build can show them even
/// though nothing matches them.
fn canonical(token: &str) -> Option<String> {
    let token = token.trim_matches(|c: char| !c.is_alphanumeric());
    if token.is_empty() {
        return None;
    }
    let upper = token.to_ascii_uppercase();
    Some(
        match upper.as_str() {
            "RECOIL" => "REC",
            "TOXIN" => "TOX",
            "ELECTRIC" | "ELECTRICITY" => "ELEC",
            "MULTISHOT" => "MS",
            "IMPACT" => "IMP",
            "PUNCTURE" => "PUNC",
            "DAMAGE" => "DMG",
            "WEAKPOINT" => "WEAKDMG",
            _ => upper.as_str(),
        }
        .to_owned(),
    )
}

/// The riven tags an abbreviation stands for.
pub fn abbreviation_tags(abbreviation: &str) -> &'static [&'static str] {
    match abbreviation {
        "CD" => &["WeaponCritDamageMod"],
        "CC" => &["WeaponCritChanceMod"],
        "DMG" => &["WeaponDamageAmountMod", "WeaponMeleeDamageMod"],
        "MS" => &["WeaponFireIterationsMod"],
        "FR" | "AS" => &["WeaponFireRateMod"],
        "RLS" => &["WeaponReloadSpeedMod"],
        "SC" => &["WeaponStunChanceMod"],
        "SD" => &["WeaponProcTimeMod"],
        "PT" => &["WeaponPunctureDepthMod"],
        "MAG" => &["WeaponClipMaxMod"],
        "AMMO" => &["WeaponAmmoMaxMod"],
        "REC" => &["WeaponRecoilReductionMod"],
        "ZOOM" => &["WeaponZoomFovMod"],
        "PFS" => &["WeaponProjectileSpeedMod"],
        "IMP" => &["WeaponImpactDamageMod"],
        "PUNC" => &["WeaponArmorPiercingDamageMod"],
        "SLASH" => &["WeaponSlashDamageMod"],
        "COLD" => &["WeaponFreezeDamageMod"],
        "HEAT" => &["WeaponFireDamageMod"],
        "ELEC" => &["WeaponElectricityDamageMod"],
        "TOX" => &["WeaponToxinDamageMod"],
        "ELEMENT" => &[
            "WeaponFireDamageMod",
            "WeaponFreezeDamageMod",
            "WeaponElectricityDamageMod",
            "WeaponToxinDamageMod",
        ],
        "CORRO" => &["WeaponCorrosiveDamageMod"],
        "VIRAL" => &["WeaponViralDamageMod"],
        "SDMG" => &["WeaponStatusDamage"],
        "WEAKDMG" => &["WeaponWeakpointDamage"],
        "AEFF" => &["WeaponAmmoEfficiency"],
        "DTC" => &[
            "WeaponFactionDamageCorpus",
            "WeaponMeleeFactionDamageCorpus",
        ],
        "DTG" => &[
            "WeaponFactionDamageGrineer",
            "WeaponMeleeFactionDamageGrineer",
        ],
        "DTI" => &[
            "WeaponFactionDamageInfested",
            "WeaponMeleeFactionDamageInfested",
        ],
        "DTO" => &["WeaponFactionDamageOrokin"],
        "DTS" => &["WeaponFactionDamageScaldra"],
        "DTT" => &["WeaponFactionDamageTechrot"],
        "RANGE" => &["WeaponMeleeRangeIncMod"],
        "IC" => &["WeaponMeleeComboInitialBonusMod"],
        "EFF" => &["WeaponMeleeComboEfficiencyMod"],
        "SLIDE" => &["SlideAttackCritChanceMod"],
        "FIN" => &["WeaponMeleeFinisherDamageMod"],
        "WUP" => &["WeaponMeleeHeavyAttackChargeMod"],
        "SLAMDAM" => &["WeaponMeleeSlamDamageMod"],
        _ => &[],
    }
}

pub fn abbreviation_matches(abbreviation: &str, tag: &str) -> bool {
    abbreviation_tags(abbreviation).contains(&tag)
}

/// RFC 4180: quoted fields may hold commas, doubled quotes and line breaks. Rows and cells are
/// bounded.
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let finish_field = |row: &mut Vec<String>, field: &mut String| {
        row.push(std::mem::take(field));
    };
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    push_bounded(&mut field, '"');
                }
                '"' => quoted = false,
                c => push_bounded(&mut field, c),
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            ',' => finish_field(&mut row, &mut field),
            '\r' => {}
            '\n' => {
                finish_field(&mut row, &mut field);
                if row.iter().any(|cell| !cell.is_empty()) {
                    rows.push(std::mem::take(&mut row));
                } else {
                    row.clear();
                }
                if rows.len() > MAX_ROWS {
                    return rows;
                }
            }
            c => push_bounded(&mut field, c),
        }
    }
    finish_field(&mut row, &mut field);
    if row.iter().any(|cell| !cell.is_empty()) {
        rows.push(row);
    }
    rows
}

fn push_bounded(field: &mut String, c: char) {
    if field.len() < MAX_CELL {
        field.push(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIMARY: &str = "WEAPON,POSITIVE STATS:,,,,NEGATIVE STATS:,,,Notes:\n\
        braton,CD/MS/DMG/CC/FR CORRO/VIRAL,,,,ZOOM/REC,,,\n\
        zorbit,CD/MS/DMG or CC MS/CD,,,,IMP/RECOIL.,,,\"(NOTE: quoted, with a comma, and \"\"quotes\"\"\n on two lines)\"\n\
        kuva bramma,CD DMG MS,,,,ZOOM,,,\n\
        bramma,CC CD,,,,PUNC,,,\n\
        ,CD,,,,ZOOM,,,\n";

    fn sheet() -> Sheet {
        Sheet::parse([(SheetTab::Primary, PRIMARY)]).unwrap()
    }

    #[test]
    fn rows_slots_alternatives_and_harmless_negatives_parse() {
        let sheet = sheet();
        assert_eq!(sheet.len(), 4, "the nameless row is skipped");
        let braton = sheet.lookup("Braton", RivenClass::Rifle, None).unwrap();
        assert_eq!(braton.builds.len(), 1);
        let slots = &braton.builds[0].slots;
        assert_eq!(slots[0].options, ["CD", "MS", "DMG", "CC", "FR"]);
        assert_eq!(slots[1].options, ["CORRO", "VIRAL"]);
        assert_eq!(braton.harmless, ["ZOOM", "REC"]);
        assert!(braton.tolerates("WeaponZoomFovMod"));
        assert!(!braton.tolerates("WeaponCritChanceMod"));
        assert_eq!(braton.notes, None);

        let zorbit = sheet.lookup("Zorbit", RivenClass::Rifle, None).unwrap();
        assert_eq!(zorbit.builds.len(), 2, "or splits builds");
        assert_eq!(zorbit.builds[0].slots.len(), 1);
        assert_eq!(zorbit.builds[1].slots.len(), 2);
        assert_eq!(zorbit.harmless, ["IMP", "REC"], "RECOIL. reads as REC");
        let notes = zorbit.notes.as_deref().unwrap();
        assert!(notes.starts_with("(NOTE: quoted, with a comma, and \"quotes\"\n on two"));
    }

    #[test]
    fn lookup_is_exact_first_then_variant_stripped() {
        let sheet = sheet();
        assert_eq!(
            sheet
                .lookup("Kuva Bramma", RivenClass::Rifle, None)
                .unwrap()
                .builds[0]
                .slots
                .len(),
            3
        );
        assert_eq!(
            sheet
                .lookup("Bramma Prime", RivenClass::Rifle, None)
                .unwrap()
                .weapon,
            "bramma"
        );
        assert_eq!(
            sheet
                .lookup("Prisma Braton Vandal", RivenClass::Rifle, None)
                .unwrap()
                .weapon,
            "braton"
        );
        assert_eq!(
            sheet
                .lookup("MK1-Braton", RivenClass::Rifle, None)
                .unwrap()
                .weapon,
            "braton"
        );
        assert!(
            sheet
                .lookup("Nonexistent", RivenClass::Rifle, None)
                .is_none()
        );
        assert!(
            sheet.lookup("Prime", RivenClass::Rifle, None).is_none(),
            "a lone variant word is a name"
        );
    }

    #[test]
    fn names_ignore_case_punctuation_and_markup() {
        assert_eq!(
            normalize_name("<ARCHWING> Prisma Veritux"),
            "prisma veritux"
        );
        assert_eq!(normalize_name("Ack & Brunt"), "ack brunt");
        assert_eq!(normalize_name("AX-52"), "ax 52");
        assert_eq!(normalize_name("  Kuva   Bramma "), "kuva bramma");
    }

    #[test]
    fn a_name_on_two_tabs_prefers_the_class_tab_then_the_companion_tab() {
        let secondary = "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nsweeper,CD MS,ZOOM,\n";
        let companion = "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nsweeper,MS SC,IMP,\n";
        let sheet = Sheet::parse([
            (SheetTab::Secondary, secondary),
            (SheetTab::Companion, companion),
        ])
        .unwrap();
        assert_eq!(
            sheet
                .lookup("Sweeper", RivenClass::Pistol, None)
                .unwrap()
                .tab,
            SheetTab::Secondary
        );
        assert_eq!(
            sheet
                .lookup("Sweeper", RivenClass::Pistol, Some("SentinelWeapons"))
                .unwrap()
                .tab,
            SheetTab::Companion
        );
        assert_eq!(
            sheet
                .lookup("Sweeper", RivenClass::Rifle, None)
                .unwrap()
                .tab,
            SheetTab::Secondary,
            "any tab answers when the class's own has no row"
        );
    }

    #[test]
    fn pages_that_are_not_the_sheet_are_skipped() {
        let html = "<!DOCTYPE html><html><body>Sign in</body></html>";
        assert_eq!(
            Sheet::parse([(SheetTab::Primary, html)]),
            Err(SheetError::NoRows)
        );
        assert_eq!(
            Sheet::parse([(SheetTab::Primary, "")]),
            Err(SheetError::NoRows)
        );
        let sheet = Sheet::parse([(SheetTab::Melee, html), (SheetTab::Primary, PRIMARY)]).unwrap();
        assert_eq!(sheet.len(), 4);
    }

    #[test]
    fn spliced_trait_abbreviations_map_to_tags() {
        for (abbreviation, tag) in [
            ("SDMG", "WeaponStatusDamage"),
            ("CORRO", "WeaponCorrosiveDamageMod"),
            ("VIRAL", "WeaponViralDamageMod"),
            ("WEAKDMG", "WeaponWeakpointDamage"),
            ("AEFF", "WeaponAmmoEfficiency"),
            ("WUP", "WeaponMeleeHeavyAttackChargeMod"),
            ("SLAMDAM", "WeaponMeleeSlamDamageMod"),
            ("DTO", "WeaponFactionDamageOrokin"),
            ("DTS", "WeaponFactionDamageScaldra"),
            ("DTT", "WeaponFactionDamageTechrot"),
            ("DMG", "WeaponMeleeDamageMod"),
            ("DMG", "WeaponDamageAmountMod"),
            ("ELEMENT", "WeaponToxinDamageMod"),
        ] {
            assert!(
                abbreviation_matches(abbreviation, tag),
                "{abbreviation} {tag}"
            );
        }
        let sheet = Sheet::parse([(
            SheetTab::Primary,
            "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nfoo,WeakDMG/Sdmg,,\n",
        )])
        .unwrap();
        assert_eq!(
            sheet.entries()[0].builds[0].slots[0].options,
            ["WEAKDMG", "SDMG"]
        );
    }

    #[test]
    fn unknown_abbreviations_are_kept_and_never_match() {
        let sheet = Sheet::parse([(
            SheetTab::Primary,
            "WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nfoo,CD XYZZY/CC,QQQ,\n",
        )])
        .unwrap();
        let build = &sheet.entries()[0].builds[0];
        assert_eq!(build.slots[1].options, ["XYZZY", "CC"]);
        assert!(!build.slots[1].accepts("WeaponCritDamageMod"));
        assert!(build.slots[1].accepts("WeaponCritChanceMod"));
        assert_eq!(sheet.entries()[0].harmless, ["QQQ"]);
        assert!(!sheet.entries()[0].tolerates("WeaponZoomFovMod"));
    }

    #[test]
    fn oversized_input_stays_bounded() {
        let long = "x".repeat(MAX_CELL * 3);
        let csv = format!("WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\nfoo,CD,ZOOM,{long}\n");
        let sheet = Sheet::parse([(SheetTab::Primary, csv.as_str())]).unwrap();
        assert!(sheet.entries()[0].notes.as_ref().unwrap().len() <= MAX_CELL);

        let mut rows = String::from("WEAPON,POSITIVE STATS:,NEGATIVE STATS:,Notes:\n");
        for i in 0..MAX_ROWS * 2 {
            rows.push_str(&format!("w{i},CD,ZOOM,\n"));
        }
        let sheet = Sheet::parse([(SheetTab::Primary, rows.as_str())]).unwrap();
        assert!(sheet.len() <= MAX_ROWS);
    }

    #[test]
    fn each_tab_has_a_csv_url() {
        for tab in SheetTab::ALL {
            let url = tab.csv_url();
            assert!(
                url.starts_with("https://docs.google.com/spreadsheets/d/"),
                "{url}"
            );
            assert!(url.ends_with(&format!("gid={}", tab.gid())));
        }
    }
}
