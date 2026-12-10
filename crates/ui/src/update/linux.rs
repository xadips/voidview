//! Updates for the Linux user-local archive install (`install-release.sh`). The installer script
//! of the downloaded release stays the single place that swaps `current`/`previous`, writes the
//! release marker and syncs desktop integration; this module proves the archive authentic,
//! extracts it safely and runs that script.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use minisign_verify::PublicKey;
use reqwest::Url;
use semver::Version;
use sha2::{Digest, Sha256};

use super::channel::{Channel, UNMANAGED_NOTICE};
use super::{CheckError, Checked, LINUX, UpdateResult, check_feeds, fail};

#[path = "linux_archive.rs"]
mod archive;

const MARKER: &str = ".voidview-release";
const STAGING_PREFIX: &str = ".voidview-update-";
const STALE_STAGING: Duration = Duration::from_secs(60 * 60);
/// Set by the old version's relaunch after an installation failed.
const FAILED_ENV: &str = "VOIDVIEW_UPDATE_FAILED";
const INSTALLER: &str = "install-release.sh";
const INSTALL_TIMEOUT: Duration = Duration::from_secs(300);
const GROUP_OR_WORLD_WRITABLE: u32 = 0o022;
const OWNER_RWX: u32 = 0o700;

/// The environment the installer script may see. Everything else is dropped.
#[derive(Clone, Debug)]
pub(crate) struct InstallerEnv {
    pub home: PathBuf,
    pub data_home: Option<PathBuf>,
    pub config_home: Option<PathBuf>,
}

impl InstallerEnv {
    pub(crate) fn from_process() -> Option<Self> {
        let absolute = |name| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        Some(Self {
            home: absolute("HOME")?,
            data_home: absolute("XDG_DATA_HOME"),
            config_home: absolute("XDG_CONFIG_HOME"),
        })
    }
}

/// The user id of this process, read without unsafe code from the owner of `/proc/self`.
pub(crate) fn process_uid() -> Option<u32> {
    fs::metadata("/proc/self")
        .ok()
        .map(|metadata| metadata.uid())
}

/// Decides whether this build updates itself. A build that is not from the `archive` channel
/// explains where its updates come from; an archive build outside a managed install says so.
pub(crate) fn resolve(
    channel: Channel,
    exe: &Path,
    version: &str,
    uid: u32,
    env: InstallerEnv,
) -> Result<Installation, &'static str> {
    if let Some(notice) = channel.notice() {
        return Err(notice);
    }
    Installation::at(exe, version, uid, env).map_err(|reason| {
        tracing::info!(%reason, "this is not a managed Linux install");
        UNMANAGED_NOTICE
    })
}

pub(crate) struct Installation {
    exe: PathBuf,
    prefix: PathBuf,
    version: Version,
    uid: u32,
    env: InstallerEnv,
}

fn directory_owned(path: &Path, uid: u32) -> UpdateResult<()> {
    let metadata = fs::symlink_metadata(path).map_err(fail)?;
    if !metadata.is_dir()
        || metadata.uid() != uid
        || metadata.mode() & GROUP_OR_WORLD_WRITABLE != 0
        || metadata.mode() & OWNER_RWX != OWNER_RWX
    {
        return Err("the install directory is not private to this user".into());
    }
    Ok(())
}

