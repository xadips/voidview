//! Load and validate sample sets from a data directory.

use std::path::{Path, PathBuf};

use crate::manifest::{MANIFEST_FILE, Manifest, ManifestError, Sample};
use crate::pixels::Rgba;

pub fn default_data_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("data")
}

pub struct LoadedSample {
    pub set: String,
    pub sample: Sample,
    pub crop: Rgba,
    pub provenance: String,
    pub license: String,
}

pub struct Corpus {
    pub manifests: Vec<(PathBuf, Manifest)>,
    pub samples: Vec<LoadedSample>,
}

fn set_directories(dir: &Path) -> Result<Vec<PathBuf>, ManifestError> {
    let mut set_dirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| ManifestError::Io(dir.to_path_buf(), e))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.join(MANIFEST_FILE).is_file())
        .collect();
    set_dirs.sort();
    Ok(set_dirs)
}

/// Read sample-set manifests in directory order without opening any image files.
pub fn load_manifests(dir: &Path) -> Result<Vec<(PathBuf, Manifest)>, ManifestError> {
    set_directories(dir)?
        .into_iter()
        .map(|dir| Manifest::read(&dir).map(|manifest| (dir, manifest)))
        .collect()
}

impl Corpus {
    pub fn load(dir: &Path) -> Result<Self, ManifestError> {
        let mut manifests = Vec::new();
        let mut samples = Vec::new();
        for dir in set_directories(dir)? {
            let manifest = Manifest::read(&dir)?;
            for sample in &manifest.samples {
                let path = dir.join(&sample.file);
                let bytes = std::fs::read(&path).map_err(|e| ManifestError::Io(path.clone(), e))?;
                samples.push(LoadedSample {
                    set: manifest.set.clone(),
                    provenance: manifest.provenance_of(sample).to_owned(),
                    license: manifest.license_of(sample).to_owned(),
                    crop: Rgba::decode_png(&bytes)?,
                    sample: sample.clone(),
                });
            }
            manifests.push((dir, manifest));
        }
        Ok(Self { manifests, samples })
    }

    pub fn validate(&self) -> Vec<String> {
        self.manifests
            .iter()
            .flat_map(|(dir, manifest)| manifest.validate(dir))
            .collect()
    }

    pub fn names(&self) -> Vec<String> {
        self.samples
            .iter()
            .filter(|s| s.sample.kind.is_name())
            .map(|s| s.sample.expected.clone())
            .collect()
    }
}
