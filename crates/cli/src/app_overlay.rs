//! Run the app normally and collect only its typed overlay evidence.
use platform::paths::Paths;
use std::path::PathBuf;

pub const HELP: &str = "voidview-cli check app-overlay [--result PATH]\n\nOn Hyprland, start native-Wayland Warframe with Interface set to Full. From the repository root, build the release binaries if they are missing or out of date:\n  cargo build --release --locked -p cli -p ui --features ui/live-checks\nThen run:\n  target/release/voidview-cli check app-overlay\nThe checkout discovers cached models automatically. Run `cargo xtask fetch-models` if the source model cache is empty or outdated. The app remembers the access mode and overlay switches in Settings. Use Overlay or Full with the kiosk overlay enabled. The command opens the ordinary app. For the kiosk check, open the Ducat Kiosk and verify that prices clear during scrolling, return aligned once the grid settles, and disappear promptly when you exit. You can also complete a squad relic mission and check that reward cards align and fade after selection. Close the app to save the report. Reward evidence remains unverified if you only check the kiosk. The report records host status and whether the app presented and withdrew each overlay. The default scrubbed result is target/live-checks/app-overlay-<unix>.json; its path is printed.\n";

#[cfg(not(target_os = "linux"))]
pub fn run(_: &Paths, _: Option<PathBuf>) -> Result<(), String> {
    Err("app overlay needs Linux and Hyprland".into())
}

