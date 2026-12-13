//! Local, maintainer-run signing and publication of a CI-created release draft. CI never holds
//! the signing key: it only builds the draft that this command signs.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use clap::{Args, Parser};
use minisign::{PublicKey, SecretKey};
use semver::Version;
use serde::Deserialize;

use super::draft::{Asset, Release, check_remote_tag, gh, gh_bytes, gh_list, repository};
use super::keygen::{default_secret_path, unlock_password};
use super::keys::{FEEDS, Feed, SUMS, SUMS_SIGNATURE, TrustRoot, sums_comment};
use super::{Result, check_tag, git, tag_ref, tag_version};
use crate::package::checksum::{self, digest_file};

#[derive(Args)]
pub(super) struct TagArg {
    /// Annotated release tag present in this checkout, for example v0.2.0.
    #[arg(long)]
    tag: String,
}

#[derive(Parser)]
#[command(
    name = "cargo xtask release sign",
    about = "Sign the update manifests and SHA256SUMS of a release draft",
    after_help = "Run locally after CI created the draft. Requires GITHUB_REPOSITORY and GitHub CLI authentication. The secret key password comes from VOIDVIEW_SIGNING_PASSWORD (tests and automation only), then the Secret Service keyring (secret-tool), then a terminal prompt."
)]
pub(super) struct SignArgs {
    #[command(flatten)]
    tag: TagArg,
    /// Secret key path. Defaults to $XDG_CONFIG_HOME/voidview/update-signing.key.
    #[arg(long)]
    secret: Option<PathBuf>,
}

#[derive(Parser)]
#[command(
    name = "cargo xtask release publish",
    about = "Publish a signed release draft",
    after_help = "Refuses unless all three .minisig assets exist on the draft and verify against the keys committed at the tag. Requires GITHUB_REPOSITORY and GitHub CLI authentication."
)]
pub(super) struct PublishArgs {
    #[command(flatten)]
    tag: TagArg,
    /// Publish as a pre-release that is not the latest release.
    #[arg(long)]
    prerelease: bool,
}

/// What the draft holds, verified against the tag and the keys committed there.
struct Draft {
    repo: String,
    tag: String,
    commit: String,
    annotation: String,
    version: Version,
    assets: Vec<Asset>,
    keys: TrustRoot,
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    filename: String,
    sha256: String,
    size: u64,
}

fn open_draft(root: &Path, tag: &str) -> Result<Draft> {
    let version = tag_version(tag)?;
    if format!("v{version}") != tag {
        return Err("invalid version tag".into());
    }
    let repo = repository()?;
    let reference = tag_ref(tag);
    let commit = git(
        root,
        &["rev-parse", "--verify", &format!("{reference}^{{commit}}")],
    )?
    .trim()
    .to_owned();
    check_tag(root, tag, &commit)?;
    // The maintainer's local annotation is the reference: GitHub must agree with it.
    let annotation = git(root, &["rev-parse", "--verify", &reference])?;
    check_remote_tag(root, &repo, tag, &commit, annotation.trim())?;
    let keys = TrustRoot::at_commit(root, &commit)?;
    let mut releases: Vec<Release> = gh_list(root, &format!("repos/{repo}/releases?per_page=100"))?;
    releases.retain(|release| release.tag_name == tag);
    let [release] = <[Release; 1]>::try_from(releases)
        .map_err(|_| format!("expected exactly one release for {tag}"))?;
    if !release.draft {
        return Err(format!("{tag} is published").into());
    }
    let assets = gh_list(
        root,
        &format!("repos/{repo}/releases/{}/assets?per_page=100", release.id),
    )?;
    Ok(Draft {
        repo,
        tag: tag.to_owned(),
        commit,
        annotation: annotation.trim().to_owned(),
        version,
        assets,
        keys,
    })
}

