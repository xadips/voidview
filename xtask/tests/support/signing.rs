//! SSH signing for fixture repositories, with throwaway keys that never leave the temporary
//! directory.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::repo::{Repo, ok};

impl Repo {
    /// Generates a throwaway ed25519 key outside the checkout, lists it in the checkout's
    /// `packaging/keys/allowed-signers` (not yet committed) and makes commits and tags in
    /// `path` SSH-signed with it. Returns the private key path.
    pub fn enable_signing(&self) -> PathBuf {
        let key = self.new_key("signer");
        let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();
        let keys = self.path.join("packaging/keys");
        std::fs::create_dir_all(&keys).unwrap();
        std::fs::write(
            keys.join("allowed-signers"),
            format!(
                "fixture@example.invalid namespaces=\"git\" {}\n",
                public.trim()
            ),
        )
        .unwrap();
        self.use_signing_key(&self.path, &key);
        key
    }

    /// A new throwaway key pair under the temporary directory, never `~/.ssh`.
    pub fn new_key(&self, name: &str) -> PathBuf {
        let directory = self.temp.path().join("ssh");
        std::fs::create_dir_all(&directory).unwrap();
        let key = directory.join(name);
        ok(Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", name, "-f"])
            .arg(&key)
            .output()
            .unwrap());
        key
    }

    /// Signs commits and tags made in `path` with `key`.
    pub fn use_signing_key(&self, path: &Path, key: &Path) {
        for (name, value) in [
            ("gpg.format", "ssh"),
            ("commit.gpgsign", "true"),
            ("tag.gpgsign", "true"),
        ] {
            ok(self
                .command("git", path)
                .args(["config", name, value])
                .output()
                .unwrap());
        }
        ok(self
            .command("git", path)
            .args(["config", "user.signingkey"])
            .arg(key)
            .output()
            .unwrap());
    }
}
