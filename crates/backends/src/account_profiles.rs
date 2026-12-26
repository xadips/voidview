//! Private, isolated account profiles with a lease shared by the production runtime.

use std::fs::{self, File, OpenOptions};
use std::io::{Error, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use local_store::{SnapshotMeta, SqliteStore};
use ring::digest::{SHA256, digest};
use warframe_acquisition::{
    AcquisitionResult, CatalogIndex, InventoryAcquirer, InventoryTransport, MemoryReader,
    ProcessDiscovery,
};
use zeroize::Zeroizing;

const SEED_FILE: &str = "account-seed-v1";
const MAGIC: &[u8; 8] = b"VVPROF01";
const SEED_LENGTH: usize = 32;
const RECORD_LENGTH: usize = 8 + SEED_LENGTH + 32;

/// Errors intentionally omit local paths, account identities and inventory details.
#[derive(Clone, Debug, thiserror::Error)]
pub enum ProfileError {
    #[error("account storage is unavailable or already in use")]
    Storage,
    #[error("account storage is not private")]
    Unsafe,
    #[error("the account seed is missing while profiles exist")]
    SeedMissing,
    #[error("the account seed is damaged or unsupported")]
    SeedCorrupt,
    #[error("secure random numbers are unavailable")]
    Random,
    #[error("inventory account verification failed")]
    Acquisition(warframe_acquisition::AcquisitionFailure),
    #[error("the account database could not be opened or updated")]
    Database,
}

/// Holds the account storage lease and installation seed for its entire lifetime.
pub struct ProfileManager {
    data: PathBuf,
    seed: Zeroizing<[u8; SEED_LENGTH]>,
    _lease: Option<File>,
    #[cfg(windows)]
    _local_root: platform::paths::LocalDirectoryGuard,
}

impl ProfileManager {
    /// Open an existing private data directory under an exclusive storage lease.
    pub fn open(data: &Path) -> Result<Self, ProfileError> {
        if !data.is_absolute() {
            return Err(ProfileError::Unsafe);
        }
        let seed_path = data.join(SEED_FILE);
        if !platform::paths::account_database_is_private(&seed_path) {
            return Err(ProfileError::Unsafe);
        }
        let lease = crate::storage_lease::exclusive(data).map_err(|_| ProfileError::Storage)?;
        Self::open_with_lease(data, Some(lease))
    }

    pub(crate) fn open_with_lease(data: &Path, lease: Option<File>) -> Result<Self, ProfileError> {
        #[cfg(windows)]
        let local_root =
            platform::paths::hold_local_directory(data).map_err(|_| ProfileError::Unsafe)?;
        let seed_path = data.join(SEED_FILE);
        if !platform::paths::account_database_is_private(&seed_path) {
            return Err(ProfileError::Unsafe);
        }
        let seed = match fs::symlink_metadata(&seed_path) {
            Ok(_) => read_seed(&seed_path)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if profiles_exist(data)? {
                    return Err(ProfileError::SeedMissing);
                }
                create_seed(data, &seed_path)?
            }
            Err(_) => return Err(ProfileError::Storage),
        };
        Ok(Self {
            data: data.to_owned(),
            seed,
            _lease: lease,
            #[cfg(windows)]
            _local_root: local_root,
        })
    }

    /// Derive an installation- and profile-specific key for saved legacy event IDs.
    pub(crate) fn saved_history_key(&self, id: u32) -> ring::hmac::Key {
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &*self.seed);
        let mut context = ring::hmac::Context::with_key(&key);
        context.update(b"voidview saved history ids v1\0");
        context.update(&id.to_be_bytes());
        ring::hmac::Key::new(ring::hmac::HMAC_SHA256, context.sign().as_ref())
    }

    pub(crate) fn acquire<D: ProcessDiscovery, M: MemoryReader, T: InventoryTransport>(
        &mut self,
        acquirer: &InventoryAcquirer<D, M, T>,
        catalog: &CatalogIndex,
    ) -> Result<(AcquisitionResult, u32, PathBuf), ProfileError> {
        let (inventory, account) = acquirer
            .acquire_identified(catalog, &self.seed)
            .map_err(ProfileError::Acquisition)?
            .into_parts();
        let known = profile_paths(&self.data)?;
        let accounts = private_child(&self.data, "accounts")?;
        let version = private_child(&accounts, "v1")?;
        let folder = private_child(&version, &account.folder_component())?;
        let id = if let Some((id, _)) = known.iter().find(|(_, path)| *path == folder) {
            *id
        } else {
            let id = known
                .iter()
                .map(|(id, _)| *id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or(ProfileError::Storage)?;
            let alias = folder.join("alias");
            let mut staged =
                tempfile::NamedTempFile::new_in(&self.data).map_err(|_| ProfileError::Storage)?;
            write!(staged, "{id}").map_err(|_| ProfileError::Storage)?;
            staged
                .as_file()
                .sync_all()
                .map_err(|_| ProfileError::Storage)?;
            staged
                .persist_noclobber(alias)
                .map_err(|_| ProfileError::Storage)?;
            id
        };
        let path = folder.join("voidview.sqlite3");
        if !platform::paths::account_database_is_private(&path) {
            return Err(ProfileError::Unsafe);
        }
        Ok((inventory, id, path))
    }

    /// Acquire a fresh inventory and access only its corresponding scoped profile.
    /// The callback cannot move the database or lease out of this manager.
    pub fn with_verified_profile<D, M, T, R>(
        &mut self,
        acquirer: &InventoryAcquirer<D, M, T>,
        catalog: &CatalogIndex,
        callback: impl FnOnce(&mut Profile<'_>) -> R,
    ) -> Result<R, ProfileError>
    where
        D: ProcessDiscovery,
        M: MemoryReader,
        T: InventoryTransport,
    {
        let (inventory, _, path) = self.acquire(acquirer, catalog)?;
        let store = SqliteStore::open(&path).map_err(|_| ProfileError::Database)?;
        if !platform::paths::account_database_is_private(&path) {
            return Err(ProfileError::Unsafe);
        }
        let mut profile = Profile {
            store,
            inventory: &inventory,
        };
        Ok(callback(&mut profile))
    }
}

/// A profile is scoped to one verified acquisition and one callback invocation.
pub struct Profile<'a> {
    store: SqliteStore,
    inventory: &'a AcquisitionResult,
}

