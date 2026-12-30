//! Account binding and saved-profile access.
use super::*;

pub(super) struct ManagedProfiles {
    pub(super) root: PathBuf,
    pub(super) manager: Mutex<Option<crate::account_profiles::ProfileManager>>,
}

impl LiveInventory {
    pub(super) fn derive_market_pair_key(&self, market_identity: &str) -> Option<[u8; 32]> {
        let profiles = self.profiles.as_ref()?;
        self.profile_id?;
        if self.saved_copy.is_some() {
            return None;
        }
        let database = self.account_database.as_ref()?;
        let folder = database.parent()?;
        if folder.parent()? != profiles.root.join("accounts").join("v1") {
            return None;
        }
        let digest = folder.file_name()?.to_str()?;
        if digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, digest.as_bytes());
        let mut context = ring::hmac::Context::with_key(&key);
        context.update(b"voidview market account pair v1\0");
        context.update(market_identity.as_bytes());
        context.sign().as_ref().try_into().ok()
    }

    pub(crate) fn managed(
        root: &Path,
        items: LiveItemData,
        leases: Vec<std::fs::File>,
    ) -> Result<Self, BackendError> {
        #[cfg(windows)]
        let _local_root = platform::paths::hold_local_directory(root)
            .map_err(|_| BackendError::Store("account storage is unavailable".into()))?;
        let mut backend = Self::with_store(
            SqliteStore::in_memory()
                .map_err(|_| BackendError::Store("account storage is unavailable".into()))?,
            items,
        )?;
        backend.profiles = Some(Arc::new(ManagedProfiles {
            root: root.to_owned(),
            manager: Mutex::new(None),
        }));
        backend.storage_leases = Arc::new(leases);
        Ok(backend)
    }

    pub(super) fn bound(
        &self,
        id: u32,
        database: &Path,
        saved_key: Option<ring::hmac::Key>,
    ) -> Result<runtime::collection::ProfileBinding, BackendError> {
        if !platform::paths::account_database_is_private(database) {
            return Err(BackendError::Store("account storage is unavailable".into()));
        }
        let store = if saved_key.is_some() {
            SqliteStore::readonly_copy(database)
        } else {
            SqliteStore::open(database)
        }
        .map_err(|_| BackendError::Store("account storage is unavailable".into()))?;
        let store = StoreThread::spawn(store)
            .map_err(|_| BackendError::Store("account storage is unavailable".into()))?;
        Ok(runtime::collection::ProfileBinding(Arc::new(Self {
            store: Arc::new(store),
            account_database: if saved_key.is_some() {
                None
            } else {
                Some(database.to_owned())
            },
            items: Arc::clone(&self.items),
            rivens: self.rivens.clone(),
            access: Arc::clone(&self.access),
            transport: Arc::clone(&self.transport),
            login_location: Arc::clone(&self.login_location),
            storage_leases: Arc::clone(&self.storage_leases),
            profiles: self.profiles.clone(),
            profile_id: Some(id),
            saved_copy: saved_key,
        })))
    }

    pub(super) fn managed_profile_ids(&self) -> Result<Vec<u32>, BackendError> {
        let managed = self
            .profiles
            .as_ref()
            .ok_or(BackendError::Refused("account storage is unavailable"))?;
        #[cfg(windows)]
        let _local_root = platform::paths::hold_local_directory(&managed.root)
            .map_err(|_| BackendError::Store("account storage is unavailable".into()))?;
        let mut ids: Vec<_> = crate::account_profiles::profile_paths(&managed.root)
            .map_err(|_| BackendError::Store("account storage is unavailable".into()))?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let legacy = managed.root.join("voidview.sqlite3");
        if std::fs::symlink_metadata(&legacy)
            .is_ok_and(|meta| meta.is_file() && !meta.file_type().is_symlink())
            && platform::paths::account_database_is_private(&legacy)
        {
            ids.insert(0, 0);
        }
        Ok(ids)
    }
    pub(super) fn managed_latest_saved_profile(
        &self,
        cancel: &CancelToken,
    ) -> Result<Option<u32>, BackendError> {
        let managed = self
            .profiles
            .as_ref()
            .ok_or(BackendError::Refused("account storage is unavailable"))?;
        #[cfg(windows)]
        let _local_root = platform::paths::hold_local_directory(&managed.root)
            .map_err(|_| BackendError::Store("account storage is unavailable".into()))?;
        let paths = crate::account_profiles::profile_paths(&managed.root)
            .map_err(|_| BackendError::Store("account storage is unavailable".into()))?;
        let mut newest = None;
        for (id, folder) in paths {
            if cancel.is_cancelled() {
                return Ok(None);
            }
            #[cfg(windows)]
            let _profile_dir = platform::paths::hold_local_directory(&folder)
                .map_err(|_| BackendError::Store("account storage is unavailable".into()))?;
            if let Some((at, revision)) = saved_snapshot_order(&folder.join("voidview.sqlite3")) {
                let candidate = (at, revision, id);
                if newest.is_none_or(|old| candidate > old) {
                    newest = Some(candidate);
                }
            }
        }
        if let Some((_, _, id)) = newest {
            return Ok(Some(id));
        }
        if cancel.is_cancelled() {
            return Ok(None);
        }
        Ok(saved_snapshot_order(&managed.root.join("voidview.sqlite3")).map(|_| 0))
    }
    pub(super) fn managed_open_saved_profile(
        &self,
        id: u32,
    ) -> Result<runtime::collection::ProfileBinding, BackendError> {
        let managed = self
            .profiles
            .as_ref()
            .ok_or(BackendError::Refused("account storage is unavailable"))?;
        #[cfg(windows)]
        let _local_root = platform::paths::hold_local_directory(&managed.root)
            .map_err(|_| BackendError::Store("account storage is unavailable".into()))?;
        let path = if id == 0 {
            managed.root.join("voidview.sqlite3")
        } else {
            crate::account_profiles::profile_paths(&managed.root)
                .map_err(|_| BackendError::Store("account storage is unavailable".into()))?
                .into_iter()
                .find(|(candidate, _)| *candidate == id)
                .map(|(_, folder)| folder.join("voidview.sqlite3"))
                .ok_or(BackendError::Refused("account profile is unavailable"))?
        };
        #[cfg(windows)]
        let _profile_dir = platform::paths::hold_local_directory(
            path.parent()
                .ok_or(BackendError::Refused("account profile is unavailable"))?,
        )
        .map_err(|_| BackendError::Store("account storage is unavailable".into()))?;
        let key = {
            let mut guard = managed.manager.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                *guard = Some(
                    crate::account_profiles::ProfileManager::open_with_lease(&managed.root, None)
                        .map_err(|e| BackendError::Store(e.to_string().into()))?,
                );
            }
            guard.as_ref().unwrap().saved_history_key(id)
        };
        self.bound(id, &path, Some(key))
    }
    pub(super) fn account_storage_is_private(&self) -> bool {
        (self.profiles.is_none() || self.profile_id.is_some())
            && self
                .account_database
                .as_deref()
                .is_none_or(platform::paths::account_database_is_private)
    }
}

// Failures are isolated to the individual profile, so one damaged database does not hide another.
fn saved_snapshot_order(path: &Path) -> Option<(SnapshotInstant, Option<i64>)> {
    if !std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_file() && !meta.file_type().is_symlink())
        || !platform::paths::account_database_is_private(path)
    {
        return None;
    }
    let (meta, revision) = SqliteStore::probe_snapshot_order(path).ok()??;
    Some((meta.observed_at(), revision))
}
