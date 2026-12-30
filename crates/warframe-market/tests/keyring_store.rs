//! The keyring path, against keyring-core's in-memory mock store.
//!
//! The default store is process-wide and every test here uses the same entry, so each test holds
//! `SERIAL` and installs a fresh mock. These tests never reach the OS keyring: the mock is
//! installed before anything asks for a store, and `install_platform_keyring` keeps it.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keyring_core::{Entry, Error, mock};
use warframe_market::{
    CredentialBacking, CredentialStore, KEYRING_ENTRY, KEYRING_SERVICE, KeyringStore, MarketToken,
};

const FAKE_TOKEN: &str = "eyJhbGciOiJub25lIn0.eyJzdWIiOiJ0ZXN0In0.";

static SERIAL: Mutex<()> = Mutex::new(());

fn with_mock_keyring() -> MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    let store: Arc<keyring_core::CredentialStore> = mock::Store::new().expect("mock store");
    keyring_core::set_default_store(store);
    guard
}

fn token() -> MarketToken {
    MarketToken::new(FAKE_TOKEN.to_owned())
}

#[test]
fn installing_the_platform_keyring_keeps_a_store_already_installed() {
    let _serial = with_mock_keyring();

    assert!(warframe_market::install_platform_keyring());

    let vendor = keyring_core::get_default_store()
        .expect("a store is installed")
        .vendor();
    assert!(vendor.starts_with("Mock store"), "replaced by {vendor}");
}

#[test]
fn a_working_keyring_stores_and_clears_a_token() {
    let _serial = with_mock_keyring();
    let store = KeyringStore::available().expect("the mock keyring answers");
    store.store(&token()).expect("store succeeds");
    assert_eq!(store.backing(), CredentialBacking::Keyring);
    assert_eq!(
        store
            .load()
            .expect("load succeeds")
            .expect("token held")
            .expose(),
        FAKE_TOKEN
    );
    store.clear().expect("clear succeeds");
    assert!(store.load().expect("load succeeds").is_none());
}

#[test]
fn a_keyring_that_cannot_answer_is_not_chosen() {
    let _serial = with_mock_keyring();
    let entry = Entry::new(KEYRING_SERVICE, KEYRING_ENTRY).expect("mock entry");
    let mock: &mock::Cred = entry.as_any().downcast_ref().expect("a mock credential");
    mock.set_error(Error::NoStorageAccess("collection is locked".into()));
    assert!(KeyringStore::available().is_none());
}

#[test]
fn opening_does_not_consume_a_transient_read_failure() {
    let _serial = with_mock_keyring();
    let entry = Entry::new(KEYRING_SERVICE, KEYRING_ENTRY).expect("mock entry");
    entry.set_password(FAKE_TOKEN).expect("saved token");
    let mock: &mock::Cred = entry.as_any().downcast_ref().expect("mock credential");
    mock.set_error(Error::NoStorageAccess("collection is locked".into()));

    let store = KeyringStore::open().expect("entry opens without reading");
    assert!(matches!(
        store.load(),
        Err(warframe_market::MarketError::CredentialUnavailable)
    ));
    assert_eq!(
        store
            .load()
            .expect("retry succeeds")
            .expect("saved token")
            .expose(),
        FAKE_TOKEN
    );
}
