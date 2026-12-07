//! The signing-key password in the desktop Secret Service keyring, through `secret-tool`
//! (libsecret). The password only ever passes through pipes: never argv, logs or files.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::{Command, Stdio};

use zeroize::Zeroizing;

use super::Result;

/// Replaces `secret-tool` in tests, the way `gh` is faked.
pub(super) const PROGRAM_ENV: &str = "VOIDVIEW_SECRET_TOOL";
const ATTRIBUTES: [&str; 4] = ["service", "voidview", "credential", "update-signing"];

/// The command that stores the password by hand; it prompts for the value itself.
pub(super) const MANUAL_STORE: &str = "secret-tool store --label 'Voidview update signing key' service voidview credential update-signing";

fn program() -> OsString {
    std::env::var_os(PROGRAM_ENV).unwrap_or_else(|| "secret-tool".into())
}

/// The stored password. A missing binary, a failing lookup and an empty entry are all "no
/// entry". Only one trailing newline is removed.
pub(super) fn lookup() -> Option<Zeroizing<String>> {
    let mut child = Command::new(program())
        .arg("lookup")
        .args(ATTRIBUTES)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut bytes = Zeroizing::new(Vec::new());
    child.stdout.take()?.read_to_end(&mut bytes).ok()?;
    if !child.wait().ok()?.success() {
        return None;
    }
    let mut text = Zeroizing::new(String::from_utf8(std::mem::take(&mut *bytes)).ok()?);
    if text.ends_with('\n') {
        text.pop();
    }
    (!text.is_empty()).then_some(text)
}

/// Stores `password`, sending it on the child's stdin.
pub(super) fn store(password: &str) -> Result<()> {
    let mut child = Command::new(program())
        .args(["store", "--label", "Voidview update signing key"])
        .args(ATTRIBUTES)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Dropping the pipe after the write closes stdin, which ends the value.
    child
        .stdin
        .take()
        .ok_or("secret-tool has no stdin")?
        .write_all(password.as_bytes())?;
    let status = child.wait()?;
    if !status.success() {
        return Err(format!("secret-tool exited with {status}").into());
    }
    Ok(())
}
