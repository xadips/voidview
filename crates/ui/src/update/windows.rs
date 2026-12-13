use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use reqwest::Url;
use semver::Version;
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

#[path = "windows_bundle.rs"]
mod bundle;
#[path = "windows_http.rs"]
mod http;
use super::{CheckError, Checked, UpdateResult, WINDOWS, check_feed, fail, first_reachable};
use bundle::verify_archive;

const REPARSE_POINT: u32 = 0x400;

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

#[derive(Clone)]
pub(crate) struct Installation {
    exe: PathBuf,
    stamp: ExeStamp,
    state: PathBuf,
    old_digest: Vec<u8>,
    published: Arc<Mutex<Option<fs::File>>>,
}

impl Installation {
    pub(crate) fn at(exe: &Path, state: &Path, version: &str) -> UpdateResult<Self> {
        let exe = exe.canonicalize().map_err(fail)?;
        let stamp = ExeStamp::read(&exe).map_err(fail)?;
        let version = Version::parse(version).map_err(fail)?;
        if !version.pre.is_empty() || !version.build.is_empty() {
            return Err("Windows updates require a stable version".into());
        }
        let mut original = open_exe(&exe)?;
        let old_digest = digest_file(&mut original)?;
        Ok(Self {
            exe,
            stamp,
            state: state.to_owned(),
            old_digest,
            published: Arc::new(Mutex::new(None)),
        })
    }

    fn verify_running(&self) -> UpdateResult<()> {
        let running = std::env::current_exe()
            .and_then(|path| path.canonicalize())
            .map_err(fail)?;
        if running != self.exe || ExeStamp::read(&self.exe).map_err(fail)? != self.stamp {
            return Err("the running Windows executable changed during the update".into());
        }
        Ok(())
    }

    pub(crate) fn restart(&self, arguments: &[&str]) -> UpdateResult<()> {
        self.restart_with_notice(arguments, None)
    }

    pub(crate) fn restart_with_notice(
        &self,
        arguments: &[&str],
        notice: Option<&str>,
    ) -> UpdateResult<()> {
        let mut published = self.published.lock().map_err(fail)?;
        let mut original = None;
        if notice.is_some() {
            let mut file = open_exe(&self.exe)?;
            if digest_file(&mut file)? != self.old_digest {
                return Err("the original executable could not be restored".into());
            }
            original = Some(file);
        } else if published.is_none() {
            return Err("the installed executable could not be verified".into());
        }
        let mut command = std::process::Command::new(&self.exe);
        command.args(arguments);
        if let Some(notice) = notice {
            command.env("VOIDVIEW_UPDATE_FAILURE", notice);
        } else {
            command.env_remove("VOIDVIEW_UPDATE_FAILURE");
        }
        command.spawn().map_err(fail)?;
        drop(original);
        published.take();
        Ok(())
    }
}

fn open_exe(exe: &Path) -> UpdateResult<fs::File> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x00200000)
        .open(exe)
        .map_err(fail)?;
    let metadata = file.metadata().map_err(fail)?;
    if !metadata.is_file() || !no_reparse(&metadata) || exe.canonicalize().map_err(fail)? != exe {
        return Err("unexpected Windows executable file type".into());
    }
    Ok(file)
}

fn digest_file(file: &mut fs::File) -> UpdateResult<Vec<u8>> {
    file.seek(SeekFrom::Start(0)).map_err(fail)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let count = file.read(&mut buffer).map_err(fail)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(hasher.finalize().to_vec())
}

pub(crate) struct AvailableUpdate {
    checked: Checked,
}

impl AvailableUpdate {
    pub(crate) fn check_feeds(
        feeds: &[Url],
        version: &Version,
        https_only: bool,
        keys: &[minisign_verify::PublicKey],
    ) -> Result<Option<Self>, CheckError> {
        first_reachable(feeds, |feed| {
            Ok(
                check_feed(&WINDOWS, feed.clone(), version, https_only, keys)?
                    .map(|checked| Self { checked }),
            )
        })
    }

    pub(crate) fn version(&self) -> &str {
        &self.checked.asset.version
    }

