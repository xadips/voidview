//! User-requested local maintenance, run after the application workers have stopped.
use std::io::{self, Read};
use std::path::{Component, Path};

use platform::paths::Paths;

pub(crate) const MARKET_FAVORITES_FILE: &str = "market-favorites.json";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClearStorage {
    Data,
    Cache,
    Profile(u32),
}

#[cfg(windows)]
fn is_reparse(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn is_reparse(_metadata: &std::fs::Metadata) -> bool {
    false
}

fn at(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

fn checked_directory(path: &Path) -> io::Result<bool> {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid storage directory",
        ));
    }
    for ancestor in path.ancestors() {
        match std::fs::symlink_metadata(ancestor) {
            Ok(metadata)
                if metadata.file_type().is_symlink()
                    || is_reparse(&metadata)
                    || !metadata.is_dir() =>
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} is not a regular directory", ancestor.display()),
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(at(ancestor, error)),
        }
    }
    Ok(true)
}

pub(crate) fn regular_file(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata)
            if metadata.is_file()
                && !metadata.file_type().is_symlink()
                && !is_reparse(&metadata) =>
        {
            Ok(true)
        }
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", path.display()),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(at(path, error)),
    }
}

pub(crate) fn read_bounded_text(path: &Path, limit: u64) -> Option<String> {
    fn regular(metadata: &std::fs::Metadata) -> bool {
        metadata.is_file() && !metadata.file_type().is_symlink() && !is_reparse(metadata)
    }

    if !regular(&std::fs::symlink_metadata(path).ok()?) {
        return None;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW | O_NONBLOCK: reject swapped symlinks and never wait on a FIFO.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path).ok()?;
    if !regular(&file.metadata().ok()?) {
        return None;
    }
    let mut text = String::new();
    file.take(limit).read_to_string(&mut text).ok()?;
    Some(text)
}

fn remove_file(path: &Path) -> io::Result<()> {
    if regular_file(path)? {
        std::fs::remove_file(path).map_err(|error| at(path, error))?;
    }
    Ok(())
}

