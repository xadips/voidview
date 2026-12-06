#![cfg(windows)]

use warframe_acquisition::{GameProcess, MemoryReader, ProcessDiscovery, WindowsProc};

#[test]
fn discovery_reports_absence_rather_than_failure_when_the_game_is_not_running() {
    assert_eq!(WindowsProc::new().discover(), Ok(None));
}

#[test]
fn a_process_that_cannot_be_opened_fails_rather_than_reporting_no_regions() {
    let adapter = WindowsProc::new();
    assert!(adapter.readable_regions(&GameProcess::new(0)).is_err());
}

#[test]
fn an_empty_read_succeeds_without_touching_the_process() {
    let adapter = WindowsProc::new();
    assert_eq!(
        adapter.read_at(&GameProcess::new(0), 0x1000, &mut []),
        Ok(0)
    );
}
