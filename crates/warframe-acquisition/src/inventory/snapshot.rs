//! Bounded persistence of normalized mastery and Foundry evidence.
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::model::{
    ChecklistCoverage, FoundryEvidence, FoundrySection, MasteryFacts, MasteryProgress, RankCap,
    validate_item_type,
};

const SNAPSHOT_VERSION: u32 = 1;
const MAX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;
// An inventory response is capped at 8 MiB, so this exceeds the number of valid paths it can hold.
const MAX_ENTRIES_PER_MAP: usize = 500_000;

#[derive(Serialize)]
struct SnapshotRef<'a> {
    version: u32,
    xp: &'a BTreeMap<String, u64>,
    rank_caps: &'a BTreeMap<String, RankCap>,
    pending: &'a BTreeMap<String, u32>,
    coverage: &'a ChecklistCoverage,
    #[serde(skip_serializing_if = "Option::is_none")]
    foundry: Option<&'a FoundryEvidence>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    incarnon_installed: &'a BTreeSet<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    zaw: Option<&'a FoundrySection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kitgun: Option<&'a FoundrySection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    amp: Option<&'a FoundrySection>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    xp: BTreeMap<String, u64>,
    rank_caps: BTreeMap<String, RankCap>,
    pending: BTreeMap<String, u32>,
    coverage: ChecklistCoverage,
    #[serde(default)]
    foundry: Option<FoundryEvidence>,
    #[serde(default)]
    incarnon_installed: BTreeSet<String>,
    #[serde(default)]
    zaw: Option<FoundrySection>,
    #[serde(default)]
    kitgun: Option<FoundrySection>,
    #[serde(default)]
    amp: Option<FoundrySection>,
    #[serde(default)]
    modular_companion: Option<FoundrySection>,
    #[serde(default)]
    modular_kdrive: Option<FoundrySection>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ModularEquipment {
    modular_companion: Option<FoundrySection>,
    modular_kdrive: Option<FoundrySection>,
}

fn valid_paths<T>(values: &BTreeMap<String, T>) -> bool {
    values.len() <= MAX_ENTRIES_PER_MAP && values.keys().all(|key| validate_item_type(key))
}

fn valid_installed(values: &BTreeSet<String>) -> bool {
    values.len() <= MAX_ENTRIES_PER_MAP && values.iter().all(|path| validate_item_type(path))
}

fn valid_section(section: &FoundrySection) -> bool {
    valid_paths(&section.counts) && valid_installed(&section.uncertain)
}

fn valid_rank_caps(caps: &BTreeMap<String, RankCap>) -> bool {
    valid_paths(caps)
        && caps
            .values()
            .all(|cap| (30..=40).contains(&cap.rank) && cap.rank % 2 == 0)
}

fn valid_foundry(evidence: &FoundryEvidence) -> bool {
    [
        &evidence.misc,
        &evidence.recipes,
        &evidence.pending,
        &evidence.long_guns,
        &evidence.pistols,
        &evidence.melee,
        &evidence.space_guns,
        &evidence.space_melee,
        &evidence.sentinel_weapons,
    ]
    .into_iter()
    .all(valid_section)
}

struct BoundedWriter(Vec<u8>);