impl Profile<'_> {
    /// Persist the inventory that verified this account.
    pub fn save_inventory(&mut self, metadata: &SnapshotMeta) -> Result<(), ProfileError> {
        self.store
            .replace_collection(self.inventory.snapshot(), metadata)
            .map_err(|_| ProfileError::Database)
    }

    /// Load the saved inventory for this account.
    pub fn load_saved_inventory(
        &self,
    ) -> Result<Vec<runtime::collection::CollectionRow>, ProfileError> {
        self.store
            .load_collection()
            .map(|collection| {
                collection
                    .entries()
                    .map(runtime::collection::CollectionRow::from)
                    .collect()
            })
            .map_err(|_| ProfileError::Database)
    }
}

fn read_alias(path: &Path) -> Result<u32, ProfileError> {
    if !platform::paths::account_database_is_private(path) {
        return Err(ProfileError::Unsafe);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000);
    }
    let file = options.open(path).map_err(|_| ProfileError::Storage)?;
    let metadata = file.metadata().map_err(|_| ProfileError::Storage)?;
    if !metadata.is_file() || is_reparse(&metadata) || metadata.len() > 10 {
        return Err(ProfileError::Unsafe);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.nlink() != 1 || metadata.permissions().mode() & 0o077 != 0 {
            return Err(ProfileError::Unsafe);
        }
    }
    let mut bytes = Vec::new();
    file.take(11)
        .read_to_end(&mut bytes)
        .map_err(|_| ProfileError::Storage)?;
    let id = std::str::from_utf8(&bytes)
        .map_err(|_| ProfileError::Storage)?
        .parse::<u32>()
        .map_err(|_| ProfileError::Storage)?;
    if id == 0 {
        return Err(ProfileError::Storage);
    }
    Ok(id)
}

