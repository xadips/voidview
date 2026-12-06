use std::{cell::Cell, fs};

use tempfile::tempdir;
use warframe_acquisition::{CatalogCache, CatalogCacheError, CatalogFetch, CatalogSource};

const FRAME: &str = "/Lotus/Powersuits/Test/Test";
const CATALOG: &[u8] = br#"[{"uniqueName":"/Lotus/Powersuits/Test/Test","name":"Test Frame","type":"Warframe","category":"Warframes","masterable":true,"imageName":"Test.png","components":[{"uniqueName":"/Lotus/Types/Items/Test","name":"Part","imageName":"Part.png","itemCount":3}]}]"#;

struct Source {
    bytes: Vec<u8>,
    calls: Cell<usize>,
}

impl CatalogSource for Source {
    fn fetch(&self) -> Result<Vec<u8>, CatalogFetch> {
        self.calls.set(self.calls.get() + 1);
        Ok(self.bytes.clone())
    }
}

fn save(cache: &CatalogCache) -> String {
    let source = Source {
        bytes: CATALOG.to_vec(),
        calls: Cell::new(0),
    };
    let fetched = cache.load(&source, 123).unwrap();
    assert_eq!(source.calls.get(), 1);
    format!("{:?}", fetched.index())
}

#[test]
fn network_and_legacy_loads_create_equivalent_reusable_projections() {
    let directory = tempdir().unwrap();
    let cache = CatalogCache::new(directory.path());
    let expected = save(&cache);
    let projection = directory.path().join("catalog-projection.bin");
    assert!(projection.is_file());
    let warm = cache.load_cached().unwrap();
    assert_eq!(warm.fetched_unix(), 123);
    assert_eq!(format!("{:?}", warm.index()), expected);

    fs::remove_file(&projection).unwrap();
    let legacy = cache.load_cached().unwrap();
    assert_eq!(format!("{:?}", legacy.index()), expected);
    assert!(projection.is_file());
    assert_eq!(
        format!("{:?}", cache.load_cached().unwrap().index()),
        expected
    );
}

#[test]
fn corrupt_or_unsupported_projections_rebuild_from_valid_source() {
    let directory = tempdir().unwrap();
    let cache = CatalogCache::new(directory.path());
    let expected = save(&cache);
    let projection = directory.path().join("catalog-projection.bin");
    let pristine = fs::read(&projection).unwrap();
    let variants = [
        {
            let mut data = pristine.clone();
            data[0] ^= 1;
            data
        },
        {
            let mut data = pristine.clone();
            let end = data.len() - 1;
            data[end] ^= 1;
            data
        },
        {
            let mut data = pristine.clone();
            data[40] ^= 1;
            data
        },
        {
            let mut data = pristine.clone();
            data[48..56].copy_from_slice(&u64::MAX.to_le_bytes());
            data
        },
        {
            let mut data = pristine.clone();
            data.pop();
            data
        },
    ];
    for bytes in variants {
        fs::write(&projection, bytes).unwrap();
        let loaded = cache.load_cached().unwrap();
        assert_eq!(format!("{:?}", loaded.index()), expected);
        assert_eq!(fs::read(&projection).unwrap(), pristine);
    }
}

#[test]
fn changed_or_missing_generation_is_never_hidden_by_projection() {
    let directory = tempdir().unwrap();
    let cache = CatalogCache::new(directory.path());
    save(&cache);
    let generation = directory.path().join("catalog-generation.json");
    let original = fs::read(&generation).unwrap();
    let text = String::from_utf8(original.clone()).unwrap();
    let changed = text.replace("Test Frame", "Fake Frame");
    assert_eq!(changed.len(), original.len());
    fs::write(&generation, changed).unwrap();
    assert!(cache.load_cached().is_err());
    fs::remove_file(generation).unwrap();
    assert!(cache.load_cached().is_err());
}

#[test]
fn unwritable_projection_is_a_best_effort_optimization() {
    let directory = tempdir().unwrap();
    let cache = CatalogCache::new(directory.path());
    fs::create_dir(directory.path().join("catalog-projection.bin")).unwrap();
    let expected = save(&cache);
    let offline = cache.load_cached().unwrap();
    assert_eq!(format!("{:?}", offline.index()), expected);
    assert_eq!(offline.index().resolve(FRAME).unwrap().name(), "Test Frame");
}

#[cfg(unix)]
#[test]
fn symlink_projection_is_ignored() {
    use std::os::unix::fs::symlink;
    let directory = tempdir().unwrap();
    let cache = CatalogCache::new(directory.path());
    let expected = save(&cache);
    let projection = directory.path().join("catalog-projection.bin");
    let bytes = fs::read(&projection).unwrap();
    fs::remove_file(&projection).unwrap();
    let elsewhere = directory.path().join("elsewhere.bin");
    fs::write(&elsewhere, bytes).unwrap();
    symlink(&elsewhere, &projection).unwrap();
    assert_eq!(
        format!("{:?}", cache.load_cached().unwrap().index()),
        expected
    );
    assert!(
        fs::symlink_metadata(&projection)
            .unwrap()
            .file_type()
            .is_file()
    );
}

#[test]
fn same_length_valid_generation_invalidates_previous_projection() {
    let first = tempdir().unwrap();
    let second = tempdir().unwrap();
    let cache = CatalogCache::new(first.path());
    save(&cache);
    let source = Source {
        bytes: String::from_utf8(CATALOG.to_vec())
            .unwrap()
            .replace("Test Frame", "Best Frame")
            .into_bytes(),
        calls: Cell::new(0),
    };
    CatalogCache::new(second.path()).load(&source, 124).unwrap();
    let original = fs::read(first.path().join("catalog-generation.json")).unwrap();
    let replacement = fs::read(second.path().join("catalog-generation.json")).unwrap();
    assert_eq!(original.len(), replacement.len());
    fs::write(first.path().join("catalog-generation.json"), replacement).unwrap();
    let reloaded = cache.load_cached().unwrap();
    assert_eq!(reloaded.fetched_unix(), 124);
    assert_eq!(
        reloaded.index().resolve(FRAME).unwrap().name(),
        "Best Frame"
    );
    assert_eq!(
        cache
            .load_cached()
            .unwrap()
            .index()
            .resolve(FRAME)
            .unwrap()
            .name(),
        "Best Frame"
    );
}

#[test]
fn racing_refreshes_and_readers_keep_generation_and_projection_together() {
    use std::sync::{Arc, Barrier};

    let directory = tempdir().unwrap();
    save(&CatalogCache::new(directory.path()));
    let barrier = Arc::new(Barrier::new(3));
    std::thread::scope(|scope| {
        for (stamp, name) in [(124, "Best Frame"), (125, "Rest Frame")] {
            let path = directory.path().to_owned();
            let barrier = barrier.clone();
            scope.spawn(move || {
                let source = Source {
                    bytes: String::from_utf8(CATALOG.to_vec())
                        .unwrap()
                        .replace("Test Frame", name)
                        .into_bytes(),
                    calls: Cell::new(0),
                };
                barrier.wait();
                for _ in 0..12 {
                    if let Err(error) = CatalogCache::new(&path).load(&source, stamp) {
                        assert!(matches!(error, CatalogCacheError::CacheWrite));
                    }
                }
            });
        }
        barrier.wait();
        for _ in 0..100 {
            let loaded = CatalogCache::new(directory.path()).load_cached().unwrap();
            let name = loaded.index().resolve(FRAME).unwrap().name();
            assert!(matches!(
                (loaded.fetched_unix(), name),
                (123, "Test Frame") | (124, "Best Frame") | (125, "Rest Frame")
            ));
        }
    });
}
