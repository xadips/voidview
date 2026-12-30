//! Where the warframe.market token lives: the OS keyring, or this session only.
//!
//! There is no plain-text fallback. If an explicit sign-in cannot save to the keyring, its token
//! is kept in memory for the session and [`FallbackSecrets::backing`] says so. Temporary read and
//! renewal failures remain retryable without discarding the saved token.

use std::sync::Mutex;

use thiserror::Error;

use crate::intent::Secret;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SecretBacking {
    Keyring,
    Session,
}

/// Messages describe the store, never the secret.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
#[error("secret store unavailable: {0}")]
pub struct SecretError(pub String);

pub trait SecretStore: Send + Sync {
    fn load(&self) -> Result<Option<Secret>, SecretError>;
    fn store(&self, secret: &Secret) -> Result<(), SecretError>;
    /// Update the current account without discarding its persistent credential on failure.
    fn renew(&self, secret: &Secret) -> Result<(), SecretError> {
        self.store(secret)
    }
    fn clear(&self) -> Result<(), SecretError>;
    fn backing(&self) -> SecretBacking;
}

use platform::lock;

/// Memory only; gone when the process exits.
#[derive(Default)]
pub struct SessionStore(Mutex<Option<Secret>>);

impl SecretStore for SessionStore {
    fn load(&self) -> Result<Option<Secret>, SecretError> {
        Ok(lock(&self.0).clone())
    }

    fn store(&self, secret: &Secret) -> Result<(), SecretError> {
        *lock(&self.0) = Some(secret.clone());
        Ok(())
    }

    fn clear(&self) -> Result<(), SecretError> {
        lock(&self.0).take();
        Ok(())
    }

    fn backing(&self) -> SecretBacking {
        SecretBacking::Session
    }
}

type ClearRetry = dyn Fn() -> Result<Box<dyn SecretStore>, SecretError> + Send + Sync;

/// A keyring that falls back to [`SessionStore`] on an explicit store failure, and stays there.
/// Transient load and renewal failures remain retryable and never discard a saved credential.
pub struct FallbackSecrets {
    keyring: Option<Box<dyn SecretStore>>,
    clear_retry: Option<Box<ClearRetry>>,
    session: SessionStore,
    fallback: Mutex<Option<String>>,
}

impl FallbackSecrets {
    /// `keyring` is `None` when no keyring could be opened; `reason` then says why.
    pub fn new(keyring: Result<Box<dyn SecretStore>, SecretError>) -> Self {
        let (keyring, fallback) = match keyring {
            Ok(store) => (Some(store), None),
            Err(error) => (None, Some(error.0)),
        };
        Self {
            keyring,
            clear_retry: None,
            session: SessionStore::default(),
            fallback: Mutex::new(fallback),
        }
    }

    /// A deletion-only opener used when the keyring could not be opened at startup. It is never
    /// called for load or store, so falling back remains session-only for the life of this object.
    pub fn with_clear_retry(
        keyring: Result<Box<dyn SecretStore>, SecretError>,
        clear_retry: impl Fn() -> Result<Box<dyn SecretStore>, SecretError> + Send + Sync + 'static,
    ) -> Self {
        let mut store = Self::new(keyring);
        store.clear_retry = Some(Box::new(clear_retry));
        store
    }

    /// Why the session store is in use, if it is.
    pub fn fallback_reason(&self) -> Option<String> {
        lock(&self.fallback).clone()
    }

    fn keyring(&self) -> Option<&dyn SecretStore> {
        if lock(&self.fallback).is_some() {
            return None;
        }
        self.keyring.as_deref()
    }

    fn fall_back(&self, error: SecretError) {
        lock(&self.fallback).get_or_insert(error.0);
    }
}

impl SecretStore for FallbackSecrets {
    fn load(&self) -> Result<Option<Secret>, SecretError> {
        if let Some(keyring) = self.keyring() {
            return keyring.load();
        }
        self.session.load()
    }

    /// In the session, also clears the keyring as far as it answers, so an older token cannot win
    /// over this one at the next launch.
    fn store(&self, secret: &Secret) -> Result<(), SecretError> {
        if let Some(keyring) = self.keyring() {
            match keyring.store(secret) {
                Ok(()) => return Ok(()),
                Err(error) => self.fall_back(error),
            }
        }
        if let Some(keyring) = self.keyring.as_deref() {
            let _ = keyring.clear();
        }
        self.session.store(secret)
    }

    fn renew(&self, secret: &Secret) -> Result<(), SecretError> {
        if let Some(keyring) = self.keyring() {
            keyring.store(secret)
        } else {
            self.session.store(secret)
        }
    }

    /// Also clears a configured keyring after a fallback. A failed keyring or retry cannot prove
    /// that an older persistent token is gone. Without either, this store is session-only.
    fn clear(&self) -> Result<(), SecretError> {
        self.session.clear()?;
        if let Some(keyring) = self.keyring.as_deref() {
            return keyring.clear();
        }
        if let Some(retry) = &self.clear_retry {
            return retry()?.clear();
        }
        Ok(())
    }

    fn backing(&self) -> SecretBacking {
        match self.keyring() {
            Some(_) => SecretBacking::Keyring,
            None => SecretBacking::Session,
        }
    }
}
