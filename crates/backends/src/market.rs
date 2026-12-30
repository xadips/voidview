//! Market backend for keyring credentials, blocking HTTP and the presence socket.
//! If the keyring is unavailable, credentials remain in a visible in-memory fallback.

use std::fmt;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use net::RequestPacer;
use warframe_market::{
    CredentialStore, KeyringStore, MarketHttp, MarketToken, MarketTransport,
    install_platform_keyring,
};
use warframe_status::{Presence, StatusLink};

use runtime::Secret;
use runtime::market::{MarketBackend, PresenceConnector, PresenceLink};
use runtime::{FallbackSecrets, SecretBacking, SecretError, SecretStore};

const NO_KEYRING: &str = "No OS keyring is available; the token is kept for this session only";
const KEYRING_UNUSABLE: &str =
    "The OS keyring is locked or not responding; the token is kept for this session only";
const KEYRING_FAILED: &str = "The OS keyring did not answer";

/// Messages are fixed strings: whatever the keyring backend said may name the account or the
/// service's own internals and is never carried.
struct KeyringSecrets(KeyringStore);

fn keyring_failed<E>(_: E) -> SecretError {
    SecretError(KEYRING_FAILED.to_owned())
}

fn open_keyring_with(
    open: impl FnOnce() -> Option<KeyringStore>,
) -> Result<Box<dyn SecretStore>, SecretError> {
    ensure_keyring_installed()?;
    open()
        .map(|store| Box::new(KeyringSecrets(store)) as Box<dyn SecretStore>)
        .ok_or_else(|| SecretError(KEYRING_UNUSABLE.to_owned()))
}

impl SecretStore for KeyringSecrets {
    fn load(&self) -> Result<Option<Secret>, SecretError> {
        self.0
            .load()
            .map(|held| held.map(|token| Secret::new(token.expose())))
            .map_err(keyring_failed)
    }

    fn store(&self, secret: &Secret) -> Result<(), SecretError> {
        self.0
            .store(&MarketToken::new(secret.expose().to_owned()))
            .map_err(keyring_failed)
    }

    fn clear(&self) -> Result<(), SecretError> {
        self.0.clear().map_err(keyring_failed)
    }

    fn backing(&self) -> SecretBacking {
        SecretBacking::Keyring
    }
}

/// Retry an unsuccessful installation on the next credential operation.
fn ensure_keyring_installed() -> Result<(), SecretError> {
    static INSTALLED: Mutex<bool> = Mutex::new(false);
    let mut installed = INSTALLED.lock().unwrap_or_else(|error| error.into_inner());
    if !*installed {
        *installed = install_platform_keyring();
    }
    if !*installed {
        return Err(SecretError(NO_KEYRING.to_owned()));
    }
    Ok(())
}

/// Install and open without probing credentials, so failed reads remain retryable.
fn open_keyring() -> Result<Box<dyn SecretStore>, SecretError> {
    open_keyring_with(KeyringStore::open)
}

type KeyringOpener = dyn Fn() -> Result<Box<dyn SecretStore>, SecretError> + Send + Sync;

struct LazyKeyringSecrets {
    open: Box<KeyringOpener>,
}

impl SecretStore for LazyKeyringSecrets {
    fn load(&self) -> Result<Option<Secret>, SecretError> {
        (self.open)()?.load()
    }

    fn store(&self, secret: &Secret) -> Result<(), SecretError> {
        (self.open)()?.store(secret)
    }

    fn clear(&self) -> Result<(), SecretError> {
        (self.open)()?.clear()
    }

    fn backing(&self) -> SecretBacking {
        SecretBacking::Keyring
    }
}

struct SocketLink(StatusLink);

impl fmt::Debug for SocketLink {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SocketLink")
    }
}

impl PresenceLink for SocketLink {
    fn committed(&self) -> Option<Presence> {
        self.0.committed()
    }

    fn set(&self, status: Presence) {
        self.0.set(status);
    }

    fn close(&self) {
        self.0.close();
    }
}

/// Connects to warframe.market's presence socket.
struct Socket;

impl PresenceConnector for Socket {
    fn connect(&self, token: &Secret, initial: Presence) -> Arc<dyn PresenceLink> {
        Arc::new(SocketLink(StatusLink::connect(
            token.expose().to_owned(),
            initial,
        )))
    }
}

pub struct LiveMarket {
    secrets: FallbackSecrets,
    transport: Box<dyn MarketTransport + Send + Sync>,
    presence: Arc<dyn PresenceConnector>,
    public_set_cache: Option<std::path::PathBuf>,
    credential_lease: Option<std::fs::File>,
}

impl LiveMarket {
    /// Own the shared keyring while this backend or one of its workers is alive.
    pub(crate) fn new(pacer: RequestPacer) -> Self {
        let lease = platform::paths::market_lock_dir()
            .and_then(|path| crate::storage_lease::runtime(&path));
        Self::with_lease(pacer, lease)
    }