pub(crate) fn profile_paths(data: &Path) -> Result<Vec<(u32, PathBuf)>, ProfileError> {
    let accounts = data.join("accounts");
    let version = accounts.join("v1");
    #[cfg(windows)]
    let mut _directory_guards = Vec::new();
    for path in [&accounts, &version] {
        match fs::symlink_metadata(path) {
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() && !is_reparse(&m) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            _ => return Err(ProfileError::Unsafe),
        }
        #[cfg(windows)]
        _directory_guards
            .push(platform::paths::hold_local_directory(path).map_err(|_| ProfileError::Unsafe)?);
    }
    let mut result = Vec::new();
    for entry in fs::read_dir(version).map_err(|_| ProfileError::Storage)? {
        let entry = entry.map_err(|_| ProfileError::Storage)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Err(ProfileError::Unsafe);
        };
        if name.len() != 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(ProfileError::Unsafe);
        }
        let folder = entry.path();
        let meta = fs::symlink_metadata(&folder).map_err(|_| ProfileError::Storage)?;
        if !meta.is_dir() || meta.file_type().is_symlink() || is_reparse(&meta) {
            return Err(ProfileError::Unsafe);
        }
        #[cfg(windows)]
        let _folder_guard =
            platform::paths::hold_local_directory(&folder).map_err(|_| ProfileError::Unsafe)?;
        let alias = folder.join("alias");
        match fs::symlink_metadata(&alias) {
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && fs::read_dir(&folder)
                        .map_err(|_| ProfileError::Storage)?
                        .next()
                        .is_none() =>
            {
                continue;
            }
            Err(_) => return Err(ProfileError::Storage),
            Ok(meta) if !meta.is_file() || meta.file_type().is_symlink() || is_reparse(&meta) => {
                return Err(ProfileError::Unsafe);
            }
            Ok(_) => {}
        }
        let id = read_alias(&alias)?;
        if id == 0 || result.iter().any(|(old, _)| *old == id) {
            return Err(ProfileError::Storage);
        }
        result.push((id, folder));
    }
    result.sort_by_key(|(id, _)| *id);
    Ok(result)
}

fn profiles_exist(data: &Path) -> Result<bool, ProfileError> {
    let accounts = data.join("accounts");
    match fs::symlink_metadata(&accounts) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(ProfileError::Storage),
    }
}

fn private_child(parent: &Path, name: &str) -> Result<PathBuf, ProfileError> {
    let path = parent.join(name);
    #[cfg(unix)]
    let mut builder = fs::DirBuilder::new();
    #[cfg(not(unix))]
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(ProfileError::Storage),
    }
    let metadata = fs::symlink_metadata(&path).map_err(|_| ProfileError::Storage)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() || is_reparse(&metadata) {
        return Err(ProfileError::Unsafe);
    }
    if !platform::paths::account_database_is_private(&path.join("voidview.sqlite3")) {
        return Err(ProfileError::Unsafe);
    }
    Ok(path)
}

#[cfg(windows)]
fn is_reparse(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & 0x400 != 0
}
#[cfg(not(windows))]
fn is_reparse(_: &fs::Metadata) -> bool {
    false
}

