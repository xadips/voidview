//! Narrow Windows filesystem security descriptor inspection.
#![deny(unsafe_code)]

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;
#[cfg(windows)]
pub use windows::{
    account_database_is_private, create_private_export, open_local_import, validate_export_path,
};