impl Draft {
    fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.name == name)
    }

    /// The uploaded asset's bytes, which must match the digest GitHub recorded for it.
    fn download(&self, root: &Path, name: &str) -> Result<Vec<u8>> {
        let asset = self
            .asset(name)
            .filter(|asset| asset.state == "uploaded")
            .ok_or_else(|| format!("the draft has no uploaded {name}"))?;
        let endpoint = format!("repos/{}/releases/assets/{}", self.repo, asset.id);
        let bytes = gh_bytes(
            root,
            &["api", "-H", "Accept: application/octet-stream", &endpoint],
        )?;
        if asset.digest.as_deref() != Some(&digest(&bytes)) {
            return Err(
                format!("downloaded {name} differs from the draft's recorded digest").into(),
            );
        }
        Ok(bytes)
    }

    /// Checks that each manifest and SHA256SUMS describe this tag's platform archives and each
    /// other, and returns what the maintainer signs: the manifests, then SHA256SUMS.
    fn check_inputs(&self, manifests: Vec<Vec<u8>>, sums: &[u8]) -> Result<Vec<Document>> {
        let sums_text = std::str::from_utf8(sums)?;
        let version = self.version.to_string();
        let listed = parse_sums(sums_text)?;
        let digests: std::collections::BTreeMap<_, _> = listed
            .iter()
            .map(|(hash, name)| (name.clone(), format!("sha256:{hash}")))
            .collect();
        let expected = BTreeSet::from([
            format!("voidview-{version}-source.tar.gz"),
            FEEDS[0].archive_name(&self.version),
            FEEDS[1].archive_name(&self.version),
            FEEDS[0].manifest.to_owned(),
            FEEDS[1].manifest.to_owned(),
            checksum::installer_name(&version),
            checksum::windows_portable_name(&version),
            checksum::linux_download_name(&version),
        ]);
        if digests.keys().cloned().collect::<BTreeSet<_>>() != expected {
            return Err(format!("{SUMS} does not list the expected release files").into());
        }
        checksum::check_aliases(&digests, &version)?;
        let mut documents = Vec::new();
        for (feed, manifest) in FEEDS.into_iter().zip(manifests) {
            let parsed: Manifest = serde_json::from_slice(&manifest)?;
            let filename = feed.archive_name(&self.version);
            if parsed.version != self.version.to_string() || parsed.filename != filename {
                return Err(format!("{} does not describe {}", feed.manifest, self.tag).into());
            }
            for (hash, name) in [
                (recognize::models::sha256_hex(&manifest), feed.manifest),
                (parsed.sha256, filename.as_str()),
            ] {
                if !sums_text
                    .lines()
                    .any(|line| line == format!("{hash}  {name}"))
                {
                    return Err(format!("{SUMS} does not list the {name} digest").into());
                }
            }
            documents.push(Document {
                signature: feed.signature,
                comment: feed.comment(&self.version, &filename),
                data: manifest,
            });
        }
        documents.push(Document {
            signature: SUMS_SIGNATURE,
            comment: sums_comment(&self.version),
            data: sums.to_vec(),
        });
        Ok(documents)
    }

    /// The manifests of every platform, downloaded in `FEEDS` order.
    fn download_manifests(&self, root: &Path) -> Result<Vec<Vec<u8>>> {
        FEEDS
            .into_iter()
            .map(|feed| self.download(root, feed.manifest))
            .collect()
    }
}

/// A file the maintainer signs, with its detached signature's name and signed comment.
struct Document {
    signature: &'static str,
    comment: String,
    data: Vec<u8>,
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", recognize::models::sha256_hex(bytes))
}

/// The release files, downloaded to disk and proven to be what the tagged workflow built.
struct Verified {
    _directory: tempfile::TempDir,
    documents: Vec<Document>,
}

impl Draft {
    /// Streams `name` to `directory`; the file must match the digest GitHub recorded for it.
    fn fetch(&self, root: &Path, name: &str, directory: &Path) -> Result<PathBuf> {
        let asset = self
            .asset(name)
            .filter(|asset| asset.state == "uploaded")
            .ok_or_else(|| format!("the draft has no uploaded {name}"))?;
        let path = directory.join(name);
        let endpoint = format!("repos/{}/releases/assets/{}", self.repo, asset.id);
        let status = Command::new("gh")
            .current_dir(root)
            .args(["api", "-H", "Accept: application/octet-stream", &endpoint])
            .stdout(Stdio::from(File::create_new(&path)?))
            .stderr(Stdio::inherit())
            .status()?;
        if !status.success() {
            return Err(format!("gh could not download {name} ({status})").into());
        }
        let (_, hash) = digest_file(&path)?;
        if asset.digest.as_deref() != Some(&format!("sha256:{hash}")) {
            return Err(
                format!("downloaded {name} differs from the draft's recorded digest").into(),
            );
        }
        Ok(path)
    }