fn regular(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

impl Installation {
    /// `exe` must be `<prefix>/releases/<version>/bin/voidview` with no symlink on the path, in
    /// the layout `install-release.sh` creates, owned by `uid` and writable by it.
    pub(crate) fn at(exe: &Path, version: &str, uid: u32, env: InstallerEnv) -> UpdateResult<Self> {
        let parsed = Version::parse(version).map_err(fail)?;
        if !parsed.pre.is_empty() || !parsed.build.is_empty() {
            return Err("managed Linux updates require a stable install".into());
        }
        let install = Self {
            exe: exe.to_owned(),
            prefix: PathBuf::new(),
            version: parsed,
            uid,
            env,
        };
        Ok(Self {
            prefix: install.verify()?,
            ..install
        })
    }

    /// Re-checks the whole layout and returns the prefix.
    fn verify(&self) -> UpdateResult<PathBuf> {
        let version = self.version.to_string();
        if self.exe.canonicalize().map_err(fail)? != self.exe {
            return Err("the executable path contains a symbolic link".into());
        }
        let name = |path: &Path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
        };
        let bin = self.exe.parent().ok_or("unexpected executable path")?;
        let release = bin.parent().ok_or("unexpected executable path")?;
        let releases = release.parent().ok_or("unexpected executable path")?;
        let prefix = releases.parent().ok_or("unexpected executable path")?;
        if name(&self.exe).as_deref() != Some("voidview")
            || name(bin).as_deref() != Some("bin")
            || name(release).as_deref() != Some(version.as_str())
            || name(releases).as_deref() != Some("releases")
            || !regular(&self.exe)
        {
            return Err("Voidview is outside the installer's layout".into());
        }
        for directory in [prefix, releases, release] {
            directory_owned(directory, self.uid)?;
        }
        let marker = release.join(MARKER);
        if !regular(&marker)
            || fs::read(&marker).map_err(fail)? != format!("{version}\n").as_bytes()
        {
            return Err("the release marker does not match the running version".into());
        }
        let current = prefix.join("current");
        if fs::read_link(&current).map_err(fail)? != Path::new("releases").join(&version)
            || current.canonicalize().map_err(fail)? != release
        {
            return Err("current does not select the running release".into());
        }
        Ok(prefix.to_owned())
    }

    /// Replaces this process with the installed release after shutdown.
    pub(crate) fn restart(&self) -> UpdateResult<()> {
        self.launch(false)
    }

    /// Starts the unchanged release again after an installation failed once the app had
    /// closed. The new process shows `failure_notice` in Settings.
    pub(crate) fn restart_after_failure(&self) -> UpdateResult<()> {
        self.launch(true)
    }

    fn launch(&self, failed: bool) -> UpdateResult<()> {
        let mut command = Command::new(self.prefix.join("current/bin/voidview"));
        command
            .current_dir(&self.prefix)
            .args(std::env::args_os().skip(1))
            .env_remove(FAILED_ENV);
        if failed {
            command.env(FAILED_ENV, "1");
        }
        Err(fail(command.exec()))
    }

    /// Removes `.voidview-update-*` staging directories an interrupted update left behind:
    /// real directories owned by this user and untouched for `age`. Symbolic links and other
    /// entries are never followed or removed.
    pub(crate) fn clean_stale_staging(&self, age: Duration, now: SystemTime) {
        let Ok(entries) = fs::read_dir(&self.prefix) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let stale = entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(STAGING_PREFIX))
                && fs::symlink_metadata(&path).is_ok_and(|meta| {
                    meta.file_type().is_dir()
                        && meta.uid() == self.uid
                        && meta
                            .modified()
                            .ok()
                            .and_then(|modified| now.duration_since(modified).ok())
                            .is_some_and(|elapsed| elapsed >= age)
                });
            if stale && let Err(error) = fs::remove_dir_all(&path) {
                tracing::warn!(%error, "could not remove a stale update directory");
            }
        }
    }
}

/// Whether this process was started by a failed installation's recovery.
pub(crate) fn previous_failure() -> bool {
    std::env::var_os(FAILED_ENV).is_some_and(|value| value == "1")
}

pub(crate) fn failure_notice(version: &str) -> String {
    format!("The requested update did not finish. Running {version}.")
}

pub(crate) struct AvailableUpdate {
    checked: Checked,
}

impl AvailableUpdate {
    /// Checks the feeds in order (see `check_feeds`). The manifest must be signed by one of
    /// `keys`: production passes the embedded trust root and tests pass throwaway keys.
    pub(crate) fn check_feeds(
        feeds: &[Url],
        install: &Installation,
        https_only: bool,
        keys: &[PublicKey],
    ) -> Result<Option<Self>, CheckError> {
        install.clean_stale_staging(STALE_STAGING, SystemTime::now());
        Ok(
            check_feeds(&LINUX, feeds, &install.version, https_only, keys)?
                .map(|checked| Self { checked }),
        )
    }

    pub(crate) fn version(&self) -> &str {
        &self.checked.asset.version
    }

    /// Downloads, verifies, extracts and installs the release. `ready` runs once everything is
    /// verified and before `current` changes: it closes the app and returns when it may proceed.
    /// The staging directory is removed on every exit path.
    pub(crate) fn install(
        self,
        install: &Installation,
        ready: impl Fn() -> UpdateResult<()>,
    ) -> UpdateResult<()> {
        self.install_with_timeout(install, ready, INSTALL_TIMEOUT)
    }

