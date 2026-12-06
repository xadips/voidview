//! Build reproducible sample sets from labelled images and plans.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::geometry::{
    basket_name_rect_in, basket_quantity_rect_in, kiosk_label_rect_in, reward_title_rect,
    reward_title_rect_in,
};
use crate::manifest::{
    BasketLabel, CardLabel, Frame, FrameKind, InterfaceMode, Manifest, ManifestError, Origin,
    Sample, SampleKind, TileLabel, sha256_hex,
};
use crate::pixels::{PixelError, Rect, Rgba};

#[derive(Debug, Error)]
pub enum IngestError {
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("{0}: {1}")]
    Json(PathBuf, serde_json::Error),
    #[error("{0}")]
    Plan(String),
    #[error(transparent)]
    Pixels(#[from] PixelError),
    #[error(transparent)]
    Manifest(#[from] ManifestError),
}

const PLAIN_QUANTITY_ROWS: usize = 2;

fn default_scale() -> u32 {
    100
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    pub set: String,
    pub license: String,
    pub provenance: String,
    #[serde(default)]
    pub frames: Vec<FramePlan>,
    #[serde(default)]
    pub crops: Vec<CropPlan>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Relay {
    pub from: String,
    pub from_cards: usize,
    pub take: Vec<usize>,
    pub size: [u32; 2],
    pub background: [u8; 4],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FramePlan {
    pub id: String,
    pub source: String,
    pub kind: FrameKind,
    #[serde(default = "default_origin")]
    pub origin: Origin,
    pub theme: String,
    #[serde(default = "default_scale")]
    pub scale: u32,
    #[serde(default, skip_serializing_if = "InterfaceMode::is_full")]
    pub interface: InterfaceMode,
    #[serde(default)]
    pub hdr: bool,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub masks: Vec<Rect>,
    #[serde(default = "yes")]
    pub keep_frame: bool,
    #[serde(default)]
    pub scroll_dy: i32,
    #[serde(default)]
    pub fill: Option<[u8; 4]>,
    #[serde(default)]
    pub size: Option<[u32; 2]>,
    #[serde(default)]
    pub relay: Option<Relay>,
    #[serde(default)]
    pub cards: Vec<String>,
    #[serde(default)]
    pub card_rects: Option<Vec<Rect>>,
    /// Tile labels as `(column, row, name)`.
    #[serde(default)]
    pub tiles: Vec<(usize, usize, String)>,
    /// Basket rows as `(name, quantity)`, from top to bottom.
    #[serde(default)]
    pub basket: Vec<(String, u32)>,
    #[serde(default)]
    pub blank_rects: Vec<Rect>,
    /// Reward title slots as `(card_count, zero-based slot)`.
    #[serde(default)]
    pub blank_cards: Vec<(usize, usize)>,
    #[serde(default)]
    pub blank_basket_rows: Vec<usize>,
    #[serde(default)]
    pub variants: Vec<[u32; 2]>,
}

fn default_origin() -> Origin {
    Origin::Real
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CropPlan {
    pub id: String,
    pub source: String,
    pub kind: SampleKind,
    pub expected: String,
    #[serde(default)]
    pub quantity: Option<u32>,
    pub resolution: [u32; 2],
    pub theme: String,
    #[serde(default = "default_scale")]
    pub scale: u32,
    #[serde(default)]
    pub hdr: bool,
    #[serde(default = "default_origin")]
    pub origin: Origin,
    #[serde(default)]
    pub prepared: bool,
    #[serde(default)]
    pub notes: String,
}

impl Plan {
    pub fn read(path: &Path) -> Result<Self, IngestError> {
        let bytes = std::fs::read(path).map_err(|e| IngestError::Io(path.to_path_buf(), e))?;
        serde_json::from_slice(&bytes).map_err(|e| IngestError::Json(path.to_path_buf(), e))
    }

    pub fn write(&self, path: &Path) -> Result<(), IngestError> {
        let mut text = serde_json::to_string_pretty(self)
            .map_err(|e| IngestError::Json(path.to_path_buf(), e))?;
        text.push('\n');
        std::fs::write(path, text).map_err(|e| IngestError::Io(path.to_path_buf(), e))
    }
}

struct Writer<'a> {
    dir: &'a Path,
    samples: Vec<Sample>,
}

impl Writer<'_> {
    fn save(&self, relative: &str, bytes: &[u8]) -> Result<String, IngestError> {
        let path = self.dir.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| IngestError::Io(parent.to_path_buf(), e))?;
        }
        std::fs::write(&path, bytes).map_err(|e| IngestError::Io(path, e))?;
        Ok(sha256_hex(bytes))
    }
}

