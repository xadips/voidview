//! Small per-source refresh outcome sidecars, separate from validated payloads.
use std::io::{Read, Write};
use std::path::Path;

use atomicwrites::{AtomicFile, OverwriteBehavior};
use runtime::collection::DatasetAttempt;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
struct Record {
    at_unix: u64,
    failed: bool,
}

pub(crate) fn load(directory: &Path, name: &str) -> Option<DatasetAttempt> {
    let file = crate::regular_file::open(&directory.join(format!("{name}-attempt.json")))?;
    if file.metadata().ok()?.len() > 1024 {
        return None;
    }
    let record: Record = serde_json::from_reader(file.take(1024)).ok()?;
    Some(DatasetAttempt {
        at_unix: record.at_unix,
        failed: record.failed,
    })
}

pub(crate) fn save(directory: &Path, name: &str, attempt: DatasetAttempt) {
    static SERIALIZE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = SERIALIZE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if load(directory, name).is_some_and(|previous| previous.at_unix > attempt.at_unix) {
        return;
    }
    let record = Record {
        at_unix: attempt.at_unix,
        failed: attempt.failed,
    };
    let Ok(bytes) = serde_json::to_vec(&record) else {
        return;
    };
    if std::fs::create_dir_all(directory).is_ok() {
        let _ = AtomicFile::new(
            directory.join(format!("{name}-attempt.json")),
            OverwriteBehavior::AllowOverwrite,
        )
        .write(|file| file.write_all(&bytes).and_then(|()| file.sync_all()));
    }
}
