//! Streams the canonical catalogue while retaining only the fields needed by the index.
use std::{
    fmt,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, Write},
    marker::PhantomData,
    path::Path,
};

use atomicwrites::{AtomicFile, OverwriteBehavior};
use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{CatalogCacheError, CatalogFetch, catalog_source::MAX_CATALOG_BYTES};

pub(super) const FILE_NAME: &str = "catalog-generation.json";

#[derive(Clone, Copy)]
pub(super) enum GenerationKind {
    Items,
    Relics,
}

impl GenerationKind {
    fn filename(self) -> &'static str {
        match self {
            Self::Items => FILE_NAME,
            Self::Relics => "relic-generation.json",
        }
    }

    fn hash_file(self) -> bool {
        matches!(self, Self::Items)
    }
}

pub(super) struct CanonicalCatalog(Option<BufWriter<File>>);

impl CanonicalCatalog {
    fn new(directory: &Path) -> Self {
        Self(
            fs::create_dir_all(directory)
                .and_then(|()| tempfile::tempfile_in(directory))
                .ok()
                .map(BufWriter::new),
        )
    }

    fn write(&mut self, write: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>) {
        // Keep validating on spool failure so an invalid download can still fall back.
        if let Some(writer) = &mut self.0
            && write(writer).is_err()
        {
            self.0 = None;
        }
    }

    fn into_reader(self) -> io::Result<File> {
        let mut file = self
            .0
            .ok_or_else(|| io::Error::other("catalogue spool unavailable"))?
            .into_inner()?;
        file.rewind()?;
        Ok(file)
    }
}

/// `io::Write` adapter feeding a SHA-256 hasher (sha2 0.11 no longer implements `Write`).
pub(crate) struct DigestWriter<'a>(pub(crate) &'a mut Sha256);

impl Write for DigestWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

enum RowTarget<'a> {
    Download(&'a mut CanonicalCatalog),
    Legacy(BufWriter<DigestWriter<'a>>),
}

impl RowTarget<'_> {
    fn write(&mut self, write: impl FnOnce(&mut dyn Write) -> io::Result<()>) -> io::Result<()> {
        match self {
            Self::Download(canonical) => {
                canonical.write(|writer| write(writer));
                Ok(())
            }
            Self::Legacy(digest) => write(digest),
        }
    }
}

struct RowWriter<'a, T>(RowTarget<'a>, PhantomData<T>);

impl<'de, T: serde::de::DeserializeOwned> Visitor<'de> for RowWriter<'_, T> {
    type Value = Vec<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an array of catalogue items")
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut items = Vec::new();
        let mut separator = &b""[..];
        self.0
            .write(|writer| writer.write_all(b"["))
            .map_err(de::Error::custom)?;
        while let Some(value) = seq.next_element::<Value>()? {
            self.0
                .write(|writer| {
                    writer.write_all(separator)?;
                    serde_json::to_writer(writer, &value).map_err(io::Error::from)
                })
                .map_err(de::Error::custom)?;
            separator = b",";
            if let RowTarget::Legacy(_) = self.0 {
                // Older generations decode typed items from Value, which collapses duplicates.
                items.push(serde_json::from_value(value).map_err(de::Error::custom)?);
            }
        }
        self.0
            .write(|writer| {
                writer.write_all(b"]")?;
                writer.flush()
            })
            .map_err(de::Error::custom)?;
        Ok(items)
    }
}

struct SpoolReader<'a, R> {
    body: R,
    spool: &'a mut CanonicalCatalog,
}

impl<R: Read> Read for SpoolReader<'_, R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let count = self.body.read(bytes)?;
        self.spool.write(|writer| writer.write_all(&bytes[..count]));
        Ok(count)
    }
}

const READ_BUFFER_SIZE: usize = 64 * 1024;

