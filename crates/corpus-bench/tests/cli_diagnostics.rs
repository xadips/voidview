#![cfg(feature = "engines")]

use std::process::Command;

#[test]
fn developer_bins_sanitize_rejected_controls_and_keep_help() {
    for bin in [
        env!("CARGO_BIN_EXE_corpus-kiosk"),
        env!("CARGO_BIN_EXE_corpus-reward"),
        env!("CARGO_BIN_EXE_corpus-score"),
    ] {
        let output = Command::new(bin)
            .arg("--bad\u{1b}[2J\r\n")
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
}

#[cfg(unix)]
#[test]
fn hostile_program_name_never_reaches_help_or_errors() {
    use std::os::unix::process::CommandExt;
    for bin in [
        env!("CARGO_BIN_EXE_corpus-kiosk"),
        env!("CARGO_BIN_EXE_corpus-reward"),
        env!("CARGO_BIN_EXE_corpus-score"),
    ] {
        for argument in ["--help", "--invalid"] {
            let output = Command::new(bin)
                .arg0("hostile\u{1b}[2J\r\n")
                .arg(argument)
                .output()
                .unwrap();
            assert_eq!(
                output.status.code(),
                Some(if argument == "--help" { 0 } else { 2 })
            );
            for bytes in [&output.stdout, &output.stderr] {
                let text = String::from_utf8_lossy(bytes);
                assert!(
                    !text.contains('\u{1b}') && !text.contains('\r') && !text.contains("hostile"),
                    "{text:?}"
                );
            }
        }
    }
}
