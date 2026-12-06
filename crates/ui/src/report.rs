//! A shareable report is constructed solely from typed, explicitly allowed facts.
//! Local diagnostic messages, paths, logs and game data never enter this type.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use runtime::access::AccessMode;
use runtime::{HealthState, Slices};
use serde::Serialize;

use crate::renderer::Renderer;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Ready,
    Idle,
    Degraded,
    Failed,
    Off,
}

impl From<HealthState> for Status {
    fn from(value: HealthState) -> Self {
        match value {
            HealthState::Ready => Self::Ready,
            HealthState::Idle => Self::Idle,
            HealthState::Degraded => Self::Degraded,
            HealthState::Failed => Self::Failed,
            HealthState::Off => Self::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Models {
    #[default]
    Unchecked,
    Checking,
    Ready,
    Unavailable,
}

#[derive(Debug, Serialize)]
struct Backends {
    runtime: Status,
    game_reader: Status,
    log_monitor: Status,
    capture: Status,
    rewards: Status,
    kiosk: Status,
    catalogue: Status,
    prices: Status,
    database: Status,
    market: Status,
    riven_export: Status,
    riven_sheet: Status,
    memory_access: Status,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Companion,
    Overlay,
    Full,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum RendererKind {
    FemtovgWgpu,
    Software,
    Unknown,
}

#[derive(Debug, Serialize)]
pub struct Report {
    format_version: u8,
    version: &'static str,
    os: &'static str,
    architecture: &'static str,
    access_mode: Mode,
    renderer: RendererKind,
    models: Models,
    backends: Backends,
}

impl Report {
    pub fn collect(slices: &Slices, models: Models, renderer: Option<Renderer>) -> Self {
        let h = &slices.health;
        Self {
            format_version: 1,
            version: env!("CARGO_PKG_VERSION"),
            os: std::env::consts::OS,
            architecture: std::env::consts::ARCH,
            access_mode: match slices.setup.mode {
                AccessMode::Companion => Mode::Companion,
                AccessMode::Overlay => Mode::Overlay,
                AccessMode::Full => Mode::Full,
            },
            renderer: match renderer {
                Some(Renderer::FemtovgWgpu) => RendererKind::FemtovgWgpu,
                Some(Renderer::Software) => RendererKind::Software,
                None => RendererKind::Unknown,
            },
            models,
            backends: Backends {
                runtime: h.runtime.state.into(),
                game_reader: h.game_reader.state.into(),
                log_monitor: h.log_monitor.state.into(),
                capture: h.capture.state.into(),
                rewards: h.rewards.state.into(),
                kiosk: h.kiosk.state.into(),
                catalogue: h.catalog.state.into(),
                prices: h.prices.state.into(),
                database: h.database.state.into(),
                market: h.market.state.into(),
                riven_export: h.riven_export.state.into(),
                riven_sheet: h.riven_sheet.state.into(),
                memory_access: h.memory_access.state.into(),
            },
        }
    }
}

/// Writes a new report under the app data directory, never overwriting an earlier report.
pub fn write(data_dir: &Path, report: &Report) -> io::Result<PathBuf> {
    let dir = data_dir.join("reports");
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&dir)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    for suffix in 0..1000 {
        let path = dir.join(format!("voidview-report-{stamp}-{suffix}.json"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(&path) {
            Ok(mut file) => {
                let result = serde_json::to_writer_pretty(&mut file, report)
                    .map_err(io::Error::other)
                    .and_then(|()| file.write_all(b"\n"));
                if let Err(error) = result {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(error);
                }
                return Ok(path);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not choose a report filename",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use runtime::{BackendHealth, HealthSlice};
    use std::sync::Arc;

    #[test]
    fn report_excludes_messages_paths_and_player_data_even_when_they_look_like_statuses() {
        let secret = "READY /home/Alice/EE.log player=Alice token=secret";
        let mut health = HealthSlice {
            runtime: BackendHealth::new(HealthState::Failed, secret),
            capture: BackendHealth::new(HealthState::Failed, secret),
            ..HealthSlice::default()
        };
        health
            .acquisition_stages
            .push(runtime::AcquisitionStageHealth {
                stage: "account_alice",
                state: HealthState::Degraded,
                message: secret.into(),
            });
        let reward = runtime::reward_session::RewardSlice {
            local_reward: Some(secret.into()),
            ..runtime::reward_session::RewardSlice::default()
        };
        let slices = Slices {
            health: Arc::new(health),
            reward: Arc::new(reward),
            ..Slices::default()
        };
        let report = Report::collect(&slices, Models::Unavailable, Some(Renderer::Software));
        let text = serde_json::to_string(&report).unwrap();
        assert!(!text.contains("Alice") && !text.contains("secret") && !text.contains("EE.log"));
        assert!(
            text.contains("\"runtime\":\"failed\"")
                && text.contains("\"capture\":\"failed\"")
                && text.contains("\"models\":\"unavailable\"")
        );
    }

    #[test]
    fn reports_are_unique_and_errors_are_returned() {
        let dir = tempfile::tempdir().unwrap();
        let report = Report::collect(&Slices::default(), Models::Ready, None);
        let one = write(dir.path(), &report).unwrap();
        let two = write(dir.path(), &report).unwrap();
        assert_ne!(one, two);
        assert!(one.starts_with(dir.path().join("reports")));
        assert!(serde_json::from_slice::<serde_json::Value>(&fs::read(one).unwrap()).is_ok());
        let blocked = dir.path().join("blocked");
        fs::write(&blocked, "file").unwrap();
        assert!(write(&blocked, &report).is_err());
    }
}