#[cfg(target_os = "linux")]
pub fn run(paths: &Paths, result: Option<PathBuf>) -> Result<(), String> {
    use crate::check::{default_result_path, write_report};
    use backends::overlay_host::AppEvidence;
    use serde::Serialize;

    #[derive(Serialize)]
    struct Report {
        schema: u8,
        check: &'static str,
        unix: u64,
        outcome: Outcome,
        evidence: AppEvidence,
    }
    let executable = std::env::current_exe()
        .map_err(|e| format!("cannot locate CLI: {e}"))?
        .with_file_name("voidview");
    println!(
        "Opening the app. Check kiosk prices while scrolling and after exit. The reward check is optional. Close the app to save the report."
    );
    let (status, evidence) = launch_and_read(&executable)?;
    let outcome = outcome(&status, evidence.as_ref());
    let failed = matches!(outcome, Outcome::Failed | Outcome::Interrupted);
    let unix = ::platform::unix_now().unwrap_or(0);
    let path = result.unwrap_or_else(|| default_result_path(paths, "app-overlay", unix));
    let report = Report {
        schema: 1,
        check: "app-overlay",
        unix,
        outcome,
        evidence: evidence.unwrap_or_default(),
    };
    write_report(&path, &report).map_err(|e| format!("cannot write result: {e}"))?;
    println!("app-overlay: wrote {}", path.display());
    if failed {
        Err("app overlay check failed or was interrupted".into())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Observed,
    Unverified,
    Failed,
    Interrupted,
}

#[cfg(target_os = "linux")]
fn launch_and_read(
    executable: &std::path::Path,
) -> Result<
    (
        std::io::Result<std::process::ExitStatus>,
        Option<backends::overlay_host::AppEvidence>,
    ),
    String,
> {
    let directory =
        private_directory().map_err(|e| format!("cannot create private result directory: {e}"))?;
    let private_result = directory.path().join("result.json");
    let status = std::process::Command::new(executable)
        .arg("--app-overlay-result")
        .arg(&private_result)
        .status();
    let evidence = read_evidence(&private_result);
    Ok((status, evidence))
}

#[cfg(target_os = "linux")]
fn outcome(
    status: &std::io::Result<std::process::ExitStatus>,
    evidence: Option<&backends::overlay_host::AppEvidence>,
) -> Outcome {
    use backends::overlay_host::{AppHostStatus, Evidence};
    if evidence.is_some_and(|e| e.host == AppHostStatus::Failed) {
        return Outcome::Failed;
    }
    match (status, evidence) {
        (Ok(status), Some(e)) if status.success() => {
            if e.host == AppHostStatus::Started
                && [
                    e.reward_presented,
                    e.reward_dismissed,
                    e.kiosk_presented,
                    e.kiosk_dismissed,
                ]
                .iter()
                .all(|item| *item == Evidence::Observed)
            {
                Outcome::Observed
            } else {
                Outcome::Unverified
            }
        }
        (Ok(status), _) if status.code().is_none() => Outcome::Interrupted,
        _ => Outcome::Failed,
    }
}

#[cfg(target_os = "linux")]
fn private_directory() -> std::io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
    tempfile::Builder::new()
        .prefix("voidview-app-overlay-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
}

#[cfg(target_os = "linux")]
fn read_evidence(path: &std::path::Path) -> Option<backends::overlay_host::AppEvidence> {
    use backends::overlay_host::{AppEvidence, AppHostStatus, Evidence};
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 4096 {
        return None;
    }
    let evidence: AppEvidence = serde_json::from_slice(&bytes).ok()?;
    if (evidence.host == AppHostStatus::NotStarted
        && [
            evidence.reward_presented,
            evidence.reward_dismissed,
            evidence.kiosk_presented,
            evidence.kiosk_dismissed,
        ]
        .contains(&Evidence::Observed))
        || (evidence.reward_dismissed == Evidence::Observed
            && evidence.reward_presented != Evidence::Observed)
        || (evidence.kiosk_dismissed == Evidence::Observed
            && evidence.kiosk_presented != Evidence::Observed)
    {
        return None;
    }
    Some(evidence)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn handoff_is_private_and_accepts_only_bounded_closed_evidence() {
        let dir = private_directory().unwrap();
        assert_eq!(
            std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let path = dir.path().join("result.json");
        let valid = backends::overlay_host::AppEvidence::default();
        std::fs::write(&path, serde_json::to_vec(&valid).unwrap()).unwrap();
        assert_eq!(read_evidence(&path), Some(valid));
        std::fs::write(&path, br#"{"host":"started","reward_presented":"observed","reward_dismissed":"unverified","kiosk_presented":"unverified","kiosk_dismissed":"unverified","extra":"secret"}"#).unwrap();
        assert!(read_evidence(&path).is_none());
        std::fs::write(&path, br#"{"host":"started","reward_presented":"unverified","reward_dismissed":"observed","kiosk_presented":"unverified","kiosk_dismissed":"unverified"}"#).unwrap();
        assert!(read_evidence(&path).is_none());
        std::fs::write(&path, vec![b' '; 4097]).unwrap();
        assert!(read_evidence(&path).is_none());
    }

    #[test]
    fn child_handoff_is_waited_and_failed_host_overrides_observed_evidence() {
        let dir = private_directory().unwrap();
        let executable = dir.path().join("fake-app");
        std::fs::write(
            &executable,
            "#!/bin/sh\ntest \"$1\" = --app-overlay-result || exit 1\nprintf '%s' '{\"host\":\"failed\",\"reward_presented\":\"observed\",\"reward_dismissed\":\"observed\",\"kiosk_presented\":\"observed\",\"kiosk_dismissed\":\"observed\"}' > \"$2\"\n",
        ).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (status, evidence) = launch_and_read(&executable).unwrap();
        assert!(status.as_ref().unwrap().success());
        assert_eq!(outcome(&status, evidence.as_ref()), Outcome::Failed);
        let mut evidence = evidence.unwrap();
        evidence.host = backends::overlay_host::AppHostStatus::Started;
        assert_eq!(outcome(&status, Some(&evidence)), Outcome::Observed);
        evidence.host = backends::overlay_host::AppHostStatus::NotStarted;
        assert_eq!(outcome(&status, Some(&evidence)), Outcome::Unverified);
    }
}
