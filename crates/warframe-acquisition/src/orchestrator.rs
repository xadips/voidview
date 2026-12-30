use std::{sync::Arc, time::Instant};

use crate::{
    AccountFolderKey, AcquisitionDiagnostic, AcquisitionError, AcquisitionHealth,
    AcquisitionResult, AuthorizationScanner, CatalogIndex, IdentifiedAcquisition,
    InventoryAuthorization, InventoryJsonDecoder, InventoryTransport, LoginLocation, MemoryReader,
    ProcessDiscovery, StageHealth,
};

const SCAN_CHUNK_BYTES: usize = 1024 * 1024;

#[cfg(test)]
mod tests;

pub struct InventoryAcquirer<D, M, T> {
    discovery: D,
    memory: M,
    transport: T,
    login_location: Option<Arc<LoginLocation>>,
}

impl<D, M, T> InventoryAcquirer<D, M, T>
where
    D: ProcessDiscovery,
    M: MemoryReader,
    T: InventoryTransport,
{
    pub const fn new(discovery: D, memory: M, transport: T) -> Self {
        Self {
            discovery,
            memory,
            transport,
            login_location: None,
        }
    }

    /// Check where the last accepted login object was before scanning the whole game.
    #[must_use]
    pub fn with_login_location(mut self, location: Arc<LoginLocation>) -> Self {
        self.login_location = Some(location);
        self
    }

    pub fn acquire(&self, catalog: &CatalogIndex) -> Result<AcquisitionResult, AcquisitionFailure> {
        self.acquire_verified(catalog).map(|(result, _)| result)
    }

    /// Derives a private account folder identity only after a successful inventory decode.
    pub fn acquire_identified(
        &self,
        catalog: &CatalogIndex,
        installation_key: &zeroize::Zeroizing<[u8; 32]>,
    ) -> Result<IdentifiedAcquisition, AcquisitionFailure> {
        self.acquire_verified(catalog)
            .map(|(result, authorization)| {
                let key = AccountFolderKey::derive(installation_key, &authorization);
                IdentifiedAcquisition::new(result, key)
            })
    }

    fn acquire_verified(
        &self,
        catalog: &CatalogIndex,
    ) -> Result<(AcquisitionResult, InventoryAuthorization), AcquisitionFailure> {
        let process = self
            .discovery
            .discover()
            .map_err(AcquisitionFailure::from_error)?
            .ok_or_else(|| {
                let error = if self.discovery.launcher_present() {
                    AcquisitionError::LauncherRunning
                } else {
                    AcquisitionError::GameNotRunning
                };
                AcquisitionFailure::from_error(error)
            })?;
        tracing::info!("acquisition: process discovered pid={}", process.pid());
        let scanner = AuthorizationScanner::new(SCAN_CHUNK_BYTES);

        let started = Instant::now();
        let remembered = self
            .login_location
            .as_ref()
            .and_then(|location| location.recall(&process))
            .and_then(|address| scanner.scan_at(&self.memory, &process, address));
        let mut refused = None;
        if let Some(authorization) = remembered {
            tracing::info!(
                elapsed_ms = started.elapsed().as_millis(),
                "acquisition: authorization read from the remembered location"
            );
            match self.fetch_and_decode(catalog, &authorization) {
                Ok(result) => return Ok((result, authorization)),
                // A login left behind by an earlier session can be refused either way.
                Err(failure)
                    if matches!(
                        failure.error(),
                        AcquisitionError::InventoryRequestFailed
                            | AcquisitionError::SnapshotInvalid
                    ) =>
                {
                    refused = Some((authorization, failure));
                }
                Err(failure) => return Err(failure),
            }
        }

        let started = Instant::now();
        let (authorization, address) = scanner
            .scan_located(&self.memory, &process)
            .map_err(AcquisitionFailure::from_error)?;
        tracing::info!(
            elapsed_ms = started.elapsed().as_millis(),
            "acquisition: authorization scan"
        );
        if let Some((old, failure)) = refused
            && old.account_id() == authorization.account_id()
            && old.nonce() == authorization.nonce()
        {
            // The login was current, so the request failed for another reason.
            return Err(failure);
        }
        let result = self.fetch_and_decode(catalog, &authorization)?;
        if let Some(location) = &self.login_location {
            location.remember(&process, address);
        }
        Ok((result, authorization))
    }

    fn fetch_and_decode(
        &self,
        catalog: &CatalogIndex,
        authorization: &InventoryAuthorization,
    ) -> Result<AcquisitionResult, AcquisitionFailure> {
        let body = self
            .transport
            .fetch(authorization)
            .map_err(AcquisitionFailure::from_error)?;
        tracing::info!("acquisition: fetch ok bytes={}", body.len());
        let (snapshot, facts, rivens) = InventoryJsonDecoder::with_catalog(catalog)
            .decode_all(&body)
            .map_err(AcquisitionFailure::from_error)?;
        tracing::info!(
            "acquisition: decode ok entries={}",
            snapshot.entries().len()
        );
        AcquisitionResult::new(snapshot, AcquisitionHealth::successful())
            .map(|result| result.with_mastery_facts(facts).with_riven_holdings(rivens))
            .map_err(AcquisitionFailure::from_error)
    }

    pub const fn transport(&self) -> &T {
        &self.transport
    }
}