    fn with_lease(pacer: RequestPacer, lease: std::io::Result<std::fs::File>) -> Self {
        let transport: Box<dyn MarketTransport + Send + Sync> = match MarketHttp::new(pacer) {
            Ok(http) => Box::new(http),
            Err(_) => Box::new(warframe_market::NullTransport),
        };
        match lease {
            Ok(lease) => {
                let mut market = Self::with_parts_and_clear_retry(
                    Ok(Box::new(LazyKeyringSecrets {
                        open: Box::new(open_keyring),
                    })),
                    transport,
                    Arc::new(Socket),
                    open_keyring,
                );
                market.credential_lease = Some(lease);
                market
            }
            Err(error) => {
                let reason = format!("Market credential lock unavailable: {error}");
                let clear_reason = reason.clone();
                Self::with_parts_and_clear_retry(
                    Err(SecretError(reason)),
                    transport,
                    Arc::new(Socket),
                    move || Err(SecretError(clear_reason.clone())),
                )
            }
        }
    }

    /// The parts chosen by the caller, for tests and tools that must not touch the keyring or
    /// the network. `keyring` is `Err` when none is available; the reason then shows in the slice.
    pub fn with_parts(
        keyring: Result<Box<dyn SecretStore>, SecretError>,
        transport: Box<dyn MarketTransport + Send + Sync>,
        presence: Arc<dyn PresenceConnector>,
    ) -> Self {
        Self {
            secrets: FallbackSecrets::new(keyring),
            transport,
            presence,
            public_set_cache: None,
            credential_lease: None,
        }
    }

    /// Supplies a deletion-only opener for a keyring that was unavailable at startup.
    pub fn with_parts_and_clear_retry(
        keyring: Result<Box<dyn SecretStore>, SecretError>,
        transport: Box<dyn MarketTransport + Send + Sync>,
        presence: Arc<dyn PresenceConnector>,
        clear_retry: impl Fn() -> Result<Box<dyn SecretStore>, SecretError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            secrets: FallbackSecrets::with_clear_retry(keyring, clear_retry),
            transport,
            presence,
            public_set_cache: None,
            credential_lease: None,
        }
    }

    pub fn with_public_set_cache(mut self, path: std::path::PathBuf) -> Self {
        self.public_set_cache = Some(path);
        self
    }
}

impl MarketBackend for LiveMarket {
    fn recover_account_identity(&self) -> bool {
        self.credential_lease.is_some()
    }

    fn load_public_set(&self, slug: &str) -> Option<Vec<u8>> {
        if !safe_slug(slug) {
            return None;
        }
        cached_set(self.public_set_cache.as_deref()?, slug)
    }

    fn store_public_set(&self, slug: &str, body: &[u8]) {
        if !safe_slug(slug) {
            return;
        }
        if let Some(dir) = self.public_set_cache.as_deref() {
            store_set(dir, slug, body);
        }
    }
    fn secrets(&self) -> &dyn SecretStore {
        &self.secrets
    }

    fn secrets_note(&self) -> Option<String> {
        self.secrets.fallback_reason()
    }

    fn transport(&self) -> &dyn MarketTransport {
        &*self.transport
    }

    fn presence(&self) -> &dyn PresenceConnector {
        &*self.presence
    }
}

const PUBLIC_SET_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const PUBLIC_SET_MAX_BYTES: u64 = warframe_market::MAX_SET_BYTES as u64;

fn cached_set(dir: &Path, slug: &str) -> Option<Vec<u8>> {
    let file = crate::regular_file::open(&dir.join(format!("{slug}.json")))?;
    let metadata = file.metadata().ok()?;
    if metadata.len() > PUBLIC_SET_MAX_BYTES
        || metadata.modified().ok()?.elapsed().ok()? > PUBLIC_SET_MAX_AGE
    {
        return None;
    }
    let mut body = Vec::new();
    file.take(PUBLIC_SET_MAX_BYTES + 1)
        .read_to_end(&mut body)
        .ok()?;
    Some(body)
}

fn store_set(dir: &Path, slug: &str, body: &[u8]) {
    if fs::create_dir_all(dir).is_ok() {
        let _ = crate::regular_file::write_atomic(&dir.join(format!("{slug}.json")), body);
    }
}