pub fn clear(paths: &Paths, selection: ClearStorage) -> io::Result<()> {
    // The lease remains held through preflight and every deletion, including caches.
    if !checked_directory(&paths.data)? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "profile data directory is missing; reopen Voidview and retry",
        ));
    }
    let _lease =
        backends::exclusive_storage_lease(&paths.data).map_err(|error| at(&paths.data, error))?;
    match selection {
        ClearStorage::Profile(id) => {
            backends::account_profiles::clear_under_lease(&paths.data, Some(id))?;
        }
        ClearStorage::Data => {
            let config_exists = checked_directory(&paths.config)?;
            let _config_lease = if config_exists
                && std::fs::canonicalize(&paths.config)? != std::fs::canonicalize(&paths.data)?
            {
                Some(
                    backends::exclusive_storage_lease(&paths.config)
                        .map_err(|error| at(&paths.config, error))?,
                )
            } else {
                None
            };
            let mut files = Vec::new();
            for suffix in ["", "-journal", "-wal", "-shm"] {
                let mut name = paths.database().into_os_string();
                name.push(suffix);
                files.push(std::path::PathBuf::from(name));
            }
            files.extend(backends::import_backup_files(&paths.database()));
            if config_exists {
                let setup = paths.setup_file();
                files.push(backends::setup::whisper_notifications_path(&setup));
                files.push(backends::setup::trade_sale_prompts_path(&setup));
                files.push(setup);
                for name in [
                    "timer-columns",
                    "riven-columns",
                    "density",
                    "rounded-corners",
                    "update-dismissed-version",
                    MARKET_FAVORITES_FILE,
                ] {
                    files.push(paths.config.join(name));
                }
            }
            // Check every target before unlinking any file. Unlinking the name, rather than
            // opening the SQLite inode, leaves any hard-linked external name untouched.
            for file in &files {
                regular_file(file)?;
            }
            backends::account_profiles::clear_under_lease(&paths.data, None)?;
            for file in &files {
                remove_file(file)?;
            }
        }
        ClearStorage::Cache => {
            if !checked_directory(&paths.cache)? {
                return Ok(());
            }
            let mut directories = Vec::new();
            for name in [
                "catalog",
                "prices",
                "rivens",
                "market-set-details",
                "thumbnails",
            ] {
                let directory = paths.cache.join(name);
                if checked_directory(&directory)? {
                    directories.push(directory);
                }
            }
            let mut locked_directories = Vec::new();
            for (name, files) in [
                ("worldstate", &["generation.json", "failure.json"][..]),
                ("arbitrations", &["schedule.json", "tiers.json"][..]),
            ] {
                let directory = paths.cache.join(name);
                if checked_directory(&directory)? {
                    regular_file(&directory.join("write.lock"))?;
                    for file in files {
                        regular_file(&directory.join(file))?;
                    }
                    locked_directories.push((directory, files));
                }
            }
            // Hold both writer locks before removing anything, including the other caches.
            let mut guards = Vec::new();
            for (directory, _) in &locked_directories {
                guards.push(
                    backends::lock_public_cache(directory).map_err(|error| at(directory, error))?,
                );
            }
            for (directory, files) in &locked_directories {
                for file in *files {
                    regular_file(&directory.join(file))?;
                }
            }
            for directory in directories {
                std::fs::remove_dir_all(&directory).map_err(|error| at(&directory, error))?;
            }
            for (directory, files) in locked_directories {
                for file in files {
                    remove_file(&directory.join(file))?;
                }
            }
            drop(guards);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn clear_cache_removes_known_cache_data_and_preserves_other_roots() {
        let temp = tempfile::tempdir().unwrap();
        let mut paths = Paths::under(temp.path().canonicalize().unwrap());
        // On Windows the cache and state may share a base directory.
        paths.state = paths.cache.clone();
        paths.ensure().unwrap();
        for name in [
            "catalog",
            "prices",
            "rivens",
            "market-set-details",
            "thumbnails",
            "worldstate",
            "arbitrations",
        ] {
            fs::create_dir_all(paths.cache.join(name)).unwrap();
        }
        fs::write(paths.cache.join("catalog/data"), "cached").unwrap();
        fs::write(paths.cache.join("worldstate/generation.json"), "cached").unwrap();
        fs::write(paths.cache.join("arbitrations/schedule.json"), "cached").unwrap();
        fs::write(paths.cache.join("arbitrations/tiers.json"), "cached").unwrap();
        fs::write(paths.cache.join("worldstate/failure.json"), "cached").unwrap();
        fs::write(paths.config.join("setup.json"), "settings").unwrap();
        fs::write(paths.models_dir().join("model"), "model").unwrap();
        fs::write(paths.state.join("log"), "log").unwrap();
        clear(&paths, ClearStorage::Cache).unwrap();
        assert!(!paths.cache.join("catalog").exists());
        assert!(!paths.cache.join("worldstate/generation.json").exists());
        assert!(!paths.cache.join("arbitrations/schedule.json").exists());
        assert!(!paths.cache.join("arbitrations/tiers.json").exists());
        assert!(!paths.cache.join("worldstate/failure.json").exists());
        assert!(paths.cache.join("worldstate/write.lock").is_file());
        assert!(paths.cache.join("arbitrations/write.lock").is_file());
        assert!(paths.config.join("setup.json").is_file());
        assert!(paths.models_dir().join("model").is_file());
        assert!(paths.state.join("log").is_file());
        clear(&paths, ClearStorage::Cache).unwrap();
    }

    #[test]
    fn clear_legacy_profile_preserves_settings_and_other_data() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::under(temp.path().canonicalize().unwrap());
        paths.ensure().unwrap();
        fs::write(paths.database(), "legacy").unwrap();
        fs::write(paths.setup_file(), "settings").unwrap();
        clear(&paths, ClearStorage::Profile(0)).unwrap();
        assert!(!paths.database().exists());
        assert!(paths.setup_file().is_file());
    }

    #[test]
    fn clear_data_resets_settings_without_removing_models() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::under(temp.path().canonicalize().unwrap());
        paths.ensure().unwrap();
        for name in [
            "setup.json",
            "timer-columns",
            "riven-columns",
            "density",
            "rounded-corners",
            "update-dismissed-version",
            MARKET_FAVORITES_FILE,
        ] {
            fs::write(paths.config.join(name), "setting").unwrap();
        }
        let whispers = backends::setup::whisper_notifications_path(&paths.setup_file());
        fs::write(&whispers, "true").unwrap();
        fs::write(paths.models_dir().join("model"), "model").unwrap();
        let backups = backends::import_backup_files(&paths.database());
        for backup in &backups {
            fs::write(backup, "history").unwrap();
        }
        clear(&paths, ClearStorage::Data).unwrap();
        assert!(backups.iter().all(|backup| !backup.exists()));
        assert!(!paths.setup_file().exists());
        assert!(!whispers.exists());
        assert!(!paths.config.join("timer-columns").exists());
        assert!(!paths.config.join("riven-columns").exists());
        assert!(!paths.config.join("density").exists());
        assert!(!paths.config.join("rounded-corners").exists());
        assert!(!paths.config.join("update-dismissed-version").exists());
        assert!(!paths.config.join(MARKET_FAVORITES_FILE).exists());
        assert!(paths.models_dir().join("model").is_file());
        assert!(!paths.database().exists());
        clear(&paths, ClearStorage::Data).unwrap();

        let mut same_directory = paths.clone();
        same_directory.config = paths.data.join(".");
        fs::write(same_directory.setup_file(), "setting").unwrap();
        clear(&same_directory, ClearStorage::Data).unwrap();
        assert!(!same_directory.setup_file().exists());

        let mut missing_config = paths.clone();
        missing_config.config = temp.path().join("missing-config");
        clear(&missing_config, ClearStorage::Data).unwrap();
        assert!(!missing_config.config.exists());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_linked_cache_directory() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::under(temp.path().canonicalize().unwrap().join("profile"));
        paths.ensure().unwrap();
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), "value").unwrap();
        std::os::unix::fs::symlink(&outside, paths.cache.join("catalog")).unwrap();
        assert!(clear(&paths, ClearStorage::Cache).is_err());
        assert!(outside.join("keep").is_file());
    }
    #[test]
    fn unlinking_a_hardlinked_database_preserves_the_other_name() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::under(temp.path().canonicalize().unwrap().join("profile"));
        paths.ensure().unwrap();
        let outside = temp.path().join("outside");
        fs::write(&outside, "valuable").unwrap();
        fs::hard_link(&outside, paths.database()).unwrap();
        clear(&paths, ClearStorage::Data).unwrap();
        assert!(!paths.database().exists());
        assert_eq!(fs::read_to_string(outside).unwrap(), "valuable");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_linked_sidecars_before_deleting_anything() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::under(temp.path().canonicalize().unwrap().join("profile"));
        paths.ensure().unwrap();
        let outside = temp.path().join("outside");
        fs::write(&outside, "valuable").unwrap();
        fs::write(paths.database(), "database").unwrap();
        fs::write(paths.setup_file(), "settings").unwrap();
        std::os::unix::fs::symlink(&outside, paths.data.join("voidview.sqlite3-wal")).unwrap();
        assert!(clear(&paths, ClearStorage::Data).is_err());
        assert!(paths.database().is_file());
        assert!(paths.setup_file().is_file());
        assert_eq!(fs::read_to_string(outside).unwrap(), "valuable");
    }

    #[cfg(unix)]
    #[test]
    fn cache_preflight_rejects_linked_files_without_removing_other_caches() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::under(temp.path().canonicalize().unwrap());
        paths.ensure().unwrap();
        fs::create_dir_all(paths.cache.join("catalog")).unwrap();
        fs::create_dir_all(paths.cache.join("arbitrations")).unwrap();
        let outside = temp.path().join("outside");
        fs::write(&outside, "valuable").unwrap();
        fs::write(paths.cache.join("catalog/cache"), "cached").unwrap();
        std::os::unix::fs::symlink(&outside, paths.cache.join("arbitrations/tiers.json")).unwrap();
        assert!(clear(&paths, ClearStorage::Cache).is_err());
        assert!(paths.cache.join("catalog/cache").exists());
        assert_eq!(fs::read_to_string(outside).unwrap(), "valuable");
    }

    #[test]
    fn active_live_runtime_blocks_clearing_until_it_stops() {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::under(temp.path().canonicalize().unwrap());
        paths.ensure().unwrap();
        fs::write(paths.setup_file(), "settings").unwrap();
        fs::create_dir_all(paths.cache.join("catalog")).unwrap();
        fs::write(paths.cache.join("catalog/cache"), "cached").unwrap();
        let runtime = backends::build(
            &paths,
            &backends::Options::new(backends::Monitor::Idle, true),
        )
        .unwrap();
        let error = clear(&paths, ClearStorage::Data).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert!(error.to_string().contains("close other Voidview sessions"));
        assert!(paths.setup_file().exists());
        assert!(clear(&paths, ClearStorage::Cache).is_err());
        assert!(paths.cache.join("catalog/cache").exists());
        drop(runtime);

        let mut other_profile = paths.clone();
        other_profile.data = temp.path().join("other-data");
        other_profile.ensure().unwrap();
        let runtime = backends::build(
            &other_profile,
            &backends::Options::new(backends::Monitor::Idle, true),
        )
        .unwrap();
        assert_eq!(
            clear(&paths, ClearStorage::Data).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(paths.setup_file().exists());
        drop(runtime);

        clear(&paths, ClearStorage::Data).unwrap();
        clear(&paths, ClearStorage::Cache).unwrap();
        assert!(!paths.setup_file().exists());
        assert!(!paths.cache.join("catalog").exists());
        assert!(paths.data.join("storage.lock").is_file());
    }
}
