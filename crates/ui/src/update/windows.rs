use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use reqwest::{Url, blocking::Client};
use self_update::{Release, ReleaseAsset, ReleaseSource, VersionStatus, backends::custom::Update};
use semver::Version;

#[path = "windows_bundle.rs"]
mod bundle;
#[path = "windows_http.rs"]
mod http;
use super::{Asset, CheckError, UpdateResult, WINDOWS, check_feed, fail, first_reachable};
use bundle::{Backup, check_bundle, read_marker, verify_archive};

const REPARSE_POINT: u32 = 0x400;

struct Selected(Release);

impl ReleaseSource for Selected {
    fn get_releases(&self) -> self_update::Result<Vec<Release>> {
        Ok(vec![self.0.clone()])
    }
}

fn no_reparse(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & REPARSE_POINT == 0
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ExeStamp {
    size: u64,
    modified: SystemTime,
}

impl ExeStamp {
    fn read(path: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() || !no_reparse(&metadata) {
            return Err(io::Error::other("unexpected Windows executable file type"));
        }
        Ok(Self {
            size: metadata.len(),
            modified: metadata.modified()?,
        })
    }
}

pub(crate) struct Installation {
    app: PathBuf,
    stamp: ExeStamp,
    version: Version,
}

impl Installation {
    pub(crate) fn at(exe: &Path, local_app_data: &Path, version: &str) -> UpdateResult<Self> {
        let local = local_app_data.canonicalize().map_err(fail)?;
        let app = local.join("Programs").join("Voidview").join("app");
        let installed = app.join("voidview.exe");
        verify_install_path(&app)?;
        if exe.canonicalize().map_err(fail)? != installed {
            return Err("Voidview is outside the managed Windows installation".into());
        }
        let stamp = ExeStamp::read(&installed).map_err(fail)?;
        let version = Version::parse(version).map_err(fail)?;
        if !version.pre.is_empty() || !version.build.is_empty() {
            return Err("managed Windows updates require a stable install".into());
        }
        Ok(Self {
            app,
            stamp,
            version,
        })
    }

    pub(crate) fn can_update(&self) -> bool {
        verify_install(&self.app, &self.stamp).is_ok() && check_bundle(&self.app, None).is_ok()
    }

    pub(crate) fn restart(&self, arguments: &[&str]) -> UpdateResult<()> {
        std::process::Command::new(self.app.join("voidview.exe"))
            .args(arguments)
            .current_dir(self.app.parent().unwrap())
            .spawn()
            .map_err(fail)?;
        Ok(())
    }
}

pub(crate) struct AvailableUpdate {
    asset: Asset,
    release: Release,
    client: Client,
}

impl AvailableUpdate {
    /// Checks feeds in order, independently of where the executable is installed.
    pub(crate) fn check_feeds(
        feeds: &[Url],
        version: &Version,
        https_only: bool,
        keys: &[minisign_verify::PublicKey],
    ) -> Result<Option<Self>, CheckError> {
        first_reachable(feeds, |feed| {
            let Some(checked) = check_feed(&WINDOWS, feed.clone(), version, https_only, keys)?
            else {
                return Ok(None);
            };
            let url = checked.archive_url()?;
            let release = Release::builder()
                .version(&checked.asset.version)
                .asset(
                    ReleaseAsset::new(&checked.asset.filename, url.as_str())
                        .with_digest(format!("sha256:{}", checked.asset.sha256)),
                )
                .build()
                .map_err(fail)?;
            Ok(Some(Self {
                asset: checked.asset,
                release,
                client: checked.client,
            }))
        })
    }

    pub(crate) fn download_url(&self) -> String {
        format!(
            "https://github.com/xadips/voidview/releases/download/v{}/{}",
            self.asset.version, self.asset.filename
        )
    }

    pub(crate) fn version(&self) -> &str {
        &self.asset.version
    }

    pub(crate) fn install(
        self,
        install: &Installation,
        ready: impl Fn() -> UpdateResult<()> + Send + Sync + 'static,
    ) -> UpdateResult<()> {
        let parent = install.app.parent().unwrap();
        let lock_path = parent.join(".voidview-update.lock");
        match fs::symlink_metadata(&lock_path) {
            Ok(metadata) if !metadata.is_file() || !no_reparse(&metadata) => {
                return Err("unexpected Windows update lock type".into());
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(fail(error)),
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(fail)?;
        lock.try_lock()
            .map_err(|error| format!("Windows update is already running: {error}"))?;
        verify_install(&install.app, &install.stamp)?;
        let archive_size = self.asset.size;
        let bundle = self.asset.filename.trim_end_matches(".zip").to_owned();
        let verify_root = bundle.clone();
        let app = install.app.clone();
        let stamp = install.stamp.clone();
        let version = install.version.to_string();
        let status = Update::configure()
            .source(Selected(self.release))
            .target(WINDOWS.target)
            .bin_name("voidview")
            .current_version(&version)
            .bundle_path_in_archive(bundle)
            .bundle_install_path(&app)
            .http_client(http::capped(self.client, archive_size))
            .verify_release_digest(true)
            .verify_archive(move |path| {
                verify_archive(path, archive_size, &verify_root)
                    .map_err(self_update::Error::archive_verification_rejected)
            })
            .verify_binary(move |stage| {
                check_bundle(stage, None).map_err(self_update::Error::verification_rejected)?;
                verify_install(&app, &stamp).map_err(self_update::Error::verification_rejected)?;
                check_bundle(&app, None).map_err(self_update::Error::verification_rejected)?;
                ready().map_err(self_update::Error::verification_rejected)?;
                verify_install(&app, &stamp).map_err(self_update::Error::verification_rejected)?;
                move_working_directory(&app).map_err(self_update::Error::verification_rejected)?;
                let backup =
                    Backup::prepare(&app).map_err(self_update::Error::verification_rejected)?;
                check_bundle(&app, None).map_err(self_update::Error::verification_rejected)?;
                backup
                    .publish()
                    .map_err(self_update::Error::verification_rejected)
            })
            .unattended()
            .build()
            .map_err(fail)?
            .update()
            .map_err(fail)?;
        if matches!(status, VersionStatus::Updated(_)) {
            Ok(())
        } else {
            Err("Windows update did not install the selected release".into())
        }
    }
}

fn verify_install_path(app: &Path) -> UpdateResult<()> {
    for directory in app
        .ancestors()
        .take(3)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        if !fs::symlink_metadata(directory).is_ok_and(|m| m.is_dir() && no_reparse(&m)) {
            return Err("unexpected Windows install directory type".into());
        }
    }
    if app.canonicalize().map_err(fail)? != app || !read_marker(app) {
        return Err("Voidview is outside the managed Windows installation".into());
    }
    Ok(())
}

fn verify_install(app: &Path, stamp: &ExeStamp) -> UpdateResult<()> {
    verify_install_path(app)?;
    if ExeStamp::read(&app.join("voidview.exe")).map_err(fail)? != *stamp {
        return Err("Windows installation changed during the update".into());
    }
    Ok(())
}

fn move_working_directory(bundle: &Path) -> UpdateResult<()> {
    let cwd = std::env::current_dir()
        .and_then(|path| path.canonicalize())
        .map_err(fail)?;
    if cwd.starts_with(bundle) {
        std::env::set_current_dir(bundle.parent().unwrap()).map_err(fail)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn signed_checks_do_not_require_an_installation() {
        let filename = "voidview-9.0.0-x86_64-pc-windows-msvc.zip";
        let manifest = serde_json::to_vec(&serde_json::json!({
            "version": "9.0.0", "filename": filename, "sha256": "a".repeat(64), "size": 1,
        }))
        .unwrap();
        let pair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let comment = WINDOWS.trusted_comment("9.0.0", filename);
        let signature = minisign::sign(None, &pair.sk, &manifest[..], Some(&comment), None)
            .unwrap()
            .to_bytes();
        let keys = [minisign_verify::PublicKey::from_base64(&pair.pk.to_base64()).unwrap()];
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}/", server.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            for request in server.incoming().take(2) {
                let mut socket = request.unwrap();
                let mut line = String::new();
                BufReader::new(&socket).read_line(&mut line).unwrap();
                let body = if line.contains("windows-update.json.minisig") {
                    &signature
                } else {
                    &manifest
                };
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .unwrap();
                socket.write_all(body).unwrap();
            }
        });
        let update = AvailableUpdate::check_feeds(
            &[endpoint.parse().unwrap()],
            &Version::parse("0.2.5").unwrap(),
            false,
            &keys,
        )
        .unwrap()
        .unwrap();
        worker.join().unwrap();
        assert_eq!(update.version(), "9.0.0");
        assert_eq!(
            update.download_url(),
            "https://github.com/xadips/voidview/releases/download/v9.0.0/voidview-9.0.0-x86_64-pc-windows-msvc.zip"
        );
    }

    #[test]
    fn managed_bundle_with_extra_files_offers_manual_download() {
        let directory = tempfile::tempdir().unwrap();
        let app = directory.path().join("Programs/Voidview/app");
        fs::create_dir_all(&app).unwrap();
        fs::write(
            app.join(".voidview-managed"),
            b"io.github.xadips.voidview\n",
        )
        .unwrap();
        fs::write(
            app.join(".voidview-files.json"),
            r#"{"format":1,"files":[".voidview-managed",".voidview-files.json","voidview.exe"]}"#,
        )
        .unwrap();
        fs::write(app.join("voidview.exe"), b"executable").unwrap();
        let install =
            Installation::at(&app.join("voidview.exe"), directory.path(), "0.2.5").unwrap();
        assert!(install.can_update());
        fs::write(app.join("personal.txt"), b"keep me").unwrap();
        assert!(!install.can_update());
    }
}
