//! The decode path must log the *real* error before swallowing it into the
//! generic SnapshotInvalid, and must never log payload contents.

use std::sync::{Arc, Mutex};

use warframe_acquisition::{InventoryJsonDecoder, SnapshotDecoder};

#[derive(Clone)]
struct CaptureLog(Arc<Mutex<Vec<String>>>);

impl std::io::Write for CaptureLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .expect("lock")
            .push(String::from_utf8_lossy(bytes).into_owned());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn install_capture_logger() -> Arc<Mutex<Vec<String>>> {
    static LINES: std::sync::OnceLock<Arc<Mutex<Vec<String>>>> = std::sync::OnceLock::new();
    LINES
        .get_or_init(|| {
            let lines = Arc::new(Mutex::new(Vec::new()));
            let writer = CaptureLog(Arc::clone(&lines));
            tracing::subscriber::set_global_default(
                tracing_subscriber::fmt()
                    .with_ansi(false)
                    .without_time()
                    .with_max_level(tracing::Level::DEBUG)
                    .with_writer(move || writer.clone())
                    .finish(),
            )
            .expect("subscriber installs once");
            lines
        })
        .clone()
}

// The capture logger is a single global, so the tests that share it must not run in parallel:
// each one clears the line buffer at its start, and a concurrent test's decode would push lines
// into the buffer mid-assertion (or clear the lines the first test is still checking).
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn decode_failure_logs_the_real_serde_error_and_length_but_not_contents() {
    let _serial = SERIAL.lock().expect("serial lock");
    let lines = install_capture_logger();
    lines.lock().expect("lock").clear();
    let payload = br#"{"LastInventorySync":null,"Suits":,"broken"}"#;
    let decoder = InventoryJsonDecoder::default();

    let result = decoder.decode(payload);

    assert!(matches!(
        result,
        Err(warframe_acquisition::AcquisitionError::SnapshotInvalid)
    ));
    let captured = lines.lock().expect("lock").clone();
    assert!(
        captured
            .iter()
            .any(|line| line.contains("inventory decode failed")),
        "a decode failure line must be logged, got: {captured:?}"
    );
    let line = captured
        .iter()
        .find(|line| line.contains("inventory decode failed"))
        .expect("line exists");
    assert!(
        line.contains("payload_bytes=44"),
        "payload length must be logged: {line}"
    );
    assert!(
        !line.contains(r#""Suits""#),
        "payload contents must never be logged: {line}"
    );
}

#[test]
fn missing_sync_timestamp_is_logged_without_contents() {
    let _serial = SERIAL.lock().expect("serial lock");
    let lines = install_capture_logger();
    lines.lock().expect("lock").clear();
    let payload = br#"{"LastInventorySync":null,"Suits":[],"LongGuns":[],"Pistols":[],"Melee":[],"Sentinels":[],"MiscItems":[],"Recipes":[],"PendingRecipes":[],"XPInfo":[],"SpaceSuits":[],"SpaceMelee":[],"SpaceGuns":[],"SentinelWeapons":[],"KubrowPets":[],"OperatorAmps":[],"MechSuits":[]}"#;
    let decoder = InventoryJsonDecoder::default();

    let result = decoder.decode(payload);

    assert!(result.is_err());
    let captured = lines.lock().expect("lock").clone();
    let line = captured
        .iter()
        .find(|line| line.contains("inventory sync timestamp missing"))
        .expect("a missing-timestamp line must be logged");
    assert!(line.contains("payload_bytes=267"));
    assert!(!line.contains("Suits"));
}