impl Write for BoundedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_SNAPSHOT_BYTES.saturating_sub(self.0.len()) {
            return Err(io::Error::other("mastery snapshot exceeds size limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl MasteryFacts {
    fn valid_base(&self) -> bool {
        valid_paths(&self.progress.xp)
            && valid_rank_caps(&self.progress.rank_caps)
            && valid_paths(&self.pending)
            && self
                .foundry
                .as_ref()
                .is_none_or(|evidence| valid_foundry(evidence))
    }

    /// Encode normalized account evidence for a local snapshot, subject to size and path limits.
    pub fn encode_snapshot(&self) -> Option<Vec<u8>> {
        if !self.valid_base()
            || !valid_installed(&self.incarnon_installed)
            || [&self.zaw, &self.kitgun, &self.amp]
                .into_iter()
                .flatten()
                .any(|evidence| !valid_section(evidence))
        {
            return None;
        }
        let snapshot = SnapshotRef {
            version: SNAPSHOT_VERSION,
            xp: &self.progress.xp,
            rank_caps: &self.progress.rank_caps,
            pending: &self.pending,
            coverage: &self.coverage,
            foundry: self.foundry.as_deref(),
            incarnon_installed: &self.incarnon_installed,
            zaw: self.zaw.as_ref(),
            kitgun: self.kitgun.as_ref(),
            amp: self.amp.as_ref(),
        };
        let mut writer = BoundedWriter(Vec::new());
        serde_json::to_writer(&mut writer, &snapshot).ok()?;
        Some(writer.0)
    }

    /// Encode newer modular equipment separately from rollback-compatible snapshots.
    pub fn encode_modular_equipment(&self) -> Option<Vec<u8>> {
        if self.modular_companion.is_none() && self.modular_kdrive.is_none() {
            return None;
        }
        let extra = ModularEquipment {
            modular_companion: self.modular_companion.clone(),
            modular_kdrive: self.modular_kdrive.clone(),
        };
        if [&extra.modular_companion, &extra.modular_kdrive]
            .into_iter()
            .flatten()
            .any(|section| !valid_section(section))
        {
            return None;
        }
        let mut writer = BoundedWriter(Vec::new());
        serde_json::to_writer(&mut writer, &extra).ok()?;
        Some(writer.0)
    }

    /// Apply validated newer evidence, retaining existing facts if it is malformed.
    pub fn apply_modular_equipment(&mut self, bytes: &[u8]) -> Option<()> {
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            return None;
        }
        let extra: ModularEquipment = serde_json::from_slice(bytes).ok()?;
        if [&extra.modular_companion, &extra.modular_kdrive]
            .into_iter()
            .flatten()
            .any(|section| !valid_section(section))
        {
            return None;
        }
        self.modular_companion = extra.modular_companion;
        self.modular_kdrive = extra.modular_kdrive;
        Some(())
    }

    /// Encode the fields understood by the released version 0.2.5 snapshot reader.
    pub fn encode_legacy_snapshot(&self) -> Option<Vec<u8>> {
        if !self.valid_base() {
            return None;
        }
        let snapshot = SnapshotRef {
            version: SNAPSHOT_VERSION,
            xp: &self.progress.xp,
            rank_caps: &self.progress.rank_caps,
            pending: &self.pending,
            coverage: &self.coverage,
            foundry: self.foundry.as_deref(),
            incarnon_installed: &BTreeSet::new(),
            zaw: None,
            kitgun: None,
            amp: None,
        };
        let mut writer = BoundedWriter(Vec::new());
        serde_json::to_writer(&mut writer, &snapshot).ok()?;
        Some(writer.0)
    }

    /// Decode a supported local snapshot, retaining the original section coverage.
    pub fn decode_snapshot(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            return None;
        }
        let snapshot: Snapshot = serde_json::from_slice(bytes).ok()?;
        if snapshot.version != SNAPSHOT_VERSION
            || !valid_paths(&snapshot.xp)
            || !valid_rank_caps(&snapshot.rank_caps)
            || !valid_paths(&snapshot.pending)
            || !valid_installed(&snapshot.incarnon_installed)
            || snapshot.zaw.as_ref().is_some_and(|zaw| !valid_section(zaw))
            || [
                &snapshot.kitgun,
                &snapshot.amp,
                &snapshot.modular_companion,
                &snapshot.modular_kdrive,
            ]
            .into_iter()
            .flatten()
            .any(|evidence| !valid_section(evidence))
            || snapshot
                .foundry
                .as_ref()
                .is_some_and(|evidence| !valid_foundry(evidence))
        {
            return None;
        }
        Some(Self {
            balances: Default::default(),
            progress: Arc::new(MasteryProgress {
                xp: snapshot.xp,
                rank_caps: snapshot.rank_caps,
            }),
            pending: snapshot.pending,
            coverage: snapshot.coverage,
            foundry: snapshot.foundry.map(Arc::new),
            incarnon_installed: snapshot.incarnon_installed,
            zaw: snapshot.zaw,
            kitgun: snapshot.kitgun,
            amp: snapshot.amp,
            modular_companion: snapshot.modular_companion,
            modular_kdrive: snapshot.modular_kdrive,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEAPON: &str = "/Lotus/Weapons/Tenno/Rifle/Braton";
    const RECIPE: &str = "/Lotus/Types/Recipes/BratonRecipe";

    #[test]
    fn snapshot_preserves_progress_pending_caps_and_partial_coverage() {
        let facts = MasteryFacts {
            balances: Default::default(),
            progress: Arc::new(MasteryProgress {
                xp: [(WEAPON.to_owned(), 100_000)].into(),
                rank_caps: [(
                    WEAPON.to_owned(),
                    RankCap {
                        rank: 36,
                        complete: false,
                    },
                )]
                .into(),
            }),
            pending: [(RECIPE.to_owned(), 2)].into(),
            coverage: ChecklistCoverage {
                xp: true,
                pending: false,
                long_guns: true,
                weapon_parts: false,
                ..ChecklistCoverage::default()
            },
            foundry: None,
            incarnon_installed: [WEAPON.to_owned()].into(),
            zaw: None,
            kitgun: None,
            amp: None,
            modular_companion: None,
            modular_kdrive: None,
        };
        let encoded = facts.encode_snapshot().expect("encoded");
        let restored = MasteryFacts::decode_snapshot(&encoded).expect("decoded");
        assert_eq!(restored, facts);
        assert_eq!(restored.rank_cap(WEAPON), Some((36, false)));
        assert_eq!(restored.pending(RECIPE), 2);
        assert!(restored.incarnon_installed(WEAPON));
        assert!(restored.xp_complete());
        assert!(!restored.pending_complete());
    }

    #[test]
    fn legacy_snapshot_excludes_all_new_fields_and_retains_foundry() {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ReleasedSnapshot {
            version: u32,
            xp: BTreeMap<String, u64>,
            rank_caps: BTreeMap<String, RankCap>,
            pending: BTreeMap<String, u32>,
            coverage: ChecklistCoverage,
            foundry: Option<FoundryEvidence>,
        }
        let section = FoundrySection {
            identified: true,
            counts: [(WEAPON.to_owned(), 2)].into(),
            uncertain: BTreeSet::new(),
        };
        let facts = MasteryFacts {
            balances: Default::default(),
            progress: Arc::new(MasteryProgress {
                xp: [(WEAPON.to_owned(), 42)].into(),
                rank_caps: BTreeMap::new(),
            }),
            pending: [(RECIPE.to_owned(), 1)].into(),
            coverage: ChecklistCoverage::default(),
            foundry: Some(Arc::new(FoundryEvidence {
                long_guns: section.clone(),
                ..FoundryEvidence::default()
            })),
            incarnon_installed: [WEAPON.to_owned()].into(),
            zaw: Some(section.clone()),
            kitgun: Some(section.clone()),
            amp: Some(section.clone()),
            modular_companion: Some(section.clone()),
            modular_kdrive: Some(section),
        };
        let base = facts.encode_legacy_snapshot().unwrap();
        let released: ReleasedSnapshot = serde_json::from_slice(&base).unwrap();
        assert_eq!(released.version, 1);
        assert_eq!(released.xp.get(WEAPON), Some(&42));
        assert!(released.rank_caps.is_empty());
        assert_eq!(released.pending.get(RECIPE), Some(&1));
        assert_eq!(released.coverage, facts.coverage);
        assert_eq!(released.foundry.unwrap().long_guns.counts[WEAPON], 2);
        let mut restored =
            MasteryFacts::decode_snapshot(&facts.encode_snapshot().unwrap()).unwrap();
        restored
            .apply_modular_equipment(&facts.encode_modular_equipment().unwrap())
            .unwrap();
        assert_eq!(restored, facts);
    }

    #[test]
    fn invalid_new_evidence_does_not_prevent_saving_legacy_facts() {
        let mut facts = MasteryFacts::from_parts([(WEAPON.to_owned(), 1)].into(), BTreeMap::new());
        facts.incarnon_installed.insert("invalid".into());
        assert!(facts.encode_snapshot().is_none());
        let legacy = facts.encode_legacy_snapshot().unwrap();
        assert_eq!(
            MasteryFacts::decode_snapshot(&legacy).unwrap().progress,
            facts.progress
        );
    }

    #[test]
    fn snapshot_rejects_unsupported_corrupt_oversized_and_invalid_paths() {
        let facts = MasteryFacts::from_parts([(WEAPON.to_owned(), 1)].into(), BTreeMap::new());
        let encoded = facts.encode_snapshot().unwrap();
        let mut value: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
        assert!(value.get("incarnon_installed").is_none());
        assert!(
            !MasteryFacts::decode_snapshot(&encoded)
                .unwrap()
                .incarnon_installed(WEAPON)
        );
        value["version"] = 2.into();
        assert!(MasteryFacts::decode_snapshot(&serde_json::to_vec(&value).unwrap()).is_none());
        assert!(MasteryFacts::decode_snapshot(b"{").is_none());
        assert!(MasteryFacts::decode_snapshot(&vec![b' '; MAX_SNAPSHOT_BYTES + 1]).is_none());
        let invalid =
            MasteryFacts::from_parts([("not-a-path".to_owned(), 1)].into(), BTreeMap::new());
        assert!(invalid.encode_snapshot().is_none());
        value["version"] = SNAPSHOT_VERSION.into();
        value["rank_caps"] = serde_json::json!({WEAPON: {"rank": 41, "complete": true}});
        assert!(MasteryFacts::decode_snapshot(&serde_json::to_vec(&value).unwrap()).is_none());
        value["rank_caps"] = serde_json::json!({});
        value["incarnon_installed"] = serde_json::json!(["invalid"]);
        assert!(MasteryFacts::decode_snapshot(&serde_json::to_vec(&value).unwrap()).is_none());
        value["incarnon_installed"] = serde_json::json!([]);
        value["xp"] = serde_json::json!({"/Lotus/": 5});
        assert!(MasteryFacts::decode_snapshot(&serde_json::to_vec(&value).unwrap()).is_none());
    }
}