fn read_seed(path: &Path) -> Result<Zeroizing<[u8; SEED_LENGTH]>, ProfileError> {
    if !platform::paths::account_database_is_private(path) {
        return Err(ProfileError::Unsafe);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let mut file = options.open(path).map_err(|_| ProfileError::Unsafe)?;
    let metadata = file.metadata().map_err(|_| ProfileError::Storage)?;
    if !metadata.is_file() || is_reparse(&metadata) {
        return Err(ProfileError::Unsafe);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.nlink() != 1 || metadata.permissions().mode() & 0o077 != 0 {
            return Err(ProfileError::Unsafe);
        }
    }
    if metadata.len() != RECORD_LENGTH as u64 {
        return Err(ProfileError::SeedCorrupt);
    }
    let mut record = Zeroizing::new([0; RECORD_LENGTH]);
    file.read_exact(&mut *record)
        .map_err(|_| ProfileError::SeedCorrupt)?;
    if &record[..MAGIC.len()] != MAGIC
        || digest(&SHA256, &record[..MAGIC.len() + SEED_LENGTH]).as_ref()
            != &record[MAGIC.len() + SEED_LENGTH..]
    {
        return Err(ProfileError::SeedCorrupt);
    }
    let mut seed = Zeroizing::new([0; SEED_LENGTH]);
    seed.copy_from_slice(&record[MAGIC.len()..MAGIC.len() + SEED_LENGTH]);
    Ok(seed)
}

fn create_seed(data: &Path, path: &Path) -> Result<Zeroizing<[u8; SEED_LENGTH]>, ProfileError> {
    let mut seed = Zeroizing::new([0; SEED_LENGTH]);
    getrandom::fill(&mut *seed).map_err(|_| ProfileError::Random)?;
    let mut record = Zeroizing::new([0; RECORD_LENGTH]);
    record[..MAGIC.len()].copy_from_slice(MAGIC);
    record[MAGIC.len()..MAGIC.len() + SEED_LENGTH].copy_from_slice(&*seed);
    let checksum = digest(&SHA256, &record[..MAGIC.len() + SEED_LENGTH]);
    record[MAGIC.len() + SEED_LENGTH..].copy_from_slice(checksum.as_ref());
    let mut staged = tempfile::NamedTempFile::new_in(data).map_err(|_| ProfileError::Storage)?;
    staged
        .write_all(&*record)
        .map_err(|_| ProfileError::Storage)?;
    staged
        .as_file()
        .sync_all()
        .map_err(|_| ProfileError::Storage)?;
    staged
        .persist_noclobber(path)
        .map_err(|_| ProfileError::Storage)?;
    #[cfg(unix)]
    File::open(data)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| ProfileError::Storage)?;
    read_seed(path)
}

fn clear_invalid() -> Error {
    Error::new(
        ErrorKind::InvalidData,
        "account storage is unsafe or invalid",
    )
}
fn clear_checked(path: &Path, dir: bool) -> std::io::Result<bool> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(clear_invalid()),
    };
    if meta.file_type().is_symlink()
        || is_reparse(&meta)
        || (dir && !meta.is_dir())
        || (!dir && !meta.is_file())
    {
        return Err(clear_invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !dir && meta.nlink() != 1 {
            return Err(clear_invalid());
        }
    }
    Ok(true)
}
fn clear_db_files(db: &Path) -> Vec<PathBuf> {
    let mut files = vec![db.to_owned()];
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut n = db.as_os_str().to_owned();
        n.push(suffix);
        files.push(n.into());
    }
    files.extend(local_store::import_backup_files(db));
    files
}

fn clear_validate_root(data: &Path) -> std::io::Result<()> {
    if !data.is_absolute()
        || data
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(clear_invalid());
    }
    for ancestor in data.ancestors() {
        if !clear_checked(ancestor, true)? {
            return Err(clear_invalid());
        }
    }
    Ok(())
}

