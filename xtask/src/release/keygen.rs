use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use std::io::IsTerminal;

use clap::Parser;
use minisign::KeyPair;
use zeroize::Zeroizing;

use super::Result;
use super::keyring;
use super::keys::{KEY_FILE, MAX_KEYS, TrustRoot};

/// Only for tests and automation. Interactive use reads the password from the terminal.
pub(super) const PASSWORD_ENV: &str = "VOIDVIEW_SIGNING_PASSWORD";

#[derive(Parser)]
#[command(
    name = "cargo xtask release keygen",
    about = "Generate the password-protected update signing key",
    after_help = "Run once, on the maintainer's machine. Back up the secret key offline; it must never reach CI. The public key is appended to the public key file, which you then commit. VOIDVIEW_SIGNING_PASSWORD supplies the password for tests and automation only."
)]
pub(super) struct KeygenArgs {
    /// Secret key path. Defaults to $XDG_CONFIG_HOME/voidview/update-signing.key.
    #[arg(long)]
    secret: Option<PathBuf>,
    /// Public key file to append to. Defaults to packaging/keys/update-signing.pub.
    #[arg(long)]
    public: Option<PathBuf>,
    /// Also store the password in the Secret Service keyring (through secret-tool), so
    /// `release sign` can run unattended.
    #[arg(long)]
    keyring: bool,
}

pub(super) fn default_secret_path() -> Result<PathBuf> {
    let configured = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let config = match configured {
        Some(path) => path,
        None => PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?).join(".config"),
    };
    Ok(config.join("voidview").join("update-signing.key"))
}

/// The password for a new key: the automation variable, or a no-echo prompt asked twice.
fn new_password() -> Result<Zeroizing<String>> {
    if let Some(password) = std::env::var_os(PASSWORD_ENV) {
        return Ok(Zeroizing::new(
            password
                .into_string()
                .map_err(|_| format!("{PASSWORD_ENV} is not valid UTF-8"))?,
        ));
    }
    let password = Zeroizing::new(rpassword::prompt_password(
        "Password for the new update signing key: ",
    )?);
    let again = Zeroizing::new(rpassword::prompt_password("Password (one more time): ")?);
    if password != again {
        return Err("the passwords do not match".into());
    }
    Ok(password)
}

/// The password that unlocks the secret key, from the first source that has one: the
/// automation variable, the keyring, then the terminal. Names the source, never the value.
pub(super) fn unlock_password() -> Result<Zeroizing<String>> {
    let found = |source: &str, password| {
        println!("signing password: {source}");
        Ok(password)
    };
    if let Some(password) = std::env::var_os(PASSWORD_ENV) {
        let password = password
            .into_string()
            .map_err(|_| format!("{PASSWORD_ENV} is not valid UTF-8"))?;
        return found("environment", Zeroizing::new(password));
    }
    if let Some(password) = keyring::lookup() {
        return found("keyring", password);
    }
    if std::io::stdin().is_terminal() {
        let password = rpassword::prompt_password("Update signing key password: ")?;
        return found("prompt", Zeroizing::new(password));
    }
    Err(format!(
        "no signing password: the keyring has no entry and there is no terminal. Store it with `{}` (or `cargo xtask release keygen --keyring` for a new key), or run from a terminal",
        keyring::MANUAL_STORE
    )
    .into())
}

pub(super) fn run(root: &Path, args: &KeygenArgs) -> Result<()> {
    let secret = match &args.secret {
        Some(path) => path.clone(),
        None => default_secret_path()?,
    };
    let public = args.public.clone().unwrap_or_else(|| root.join(KEY_FILE));
    if secret.symlink_metadata().is_ok() {
        return Err(format!(
            "{} already exists; refusing to overwrite it",
            secret.display()
        )
        .into());
    }
    let existing = match fs::read_to_string(&public) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    let trusted = TrustRoot::parse(&existing)?;
    if trusted.len() >= MAX_KEYS {
        return Err(format!(
            "{} already lists {MAX_KEYS} keys; remove a retired key before generating another",
            public.display()
        )
        .into());
    }
    let password = new_password()?;
    if password.is_empty() {
        return Err("the secret key needs a non-empty password".into());
    }
    let pair = KeyPair::generate_encrypted_keypair(Some(password.to_string()))?;
    let secret_box = pair
        .sk
        .to_box(Some("voidview update signing key"))?
        .to_bytes();
    write_secret(&secret, &secret_box)?;
    let base64 = pair.pk.to_base64();
    let mut line = String::new();
    if !existing.is_empty() && !existing.ends_with('\n') {
        line.push('\n');
    }
    line.push_str(&format!("{base64}\n"));
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(&public)
        .and_then(|mut file| file.write_all(line.as_bytes()))
        .map_err(|error| {
            format!(
                "the secret key was written to {} but {} could not be updated: {error}",
                secret.display(),
                public.display()
            )
        })?;
    if args.keyring {
        match keyring::store(&password) {
            Ok(()) => println!("Stored the password in the keyring."),
            Err(error) => {
                eprintln!(
                    "warning: could not store the password in the keyring ({error}); the key was kept. Store it yourself with:\n  {}",
                    keyring::MANUAL_STORE
                );
            }
        }
    }
    println!("Secret key: {}", secret.display());
    println!("Public key: {base64}");
    println!(
        "Added to {}; commit it, and back up the secret key offline.",
        public.display()
    );
    Ok(())
}

fn write_secret(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(directory) = path
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
    {
        create_private_directory(directory)?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)?;
    Ok(())
}

fn create_private_directory(directory: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory)?;
    Ok(())
}
