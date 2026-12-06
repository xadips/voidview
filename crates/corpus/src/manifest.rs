//! Sample-set frames, crops, provenance and licence metadata.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use recognize::Interface;

use crate::pixels::{PixelError, Rect, Rgba};

pub const ALLOWED_LICENSES: &[&str] = &[
    "GPL-3.0-only",
    "GPL-3.0-or-later",
    "MIT",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "BSL-1.0",
    "ISC",
    "Zlib",
    "MPL-2.0",
    "Unicode-3.0",
    "LGPL-3.0-or-later",
];

pub const MANIFEST_FILE: &str = "manifest.json";

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("{0}: {1}")]
    Json(PathBuf, serde_json::Error),
    #[error(transparent)]
    Pixels(#[from] PixelError),
    #[error("reward fixture {id:?}: {problem}")]
    FrameSelection { id: String, problem: &'static str },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SampleKind {
    RewardTitle,
    KioskLabel,
    BasketName,
    /// A basket row's wide lane holding the optional `N X` stack marker; scored on the
    /// quantity only.
    Quantity,
    /// Nothing legible: every read of it that finds text is a false positive.
    Blank,
}

impl SampleKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::RewardTitle => "reward-title",
            Self::KioskLabel => "kiosk-label",
            Self::BasketName => "basket-name",
            Self::Quantity => "quantity",
            Self::Blank => "blank",
        }
    }

    /// Kinds whose expected text is an item name from the closed vocabulary.
    pub const fn is_name(self) -> bool {
        matches!(
            self,
            Self::RewardTitle | Self::KioskLabel | Self::BasketName
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Origin {
    /// Pixels of a real capture, unchanged apart from masks.
    Real,
    /// A real capture resampled to another resolution.
    Derived,
    /// Real strips re-laid on a synthetic background, or flat synthetic frames.
    Synthetic,
}

/// Which Options > Interface mode a frame was captured in (`recognize::Interface` without the
/// slider's value, which is the frame's `scale`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InterfaceMode {
    #[default]
    Full,
    /// The fixed-pixel menu scale; `scale` records its percentage on the frame's own height.
    Legacy,
    /// The size slider; `scale` is its percentage.
    Custom,
}

impl InterfaceMode {
    pub const fn is_full(&self) -> bool {
        matches!(self, Self::Full)
    }

    /// The mode and percentage of `interface` on a frame `height` pixels high.
    pub fn of(interface: Interface, height: u32) -> (Self, u32) {
        let mode = match interface {
            Interface::Full => Self::Full,
            Interface::Legacy => Self::Legacy,
            Interface::Custom(_) => Self::Custom,
        };
        (mode, interface.percent(height))
    }

    /// The interface of a frame of this mode drawn at `scale` percent.
    pub fn interface(self, scale: u32) -> Interface {
        match self {
            Self::Full => Interface::Full,
            Self::Legacy => Interface::Legacy,
            Self::Custom => Interface::custom(scale as f32 / 100.0).unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FrameKind {
    Reward,
    Kiosk,
    Blank,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardLabel {
    pub slot: usize,
    pub name: String,
    pub rect: Rect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TileLabel {
    pub col: usize,
    pub row: usize,
    pub name: String,
    pub rect: Rect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasketLabel {
    pub index: usize,
    pub name: String,
    pub quantity: u32,
    pub name_rect: Rect,
    pub quantity_rect: Rect,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub width: u32,
    pub height: u32,
    pub kind: FrameKind,
    pub origin: Origin,
    pub theme: String,
    /// Interface scale in percent (100 unless known otherwise).
    pub scale: u32,
    #[serde(default, skip_serializing_if = "InterfaceMode::is_full")]
    pub interface: InterfaceMode,
    pub hdr: bool,
    pub source: String,
    /// Rectangles painted black before the frame was stored (player names, accounts).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub masks: Vec<Rect>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<CardLabel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiles: Vec<TileLabel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub basket: Vec<BasketLabel>,
    /// Kiosk scroll phase in pixels of this frame.
    #[serde(default)]
    pub scroll_dy: i32,
}

impl Frame {
    pub fn interface(&self) -> Interface {
        self.interface.interface(self.scale)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    pub id: String,
    pub file: String,
    pub sha256: String,
    pub kind: SampleKind,
    /// The text on screen (`2 X Forma Blueprint`); empty for blanks; the whole line for a
    /// quantity crop.
    pub expected: String,
    /// The stack count; set on quantity samples (1 when there is no marker).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<u32>,
    /// The frame this was cut from and where, when the frame is in the manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect: Option<Rect>,
    /// Source frame resolution in pixels, as `[width, height]`.
    pub resolution: [u32; 2],
    pub theme: String,
    pub scale: u32,
    pub hdr: bool,
    pub origin: Origin,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prepared: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub set: String,
    pub license: String,
    pub provenance: String,
    pub frames: Vec<Frame>,
    pub samples: Vec<Sample>,
}

pub use recognize::models::sha256_hex;

impl Manifest {
    pub fn read(dir: &Path) -> Result<Self, ManifestError> {
        let path = dir.join(MANIFEST_FILE);
        let bytes = std::fs::read(&path).map_err(|e| ManifestError::Io(path.clone(), e))?;
        serde_json::from_slice(&bytes).map_err(|e| ManifestError::Json(path, e))
    }

    pub fn write(&self, dir: &Path) -> Result<(), ManifestError> {
        let path = dir.join(MANIFEST_FILE);
        let mut text =
            serde_json::to_string_pretty(self).map_err(|e| ManifestError::Json(path.clone(), e))?;
        text.push('\n');
        std::fs::write(&path, text).map_err(|e| ManifestError::Io(path, e))
    }

    pub fn frame(&self, id: &str) -> Option<&Frame> {
        self.frames.iter().find(|f| f.id == id)
    }

    pub fn provenance_of<'a>(&'a self, sample: &'a Sample) -> &'a str {
        sample.provenance.as_deref().unwrap_or(&self.provenance)
    }

    pub fn license_of<'a>(&'a self, sample: &'a Sample) -> &'a str {
        sample.license.as_deref().unwrap_or(&self.license)
    }

    pub fn validate(&self, dir: &Path) -> Vec<String> {
        let mut problems = Vec::new();
        let mut note = |text: String| problems.push(format!("{}: {text}", self.set));
        if self.set.trim().is_empty() {
            note(String::from("empty set name"));
        }
        if self.provenance.trim().is_empty() {
            note(String::from("empty set provenance"));
        }
        let mut ids = BTreeSet::new();
        let mut files = BTreeSet::new();
        let mut licenses = vec![self.license.as_str()];
        licenses.extend(self.samples.iter().filter_map(|s| s.license.as_deref()));
        for license in licenses {
            if !ALLOWED_LICENSES.contains(&license) {
                note(format!("licence {license:?} is not on the allowlist"));
            }
        }
        self.validate_frames(dir, &mut ids, &mut note);
        self.validate_samples(dir, &mut ids, &mut files, &mut note);
        problems
    }
    fn validate_frames(
        &self,
        dir: &Path,
        ids: &mut BTreeSet<String>,
        note: &mut impl FnMut(String),
    ) {
        for frame in &self.frames {
            if !ids.insert(format!("frame:{}", frame.id)) {
                note(format!("duplicate frame id {}", frame.id));
            }
            if frame.source.trim().is_empty() {
                note(format!("frame {}: empty source", frame.id));
            }
            let bounds = |rect: &Rect| {
                rect[2] > 0
                    && rect[3] > 0
                    && rect[0].saturating_add(rect[2]) <= frame.width
                    && rect[1].saturating_add(rect[3]) <= frame.height
            };
            for card in &frame.cards {
                if card.name.trim().is_empty() || !bounds(&card.rect) {
                    note(format!("frame {}: bad card {}", frame.id, card.slot));
                }
            }
            for tile in &frame.tiles {
                if tile.name.trim().is_empty() || !bounds(&tile.rect) {
                    note(format!(
                        "frame {}: bad tile {},{}",
                        frame.id, tile.col, tile.row
                    ));
                }
            }
            for row in &frame.basket {
                if row.name.trim().is_empty()
                    || row.quantity == 0
                    || !bounds(&row.name_rect)
                    || !bounds(&row.quantity_rect)
                {
                    note(format!("frame {}: bad basket row {}", frame.id, row.index));
                }
            }
            if let Some(file) = &frame.file {
                match std::fs::read(dir.join(file)) {
                    Err(_) => note(format!("frame {}: {file} is missing", frame.id)),
                    Ok(bytes) => {
                        if frame.sha256.as_deref() != Some(&sha256_hex(&bytes)) {
                            note(format!(
                                "frame {}: {file} does not match its hash",
                                frame.id
                            ));
                        }
                        match Rgba::decode_png(&bytes) {
                            Ok(img)
                                if (img.width(), img.height()) == (frame.width, frame.height) => {}
                            Ok(_) => {
                                note(format!("frame {}: {file} has other dimensions", frame.id))
                            }
                            Err(e) => note(format!("frame {}: {file}: {e}", frame.id)),
                        }
                    }
                }
            }
        }
    }

    fn validate_samples(
        &self,
        dir: &Path,
        ids: &mut BTreeSet<String>,
        files: &mut BTreeSet<String>,
        note: &mut impl FnMut(String),
    ) {
        // Samples usually appear in frame order. Hold only one decoded frame at a time.
        let mut cached_frame: Option<(&str, Rgba)> = None;
        for sample in &self.samples {
            let id = &sample.id;
            if !ids.insert(format!("sample:{id}")) {
                note(format!("duplicate sample id {id}"));
            }
            if !files.insert(sample.file.clone()) {
                note(format!("sample {id}: file {} is shared", sample.file));
            }
            if sample.kind == SampleKind::Blank {
                if !sample.expected.is_empty() {
                    note(format!("sample {id}: a blank has expected text"));
                }
            } else if sample.expected.trim().is_empty() {
                note(format!("sample {id}: empty expected text"));
            }
            if (sample.kind == SampleKind::Quantity) != sample.quantity.is_some() {
                note(format!(
                    "sample {id}: quantity belongs on quantity samples only"
                ));
            }
            if sample.quantity == Some(0) {
                note(format!("sample {id}: quantity 0"));
            }
            if self.provenance_of(sample).trim().is_empty() {
                note(format!("sample {id}: empty provenance"));
            }
            if sample.theme.trim().is_empty() {
                note(format!("sample {id}: empty theme"));
            }
            let crop = match std::fs::read(dir.join(&sample.file)) {
                Err(_) => {
                    note(format!("sample {id}: {} is missing", sample.file));
                    continue;
                }
                Ok(bytes) => {
                    if sample.sha256 != sha256_hex(&bytes) {
                        note(format!(
                            "sample {id}: {} does not match its hash",
                            sample.file
                        ));
                    }
                    match Rgba::decode_png(&bytes) {
                        Ok(img) => img,
                        Err(e) => {
                            note(format!("sample {id}: {}: {e}", sample.file));
                            continue;
                        }
                    }
                }
            };
            if let Some(frame_id) = &sample.frame {
                let Some(frame) = self.frame(frame_id) else {
                    note(format!("sample {id}: unknown frame {frame_id}"));
                    continue;
                };
                if sample.resolution != [frame.width, frame.height] {
                    note(format!("sample {id}: resolution differs from its frame"));
                }
                let Some(rect) = sample.rect else {
                    note(format!("sample {id}: a frame without a rect"));
                    continue;
                };
                if [crop.width(), crop.height()] != [rect[2], rect[3]] {
                    note(format!("sample {id}: crop size differs from its rect"));
                }
                if let Some(file) = &frame.file {
                    if cached_frame
                        .as_ref()
                        .is_none_or(|(cached_file, _)| *cached_file != file)
                    {
                        cached_frame = None;
                        if let Ok(bytes) = std::fs::read(dir.join(file))
                            && let Ok(img) = Rgba::decode_png(&bytes)
                        {
                            cached_frame = Some((file, img));
                        }
                    }
                    if let Some((_, img)) = &cached_frame {
                        match img.crop(rect) {
                            Ok(cut) if cut == crop => {}
                            _ => note(format!(
                                "sample {id}: crop is not its frame's pixels at the rect"
                            )),
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Frame {
        Frame {
            id: String::from("f"),
            file: None,
            sha256: None,
            width: 100,
            height: 50,
            kind: FrameKind::Reward,
            origin: Origin::Real,
            theme: String::from("teal"),
            scale: 100,
            interface: InterfaceMode::Full,
            hdr: false,
            source: String::from("somewhere"),
            masks: Vec::new(),
            notes: String::new(),
            cards: Vec::new(),
            tiles: Vec::new(),
            basket: Vec::new(),
            scroll_dy: 0,
        }
    }

    fn write_crop(dir: &Path, name: &str, colour: [u8; 4]) -> String {
        let img = Rgba::filled(4, 2, colour).unwrap();
        let bytes = img.encode_png().unwrap();
        std::fs::write(dir.join(name), &bytes).unwrap();
        sha256_hex(&bytes)
    }

    fn sample(dir: &Path, id: &str, kind: SampleKind, expected: &str) -> Sample {
        let file = format!("{id}.png");
        Sample {
            id: id.to_owned(),
            sha256: write_crop(dir, &file, [10, 20, 30, 255]),
            file,
            kind,
            expected: expected.to_owned(),
            quantity: (kind == SampleKind::Quantity).then_some(1),
            frame: None,
            rect: None,
            resolution: [1920, 1080],
            theme: String::from("teal"),
            scale: 100,
            hdr: false,
            origin: Origin::Real,
            prepared: false,
            notes: String::new(),
            provenance: None,
            license: None,
        }
    }

    fn manifest(samples: Vec<Sample>) -> Manifest {
        Manifest {
            set: String::from("t"),
            license: String::from("GPL-3.0-only"),
            provenance: String::from("test"),
            frames: vec![frame()],
            samples,
        }
    }

    #[test]
    fn a_sound_set_has_no_problems_and_survives_json() {
        let dir = tempfile::tempdir().unwrap();
        let m = manifest(vec![
            sample(dir.path(), "a", SampleKind::RewardTitle, "Forma Blueprint"),
            sample(dir.path(), "b", SampleKind::Blank, ""),
            sample(dir.path(), "q", SampleKind::Quantity, "2 X Forma Blueprint"),
        ]);
        assert_eq!(m.validate(dir.path()), Vec::<String>::new());
        m.write(dir.path()).unwrap();
        assert_eq!(Manifest::read(dir.path()).unwrap(), m);
    }

    #[test]
    fn labels_are_required_except_on_blanks() {
        let dir = tempfile::tempdir().unwrap();
        let m = manifest(vec![
            sample(dir.path(), "a", SampleKind::KioskLabel, "  "),
            sample(dir.path(), "b", SampleKind::Blank, "text"),
        ]);
        let problems = m.validate(dir.path()).join("\n");
        assert!(
            problems.contains("sample a: empty expected text"),
            "{problems}"
        );
        assert!(
            problems.contains("sample b: a blank has expected text"),
            "{problems}"
        );
    }

    #[test]
    fn provenance_and_licence_are_enforced() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = sample(dir.path(), "a", SampleKind::RewardTitle, "Forma Blueprint");
        a.license = Some(String::from("CC-BY-NC-4.0"));
        let mut m = manifest(vec![
            a,
            sample(dir.path(), "b", SampleKind::RewardTitle, "X"),
        ]);
        m.provenance = String::from(" ");
        m.samples[1].provenance = Some(String::from("elsewhere"));
        let problems = m.validate(dir.path()).join("\n");
        assert!(problems.contains("empty set provenance"), "{problems}");
        assert!(problems.contains("CC-BY-NC-4.0"), "{problems}");
        assert!(
            problems.contains("sample a: empty provenance"),
            "{problems}"
        );
        assert!(
            !problems.contains("sample b: empty provenance"),
            "{problems}"
        );
    }

    #[test]
    fn missing_and_altered_files_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manifest(vec![
            sample(dir.path(), "a", SampleKind::RewardTitle, "Forma Blueprint"),
            sample(dir.path(), "b", SampleKind::RewardTitle, "Forma Blueprint"),
        ]);
        std::fs::remove_file(dir.path().join("a.png")).unwrap();
        m.samples[1].sha256 = sha256_hex(b"other");
        let problems = m.validate(dir.path()).join("\n");
        assert!(
            problems.contains("sample a: a.png is missing"),
            "{problems}"
        );
        assert!(
            problems.contains("sample b: b.png does not match its hash"),
            "{problems}"
        );
    }

    #[test]
    fn ids_files_and_quantities_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let a = sample(dir.path(), "a", SampleKind::RewardTitle, "Forma Blueprint");
        let mut dup = a.clone();
        dup.quantity = Some(2);
        let problems = manifest(vec![a, dup]).validate(dir.path()).join("\n");
        assert!(problems.contains("duplicate sample id a"), "{problems}");
        assert!(problems.contains("file a.png is shared"), "{problems}");
        assert!(
            problems.contains("quantity belongs on quantity samples only"),
            "{problems}"
        );
    }

    #[test]
    fn crop_validation_switches_frames_and_checks_each_sample() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = Rgba::filled(100, 50, [0, 0, 0, 255]).unwrap();
        first.fill_rect([10, 5, 4, 2], [10, 20, 30, 255]);
        let first_bytes = first.encode_png().unwrap();
        std::fs::write(dir.path().join("first.png"), &first_bytes).unwrap();
        let second = Rgba::filled(100, 50, [90, 80, 70, 255]).unwrap();
        let second_bytes = second.encode_png().unwrap();
        std::fs::write(dir.path().join("second.png"), &second_bytes).unwrap();

        let mut m = manifest(
            ["a", "b", "c", "d"]
                .iter()
                .map(|id| sample(dir.path(), id, SampleKind::RewardTitle, "X"))
                .collect(),
        );
        m.frames[0].file = Some(String::from("first.png"));
        m.frames[0].sha256 = Some(sha256_hex(&first_bytes));
        let mut second_frame = frame();
        second_frame.id = String::from("second");
        second_frame.file = Some(String::from("second.png"));
        second_frame.sha256 = Some(sha256_hex(&second_bytes));
        m.frames.push(second_frame);
        for sample in &mut m.samples {
            sample.frame = Some(String::from("f"));
            sample.rect = Some([10, 5, 4, 2]);
            sample.resolution = [100, 50];
        }
        m.samples[2].frame = Some(String::from("second"));
        m.samples[2].sha256 = write_crop(dir.path(), "c.png", [90, 80, 70, 255]);
        assert_eq!(m.validate(dir.path()), Vec::<String>::new());

        m.samples[3].rect = Some([11, 5, 4, 2]);
        let problems = m.validate(dir.path());
        assert_eq!(
            problems,
            ["t: sample d: crop is not its frame's pixels at the rect"]
        );

        let broken = b"not a PNG";
        std::fs::write(dir.path().join("second.png"), broken).unwrap();
        m.frames[1].sha256 = Some(sha256_hex(broken));
        let problems = m.validate(dir.path()).join("\n");
        assert!(problems.contains("frame second: second.png:"), "{problems}");
        assert!(!problems.contains("sample c:"), "{problems}");
        assert!(problems.contains("sample d: crop is not"), "{problems}");
    }

    #[test]
    fn a_crop_must_be_its_frames_pixels_at_its_rect() {
        let dir = tempfile::tempdir().unwrap();
        let mut full = Rgba::filled(100, 50, [0, 0, 0, 255]).unwrap();
        full.fill_rect([10, 5, 4, 2], [10, 20, 30, 255]);
        let bytes = full.encode_png().unwrap();
        std::fs::write(dir.path().join("frame.png"), &bytes).unwrap();
        let mut m = manifest(vec![sample(dir.path(), "a", SampleKind::RewardTitle, "X")]);
        m.frames[0].file = Some(String::from("frame.png"));
        m.frames[0].sha256 = Some(sha256_hex(&bytes));
        m.samples[0].frame = Some(String::from("f"));
        m.samples[0].rect = Some([10, 5, 4, 2]);
        m.samples[0].resolution = [100, 50];
        assert_eq!(m.validate(dir.path()), Vec::<String>::new());
        m.samples[0].rect = Some([11, 5, 4, 2]);
        let problems = m.validate(dir.path()).join("\n");
        assert!(problems.contains("not its frame's pixels"), "{problems}");
    }
}
