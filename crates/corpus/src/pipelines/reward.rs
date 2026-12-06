//! Shared reward-frame fixtures and their set-specific candidate pools.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use recognize::reward::{CardCandidates, RewardEntry};
use recognize::{ImageView, Interface, PixelFormat, normalise};
use serde::{Deserialize, Serialize};

use crate::corpus::{Corpus, load_manifests};
use crate::manifest::{Frame, FrameKind, Manifest, ManifestError};
use crate::pixels::Rgba;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CaseKind {
    Reward,
    Solo,
    Blank,
    OffScreen,
}

impl CaseKind {
    pub const fn publishes_nothing(self) -> bool {
        !matches!(self, Self::Reward)
    }
}

pub struct FrameCase {
    pub id: String,
    pub set: String,
    pub kind: CaseKind,
    pub image: Rgba,
    pub interface: Interface,
    pub expected: Vec<String>,
    pub pool: Vec<RewardEntry>,
    pub catalog: Vec<RewardEntry>,
}

impl FrameCase {
    pub fn view(&self) -> ImageView<'_> {
        ImageView::new(
            self.image.width(),
            self.image.height(),
            self.image.width() as usize * 4,
            PixelFormat::Rgba8,
            self.image.data(),
        )
        .expect("a decoded frame is a valid view")
    }

    pub fn candidates(&self) -> CardCandidates<'_> {
        CardCandidates {
            pool: &self.pool,
            catalog: &self.catalog,
        }
    }
}

fn entries<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<RewardEntry> {
    let mut seen = BTreeSet::new();
    names
        .into_iter()
        .filter(|name| seen.insert(normalise(name)))
        .map(|name| RewardEntry::new(name, 0))
        .collect()
}

fn reward_names(manifest: &Manifest) -> impl Iterator<Item = &str> {
    manifest
        .frames
        .iter()
        .filter(|frame| frame.kind == FrameKind::Reward)
        .flat_map(|frame| frame.cards.iter().map(|card| card.name.as_str()))
}

fn load_frame(
    path: &Path,
    manifest: &Manifest,
    frame: &Frame,
    every_reward: &[RewardEntry],
    catalog: &[RewardEntry],
) -> Result<FrameCase, ManifestError> {
    let bytes = std::fs::read(path).map_err(|e| ManifestError::Io(path.to_owned(), e))?;
    let image = Rgba::decode_png(&bytes)?;
    let mut cards: Vec<_> = frame.cards.iter().collect();
    cards.sort_by_key(|card| card.slot);
    let expected: Vec<_> = cards.iter().map(|card| card.name.clone()).collect();
    let (kind, pool) = match frame.kind {
        FrameKind::Reward => {
            let kind = if expected.len() >= 2 {
                CaseKind::Reward
            } else {
                CaseKind::Solo
            };
            (kind, entries(reward_names(manifest)))
        }
        FrameKind::Blank => (CaseKind::Blank, every_reward.to_vec()),
        FrameKind::Kiosk => (CaseKind::OffScreen, every_reward.to_vec()),
    };
    Ok(FrameCase {
        id: frame.id.clone(),
        set: manifest.set.clone(),
        kind,
        image,
        interface: frame.interface(),
        expected,
        pool,
        catalog: catalog.to_vec(),
    })
}

pub fn load_cases(corpus: &Corpus) -> Result<Vec<FrameCase>, ManifestError> {
    let catalog_names = corpus.names();
    let catalog = entries(catalog_names.iter().map(String::as_str));
    let every_reward = entries(
        corpus
            .manifests
            .iter()
            .flat_map(|(_, set)| reward_names(set)),
    );
    let mut cases = Vec::new();
    for (dir, manifest) in &corpus.manifests {
        for frame in &manifest.frames {
            let Some(file) = &frame.file else { continue };
            cases.push(load_frame(
                &dir.join(file),
                manifest,
                frame,
                &every_reward,
                &catalog,
            )?);
        }
    }
    Ok(cases)
}

/// Load selected cases in ID order, using the full corpus metadata for candidate pools.
/// Only the requested frame PNGs are read and decoded. Unknown, ambiguous, or unstored
/// frame IDs are errors. Full corpus validation is available through [`Corpus::validate`].
pub fn load_default_frames(ids: &[&str]) -> Result<Vec<FrameCase>, ManifestError> {
    load_frames_from(&crate::default_data_dir(), ids)
}

