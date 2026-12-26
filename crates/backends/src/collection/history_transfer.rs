//! History files are read with a bounded regular-file handle and exported without replacement.
use std::io::{Read, Write};
use std::path::Path;

use runtime::data::{DataSlice, HistoryFile, MAX_BYTES};
use runtime::{BackendError, CancelToken};

fn failure(message: impl Into<String>) -> BackendError {
    BackendError::Store(message.into().into())
}

pub(super) fn read(path: &Path) -> Result<HistoryFile, BackendError> {
    #[cfg(windows)]
    let file = platform::paths::open_local_import(path)
        .map_err(|_| failure("Could not open a local regular import file."))?;
    #[cfg(not(windows))]
    let file = crate::regular_file::open(path)
        .ok_or_else(|| failure("Could not open a regular import file."))?;
    let mut text = String::new();
    file.take(MAX_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|_| failure("Could not read the import file as UTF-8."))?;
    if text.len() as u64 > MAX_BYTES {
        return Err(failure("Import file is too large; nothing was imported."));
    }
    HistoryFile::parse(&text)
        .map_err(|error| failure(format!("Could not import: {error}. Nothing was imported.")))
}

fn csv_cell(value: &str) -> String {
    let value = if value
        .trim_start_matches(' ')
        .starts_with(['=', '+', '-', '@', '\t', '\r', '\n'])
    {
        format!("'{value}")
    } else {
        value.to_owned()
    };
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn contents(slice: &DataSlice, json: bool, partners: bool) -> Result<String, BackendError> {
    if json {
        let json = HistoryFile::from_slice(slice, partners)
            .to_json()
            .map_err(|_| failure("Could not encode the export."))?;
        if json.len() as u64 > MAX_BYTES {
            return Err(failure(
                "History is too large to export as an importable JSON file.",
            ));
        }
        return Ok(json);
    }
    let mut csv =
        String::from("timestamp_utc,kind,item,quantity,platinum,partner,source,category\n");
    for t in &slice.trades {
        csv.push_str(&format!(
            "{},{:?},{},{},{},{},{},{}\n",
            t.at,
            t.kind,
            csv_cell(&t.item),
            t.quantity,
            t.platinum,
            csv_cell(t.partner.as_deref().filter(|_| partners).unwrap_or("")),
            csv_cell(&t.source),
            csv_cell(&t.category)
        ));
    }
    Ok(csv)
}

/// The staging file lives next to the destination for atomic publication.
fn create_stage(path: &Path) -> Result<tempfile::NamedTempFile, BackendError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if path.file_name().is_none() {
        return Err(failure("Choose a new export filename."));
    }
    #[cfg(windows)]
    platform::paths::validate_export_path(path)
        .map_err(|_| failure("The export path is not private and local."))?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".voidview-export-").suffix(".tmp");
    #[cfg(windows)]
    let staged = builder.make_in(parent, platform::paths::create_private_export);
    #[cfg(not(windows))]
    let staged = builder.tempfile_in(parent);
    staged.map_err(|_| failure("Could not create a private export in that folder."))
}

pub(super) fn export(
    slice: &DataSlice,
    path: &Path,
    json: bool,
    partners: bool,
    cancel: &CancelToken,
) -> Result<(), BackendError> {
    let contents = contents(slice, json, partners)?;
    if cancel.is_cancelled() {
        return Err(BackendError::Cancelled);
    }
    let mut staged = create_stage(path)?;
    staged
        .write_all(contents.as_bytes())
        .and_then(|()| staged.as_file().sync_all())
        .map_err(|_| failure("Could not write the export."))?;
    if cancel.is_cancelled() {
        return Err(BackendError::Cancelled);
    }
    staged.persist_noclobber(path).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            failure("That file already exists. Choose a new filename.")
        } else {
            failure("Could not save the export in that folder.")
        }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::data::{RelicOpening, Trade, TradeKind};

    fn slice() -> DataSlice {
        DataSlice {
            relics: vec![RelicOpening {
                id: "relic:1699999900:200000".into(),
                at: 1_700_000_100,
            }],
            trades: vec![Trade {
                id: "manual:0123456789abcdef0123456789abcdef".into(),
                at: 1_700_000_100,
                kind: TradeKind::Sale,
                item: "=Example".into(),
                quantity: 1,
                platinum: 10,
                partner: Some("Private".into()),
                source: "manual".into(),
                category: "Other".into(),
            }],
            ..Default::default()
        }
    }

    #[test]
    fn roundtrip_export_is_private_and_never_replaces_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let cancel = CancelToken::new();
        export(&slice(), &path, true, false, &cancel).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("Private"));
        assert_eq!(read(&path).unwrap().history().relics.len(), 1);
        assert!(export(&slice(), &path, true, true, &cancel).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn csv_escaping_and_cancelled_export() {
        assert_eq!(csv_cell(" =cmd"), "\"' =cmd\"");
        assert_eq!(csv_cell("a,\"b"), "\"a,\"\"b\"");
        let csv = contents(&slice(), false, false).unwrap();
        assert!(csv.contains("\"'=Example\""));
        assert!(!csv.contains("Private"));
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(
            export(
                &slice(),
                &dir.path().join("history.csv"),
                false,
                false,
                &cancel
            )
            .is_err()
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn oversized_json_export_is_rejected_without_creating_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let mut history = slice();
        history.trades[0].item = "\\".repeat((MAX_BYTES / 2) as usize);
        let error = export(&history, &path, true, true, &CancelToken::new()).unwrap_err();
        assert!(error.to_string().contains("too large"));
        assert!(!path.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn import_rejects_bad_and_oversized_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        std::fs::write(&path, "{}").unwrap();
        assert!(read(&path).is_err());
        std::fs::write(&path, vec![b' '; (MAX_BYTES + 1) as usize]).unwrap();
        assert!(read(&path).unwrap_err().to_string().contains("too large"));
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_roundtrip() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join(OsString::from_vec(b"history-\xff.json".to_vec()));
        export(&slice(), &path, true, true, &CancelToken::new()).unwrap();
        assert_eq!(read(&path).unwrap().history().trades.len(), 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn import_rejects_fifo_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fifo");
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            &path,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        )
        .unwrap();
        assert!(read(&path).is_err());
    }
}
