//! Build identification shared by Voidview executables.

/// The identifier for this build.
pub const BUILD_ID: &str = env!("VOIDVIEW_BUILD_ID");