struct Context<'a> {
    frame: &'a FramePlan,
    width: u32,
    height: u32,
    src_height: u32,
    origin: Origin,
    frame_id: Option<&'a str>,
    suffix: &'a str,
    notes: &'a str,
}

fn read_source(root: &Path, relative: &str) -> Result<(Vec<u8>, Rgba), IngestError> {
    let path = root.join(relative);
    let bytes = std::fs::read(&path).map_err(|e| IngestError::Io(path, e))?;
    let image = Rgba::decode_png(&bytes)?;
    Ok((bytes, image))
}

fn build_relay(root: &Path, relay: &Relay, cards: usize) -> Result<Rgba, IngestError> {
    if relay.take.len() != cards {
        return Err(IngestError::Plan(format!(
            "relay takes {} slots for {cards} cards",
            relay.take.len()
        )));
    }
    let (_, source) = read_source(root, &relay.from)?;
    let [w, h] = relay.size;
    let mut out = Rgba::filled(w, h, relay.background)?;
    for (slot, take) in relay.take.iter().enumerate() {
        let from = reward_title_rect(relay.from_cards, *take, source.width(), source.height())
            .ok_or_else(|| {
                IngestError::Plan(String::from("relay slot outside the source layout"))
            })?;
        let to = reward_title_rect(cards, slot, w, h)
            .ok_or_else(|| IngestError::Plan(String::from("relay slot outside the new layout")))?;
        out.paste(&source.crop(from)?, to[0], to[1]);
    }
    Ok(out)
}

fn cut(
    w: &mut Writer<'_>,
    image: &Rgba,
    ctx: &Context<'_>,
    name: &str,
    rect: Rect,
    label: (SampleKind, String, Option<u32>),
) -> Result<(), IngestError> {
    let (kind, expected, quantity) = label;
    let id = format!("{}-{name}{}", ctx.frame.id, ctx.suffix);
    let file = format!("crops/{id}.png");
    let bytes = image.crop(rect)?.encode_png()?;
    let sha256 = w.save(&file, &bytes)?;
    w.samples.push(Sample {
        id,
        file,
        sha256,
        kind,
        expected,
        quantity,
        frame: ctx.frame_id.map(str::to_owned),
        rect: ctx.frame_id.map(|_| rect),
        resolution: [ctx.width, ctx.height],
        theme: ctx.frame.theme.clone(),
        scale: ctx.frame.scale,
        hdr: ctx.frame.hdr,
        origin: ctx.origin,
        prepared: false,
        notes: ctx.notes.to_owned(),
        provenance: None,
        license: None,
    });
    Ok(())
}

type Labels = (Vec<CardLabel>, Vec<TileLabel>, Vec<BasketLabel>);