    pub(crate) fn install(
        self,
        install: &Installation,
        ready: impl Fn() -> UpdateResult<()>,
    ) -> UpdateResult<()> {
        fs::create_dir_all(&install.state).map_err(fail)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .custom_flags(0x00200000)
            .open(install.state.join("windows-update.lock"))
            .map_err(fail)?;
        let metadata = lock.metadata().map_err(fail)?;
        if !metadata.is_file() || !no_reparse(&metadata) {
            return Err("unexpected Windows update lock type".into());
        }
        lock.try_lock()
            .map_err(|error| format!("Windows update is already running: {error}"))?;
        install.verify_running()?;
        let downloads = tempfile::Builder::new()
            .prefix(".voidview-download-")
            .tempdir_in(&install.state)
            .map_err(fail)?;
        let mut archive = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(downloads.path().join("release.zip"))
            .map_err(fail)?;
        http::download(&self.checked, &mut archive)?;
        let root = self.checked.asset.filename.trim_end_matches(".zip");
        verify_archive(&mut archive, self.checked.asset.size, root)?;
        archive.seek(SeekFrom::Start(0)).map_err(fail)?;
        let parent = install
            .exe
            .parent()
            .ok_or("executable has no parent directory")?;
        let stage = tempfile::Builder::new()
            .prefix(".voidview-update-")
            .tempdir_in(parent)
            .map_err(fail)?;
        let mut zip = zip::ZipArchive::new(&mut archive).map_err(fail)?;
        let mut source = zip.by_name(&format!("{root}/voidview.exe")).map_err(fail)?;
        let mut replacement = tempfile::NamedTempFile::new_in(stage.path()).map_err(fail)?;
        let mut hasher = Sha256::new();
        let mut buffer = [0; 65536];
        loop {
            let count = source.read(&mut buffer).map_err(fail)?;
            if count == 0 {
                break;
            }
            hasher.update(&buffer[..count]);
            replacement.write_all(&buffer[..count]).map_err(fail)?;
        }
        let expected = hasher.finalize().to_vec();
        replacement.as_file().sync_all().map_err(fail)?;
        drop(source);
        drop(zip);
        drop(archive);
        downloads.close().map_err(fail)?;
        ready()?;
        install.verify_running()?;
        let published = replace_executable(&install.exe, stage, replacement, &expected, || {})?;
        *install.published.lock().map_err(fail)? = Some(published);
        Ok(())
    }
}

