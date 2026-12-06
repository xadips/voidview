//! Child-process helpers shared by the routing, release, package and budget code. Each caller
//! keeps its own error text; only the spawning and the exit-status split live here.

use std::io;
use std::path::Path;
use std::process::{Command, Output};

/// `git` running in `root`.
pub(crate) fn git(root: &Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(root);
    command
}

/// [`git`] that ignores `refs/replace`, so history checks see the real objects.
pub(crate) fn git_pinned(root: &Path) -> Command {
    let mut command = git(root);
    command.env("GIT_NO_REPLACE_OBJECTS", "1");
    command
}

/// Runs `command`: its stdout when it exits successfully, the whole [`Output`] when it does not,
/// and an error when it cannot start.
pub(crate) fn stdout(command: &mut Command) -> io::Result<Result<Vec<u8>, Output>> {
    let output = command.output()?;
    Ok(if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(output)
    })
}
