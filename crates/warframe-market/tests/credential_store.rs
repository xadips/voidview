use std::sync::Mutex;

use warframe_market::{CredentialBacking, CredentialStore, MarketError, MarketToken};

const FAKE_TOKEN: &str = "eyJhbGciOiJub25lIn0.eyJzdWIiOiJ0ZXN0In0.";

/// A store that holds one token in memory, standing in for whichever backend won.
///
/// The point of the trait is that the caller does not care which one answered, and this proves the
/// caller can be written against it.
#[derive(Default)]
struct MemoryStore {
    held: Mutex<Option<String>>,
    backing: Option<CredentialBacking>,
}

impl CredentialStore for MemoryStore {
    fn load(&self) -> Result<Option<MarketToken>, MarketError> {
        Ok(self
            .held
            .lock()
            .map_err(|_| MarketError::CredentialUnavailable)?
            .clone()
            .map(MarketToken::new))
    }

    fn store(&self, token: &MarketToken) -> Result<(), MarketError> {
        *self
            .held
            .lock()
            .map_err(|_| MarketError::CredentialUnavailable)? = Some(token.expose().to_owned());
        Ok(())
    }

    fn clear(&self) -> Result<(), MarketError> {
        *self
            .held
            .lock()
            .map_err(|_| MarketError::CredentialUnavailable)? = None;
        Ok(())
    }

    fn backing(&self) -> CredentialBacking {
        self.backing.unwrap_or(CredentialBacking::Keyring)
    }
}

#[test]
fn a_stored_token_comes_back() {
    let store = MemoryStore::default();

    store
        .store(&MarketToken::new(FAKE_TOKEN.to_owned()))
        .expect("store succeeds");

    let loaded = store
        .load()
        .expect("load succeeds")
        .expect("a token is held");
    assert_eq!(loaded.expose(), FAKE_TOKEN);
}

#[test]
fn an_empty_store_holds_nothing() {
    assert!(
        MemoryStore::default()
            .load()
            .expect("load succeeds")
            .is_none()
    );
}

#[test]
fn clearing_removes_the_token() {
    let store = MemoryStore::default();
    store
        .store(&MarketToken::new(FAKE_TOKEN.to_owned()))
        .expect("store succeeds");

    store.clear().expect("clear succeeds");

    assert!(store.load().expect("load succeeds").is_none());
}

#[test]
fn the_backing_is_reported() {
    let store = MemoryStore {
        backing: Some(CredentialBacking::Keyring),
        ..MemoryStore::default()
    };

    assert_eq!(store.backing(), CredentialBacking::Keyring);
}