/// Rename only the running image, then publish the fully staged replacement without clobbering.
fn replace_executable(
    exe: &Path,
    stage: tempfile::TempDir,
    replacement: tempfile::NamedTempFile,
    expected: &[u8],
    after_rename: impl FnOnce(),
) -> UpdateResult<fs::File> {
    let old = stage.path().join("previous.exe");
    let mut running = match tempfile::TempPath::try_from_path(exe) {
        Ok(path) => path,
        Err(error) => {
            let preserved = stage.keep();
            return Err(format!(
                "could not prepare update in {}: {error}",
                preserved.display()
            ));
        }
    };
    running.disable_cleanup(true);
    if let Err(error) = running.persist_noclobber(&old) {
        let preserved = stage.keep();
        return Err(format!(
            "could not move the running executable into {}: {}",
            preserved.display(),
            error.error
        ));
    }
    after_rename();
    if let Err(error) = replacement.persist_noclobber(exe) {
        let reason = format!("could not install update: {}", error.error);
        let original = match tempfile::TempPath::try_from_path(&old) {
            Ok(original) => original,
            Err(error) => {
                let preserved = stage.keep();
                return Err(format!(
                    "{reason}; original saved in {}: {error}",
                    preserved.display()
                ));
            }
        };
        if let Err(mut restore) = original.persist_noclobber(exe) {
            restore.path.disable_cleanup(true);
            let preserved = stage.keep();
            return Err(format!(
                "{reason}; original saved at {}: {}",
                preserved.join("previous.exe").display(),
                restore.error
            ));
        }
        return Err(reason);
    }
    let mut published = match open_exe(exe) {
        Ok(file) => file,
        Err(error) => {
            let preserved = stage.keep();
            return Err(format!(
                "{error}; original saved at {}",
                preserved.join("previous.exe").display()
            ));
        }
    };
    if !digest_file(&mut published).is_ok_and(|digest| digest == expected) {
        let preserved = stage.keep();
        return Err(format!(
            "installed executable did not match the verified update; original saved at {}",
            preserved.join("previous.exe").display()
        ));
    }
    if let Err(error) = fs::remove_file(&old) {
        let preserved = stage.keep();
        #[cfg(not(test))]
        tracing::warn!(path = %preserved.display(), %error, "could not remove the previous Windows executable");
        #[cfg(test)]
        eprintln!(
            "could not remove previous executable in {}: {error}",
            preserved.display()
        );
    }
    Ok(published)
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
    }

    #[test]
    fn rejects_a_different_executable() {
        let directory = tempfile::tempdir().unwrap();
        let exe = directory.path().canonicalize().unwrap().join("renamed.exe");
        fs::write(&exe, b"other").unwrap();
        let install = Installation::at(&exe, directory.path(), "0.2.5").unwrap();
        assert!(install.verify_running().is_err());
    }

    #[test]
    fn replacement_preserves_neighboring_files() {
        let directory = tempfile::tempdir().unwrap();
        let exe = directory.path().canonicalize().unwrap().join("renamed.exe");
        let neighbor = directory.path().join("voidview.exe");
        fs::write(&exe, b"original").unwrap();
        fs::write(&neighbor, b"untouched").unwrap();
        let stage = tempfile::tempdir_in(directory.path()).unwrap();
        let mut replacement = tempfile::NamedTempFile::new_in(stage.path()).unwrap();
        replacement.write_all(b"new").unwrap();
        replace_executable(&exe, stage, replacement, &Sha256::digest(b"new"), || {}).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new");
        assert_eq!(fs::read(&neighbor).unwrap(), b"untouched");
    }
    #[test]
    fn replacement_failure_preserves_a_new_occupant_and_the_original() {
        let directory = tempfile::tempdir().unwrap();
        let exe = directory.path().canonicalize().unwrap().join("renamed.exe");
        fs::write(&exe, b"original").unwrap();
        let stage = tempfile::tempdir_in(directory.path()).unwrap();
        let backup = stage.path().join("previous.exe");
        let replacement = tempfile::NamedTempFile::new_in(stage.path()).unwrap();
        let error = replace_executable(&exe, stage, replacement, &Sha256::digest(b"new"), || {
            fs::write(&exe, b"other").unwrap();
        })
        .unwrap_err();
        assert!(error.contains("original saved at"));
        assert_eq!(fs::read(&exe).unwrap(), b"other");
        assert_eq!(fs::read(&backup).unwrap(), b"original");
    }
    #[test]
    fn altered_staged_executable_is_never_accepted() {
        let directory = tempfile::tempdir().unwrap();
        let exe = directory.path().canonicalize().unwrap().join("renamed.exe");
        fs::write(&exe, b"original").unwrap();
        let stage = tempfile::tempdir_in(directory.path()).unwrap();
        let backup = stage.path().join("previous.exe");
        let mut replacement = tempfile::NamedTempFile::new_in(stage.path()).unwrap();
        replacement.write_all(b"new").unwrap();
        let staged = replacement.path().to_path_buf();
        let error = replace_executable(&exe, stage, replacement, &Sha256::digest(b"new"), || {
            fs::write(&staged, b"altered").unwrap();
        })
        .unwrap_err();
        assert!(error.contains("did not match the verified update"));
        assert_eq!(fs::read(&backup).unwrap(), b"original");
    }
    #[test]
    fn failed_publication_restores_the_original() {
        let directory = tempfile::tempdir().unwrap();
        let exe = directory.path().canonicalize().unwrap().join("renamed.exe");
        fs::write(&exe, b"original").unwrap();
        let stage = tempfile::tempdir_in(directory.path()).unwrap();
        let displaced = stage.path().join("moved-new.exe");
        let replacement = tempfile::NamedTempFile::new_in(stage.path()).unwrap();
        let staged = replacement.path().to_path_buf();
        assert!(
            replace_executable(&exe, stage, replacement, &Sha256::digest(b"new"), || {
                fs::rename(staged, displaced).unwrap();
            })
            .is_err()
        );
        assert_eq!(fs::read(&exe).unwrap(), b"original");
    }
    #[test]
    fn verified_executable_handle_blocks_changes() {
        let directory = tempfile::tempdir().unwrap();
        let exe = directory.path().canonicalize().unwrap().join("renamed.exe");
        fs::write(&exe, b"original").unwrap();
        let guard = open_exe(&exe).unwrap();
        assert!(fs::write(&exe, b"other").is_err());
        assert!(fs::rename(&exe, exe.with_extension("moved")).is_err());
        drop(guard);
        assert_eq!(fs::read(&exe).unwrap(), b"original");
    }
    #[test]
    fn original_rename_never_overwrites_a_preexisting_file() {
        let directory = tempfile::tempdir().unwrap();
        let exe = directory.path().canonicalize().unwrap().join("renamed.exe");
        fs::write(&exe, b"original").unwrap();
        let stage = tempfile::tempdir_in(directory.path()).unwrap();
        let other = stage.path().join("previous.exe");
        fs::write(&other, b"other").unwrap();
        let replacement = tempfile::NamedTempFile::new_in(stage.path()).unwrap();
        assert!(
            replace_executable(&exe, stage, replacement, &Sha256::digest(b"new"), || {}).is_err()
        );
        assert_eq!(fs::read(&exe).unwrap(), b"original");
        assert_eq!(fs::read(&other).unwrap(), b"other");
    }
}