    /// Downloads every file SHA256SUMS lists plus SHA256SUMS and the manifests, recomputes their
    /// digests locally, and requires a build-provenance attestation for each that binds it to
    /// the workflow, tag and commit the maintainer is releasing.
    fn verify_provenance(&self, root: &Path) -> Result<Verified> {
        let directory = tempfile::tempdir()?;
        let sums_path = self.fetch(root, SUMS, directory.path())?;
        let sums = fs::read(&sums_path)?;
        let listed = parse_sums(std::str::from_utf8(&sums)?)?;
        for feed in FEEDS {
            if !listed.iter().any(|(_, name)| name == feed.manifest) {
                return Err(format!("{SUMS} does not list {}", feed.manifest).into());
            }
        }
        let mut names = BTreeSet::from([SUMS.to_owned()]);
        for (expected, name) in &listed {
            let path = self.fetch(root, name, directory.path())?;
            let (_, hash) = digest_file(&path)?;
            if hash != *expected {
                return Err(format!(
                    "downloaded {name} differs from {SUMS} (local SHA-256 {hash}); nothing was signed"
                )
                .into());
            }
            names.insert(name.clone());
        }
        let mut manifests = Vec::new();
        for feed in FEEDS {
            manifests.push(self.check_archive(directory.path(), feed)?);
        }
        for name in &names {
            self.attest(directory.path(), name)?;
        }
        let documents = self.check_inputs(manifests, &sums)?;
        Ok(Verified {
            _directory: directory,
            documents,
        })
    }

    /// The manifest of `feed`, which must describe the platform archive downloaded beside it.
    fn check_archive(&self, directory: &Path, feed: &Feed) -> Result<Vec<u8>> {
        let manifest = fs::read(directory.join(feed.manifest))?;
        let parsed: Manifest = serde_json::from_slice(&manifest)?;
        if parsed.version != self.version.to_string()
            || parsed.filename != feed.archive_name(&self.version)
        {
            return Err(format!("{} does not describe {}", feed.manifest, self.tag).into());
        }
        let (size, hash) = digest_file(&directory.join(&parsed.filename)).map_err(|_| {
            format!(
                "{} names {}, which is not a downloaded release file",
                feed.manifest, parsed.filename
            )
        })?;
        if hash != parsed.sha256 || size != parsed.size {
            return Err(format!(
                "{} sha256/size do not match the downloaded {}",
                feed.manifest, parsed.filename
            )
            .into());
        }
        Ok(manifest)
    }

    fn attest(&self, directory: &Path, name: &str) -> Result<()> {
        let repo = &self.repo;
        let workflow = format!("{repo}/.github/workflows/release.yml");
        let reference = tag_ref(&self.tag);
        let output = Command::new("gh")
            .current_dir(directory)
            .args(["attestation", "verify", name, "--repo", repo])
            .args(["--signer-workflow", &workflow])
            .args(["--source-ref", &reference])
            .args(["--source-digest", &self.commit])
            .args(["--deny-self-hosted-runners", "--format", "json"])
            .output()?;
        if !output.status.success() {
            return Err(format!(
                "no valid build-provenance attestation for {name} from {workflow} at {} ({}): {}. Signed updates need attestations from the tagged release workflow, which requires a public repository; nothing was signed",
                self.commit,
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )
            .into());
        }
        Ok(())
    }
}

/// `<sha256>  <name>` lines; names are plain file names.
fn parse_sums(text: &str) -> Result<Vec<(String, String)>> {
    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();
    for line in text.lines() {
        let (hash, name) = line
            .split_once("  ")
            .filter(|(hash, name)| {
                hash.len() == 64
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    && !name.is_empty()
                    && !name.contains(['/', '\\'])
                    && !matches!(*name, "." | ".." | SUMS)
            })
            .ok_or_else(|| format!("{SUMS} has a malformed line"))?;
        if !seen.insert(name) {
            return Err(format!("{SUMS} lists {name} twice").into());
        }
        entries.push((hash.to_owned(), name.to_owned()));
    }
    Ok(entries)
}