fn safe_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 128
        && slug
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use warframe_market::MarketItems;

    #[test]
    fn lazy_keyring_retries_open_failure_without_losing_saved_token() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Saved(Arc<Mutex<Option<Secret>>>);
        impl SecretStore for Saved {
            fn load(&self) -> Result<Option<Secret>, SecretError> {
                Ok(self.0.lock().unwrap().clone())
            }
            fn store(&self, secret: &Secret) -> Result<(), SecretError> {
                *self.0.lock().unwrap() = Some(secret.clone());
                Ok(())
            }
            fn clear(&self) -> Result<(), SecretError> {
                self.0.lock().unwrap().take();
                Ok(())
            }
            fn backing(&self) -> SecretBacking {
                SecretBacking::Keyring
            }
        }
        let saved = Arc::new(Mutex::new(Some(Secret::new("fixture-token"))));
        let attempts = Arc::new(AtomicUsize::new(0));
        let lazy = LazyKeyringSecrets {
            open: Box::new({
                let saved = Arc::clone(&saved);
                let attempts = Arc::clone(&attempts);
                move || {
                    if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                        Err(SecretError("temporary open failure".into()))
                    } else {
                        Ok(Box::new(Saved(Arc::clone(&saved))))
                    }
                }
            }),
        };
        let secrets = FallbackSecrets::new(Ok(Box::new(lazy)));
        assert!(secrets.load().is_err());
        assert_eq!(secrets.backing(), SecretBacking::Keyring);
        assert_eq!(
            saved.lock().unwrap().as_ref().map(Secret::expose),
            Some("fixture-token")
        );
        assert_eq!(
            secrets.load().unwrap().as_ref().map(Secret::expose),
            Some("fixture-token")
        );
        secrets.clear().unwrap();
        assert!(saved.lock().unwrap().is_none());
    }

    #[test]
    fn lazy_keyring_store_failure_uses_session_fallback() {
        let lazy = LazyKeyringSecrets {
            open: Box::new(|| Err(SecretError("temporary open failure".into()))),
        };
        let secrets = FallbackSecrets::new(Ok(Box::new(lazy)));
        secrets.store(&Secret::new("fixture-token")).unwrap();
        assert_eq!(secrets.backing(), SecretBacking::Session);
        assert_eq!(
            secrets.load().unwrap().as_ref().map(Secret::expose),
            Some("fixture-token")
        );
        assert!(secrets.clear().is_err());
        assert!(secrets.load().unwrap().is_none());
    }

    #[test]
    fn market_credential_lease_blocks_other_backends_until_the_last_worker_drops() {
        let directory = tempfile::tempdir().unwrap();
        let lease = crate::storage_lease::runtime(directory.path()).unwrap();
        let mut first = crate::offline_market();
        first.credential_lease = Some(lease);
        let first = Arc::new(first);
        let worker = Arc::clone(&first);
        drop(first);

        let blocked = LiveMarket::with_lease(
            RequestPacer::new(),
            crate::storage_lease::runtime(directory.path()),
        );
        assert!(
            blocked
                .secrets_note()
                .unwrap()
                .contains("Market credential lock unavailable")
        );
        assert!(blocked.secrets().clear().is_err());
        drop(worker);
        assert!(crate::storage_lease::runtime(directory.path()).is_ok());
        assert!(blocked.secrets().clear().is_err());
    }
    #[test]
    fn public_set_cache_expires_and_revalidates_against_current_catalogue() {
        let bulk = br#"{"data":[
          {"id":"set","slug":"example_set","gameRef":"/Lotus/Example","tags":["set"],"i18n":{"en":{"name":"Example Set"}}},
          {"id":"part","slug":"example_part","gameRef":"/Lotus/Part","i18n":{"en":{"name":"Example Part"}}}
        ]}"#;
        let detail = br#"{"data":{"id":"set","items":[
          {"id":"set","slug":"example_set","gameRef":"/Lotus/Example","setRoot":true,"setParts":["set","part"],"tradable":true},
          {"id":"part","slug":"example_part","gameRef":"/Lotus/Part","quantityInSet":2,"tradable":true}
        ]}}"#;
        let items = MarketItems::from_response(bulk).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let market = crate::offline_market().with_public_set_cache(dir.path().to_path_buf());
        market.store_public_set("example_set", detail);
        assert_eq!(
            items
                .parse_set_response(
                    "set",
                    "example_set",
                    &market.load_public_set("example_set").unwrap()
                )
                .unwrap()
                .members[0]
                .quantity,
            2
        );
        let sentinel = dir.path().join("INVALID_SET.json");
        fs::write(&sentinel, b"sentinel").unwrap();
        assert!(market.load_public_set("INVALID_SET").is_none());
        market.store_public_set("INVALID_SET", b"replacement");
        assert_eq!(fs::read(sentinel).unwrap(), b"sentinel");
        let changed = MarketItems::from_response(br#"{"data":[
          {"id":"set","slug":"example_set","gameRef":"/Lotus/Example","tags":["set"],"i18n":{"en":{"name":"Example Set"}}},
          {"id":"part","slug":"example_part","gameRef":"/Lotus/Changed","i18n":{"en":{"name":"Example Part"}}}
        ]}"#).unwrap();
        assert!(
            changed
                .parse_set_response(
                    "set",
                    "example_set",
                    &market.load_public_set("example_set").unwrap()
                )
                .is_err()
        );
        fs::set_times(
            dir.path().join("example_set.json"),
            fs::FileTimes::new().set_modified(
                std::time::SystemTime::now() - PUBLIC_SET_MAX_AGE - Duration::from_secs(1),
            ),
        )
        .unwrap();
        assert!(market.load_public_set("example_set").is_none());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod cached_set_tests {
    use super::*;

    #[test]
    fn a_fifo_in_place_of_a_cached_set_is_ignored_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            dir.path().join("set.json"),
            rustix::fs::Mode::RUSR,
        )
        .unwrap();
        assert!(cached_set(dir.path(), "set").is_none());
        std::fs::write(dir.path().join("plain.json"), b"{}").unwrap();
        assert_eq!(cached_set(dir.path(), "plain").as_deref(), Some(&b"{}"[..]));
    }
}
