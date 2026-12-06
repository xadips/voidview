#![cfg(all(target_os = "linux", feature = "live-checks"))]
use std::process::Command;
#[test]
fn placement_sanitizes_rejected_controls_and_keeps_help() {
    let bin = env!("CARGO_BIN_EXE_placement-check");
    let output = Command::new(bin)
        .args(["--radius", "bad\u{1b}[2J\r\n"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(
        !text.contains('\u{1b}')
            && !text.contains('\r')
            && text.contains("control characters omitted"),
        "{text:?}"
    );
    assert!(
        Command::new(bin)
            .arg("--help")
            .output()
            .unwrap()
            .status
            .success()
    );
}