fn cut_frame(w: &mut Writer<'_>, image: &Rgba, ctx: &Context<'_>) -> Result<Labels, IngestError> {
    let (fw, fh) = (image.width(), image.height());
    let fp = ctx.frame;
    let missing =
        |what: &str| IngestError::Plan(format!("frame {}: {what} outside the layout", fp.id));
    let interface = fp.interface.interface(fp.scale);
    let mut cards = Vec::new();
    for (slot, name) in fp.cards.iter().enumerate() {
        let rect = match (&fp.card_rects, ctx.suffix.is_empty()) {
            (Some(rects), true) => *rects.get(slot).ok_or_else(|| missing("card rect"))?,
            _ => reward_title_rect_in(interface, fp.cards.len(), slot, fw, fh)
                .ok_or_else(|| missing("card"))?,
        };
        cut(
            w,
            image,
            ctx,
            &format!("card{slot}"),
            rect,
            (SampleKind::RewardTitle, name.clone(), None),
        )?;
        cards.push(CardLabel {
            slot,
            name: name.clone(),
            rect,
        });
    }
    let mut tiles = Vec::new();
    for (col, row, name) in &fp.tiles {
        let rect = kiosk_label_rect_in(
            interface,
            fw,
            fh,
            *col,
            *row,
            scaled_dy(fp.scroll_dy, fh, ctx.src_height),
        )
        .ok_or_else(|| missing("tile"))?;
        cut(
            w,
            image,
            ctx,
            &format!("c{col}r{row}"),
            rect,
            (SampleKind::KioskLabel, name.clone(), None),
        )?;
        tiles.push(TileLabel {
            col: *col,
            row: *row,
            name: name.clone(),
            rect,
        });
    }
    let mut basket = Vec::new();
    for (index, (name, quantity)) in fp.basket.iter().enumerate() {
        let name_rect =
            basket_name_rect_in(interface, fw, fh, index).ok_or_else(|| missing("basket row"))?;
        let quantity_rect = basket_quantity_rect_in(interface, fw, fh, index)
            .ok_or_else(|| missing("basket row"))?;
        cut(
            w,
            image,
            ctx,
            &format!("basket{index}-name"),
            name_rect,
            (SampleKind::BasketName, name.clone(), None),
        )?;
        // The wide lane carries tile art, so its crops are large: keep every stacked row and the
        // first PLAIN_QUANTITY_ROWS unstacked ones (the rest add nothing the name lane lacks).
        if *quantity > 1 || index < PLAIN_QUANTITY_ROWS {
            let line = if *quantity > 1 {
                format!("{quantity} X {name}")
            } else {
                name.clone()
            };
            cut(
                w,
                image,
                ctx,
                &format!("basket{index}-qty"),
                quantity_rect,
                (SampleKind::Quantity, line, Some(*quantity)),
            )?;
        }
        basket.push(BasketLabel {
            index,
            name: name.clone(),
            quantity: *quantity,
            name_rect,
            quantity_rect,
        });
    }
    cut_blanks(w, image, ctx)?;
    Ok((cards, tiles, basket))
}

fn cut_blanks(w: &mut Writer<'_>, image: &Rgba, ctx: &Context<'_>) -> Result<(), IngestError> {
    let (fw, fh) = (image.width(), image.height());
    let fp = ctx.frame;
    let missing =
        |what: &str| IngestError::Plan(format!("frame {}: {what} outside the layout", fp.id));
    let interface = fp.interface.interface(fp.scale);
    // Hand-picked rectangles are for the source frame only; variants cut the geometry.
    let mut blanks = if ctx.suffix.is_empty() {
        fp.blank_rects.clone()
    } else {
        Vec::new()
    };
    for (cards_n, slot) in &fp.blank_cards {
        blanks.push(
            reward_title_rect_in(interface, *cards_n, *slot, fw, fh)
                .ok_or_else(|| missing("blank card"))?,
        );
    }
    for row in &fp.blank_basket_rows {
        blanks.push(
            basket_name_rect_in(interface, fw, fh, *row)
                .ok_or_else(|| missing("blank basket row"))?,
        );
    }
    for (n, rect) in blanks.into_iter().enumerate() {
        cut(
            w,
            image,
            ctx,
            &format!("blank{n}"),
            rect,
            (SampleKind::Blank, String::new(), None),
        )?;
    }
    Ok(())
}

