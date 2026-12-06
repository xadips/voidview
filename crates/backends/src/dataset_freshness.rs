//! Small per-source refresh outcome sidecars, separate from validated payloads.
use std::path::Path;

use runtime::collection::DatasetAttempt;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
struct Record {
    at_unix: u64,
    failed: bool,
}

pub(crate) fn load(directory: &Path, name: &str) -> Option<DatasetAttempt> {
    let record: Record =
        crate::regular_file::read_json(&directory.join(format!("{name}-attempt.json")), 1024)?;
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
        let _ = crate::regular_file::write_atomic(
            &directory.join(format!("{name}-attempt.json")),
            &bytes,
        );
    }
}