/// Remove selected account storage while the caller holds the exclusive data-root lease.
/// Unknown files, links and malformed profile directories make the operation fail before deletion.
pub fn clear_under_lease(data: &Path, selection: Option<u32>) -> std::io::Result<()> {
    #[cfg(windows)]
    let _local_root = platform::paths::hold_local_directory(data).map_err(|_| clear_invalid())?;
    clear_validate_root(data)?;
    let mut files = Vec::new();
    let mut directories = Vec::new();
    #[cfg(windows)]
    let mut directory_guards = Vec::new();
    let mut aliases = std::collections::HashSet::new();
    let mut found = false;
    if selection == Some(0) {
        files.extend(clear_db_files(&data.join("voidview.sqlite3")));
    } else {
        let accounts = data.join("accounts");
        if clear_checked(&accounts, true)? {
            #[cfg(windows)]
            directory_guards.push(
                platform::paths::hold_local_directory(&accounts).map_err(|_| clear_invalid())?,
            );
            let version = accounts.join("v1");
            for entry in fs::read_dir(&accounts).map_err(|_| clear_invalid())? {
                let entry = entry.map_err(|_| clear_invalid())?;
                if entry.file_name() != "v1" {
                    return Err(clear_invalid());
                }
            }
            if clear_checked(&version, true)? {
                #[cfg(windows)]
                directory_guards.push(
                    platform::paths::hold_local_directory(&version).map_err(|_| clear_invalid())?,
                );
                for entry in fs::read_dir(&version).map_err(|_| clear_invalid())? {
                    let entry = entry.map_err(|_| clear_invalid())?;
                    let name = entry.file_name();
                    let Some(name) = name.to_str() else {
                        return Err(clear_invalid());
                    };
                    if name.len() != 64
                        || !name
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    {
                        return Err(clear_invalid());
                    }
                    let folder = entry.path();
                    if !clear_checked(&folder, true)? {
                        return Err(clear_invalid());
                    }
                    #[cfg(windows)]
                    directory_guards.push(
                        platform::paths::hold_local_directory(&folder)
                            .map_err(|_| clear_invalid())?,
                    );
                    let alias = folder.join("alias");
                    if !clear_checked(&alias, false)? {
                        if fs::read_dir(&folder)
                            .map_err(|_| clear_invalid())?
                            .next()
                            .is_none()
                        {
                            if selection.is_none() {
                                directories.push(folder);
                            }
                            continue;
                        }
                        return Err(clear_invalid());
                    }
                    let id = read_alias(&alias).map_err(|_| clear_invalid())?;
                    if !aliases.insert(id) {
                        return Err(clear_invalid());
                    }
                    if selection.is_some_and(|wanted| wanted != id) {
                        continue;
                    }
                    found = true;
                    let mut known = clear_db_files(&folder.join("voidview.sqlite3"));
                    known.push(alias);
                    for entry in fs::read_dir(&folder).map_err(|_| clear_invalid())? {
                        if !known.contains(&entry.map_err(|_| clear_invalid())?.path()) {
                            return Err(clear_invalid());
                        }
                    }
                    files.extend(known);
                    directories.push(folder);
                }
                if selection.is_none() {
                    directories.push(version);
                }
            }
            if selection.is_none() {
                directories.push(accounts);
            }
        }
        if selection.is_none() {
            files.push(data.join(SEED_FILE));
        } else if !found {
            return Err(Error::new(
                ErrorKind::NotFound,
                "account profile is unavailable",
            ));
        }
    }
    for path in &files {
        clear_checked(path, false)?;
    }
    for path in files {
        if clear_checked(&path, false)? {
            fs::remove_file(path).map_err(|_| clear_invalid())?;
        }
    }
    #[cfg(windows)]
    drop(directory_guards);
    for path in directories {
        fs::remove_dir(path).map_err(|_| clear_invalid())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use warframe_acquisition::{
        AcquisitionError, GameProcess, InventoryAuthorization, ReadableRegion, RegionScanPriority,
    };

    struct Discovery;
    impl ProcessDiscovery for Discovery {
        fn discover(&self) -> Result<Option<GameProcess>, AcquisitionError> {
            Ok(Some(GameProcess::new(7)))
        }
    }
    struct Memory(Vec<u8>);
    impl MemoryReader for Memory {
        fn readable_regions(
            &self,
            _: &GameProcess,
        ) -> Result<Vec<ReadableRegion>, AcquisitionError> {
            Ok(vec![ReadableRegion::classified(
                0x1000,
                self.0.len(),
                RegionScanPriority::WritableAnonymous,
            )])
        }
        fn read_at(
            &self,
            _: &GameProcess,
            address: u64,
            output: &mut [u8],
        ) -> Result<usize, AcquisitionError> {
            let start = usize::try_from(address - 0x1000).unwrap();
            let count = output.len().min(self.0.len().saturating_sub(start));
            output[..count].copy_from_slice(&self.0[start..start + count]);
            Ok(count)
        }
    }
    struct Transport(Result<Vec<u8>, AcquisitionError>);
    impl InventoryTransport for Transport {
        fn fetch(&self, _: &InventoryAuthorization) -> Result<Vec<u8>, AcquisitionError> {
            self.0.clone()
        }
    }
    fn acquirer(
        account: &str,
        body: Result<Vec<u8>, AcquisitionError>,
    ) -> InventoryAcquirer<Discovery, Memory, Transport> {
        let candidate =
            format!("noise?accountId={account}&nonce=123456789012345678&platform=synthetic ");
        InventoryAcquirer::new(
            Discovery,
            Memory(candidate.repeat(3).into_bytes()),
            Transport(body),
        )
    }
    fn catalog() -> CatalogIndex {
        CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Powersuits/Test/Test","name":"Test Frame","type":"Warframe","category":"Warframes","masterable":true},{"uniqueName":"/Lotus/Powersuits/Other/Other","name":"Other Frame","type":"Warframe","category":"Warframes","masterable":true}]"#).unwrap()
    }
    fn body() -> Vec<u8> {
        br#"{"LastInventorySync":1,"Suits":[{"ItemType":"/Lotus/Powersuits/Test/Test"}]}"#.to_vec()
    }
    fn body_b() -> Vec<u8> {
        br#"{"LastInventorySync":1,"Suits":[{"ItemType":"/Lotus/Powersuits/Other/Other"}]}"#
            .to_vec()
    }
    fn saved_name(profile: &Profile<'_>) -> Option<String> {
        profile
            .load_saved_inventory()
            .unwrap()
            .first()
            .map(|entry| entry.name.clone())
    }
    fn directory() -> tempfile::TempDir {
        #[cfg(windows)]
        {
            let local = std::env::var_os("LOCALAPPDATA").unwrap();
            tempfile::tempdir_in(local).unwrap()
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir()
                .unwrap()
        }
        #[cfg(not(any(unix, windows)))]
        {
            tempfile::tempdir().unwrap()
        }
    }
    #[test]
    fn account_aliases_switch_and_clear_without_touching_other_data() {
        let root = directory();
        let data = root.path();
        let mut manager = ProfileManager::open(data).unwrap();
        let (_, first, a_path) = manager
            .acquire(&acquirer(A, Ok(body())), &catalog())
            .unwrap();
        let (_, second, b_path) = manager
            .acquire(&acquirer(B, Ok(body_b())), &catalog())
            .unwrap();
        let (_, again, _) = manager
            .acquire(&acquirer(A, Ok(body())), &catalog())
            .unwrap();
        assert_eq!((first, second, again), (1, 2, 1));
        let mut a = SqliteStore::open(&a_path).unwrap();
        let b = SqliteStore::open(&b_path).unwrap();
        let (result, _, _) = manager
            .acquire(&acquirer(A, Ok(body())), &catalog())
            .unwrap();
        a.replace_collection(result.snapshot(), &SnapshotMeta::fake("synthetic").unwrap())
            .unwrap();
        assert_eq!(b.load_collection().unwrap().entries().count(), 0);
        assert!(
            manager
                .acquire(
                    &acquirer(B, Err(AcquisitionError::InventoryRequestFailed)),
                    &catalog()
                )
                .is_err()
        );
        drop((a, b, manager));
        let _lease = crate::storage_lease::exclusive(data).unwrap();
        fs::write(data.join("unrelated"), b"keep").unwrap();
        clear_under_lease(data, Some(first)).unwrap();
        assert!(!a_path.exists());
        assert!(b_path.exists());
        assert_eq!(
            profile_paths(data)
                .unwrap()
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>(),
            vec![second]
        );
        clear_under_lease(data, None).unwrap();
        assert!(!b_path.exists());
        assert!(!data.join(SEED_FILE).exists());
        assert_eq!(fs::read(data.join("unrelated")).unwrap(), b"keep");
    }

    #[test]
    fn clear_rejects_duplicate_and_missing_aliases_without_deletion() {
        let root = directory();
        let mut manager = ProfileManager::open(root.path()).unwrap();
        let (_, _, a) = manager
            .acquire(&acquirer(A, Ok(body())), &catalog())
            .unwrap();
        let (_, _, b) = manager
            .acquire(&acquirer(B, Ok(body_b())), &catalog())
            .unwrap();
        drop(manager);
        let b_alias = b.parent().unwrap().join("alias");
        fs::write(&b_alias, b"1").unwrap();
        assert!(clear_under_lease(root.path(), Some(1)).is_err());
        assert!(a.parent().unwrap().exists() && b.parent().unwrap().exists());
        fs::write(b_alias, b"2").unwrap();
        assert_eq!(
            clear_under_lease(root.path(), Some(3)).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        assert!(a.parent().unwrap().exists() && b.parent().unwrap().exists());
    }

    #[test]
    fn clear_preflights_unknown_files_before_removing_anything() {
        let root = directory();
        let mut manager = ProfileManager::open(root.path()).unwrap();
        let (_, _, path) = manager
            .acquire(&acquirer(A, Ok(body())), &catalog())
            .unwrap();
        drop(manager);
        fs::write(path.parent().unwrap().join("unknown"), b"keep").unwrap();
        assert!(clear_under_lease(root.path(), None).is_err());
        assert!(root.path().join(SEED_FILE).exists());
    }

    #[cfg(unix)]
    #[test]
    fn profile_enumeration_rejects_an_alias_symlink() {
        let root = directory();
        let mut manager = ProfileManager::open(root.path()).unwrap();
        let (_, _, path) = manager
            .acquire(&acquirer(A, Ok(body())), &catalog())
            .unwrap();
        let alias = path.parent().unwrap().join("alias");
        fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink("/nonexistent/remote-alias", &alias).unwrap();
        assert!(profile_paths(root.path()).is_err());
    }

    #[test]
    fn account_profiles_manager_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<ProfileManager>();
    }

    const A: &str = "00112233445566778899aabb";
    const B: &str = "ffeeddccbbaa998877665544";

    #[test]
    fn account_profiles_remain_isolated_after_switches_and_restart() {
        let root = directory();
        let data = root.path();
        assert!(
            platform::paths::account_database_is_private(&data.join(SEED_FILE)),
            "private root check"
        );
        let meta = SnapshotMeta::fake("synthetic").unwrap();
        {
            let mut profiles = ProfileManager::open(data).unwrap();
            assert!(matches!(
                ProfileManager::open(data),
                Err(ProfileError::Storage)
            ));
            let a = acquirer(A, Ok(body()));
            let b = acquirer(B, Ok(body_b()));
            profiles
                .with_verified_profile(&a, &catalog(), |profile| {
                    assert_eq!(saved_name(profile), None);
                    profile.save_inventory(&meta).unwrap();
                })
                .unwrap();
            profiles
                .with_verified_profile(&b, &catalog(), |profile| {
                    assert_eq!(saved_name(profile), None);
                    profile.save_inventory(&meta).unwrap();
                })
                .unwrap();
            profiles
                .with_verified_profile(&a, &catalog(), |profile| {
                    assert_eq!(saved_name(profile).as_deref(), Some("Test Frame"));
                })
                .unwrap();
            let invoked = Cell::new(false);
            assert!(matches!(
                profiles.with_verified_profile(
                    &acquirer(B, Err(AcquisitionError::InventoryRequestFailed)),
                    &catalog(),
                    |_| invoked.set(true)
                ),
                Err(ProfileError::Acquisition(_))
            ));
            assert!(!invoked.get());
            assert!(!data.join("voidview.sqlite3").exists());
        }
        let mut profiles = ProfileManager::open(data).unwrap();
        profiles
            .with_verified_profile(&acquirer(A, Ok(body())), &catalog(), |profile| {
                assert_eq!(saved_name(profile).as_deref(), Some("Test Frame"));
            })
            .unwrap();
        profiles
            .with_verified_profile(&acquirer(B, Ok(body_b())), &catalog(), |profile| {
                assert_eq!(saved_name(profile).as_deref(), Some("Other Frame"));
            })
            .unwrap();
    }

    #[test]
    fn account_profiles_refuse_a_missing_or_corrupted_seed() {
        let root = directory();
        let data = root.path();
        {
            let mut profiles = ProfileManager::open(data).unwrap();
            profiles
                .with_verified_profile(&acquirer(A, Ok(body())), &catalog(), |_| {})
                .unwrap();
        }
        let seed = data.join(SEED_FILE);
        let original = fs::read(&seed).unwrap();
        let mut corrupt = original.clone();
        corrupt[10] ^= 1;
        fs::write(&seed, corrupt).unwrap();
        assert!(matches!(
            ProfileManager::open(data),
            Err(ProfileError::SeedCorrupt)
        ));
        fs::write(&seed, &original[..10]).unwrap();
        assert!(matches!(
            ProfileManager::open(data),
            Err(ProfileError::SeedCorrupt)
        ));
        fs::remove_file(seed).unwrap();
        assert!(matches!(
            ProfileManager::open(data),
            Err(ProfileError::SeedMissing)
        ));
    }

    #[test]
    fn account_profiles_preserve_legacy_database() {
        let root = directory();
        let legacy = root.path().join("voidview.sqlite3");
        fs::write(&legacy, b"legacy marker").unwrap();
        let mut profiles = ProfileManager::open(root.path()).unwrap();
        profiles
            .with_verified_profile(&acquirer(A, Ok(body())), &catalog(), |_| {})
            .unwrap();
        assert_eq!(fs::read(legacy).unwrap(), b"legacy marker");
    }

    #[cfg(unix)]
    #[test]
    fn account_profiles_reject_linked_seed_and_directories() {
        use std::os::unix::fs::symlink;
        let root = directory();
        let data = root.path();
        drop(ProfileManager::open(data).unwrap());
        let seed = data.join(SEED_FILE);
        let copy = data.join("seed-copy");
        fs::hard_link(&seed, &copy).unwrap();
        assert!(matches!(
            ProfileManager::open(data),
            Err(ProfileError::Unsafe)
        ));
        fs::remove_file(&copy).unwrap();
        fs::rename(&seed, &copy).unwrap();
        symlink(&copy, &seed).unwrap();
        assert!(matches!(
            ProfileManager::open(data),
            Err(ProfileError::Unsafe)
        ));
        fs::remove_file(&seed).unwrap();
        fs::rename(&copy, &seed).unwrap();
        let outside = directory();
        symlink(outside.path(), data.join("accounts")).unwrap();
        let mut profiles = ProfileManager::open(data).unwrap();
        assert!(matches!(
            profiles.with_verified_profile(&acquirer(A, Ok(body())), &catalog(), |_| {}),
            Err(ProfileError::Unsafe)
        ));
        fs::remove_file(data.join("accounts")).unwrap();
        profiles
            .with_verified_profile(&acquirer(A, Ok(body())), &catalog(), |_| {})
            .unwrap();
        let version = data.join("accounts/v1");
        let profile = fs::read_dir(&version)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let relocated = version.join("relocated");
        fs::rename(&profile, &relocated).unwrap();
        symlink(&relocated, &profile).unwrap();
        assert!(matches!(
            profiles.with_verified_profile(&acquirer(A, Ok(body())), &catalog(), |_| {}),
            Err(ProfileError::Unsafe)
        ));
    }
}