pub(super) fn parse_download<T: serde::de::DeserializeOwned>(
    body: impl Read,
    directory: &Path,
    bytes_read: &mut u64,
) -> Result<(CanonicalCatalog, Vec<T>), CatalogFetch> {
    const READ_LIMIT: u64 = (MAX_CATALOG_BYTES + 1) as u64;
    let mut body = body.take(READ_LIMIT);
    let mut raw = CanonicalCatalog::new(directory);
    let reader = BufReader::with_capacity(
        READ_BUFFER_SIZE,
        SpoolReader {
            body: &mut body,
            spool: &mut raw,
        },
    );
    // Decode the original body so duplicate known fields are rejected as before.
    let items = serde_json::from_reader(reader);
    *bytes_read = bytes_read.saturating_add(READ_LIMIT - body.limit());
    if body.limit() == 0 {
        return Err(CatalogFetch::TooLarge);
    }
    let items = items.map_err(|_| CatalogFetch::Unavailable)?;

    // Canonicalize the same bytes using the independent Value parser. An unusable
    // spool is reported by store after the index has been validated.
    let Ok(raw) = raw.into_reader() else {
        return Ok((CanonicalCatalog(None), items));
    };
    let mut canonical = CanonicalCatalog::new(directory);
    let mut deserializer =
        serde_json::Deserializer::from_reader(BufReader::with_capacity(READ_BUFFER_SIZE, raw));
    deserializer
        .deserialize_seq(RowWriter::<T>(
            RowTarget::Download(&mut canonical),
            PhantomData,
        ))
        .and_then(|_| deserializer.end())
        .map_err(|_| CatalogFetch::Unavailable)?;
    Ok((canonical, items))
}

struct HashStream<T> {
    stream: T,
    digest: Option<Sha256>,
}

impl<T> HashStream<T> {
    fn new(stream: T, hash: bool) -> Self {
        Self {
            stream,
            digest: hash.then(Sha256::new),
        }
    }
}

impl<T: Read> Read for HashStream<T> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let count = self.stream.read(bytes)?;
        if let Some(digest) = &mut self.digest {
            digest.update(&bytes[..count]);
        }
        Ok(count)
    }
}

impl<T: Write> Write for HashStream<T> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.stream.write(bytes)?;
        if let Some(digest) = &mut self.digest {
            digest.update(&bytes[..count]);
        }
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

pub(super) fn store(
    catalog: CanonicalCatalog,
    directory: &Path,
    fetched_unix: u64,
    kind: GenerationKind,
    snapshot_date: Option<&str>,
) -> Result<Option<[u8; 32]>, CatalogCacheError> {
    let mut catalog = catalog
        .into_reader()
        .map_err(|_| CatalogCacheError::CacheWrite)?;
    AtomicFile::new(
        directory.join(kind.filename()),
        OverwriteBehavior::AllowOverwrite,
    )
    .write(|file| -> io::Result<Option<[u8; 32]>> {
        let mut generation = HashStream::new(file, kind.hash_file());
        write!(generation, "{{\"fetched_unix\":{fetched_unix},\"catalog\":")?;
        let mut canonical = HashStream::new(&mut generation, true);
        canonical
            .digest
            .as_mut()
            .unwrap()
            .update(fetched_unix.to_le_bytes());
        io::copy(&mut catalog, &mut canonical)?;
        let content_hash = dated_hash(canonical.digest.unwrap(), snapshot_date);
        write!(generation, ",\"content_hash\":\"{content_hash}\"")?;
        if let Some(date) = snapshot_date {
            write!(generation, ",\"snapshot_date\":")?;
            serde_json::to_writer(&mut generation, date)?;
        }
        write!(generation, "}}")?;
        generation.stream.sync_all()?;
        Ok(generation.digest.map(|digest| digest.finalize().into()))
    })
    .map_err(|_| CatalogCacheError::CacheWrite)
}

// The first pass finds the timestamp wherever it appears. The second pass
// hashes the canonical rows with that timestamp, without requiring writable storage.
#[derive(Deserialize)]
struct LegacyMetadata {
    fetched_unix: u64,
    #[serde(rename = "catalog")]
    _catalog: IgnoredAny,
    #[serde(rename = "content_hash")]
    _content_hash: String,
    #[serde(default, rename = "snapshot_date")]
    snapshot_date: Option<String>,
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum LegacyField {
    FetchedUnix,
    Catalog,
    ContentHash,
    SnapshotDate,
    #[serde(other)]
    Unknown,
}

struct LegacyEnvelope<T> {
    fetched_unix: u64,
    items: Vec<T>,
    content_hash: String,
}

struct LegacyRows<'a, T>(&'a mut Sha256, PhantomData<T>);

impl<'de, T: serde::de::DeserializeOwned> DeserializeSeed<'de> for LegacyRows<'_, T> {
    type Value = Vec<T>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_seq(RowWriter::<T>(
            RowTarget::Legacy(BufWriter::new(DigestWriter(self.0))),
            PhantomData,
        ))
    }
}