fn load_frames_from(dir: &Path, ids: &[&str]) -> Result<Vec<FrameCase>, ManifestError> {
    let manifests = load_manifests(dir)?;
    let catalog = entries(manifests.iter().flat_map(|(_, set)| {
        set.samples
            .iter()
            .filter(|sample| sample.kind.is_name())
            .map(|sample| sample.expected.as_str())
    }));
    let every_reward = entries(manifests.iter().flat_map(|(_, set)| reward_names(set)));

    ids.iter()
        .map(|id| {
            let (path, set, frame) = find_frame(&manifests, id)?;
            load_frame(&path, set, frame, &every_reward, &catalog)
        })
        .collect()
}

fn find_frame<'a>(
    manifests: &'a [(PathBuf, Manifest)],
    id: &str,
) -> Result<(PathBuf, &'a Manifest, &'a Frame), ManifestError> {
    let problem = |problem| ManifestError::FrameSelection {
        id: id.into(),
        problem,
    };
    let mut matches = manifests.iter().flat_map(|(dir, set)| {
        set.frames
            .iter()
            .filter(move |frame| frame.id == id)
            .map(move |frame| (dir, set, frame))
    });
    let (dir, set, frame) = matches.next().ok_or_else(|| problem("unknown frame ID"))?;
    if matches.next().is_some() {
        return Err(problem("ambiguous frame ID"));
    }
    let file = frame
        .file
        .as_ref()
        .ok_or_else(|| problem("no stored PNG"))?;
    Ok((dir.join(file), set, frame))
}

pub fn load_default_cases() -> Result<Vec<FrameCase>, ManifestError> {
    load_cases_from(&crate::default_data_dir())
}

pub fn load_cases_from(dir: &Path) -> Result<Vec<FrameCase>, ManifestError> {
    load_cases(&Corpus::load(dir)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_dedupe_on_the_normalised_name() {
        let list = entries([
            "2 X Forma Blueprint",
            "2X Forma Blueprint",
            "Fang Prime Handle",
        ]);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name(), "2 X Forma Blueprint");
    }

    #[test]
    fn selected_frames_use_missing_crops_and_unselected_frames_only_as_metadata() {
        let fixture = tempfile::tempdir().unwrap();
        let set_dir = fixture.path().join("reward");
        std::fs::create_dir_all(set_dir.join("frames")).unwrap();
        let manifest = Manifest::read(&crate::default_data_dir().join("reward-masked")).unwrap();
        manifest.write(&set_dir).unwrap();
        let ids = ["reward-masked-4card-fps", "reward-masked-2card-tooltip"];
        let pixel = Rgba::filled(1, 1, [1, 2, 3, 255])
            .unwrap()
            .encode_png()
            .unwrap();
        for id in ids {
            let frame = manifest.frame(id).unwrap();
            std::fs::write(set_dir.join(frame.file.as_ref().unwrap()), &pixel).unwrap();
        }

        assert!(Corpus::load(fixture.path()).is_err());
        let cases = load_frames_from(fixture.path(), &ids).unwrap();
        assert_eq!(
            cases
                .iter()
                .map(|case| case.id.as_str())
                .collect::<Vec<_>>(),
            ids
        );
        assert_eq!(cases[0].expected.len(), 4);
        assert_eq!(cases[1].expected.len(), 2);
        let expected_pool = entries(reward_names(&manifest));
        for case in cases {
            assert_eq!(case.kind, CaseKind::Reward);
            assert_eq!(
                case.pool.iter().map(RewardEntry::name).collect::<Vec<_>>(),
                expected_pool
                    .iter()
                    .map(RewardEntry::name)
                    .collect::<Vec<_>>()
            );
            assert!(
                case.catalog
                    .iter()
                    .any(|entry| entry.name() == manifest.samples[0].expected)
            );
        }
        assert!(matches!(
            load_frames_from(fixture.path(), &["reward-masked-4card-607p"]),
            Err(ManifestError::Io(..))
        ));
        assert!(matches!(
            load_frames_from(fixture.path(), &["nonexistent"]),
            Err(ManifestError::FrameSelection {
                problem: "unknown frame ID",
                ..
            })
        ));
        let duplicate = fixture.path().join("duplicate");
        std::fs::create_dir(&duplicate).unwrap();
        manifest.write(&duplicate).unwrap();
        assert!(matches!(
            load_frames_from(fixture.path(), &ids[..1]),
            Err(ManifestError::FrameSelection {
                problem: "ambiguous frame ID",
                ..
            })
        ));
    }
}