#[derive(Clone)]
pub struct AcquisitionFailure {
    error: AcquisitionError,
    health: AcquisitionHealth,
}

impl AcquisitionFailure {
    pub fn from_error(error: AcquisitionError) -> Self {
        let diagnostic = match error {
            AcquisitionError::GameNotRunning => AcquisitionDiagnostic::GameNotRunning,
            AcquisitionError::LauncherRunning => AcquisitionDiagnostic::LauncherRunning,
            AcquisitionError::ProcessDiscoveryFailed | AcquisitionError::ProcessExited { .. } => {
                AcquisitionDiagnostic::ProcessDiscoveryFailed
            }
            AcquisitionError::MemoryPermissionDenied { .. } => {
                AcquisitionDiagnostic::MemoryPermissionDenied
            }
            AcquisitionError::MemoryReadFailed { .. } => AcquisitionDiagnostic::MemoryReadFailed,
            AcquisitionError::AuthorizationNotFound => AcquisitionDiagnostic::AuthorizationNotFound,
            AcquisitionError::AuthorizationUnconfirmed => {
                AcquisitionDiagnostic::AuthorizationUnconfirmed
            }
            AcquisitionError::AuthorizationAmbiguous => {
                AcquisitionDiagnostic::AuthorizationAmbiguous
            }
            AcquisitionError::InventoryRequestFailed => {
                AcquisitionDiagnostic::InventoryRequestFailed
            }
            AcquisitionError::InventoryResponseTooLarge => {
                AcquisitionDiagnostic::InventoryResponseTooLarge
            }
            AcquisitionError::SnapshotInvalid | AcquisitionError::UnsuccessfulHealth => {
                AcquisitionDiagnostic::SnapshotInvalid
            }
        };
        let stage =
            StageHealth::for_diagnostic(diagnostic).expect("failure diagnostic has a stage");
        Self {
            error,
            health: AcquisitionHealth::new(vec![stage]),
        }
    }

    pub const fn error(&self) -> AcquisitionError {
        self.error
    }
    pub const fn health(&self) -> &AcquisitionHealth {
        &self.health
    }

    #[doc(hidden)]
    pub fn for_test(error: AcquisitionError) -> Self {
        Self::from_error(error)
    }
}

impl std::fmt::Debug for AcquisitionFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcquisitionFailure")
            .field("error", &self.error)
            .field("health", &self.health)
            .finish()
    }
}

impl std::fmt::Display for AcquisitionFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for AcquisitionFailure {}