impl<'de, T: serde::de::DeserializeOwned> Visitor<'de> for LegacyRows<'_, T> {
    type Value = LegacyEnvelope<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a catalogue generation")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        // The metadata pass already checked for duplicates and validated the snapshot date.
        let mut fetched_unix = None;
        let mut items = None;
        let mut content_hash = None;
        while let Some(field) = map.next_key()? {
            match field {
                LegacyField::FetchedUnix => fetched_unix = Some(map.next_value()?),
                LegacyField::Catalog if items.is_some() => {
                    return Err(de::Error::duplicate_field("catalog"));
                }
                LegacyField::Catalog => {
                    items = Some(map.next_value_seed(LegacyRows::<T>(self.0, PhantomData))?)
                }
                LegacyField::ContentHash => content_hash = Some(map.next_value()?),
                LegacyField::SnapshotDate | LegacyField::Unknown => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(LegacyEnvelope {
            fetched_unix: fetched_unix.ok_or_else(|| de::Error::missing_field("fetched_unix"))?,
            items: items.ok_or_else(|| de::Error::missing_field("catalog"))?,
            content_hash: content_hash.ok_or_else(|| de::Error::missing_field("content_hash"))?,
        })
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let fetched_unix = seq
            .next_element()?
            .ok_or_else(|| de::Error::invalid_length(0, &self))?;
        let items = seq
            .next_element_seed(LegacyRows::<T>(&mut *self.0, PhantomData))?
            .ok_or_else(|| de::Error::invalid_length(1, &self))?;
        let content_hash = seq
            .next_element()?
            .ok_or_else(|| de::Error::invalid_length(2, &self))?;
        seq.next_element::<Option<String>>()?;
        Ok(LegacyEnvelope {
            fetched_unix,
            items,
            content_hash,
        })
    }
}

pub(super) struct LoadedGeneration<T> {
    pub fetched_unix: u64,
    pub snapshot_date: Option<String>,
    pub source_hash: Option<[u8; 32]>,
    pub items: Vec<T>,
}

pub(super) fn load<T: serde::de::DeserializeOwned>(
    directory: &Path,
    bytes_read: &mut u64,
    kind: GenerationKind,
) -> Result<LoadedGeneration<T>, CatalogCacheError> {
    let unavailable = |_| CatalogCacheError::Unavailable;
    let mut file = File::open(directory.join(kind.filename())).map_err(unavailable)?;
    let mut input = (&mut file).take(u64::MAX);
    let metadata = serde_json::from_reader(BufReader::with_capacity(READ_BUFFER_SIZE, &mut input));
    *bytes_read = bytes_read.saturating_add(u64::MAX - input.limit());
    let metadata: LegacyMetadata = metadata.map_err(|_| CatalogCacheError::Unavailable)?;
    file.rewind().map_err(unavailable)?;

    let mut digest = Sha256::new();
    digest.update(metadata.fetched_unix.to_le_bytes());
    let mut source = HashStream::new(file, kind.hash_file());
    let mut deserializer = serde_json::Deserializer::from_reader(BufReader::with_capacity(
        READ_BUFFER_SIZE,
        &mut source,
    ));
    let envelope = deserializer
        .deserialize_struct(
            "Generation",
            &["fetched_unix", "catalog", "content_hash", "snapshot_date"],
            LegacyRows::<T>(&mut digest, PhantomData),
        )
        .and_then(|envelope| deserializer.end().map(|()| envelope))
        .map_err(|_| CatalogCacheError::Unavailable)?;
    if envelope.fetched_unix != metadata.fetched_unix
        || envelope.content_hash
            != dated_hash(
                digest,
                if matches!(kind, GenerationKind::Relics) {
                    metadata.snapshot_date.as_deref()
                } else {
                    None
                },
            )
    {
        return Err(CatalogCacheError::Unavailable);
    }
    Ok(LoadedGeneration {
        fetched_unix: envelope.fetched_unix,
        snapshot_date: metadata.snapshot_date,
        source_hash: source.digest.map(|digest| digest.finalize().into()),
        items: envelope.items,
    })
}

fn dated_hash(digest: Sha256, date: Option<&str>) -> String {
    let hash = hex_lower(&digest.finalize());
    match date {
        Some(date) => {
            let mut digest = Sha256::new();
            digest.update(hash.as_bytes());
            digest.update(date.as_bytes());
            hex_lower(&digest.finalize())
        }
        None => hash,
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
