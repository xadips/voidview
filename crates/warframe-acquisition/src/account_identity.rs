//! Opaque local profile identity derived only after successful inventory acquisition.

use std::fmt::{self, Write};

use ring::hmac;
use zeroize::Zeroizing;

use crate::{AcquisitionResult, InventoryAuthorization};

const CONTEXT: &[u8] = b"voidview.inventory.account-folder.v1\0";

/// A stable local account folder name derived from a verified inventory authorization.
///
/// This value identifies a private profile and must not be logged or included in exports.
#[derive(Clone, Eq, PartialEq)]
pub struct AccountFolderKey([u8; 32]);

impl AccountFolderKey {
    pub(crate) fn derive(
        installation_key: &Zeroizing<[u8; 32]>,
        authorization: &InventoryAuthorization,
    ) -> Self {
        let canonical = Zeroizing::new(authorization.account_id().to_ascii_lowercase());
        let key = hmac::Key::new(hmac::HMAC_SHA256, &installation_key[..]);
        let mut context = hmac::Context::with_key(&key);
        context.update(CONTEXT);
        context.update(canonical.as_bytes());
        let mut output = [0; 32];
        output.copy_from_slice(context.sign().as_ref());
        Self(output)
    }

    /// Returns exactly 64 lowercase hexadecimal characters suitable as a folder component.
    pub fn folder_component(&self) -> String {
        let mut output = String::with_capacity(64);
        for byte in self.0 {
            write!(&mut output, "{byte:02x}").expect("writing to a String cannot fail");
        }
        output
    }
}

impl fmt::Debug for AccountFolderKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AccountFolderKey([REDACTED])")
    }
}

/// A successfully decoded inventory and the opaque identity from its authorization.
pub struct IdentifiedAcquisition {
    result: AcquisitionResult,
    account: AccountFolderKey,
}

impl IdentifiedAcquisition {
    pub(crate) fn new(result: AcquisitionResult, account: AccountFolderKey) -> Self {
        Self { result, account }
    }

    pub fn into_parts(self) -> (AcquisitionResult, AccountFolderKey) {
        (self.result, self.account)
    }
}

impl fmt::Debug for IdentifiedAcquisition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("IdentifiedAcquisition([REDACTED])")
    }
}