/// The plan's scroll phase is in pixels of the source frame; a resampled variant scales it.
fn scaled_dy(dy: i32, height: u32, src_height: u32) -> i32 {
    (dy as f32 * height as f32 / src_height.max(1) as f32).round() as i32
}

pub fn run(plan: &Plan, source_root: &Path, out: &Path) -> Result<Manifest, IngestError> {
    if plan.set.trim().is_empty()
        || plan.set == "."
        || plan.set == ".."
        || plan.set.contains(['/', '\\'])
    {
        return Err(IngestError::Plan(format!(
            "invalid set name {:?}",
            plan.set
        )));
    }
    check_unique_sample_ids(plan)?;
    let dir = out.join(&plan.set);
    let parent = dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|error| IngestError::Io(parent.to_path_buf(), error))?;
    let prefix = format!(".{}.tmp-", plan.set);
    let mut builder = tempfile::Builder::new();
    builder.prefix(&prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o777));
    }
    let temp = builder
        .tempdir_in(parent)
        .map_err(|error| IngestError::Io(parent.to_path_buf(), error))?;
    let mut writer = Writer {
        dir: temp.path(),
        samples: Vec::new(),
    };
    let mut frames = Vec::new();
    for fp in &plan.frames {
        frames.push(ingest_frame(fp, source_root, &mut writer)?);
    }
    for cp in &plan.crops {
        let (bytes, image) = read_source(source_root, &cp.source)?;
        let file = format!("crops/{}.png", cp.id);
        let sha256 = writer.save(&file, &bytes)?;
        let _ = image;
        writer.samples.push(Sample {
            id: cp.id.clone(),
            file,
            sha256,
            kind: cp.kind,
            expected: cp.expected.clone(),
            quantity: cp.quantity,
            frame: None,
            rect: None,
            resolution: cp.resolution,
            theme: cp.theme.clone(),
            scale: cp.scale,
            hdr: cp.hdr,
            origin: cp.origin,
            prepared: cp.prepared,
            notes: cp.notes.clone(),
            provenance: None,
            license: None,
        });
    }
    let manifest = Manifest {
        set: plan.set.clone(),
        license: plan.license.clone(),
        provenance: plan.provenance.clone(),
        frames,
        samples: writer.samples,
    };
    manifest.write(temp.path())?;
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(IngestError::Io(dir, e)),
    }
    std::fs::rename(temp.path(), &dir).map_err(|e| IngestError::Io(dir, e))?;
    let _ = temp.keep();
    Ok(manifest)
}

