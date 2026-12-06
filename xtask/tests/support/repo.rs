use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

pub struct Repo {
    pub temp: TempDir,
    pub path: PathBuf,
}

impl Repo {
    pub fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("checkout with spaces");
        std::fs::create_dir(&path).unwrap();
        let repo = Self { temp, path };
        repo.git(["init", "-q", "-b", "main"]);
        repo.git(["config", "user.name", "Fixture"]);
        repo.git(["config", "user.email", "fixture@example.invalid"]);
        repo.git(["config", "core.autocrlf", "false"]);
        repo
    }

    pub fn command(&self, program: impl AsRef<OsStr>, path: &Path) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(path)
            .env(
                "GIT_CONFIG_GLOBAL",
                self.temp.path().join("unused-git-config"),
            )
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR");
        command
    }

    pub fn git(&self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> String {
        ok(self.command("git", &self.path).args(args).output().unwrap())
    }
}

pub fn ok(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
