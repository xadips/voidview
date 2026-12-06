use std::path::Path;
use std::process::{Command, Stdio};

pub(super) fn command(root: &Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(root).stderr(Stdio::null());
    command
}

pub(super) fn output(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let result = command(root).args(args).output();
    match result {
        Ok(output) if output.status.success() => Ok(output.stdout),
        _ => Err("git could not establish the affected scope".into()),
    }
}

pub(super) fn text(root: &Path, args: &[&str]) -> Result<String, String> {
    String::from_utf8(output(root, args)?).map_err(|error| error.to_string())
}

pub(super) fn is_object_id(rev: &str) -> bool {
    matches!(rev.len(), 40 | 64)
        && rev
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        && rev.bytes().any(|byte| byte != b'0')
}

pub(super) fn changed_paths(root: &Path, base: &str, head: &str) -> Result<Vec<String>, String> {
    if !is_object_id(base) || !is_object_id(head) {
        return Err("base and head must be nonzero commit object IDs".into());
    }
    if text(root, &["rev-parse", "HEAD"])?.trim() != head {
        return Err("head is not checked out".into());
    }
    if !output(root, &["status", "--porcelain", "--untracked-files=normal"])?.is_empty() {
        return Err("working tree or index has changes".into());
    }
    output(root, &["merge-base", "--is-ancestor", base, head])?;
    // A rename contributes both the deleted and added paths.
    let diff = text(
        root,
        &[
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            base,
            head,
            "--",
        ],
    )?;
    Ok(diff.split_terminator('\0').map(str::to_owned).collect())
}