fn ingest_frame(
    fp: &FramePlan,
    source_root: &Path,
    writer: &mut Writer<'_>,
) -> Result<Frame, IngestError> {
    let (verbatim, mut image) = if let Some(relay) = &fp.relay {
        (None, build_relay(source_root, relay, fp.cards.len())?)
    } else if let Some(fill) = fp.fill {
        let [w, h] = fp
            .size
            .ok_or_else(|| IngestError::Plan(format!("frame {}: fill needs a size", fp.id)))?;
        (None, Rgba::filled(w, h, fill)?)
    } else {
        let (bytes, image) = read_source(source_root, &fp.source)?;
        (Some(bytes), image)
    };
    for mask in &fp.masks {
        image.fill_rect(*mask, [0, 0, 0, 255]);
    }
    let (file, sha256) = if fp.keep_frame {
        let relative = format!("frames/{}.png", fp.id);
        // An unmasked source stays as it came unless re-encoding (which also drops metadata
        // and an opaque alpha channel) is smaller; the pixels are the same either way.
        let encoded = image.encode_png()?;
        let bytes = match (&verbatim, fp.masks.is_empty()) {
            (Some(bytes), true) if bytes.len() <= encoded.len() => bytes.clone(),
            _ => encoded,
        };
        let sha = writer.save(&relative, &bytes)?;
        (Some(relative), Some(sha))
    } else {
        (None, None)
    };
    let ctx = Context {
        frame: fp,
        width: image.width(),
        height: image.height(),
        src_height: image.height(),
        origin: fp.origin,
        frame_id: fp.keep_frame.then_some(fp.id.as_str()),
        suffix: "",
        notes: &fp.notes,
    };
    let (cards, tiles, basket) = cut_frame(writer, &image, &ctx)?;
    let frame = Frame {
        id: fp.id.clone(),
        file,
        sha256,
        width: image.width(),
        height: image.height(),
        kind: fp.kind,
        origin: fp.origin,
        theme: fp.theme.clone(),
        scale: fp.scale,
        interface: fp.interface,
        hdr: fp.hdr,
        source: fp.source.clone(),
        masks: fp.masks.clone(),
        notes: fp.notes.clone(),
        cards,
        tiles,
        basket,
        scroll_dy: fp.scroll_dy,
    };
    for [vw, vh] in &fp.variants {
        let resized = image.resize(*vw, *vh)?;
        let suffix = format!("@{vh}p");
        let notes = format!(
            "{}Catmull-Rom resample of the {}x{} frame to {vw}x{vh}, not a native render.",
            if fp.notes.is_empty() {
                String::new()
            } else {
                format!("{} ", fp.notes)
            },
            image.width(),
            image.height()
        );
        let vctx = Context {
            frame: fp,
            width: *vw,
            height: *vh,
            src_height: image.height(),
            origin: Origin::Derived,
            frame_id: None,
            suffix: &suffix,
            notes: &notes,
        };
        cut_frame(writer, &resized, &vctx)?;
    }

    Ok(frame)
}

