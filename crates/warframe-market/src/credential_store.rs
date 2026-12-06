//! Store the market token in the OS keyring when available.
#![forbid(unsafe_code)]

#[cfg(feature = "live")]
use std::sync::Arc;

use serde::Serialize;

use crate::{MarketError, MarketToken};

/// The keyring service name. Matches the application identifier already used for the local data
/// directory, so a player looking through their keyring finds it under the name they installed.
pub const KEYRING_SERVICE: &str = "io.github.xadips.voidview";
/// The entry name. Not the player's email: the keyring is a place a credential can be read from,
/// and putting an address in the key would store an identifier that nothing needs.
pub const KEYRING_ENTRY: &str = "warframe-market-token";

/// Which backend holds the credential.
///
/// Observable because the health panel says so.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialBacking {
    Keyring,
}

pub trait CredentialStore {
    fn load(&self) -> Result<Option<MarketToken>, MarketError>;
    fn store(&self, token: &MarketToken) -> Result<(), MarketError>;
    fn clear(&self) -> Result<(), MarketError>;
    fn backing(&self) -> CredentialBacking;
}

/// Makes the OS keyring the store [`KeyringStore`] uses: Secret Service on Linux, Credential
/// Manager on Windows.
///
/// The application calls this once at startup. Nothing in this crate installs a store on its own,
/// so a process that never calls it, every test included, never touches the OS keyring.
/// A store installed earlier, such as keyring-core's mock, is kept. Returns whether a store is installed.
#[cfg(feature = "live")]
pub fn install_platform_keyring() -> bool {
    if keyring_core::get_default_store().is_some() {
        return true;
    }
    match platform_store() {
        Ok(store) => {
            keyring_core::set_default_store(store);
            true
        }
        Err(_) => false,
    }
}

#[cfg(feature = "live")]
#[cfg(target_os = "linux")]
fn platform_store() -> keyring_core::Result<Arc<keyring_core::CredentialStore>> {
    let store: Arc<keyring_core::CredentialStore> =
        dbus_secret_service_keyring_store::Store::new()?;
    Ok(store)
}

#[cfg(feature = "live")]
#[cfg(windows)]
fn platform_store() -> keyring_core::Result<Arc<keyring_core::CredentialStore>> {
    let store: Arc<keyring_core::CredentialStore> = windows_native_keyring_store::Store::new()?;
    Ok(store)
}

#[cfg(feature = "live")]
#[cfg(not(any(target_os = "linux", windows)))]
fn platform_store() -> keyring_core::Result<Arc<keyring_core::CredentialStore>> {
    Err(keyring_core::Error::NotSupportedByStore(
        "no OS keyring store is linked for this platform".to_owned(),
    ))
}

/// The OS keyring: Secret Service on Linux, Credential Manager on Windows.
#[cfg(feature = "live")]
pub struct KeyringStore {
    entry: keyring_core::Entry,
}

#[cfg(feature = "live")]
impl KeyringStore {
    /// Opens an entry without reading its credential. Intended for an explicit deletion retry:
    /// the subsequent `clear` determines whether the keyring is actually available.
    pub fn for_clear() -> Option<Self> {
        keyring_core::Entry::new(KEYRING_SERVICE, KEYRING_ENTRY)
            .ok()
            .map(|entry| Self { entry })
    }

    /// Requires an installed store and a successful read. `NoEntry` means an available, empty
    /// keyring; a locked or unreadable store returns `None`. Any token read for probing is zeroized.
    pub fn available() -> Option<Self> {
        let entry = keyring_core::Entry::new(KEYRING_SERVICE, KEYRING_ENTRY).ok()?;
        match entry.get_password() {
            Ok(value) => {
                drop(zeroize::Zeroizing::new(value));
                Some(Self { entry })
            }
            Err(keyring_core::Error::NoEntry) => Some(Self { entry }),
            Err(_) => None,
        }
    }
}

#[cfg(feature = "live")]
impl CredentialStore for KeyringStore {
    fn load(&self) -> Result<Option<MarketToken>, MarketError> {
        match self.entry.get_password() {
            Ok(value) => Ok(Some(MarketToken::new(value))),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(_) => Err(MarketError::CredentialUnavailable),
        }
    }

    fn store(&self, token: &MarketToken) -> Result<(), MarketError> {
        self.entry
            .set_password(token.expose())
            .map_err(|_| MarketError::CredentialUnavailable)
    }

    fn clear(&self) -> Result<(), MarketError> {
        match self.entry.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(_) => Err(MarketError::CredentialUnavailable),
        }
    }

    fn backing(&self) -> CredentialBacking {
        CredentialBacking::Keyring
    }
}