    fn install_with_timeout(
        self,
        install: &Installation,
        ready: impl Fn() -> UpdateResult<()>,
        timeout: Duration,
    ) -> UpdateResult<()> {
        install.verify()?;
        let staging = staging_dir(&install.prefix)?;
        let tarball = staging.path().join("release.tar.gz");
        self.download(&tarball)?;
        let version = &self.checked.asset.version;
        let stem = format!("voidview-{version}-{}", LINUX.target);
        let root = archive::extract(&tarball, &staging.path().join("extracted"), &stem)?;
        ready()?;
        install.verify()?;
        run_installer(
            install,
            &root,
            version,
            Some(&install.version),
            &staging.path().join("installer.log"),
            timeout,
        )?;
        let current = install.prefix.join("current");
        if fs::read_link(current).map_err(fail)? != Path::new("releases").join(version) {
            return Err("the installer did not select the new release".into());
        }
        if let Err(error) = staging.close() {
            tracing::warn!(%error, "could not remove update staging directory");
        }
        Ok(())
    }

    /// Streams the archive to `path`, refusing more or fewer bytes than the signed manifest
    /// names and any digest other than the signed one.
    fn download(&self, path: &Path) -> UpdateResult<()> {
        let asset = &self.checked.asset;
        let mut response = self
            .checked
            .client
            .get(self.checked.archive_url()?)
            .send()
            .map_err(|error| fail(error.without_url()))?;
        if !response.status().is_success() {
            return Err(format!("update download returned {}", response.status()));
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(fail)?;
        let mut hasher = Sha256::new();
        let mut total = 0u64;
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let count = response
                .read(&mut buffer)
                .map_err(|_| "update download failed".to_owned())?;
            if count == 0 {
                break;
            }
            total += count as u64;
            if total > asset.size {
                return Err("update download exceeds the expected size".into());
            }
            hasher.update(&buffer[..count]);
            file.write_all(&buffer[..count]).map_err(fail)?;
        }
        let digest: String = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if total != asset.size || !digest.eq_ignore_ascii_case(&asset.sha256) {
            return Err("update download does not match the signed digest".into());
        }
        file.sync_all().map_err(fail)
    }
}

/// A private, uniquely named directory inside the prefix that is removed when dropped.
fn staging_dir(prefix: &Path) -> UpdateResult<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(prefix)
        .map_err(fail)
}

/// Runs the downloaded release's own installer with a minimal environment. A timeout signals
/// the whole process group, giving the installer and its children a chance to clean up.
fn run_installer(
    install: &Installation,
    root: &Path,
    version: &str,
    expected_current: Option<&Version>,
    log: &Path,
    timeout: Duration,
) -> UpdateResult<()> {
    let output = File::create_new(log).map_err(fail)?;
    let mut command = Command::new("/usr/bin/timeout");
    command
        .arg(format!("{}s", timeout.as_secs()))
        .arg("/bin/sh")
        .arg(root.join(INSTALLER))
        .args(["install", "--prefix"])
        .arg(&install.prefix)
        .args(["--version", version]);
    if let Some(expected_current) = expected_current {
        command.args(["--expected-current", &expected_current.to_string()]);
    }
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &install.env.home)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(output.try_clone().map_err(fail)?)
        .stderr(output);
    for (name, value) in [
        ("XDG_DATA_HOME", &install.env.data_home),
        ("XDG_CONFIG_HOME", &install.env.config_home),
    ] {
        if let Some(value) = value {
            command.env(name, value);
        }
    }
    let status = command.status().map_err(fail)?;
    if status.success() {
        return Ok(());
    }
    if status.code() == Some(124) {
        let exe = install
            .prefix
            .join("releases")
            .join(version)
            .join("bin/voidview");
        if Installation::at(&exe, version, install.uid, install.env.clone()).is_ok() {
            tracing::warn!("installer timed out after selecting the new release");
            return Ok(());
        }
        return Err("the installer timed out".into());
    }
    let mut tail = Vec::new();
    if let Ok(mut file) = File::open(log) {
        let _ = file.seek(SeekFrom::End(-512));
        let _ = file.take(512).read_to_end(&mut tail);
    }
    Err(format!(
        "the installer failed ({status}): {}",
        String::from_utf8_lossy(&tail).trim()
    ))
}

#[cfg(test)]
#[path = "linux_tests.rs"]
mod tests;