fn check_unique_sample_ids(plan: &Plan) -> Result<(), IngestError> {
    let mut seen = std::collections::BTreeSet::new();
    let mut push = |id: String| -> Result<(), IngestError> {
        if !seen.insert(id.clone()) {
            return Err(IngestError::Plan(format!("duplicate sample id {id}")));
        }
        Ok(())
    };
    for fp in &plan.frames {
        let suffixes = std::iter::once(String::new())
            .chain(fp.variants.iter().map(|[_, vh]| format!("@{vh}p")));
        for suffix in suffixes {
            for slot in 0..fp.cards.len() {
                push(format!("{}-card{slot}{suffix}", fp.id))?;
            }
            for (col, row, _) in &fp.tiles {
                push(format!("{}-c{col}r{row}{suffix}", fp.id))?;
            }
            for (index, (_, quantity)) in fp.basket.iter().enumerate() {
                push(format!("{}-basket{index}-name{suffix}", fp.id))?;
                if *quantity > 1 || index < PLAIN_QUANTITY_ROWS {
                    push(format!("{}-basket{index}-qty{suffix}", fp.id))?;
                }
            }
            let blank_count = if suffix.is_empty() {
                fp.blank_rects.len()
            } else {
                0
            } + fp.blank_cards.len()
                + fp.blank_basket_rows.len();
            for n in 0..blank_count {
                push(format!("{}-blank{n}{suffix}", fp.id))?;
            }
        }
    }
    for cp in &plan.crops {
        push(cp.id.clone())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_plan(id: &str) -> FramePlan {
        FramePlan {
            id: id.to_owned(),
            source: String::from("frame.png"),
            kind: FrameKind::Reward,
            origin: Origin::Real,
            theme: String::from("teal"),
            scale: 100,
            interface: InterfaceMode::Full,
            hdr: false,
            notes: String::new(),
            masks: Vec::new(),
            keep_frame: true,
            scroll_dy: 0,
            fill: None,
            size: None,
            relay: None,
            cards: Vec::new(),
            card_rects: None,
            tiles: Vec::new(),
            basket: Vec::new(),
            blank_rects: Vec::new(),
            blank_cards: Vec::new(),
            blank_basket_rows: Vec::new(),
            variants: Vec::new(),
        }
    }

    fn plan(frames: Vec<FramePlan>) -> Plan {
        Plan {
            set: String::from("t"),
            license: String::from("GPL-3.0-only"),
            provenance: String::from("test"),
            frames,
            crops: Vec::new(),
        }
    }

    /// A 1920x1080 frame whose four reward title bands differ, so a misplaced crop is visible.
    fn write_reward_source(root: &Path) {
        let mut image = Rgba::filled(1920, 1080, [10, 10, 10, 255]).unwrap();
        for slot in 0..4 {
            let rect = reward_title_rect(4, slot, 1920, 1080).unwrap();
            image.fill_rect(rect, [60 + 40 * slot as u8, 0, 0, 255]);
        }
        std::fs::write(root.join("frame.png"), image.encode_png().unwrap()).unwrap();
    }

    #[test]
    fn reward_cards_are_cut_at_the_geometry_and_validate() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        write_reward_source(src.path());
        let mut fp = frame_plan("r4");
        fp.cards = [
            "A Prime Barrel",
            "B Prime Stock",
            "C Prime Blade",
            "D Prime Handle",
        ]
        .map(String::from)
        .to_vec();
        fp.blank_rects = vec![[0, 0, 200, 60]];
        let manifest = run(&plan(vec![fp]), src.path(), out.path()).unwrap();
        assert_eq!(manifest.samples.len(), 5);
        assert_eq!(manifest.frames[0].cards[2].rect, [962, 408, 240, 58]);
        let set_dir = out.path().join("t");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ordinary = out.path().join("ordinary");
            std::fs::create_dir(&ordinary).unwrap();
            assert_eq!(
                std::fs::metadata(&set_dir).unwrap().permissions().mode() & 0o777,
                std::fs::metadata(&ordinary).unwrap().permissions().mode() & 0o777
            );
        }
        assert_eq!(manifest.validate(&set_dir), Vec::<String>::new());
        let crop =
            Rgba::decode_png(&std::fs::read(set_dir.join(&manifest.samples[2].file)).unwrap())
                .unwrap();
        assert_eq!(&crop.data()[..4], &[140, 0, 0, 255]);
        assert_eq!(manifest.samples[4].kind, SampleKind::Blank);
        assert_eq!(Manifest::read(&set_dir).unwrap(), manifest);
    }

    #[test]
    fn masks_blank_the_stored_frame_but_a_clean_frame_is_copied_verbatim() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        write_reward_source(src.path());
        let original = std::fs::read(src.path().join("frame.png")).unwrap();
        let mut plain = frame_plan("plain");
        plain.cards = vec![String::from("A Prime Barrel")];
        let mut masked = frame_plan("masked");
        masked.cards = vec![String::from("A Prime Barrel")];
        masked.masks = vec![[0, 600, 400, 100]];
        let manifest = run(&plan(vec![plain, masked]), src.path(), out.path()).unwrap();
        let set_dir = out.path().join("t");
        assert_eq!(
            std::fs::read(set_dir.join("frames/plain.png")).unwrap(),
            original
        );
        let stored =
            Rgba::decode_png(&std::fs::read(set_dir.join("frames/masked.png")).unwrap()).unwrap();
        assert_eq!(
            &stored.data()[(650 * 1920 + 10) * 4..][..4],
            &[0, 0, 0, 255]
        );
        assert_eq!(manifest.frames[1].masks, vec![[0, 600, 400, 100]]);
        assert_eq!(manifest.validate(&set_dir), Vec::<String>::new());
    }

    #[test]
    fn kiosk_labels_and_basket_rows_become_samples_with_quantities() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let image = Rgba::filled(1920, 1080, [20, 30, 40, 255]).unwrap();
        std::fs::write(src.path().join("frame.png"), image.encode_png().unwrap()).unwrap();
        let mut fp = frame_plan("k");
        fp.kind = FrameKind::Kiosk;
        fp.tiles = vec![
            (0, 0, String::from("Titania Prime Systems Blueprint")),
            (5, 2, String::from("Cedo Prime Receiver")),
        ];
        fp.basket = vec![
            (String::from("Braton Prime Receiver"), 1),
            (String::from("Kompressa Prime Barrel"), 2),
            (String::from("Cedo Prime Receiver"), 1),
        ];
        fp.blank_basket_rows = vec![9];
        let manifest = run(&plan(vec![fp]), src.path(), out.path()).unwrap();
        let by_id = |id: &str| manifest.samples.iter().find(|s| s.id == id).unwrap();
        assert_eq!(by_id("k-c0r0").rect, Some([76, 321, 190, 68]));
        assert_eq!(by_id("k-c5r2").kind, SampleKind::KioskLabel);
        assert_eq!(by_id("k-basket1-name").expected, "Kompressa Prime Barrel");
        assert_eq!(
            by_id("k-basket1-qty").expected,
            "2 X Kompressa Prime Barrel"
        );
        assert_eq!(by_id("k-basket1-qty").quantity, Some(2));
        assert_eq!(by_id("k-basket0-qty").quantity, Some(1));
        assert!(manifest.samples.iter().all(|s| s.id != "k-basket2-qty"));
        assert_eq!(by_id("k-basket2-name").expected, "Cedo Prime Receiver");
        assert_eq!(by_id("k-blank0").kind, SampleKind::Blank);
        assert_eq!(manifest.frames[0].basket.len(), 3);
        assert_eq!(
            manifest.validate(&out.path().join("t")),
            Vec::<String>::new()
        );
    }

    #[test]
    fn variants_keep_crops_only_and_say_they_are_derived() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        write_reward_source(src.path());
        let mut fp = frame_plan("r4");
        fp.cards = vec![String::from("A Prime Barrel")];
        fp.variants = vec![[3840, 2160]];
        let manifest = run(&plan(vec![fp]), src.path(), out.path()).unwrap();
        let derived = manifest
            .samples
            .iter()
            .find(|s| s.id == "r4-card0@2160p")
            .unwrap();
        assert_eq!(derived.origin, Origin::Derived);
        assert_eq!(derived.resolution, [3840, 2160]);
        assert_eq!(derived.frame, None);
        assert!(derived.notes.contains("resample"));
        assert_eq!(manifest.frames.len(), 1);
        assert!(!out.path().join("t/frames").join("r4@2160p.png").exists());
        assert_eq!(
            manifest.validate(&out.path().join("t")),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_relay_lays_real_strips_at_the_new_layout_and_a_fill_is_flat() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        write_reward_source(src.path());
        let mut one = frame_plan("one");
        one.source = String::from("synthetic: slot 2 re-laid as a lone card");
        one.origin = Origin::Synthetic;
        one.cards = vec![String::from("C Prime Blade")];
        one.relay = Some(Relay {
            from: String::from("frame.png"),
            from_cards: 4,
            take: vec![2],
            size: [1920, 1080],
            background: [10, 10, 10, 255],
        });
        let mut blank = frame_plan("blank");
        blank.source = String::from("synthetic: flat black");
        blank.kind = FrameKind::Blank;
        blank.origin = Origin::Synthetic;
        blank.fill = Some([0, 0, 0, 255]);
        blank.size = Some([1920, 1080]);
        blank.blank_cards = vec![(4, 0), (4, 3)];
        let manifest = run(&plan(vec![one, blank]), src.path(), out.path()).unwrap();
        let lone = manifest
            .samples
            .iter()
            .find(|s| s.id == "one-card0")
            .unwrap();
        let crop = Rgba::decode_png(&std::fs::read(out.path().join("t").join(&lone.file)).unwrap())
            .unwrap();
        // Slot 2's strip colour, now at the single-card position.
        assert_eq!(&crop.data()[..4], &[140, 0, 0, 255]);
        assert_eq!(lone.rect, Some([841, 408, 240, 58]));
        assert_eq!(
            manifest
                .samples
                .iter()
                .filter(|s| s.kind == SampleKind::Blank)
                .count(),
            2
        );
        assert_eq!(
            manifest.validate(&out.path().join("t")),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_relay_with_the_wrong_slot_count_is_refused() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        write_reward_source(src.path());
        let mut fp = frame_plan("bad");
        fp.cards = vec![
            String::from("A Prime Barrel"),
            String::from("B Prime Stock"),
        ];
        fp.relay = Some(Relay {
            from: String::from("frame.png"),
            from_cards: 4,
            take: vec![0],
            size: [1920, 1080],
            background: [0, 0, 0, 255],
        });
        assert!(matches!(
            run(&plan(vec![fp]), src.path(), out.path()),
            Err(IngestError::Plan(_))
        ));
    }

    #[test]
    fn precut_crops_are_copied_with_their_labels() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let strip = Rgba::filled(80, 20, [200, 190, 120, 255]).unwrap();
        std::fs::write(src.path().join("strip.png"), strip.encode_png().unwrap()).unwrap();
        let mut p = plan(Vec::new());
        p.crops = vec![CropPlan {
            id: String::from("strip"),
            source: String::from("strip.png"),
            kind: SampleKind::RewardTitle,
            expected: String::from("Epitaph Prime Receiver"),
            quantity: None,
            resolution: [1920, 1080],
            theme: String::from("gold"),
            scale: 100,
            hdr: false,
            origin: Origin::Real,
            prepared: false,
            notes: String::new(),
        }];
        let manifest = run(&p, src.path(), out.path()).unwrap();
        assert_eq!(manifest.samples[0].expected, "Epitaph Prime Receiver");
        assert_eq!(
            manifest.validate(&out.path().join("t")),
            Vec::<String>::new()
        );
    }

    #[test]
    fn failed_rebuild_leaves_the_previous_set_untouched() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        write_reward_source(src.path());
        let mut initial = frame_plan("r4");
        initial.cards = vec![String::from("A Prime Barrel")];
        let expected_manifest = run(&plan(vec![initial.clone()]), src.path(), out.path()).unwrap();
        let set_dir = out.path().join("t");
        let frame_bytes = std::fs::read(set_dir.join("frames/r4.png")).unwrap();
        let crop_bytes = std::fs::read(set_dir.join("crops/r4-card0.png")).unwrap();
        let manifest_bytes = std::fs::read(set_dir.join("manifest.json")).unwrap();

        let mut missing = frame_plan("r2");
        missing.source = String::from("missing.png");
        missing.cards = vec![String::from("B Prime Stock")];
        assert!(matches!(
            run(&plan(vec![initial, missing]), src.path(), out.path()),
            Err(IngestError::Io(_, _))
        ));

        let entries: Vec<_> = std::fs::read_dir(out.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec![String::from("t")]);
        assert_eq!(Manifest::read(&set_dir).unwrap(), expected_manifest);
        assert_eq!(expected_manifest.validate(&set_dir), Vec::<String>::new());
        assert_eq!(
            std::fs::read(set_dir.join("frames/r4.png")).unwrap(),
            frame_bytes
        );
        assert_eq!(
            std::fs::read(set_dir.join("crops/r4-card0.png")).unwrap(),
            crop_bytes
        );
        assert_eq!(
            std::fs::read(set_dir.join("manifest.json")).unwrap(),
            manifest_bytes
        );
    }

    #[test]
    fn duplicate_sample_ids_from_same_height_variants_are_refused() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        write_reward_source(src.path());
        let mut fp = frame_plan("r4");
        fp.cards = vec![String::from("A Prime Barrel")];
        fp.variants = vec![[1920, 720], [1280, 720]];
        let Err(IngestError::Plan(msg)) = run(&plan(vec![fp]), src.path(), out.path()) else {
            panic!("expected duplicate sample id error");
        };
        assert!(msg.contains("r4-card0@720p"), "{msg}");
        assert!(!out.path().join("t").exists());
    }
}