pub(super) fn sign(root: &Path, args: &SignArgs) -> Result<()> {
    let draft = open_draft(root, &args.tag.tag)?;
    super::signing::verify_commits(root, &args.tag.tag, &draft.commit)?;
    let annotation = git(root, &["rev-parse", "--verify", &tag_ref(&args.tag.tag)])?;
    super::signing::verify_tag(root, &args.tag.tag, &draft.commit, annotation.trim())?;
    // Only bytes proven against the tag's attested build are ever signed.
    let Verified {
        documents,
        _directory,
    } = draft.verify_provenance(root)?;

    // A signature already on the draft is kept when it verifies for the same bytes and comment.
    // Signatures are randomized, so a resumed run cannot reproduce identical bytes.
    let mut pending = Vec::new();
    for Document {
        signature: signature_name,
        comment,
        data,
        ..
    } in &documents
    {
        match draft.asset(signature_name) {
            Some(asset) if asset.state == "uploaded" => {
                let existing = draft.download(root, signature_name)?;
                draft
                    .keys
                    .verify(data, &existing, comment)
                    .map_err(|error| {
                        format!(
                            "{signature_name} on the draft is not valid for this release: {error}"
                        )
                    })?;
            }
            Some(_) => {
                return Err(format!(
                    "{signature_name} on the draft is incomplete; delete it on GitHub and rerun"
                )
                .into());
            }
            None => pending.push((data, *signature_name, comment)),
        }
    }
    if pending.is_empty() {
        println!("{} is already signed", draft.tag);
        return Ok(());
    }

    let secret = match &args.secret {
        Some(path) => path.clone(),
        None => default_secret_path()?,
    };
    let secret_key = load_secret(&secret)?;
    let public = PublicKey::from_secret_key(&secret_key)?.to_base64();
    if !draft.keys.contains(&public) {
        return Err(format!(
            "the secret key's public key is not listed in packaging/keys/update-signing.pub at {}",
            draft.tag
        )
        .into());
    }
    let staging = tempfile::tempdir()?;
    let mut uploads = Vec::new();
    for (data, signature_name, comment) in &pending {
        let signature =
            minisign::sign(None, &secret_key, &data[..], Some(comment), None)?.to_bytes();
        draft.keys.verify(data, &signature, comment)?;
        fs::write(staging.path().join(signature_name), &signature)?;
        uploads.push((*signature_name, signature));
    }
    let mut upload = vec!["release", "upload", "--repo", &draft.repo, &draft.tag];
    upload.extend(uploads.iter().map(|(name, _)| *name));
    gh(staging.path(), &upload)?;

    let refreshed = open_draft(root, &args.tag.tag)?;
    for (name, signature) in &uploads {
        let uploaded = refreshed.asset(name).filter(|asset| {
            asset.state == "uploaded" && asset.digest.as_deref() == Some(&digest(signature))
        });
        if uploaded.is_none() {
            return Err(format!("{name} did not upload completely; rerun release sign").into());
        }
    }
    println!(
        "Signed {}; run `cargo xtask release publish --tag {}` when ready",
        draft.tag, draft.tag
    );
    Ok(())
}

fn load_secret(path: &Path) -> Result<SecretKey> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            return Err(format!(
                "{} must not be readable by others (chmod 600)",
                path.display()
            )
            .into());
        }
    }
    let password = unlock_password()?;
    SecretKey::from_file(path, Some(password.to_string()))
        .map_err(|error| format!("cannot unlock {}: {error}", path.display()).into())
}

pub(super) fn publish(root: &Path, args: &PublishArgs) -> Result<()> {
    // The signatures are verified over the bytes the draft serves now, so a manifest or
    // SHA256SUMS swapped after signing fails here.
    let draft = open_draft(root, &args.tag.tag)?;
    if !draft.version.pre.is_empty() && !args.prerelease {
        return Err(format!("{} is a semver pre-release; pass --prerelease", draft.tag).into());
    }
    let manifests = draft.download_manifests(root)?;
    let sums = draft.download(root, SUMS)?;
    for Document {
        signature: signature_name,
        comment,
        data,
        ..
    } in draft.check_inputs(manifests, &sums)?
    {
        let signature = draft
            .download(root, signature_name)
            .map_err(|error| format!("cannot publish without {signature_name}: {error}"))?;
        draft
            .keys
            .verify(&data, &signature, &comment)
            .map_err(|error| format!("{signature_name} does not verify: {error}"))?;
    }
    let mut edit = vec![
        "release",
        "edit",
        "--repo",
        &draft.repo,
        &draft.tag,
        "--draft=false",
    ];
    if args.prerelease {
        edit.extend(["--prerelease", "--latest=false"]);
    } else {
        edit.push("--prerelease=false");
    }
    check_remote_tag(
        root,
        &draft.repo,
        &draft.tag,
        &draft.commit,
        &draft.annotation,
    )?;
    gh(root, &edit)?;
    println!("Published {}", draft.tag);
    Ok(())
}
