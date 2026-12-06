//! Cache eviction and budget tests.

use super::record::{CACHE_RESCAN_WRITES, directory_modified, evict, persist};
use super::tests::{mock_loader, url, wait};
use super::*;
use std::{fs::File, net::TcpListener, time::SystemTime};

#[test]
fn cache_evicts_oldest_owned_files_and_retains_an_offline_entry() {
    let dir = tempfile::tempdir().unwrap();
    let old = cache_path(dir.path(), &url("old.png"));
    let new = cache_path(dir.path(), &url("new.png"));
    let image = Thumbnail {
        width: 4,
        height: 4,
        rgba: vec![7; 64],
    };
    persist(&old, &image).unwrap();
    File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_times(
            fs::FileTimes::new()
                .set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1)),
        )
        .unwrap();
    persist(&new, &image).unwrap();
    let unrelated = dir.path().join("other.rgba");
    fs::write(&unrelated, b"untouched").unwrap();
    evict(dir.path(), fs::metadata(&new).unwrap().len(), None);
    assert!(!old.exists());
    assert!(new.exists() && unrelated.exists());
    // A fresh loader also enforces the budget before an offline cache hit.
    let oversized = File::create(&old).unwrap();
    oversized.set_len(CACHE_BUDGET + 1).unwrap();
    let undersized = cache_path(dir.path(), &url("undersized.png"));
    fs::write(&undersized, b"bad").unwrap();
    oversized
        .set_times(
            fs::FileTimes::new().set_modified(
                std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(4_000_000_000),
            ),
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let loader = mock_loader(dir.path(), addr);
    assert_eq!(
        *wait(&loader.request(&url("new.png")).unwrap()).unwrap(),
        image
    );
    assert!(!old.exists());
    assert!(!undersized.exists());
}

#[test]
fn cache_budget_accounts_for_both_formats_and_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let directory = dir.path();
    let raw_path = cache_path(directory, &url("raw.png"));
    let compact_path = cache_path(directory, &url("compact.png"));
    let raw = Thumbnail {
        width: 1,
        height: 1,
        rgba: vec![12, 34, 56, 255],
    };
    let compact = Thumbnail {
        width: 192,
        height: 192,
        rgba: vec![7; 192 * 192 * 4],
    };
    let raw_size = persist(&raw_path, &raw).unwrap();
    let mut cache = CacheBudget::default();
    cache.reconcile(directory, CACHE_BUDGET, None);
    cache
        .write(directory, &compact_path, &compact, CACHE_BUDGET)
        .unwrap();
    let compact_size = fs::metadata(&compact_path).unwrap().len();
    assert_eq!(cache.bytes, raw_size + compact_size);
    assert_eq!(cache.writes, 1);

    // Independent loaders hold the same accounting lock. A same-path overwrite must
    // replace its old contribution and keep the newly written file protected.
    cache
        .write(directory, &compact_path, &raw, 2 * raw_size)
        .unwrap();
    assert_eq!(cache.bytes, 2 * raw_size);
    assert_eq!(read_cache(&raw_path).unwrap(), raw);
    assert_eq!(read_cache(&compact_path).unwrap(), raw);
    cache
        .write(directory, &compact_path, &compact, compact_size)
        .unwrap();
    assert_eq!(cache.bytes, compact_size);
    assert!(!raw_path.exists());
    assert_eq!(read_cache(&compact_path).unwrap(), compact);
}

#[test]
fn cache_budget_rechecks_stale_totals_before_evicting_and_periodically() {
    let dir = tempfile::tempdir().unwrap();
    let directory = dir.path();
    let removed = cache_path(directory, &url("removed.png"));
    let changed = cache_path(directory, &url("changed.png"));
    let first = cache_path(directory, &url("first.png"));
    let second = cache_path(directory, &url("second.png"));
    let image = Thumbnail {
        width: 1,
        height: 1,
        rgba: vec![12, 34, 56, 255],
    };
    let size = persist(&removed, &image).unwrap();
    persist(&changed, &image).unwrap();
    let budget = 2 * size;
    let mut cache = CacheBudget::default();
    cache.reconcile(directory, budget, None);

    fs::remove_file(removed).unwrap();
    // Simulate a filesystem where the removal did not advance the directory mtime.
    cache.directory_modified = directory_modified(directory);
    cache.write(directory, &first, &image, budget).unwrap();
    assert!(first.exists() && changed.exists());
    assert_eq!(cache.bytes, 2 * size);

    // An in-place change leaves the parent directory's mtime alone.
    let changed_file = File::options().write(true).open(&changed).unwrap();
    changed_file.set_len(size + 1).unwrap();
    changed_file
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
        .unwrap();
    drop(changed_file);
    let budget = 3 * size;
    cache.writes = CACHE_RESCAN_WRITES - 1;
    cache.write(directory, &second, &image, budget).unwrap();
    assert!(!changed.exists());
    assert!(first.exists() && second.exists());
    assert_eq!(cache.bytes, 2 * size);
}

#[cfg(unix)]
#[test]
fn cache_ignores_symlinks_and_directories_before_opening() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let link = cache_path(dir.path(), &url("link.png"));
    let target = dir.path().join("target");
    fs::write(&target, b"outside").unwrap();
    symlink(&target, &link).unwrap();
    let subdir = cache_path(dir.path(), &url("dir.png"));
    fs::create_dir(&subdir).unwrap();
    assert!(read_cache(&link).is_none());
    assert!(read_cache(&subdir).is_none());
    evict(dir.path(), 0, None);
    assert!(fs::symlink_metadata(&link).is_ok() && subdir.is_dir());
    assert_eq!(fs::read(target).unwrap(), b"outside");
}
