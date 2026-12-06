use std::path::Path;
use std::process::Command;

use semver::Version;
use toml_edit::{Document, Item};

mod bump;
mod draft;

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const MAIN: &str = "refs/heads/main";
const ORIGIN_MAIN: &str = "refs/remotes/origin/main";

const USAGE: &str = "Prepare a Voidview release

    cargo xtask release bump <patch|minor|major> [--dry-run]
        Update the workspace version and its lock entries in a clean checkout.
        Leaves Cargo.toml and Cargo.lock ready for review and commit.
        If interrupted, run release bump with the same arguments using the printed
        xtask executable path. The Cargo launcher requires a complete lockfile.

    cargo xtask release tag [--dry-run]
        Create a local annotated tag for the workspace version on published main.
        Prints the separate git push command.

    cargo xtask release draft --tag <vVERSION> --commit <SHA> --annotation <SHA> --assets <DIR>
        Create or resume the verified GitHub release draft.

    cargo xtask release check-tag --tag <vVERSION> --commit <SHA>
        Verify the tag object and published commit, then print the version.

Dry runs report the intended change without editing the checkout or creating refs.";

pub(crate) fn run(args: &[String]) -> Result<()> {
    if matches!(args, [help] if help == "--help" || help == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    if args.first().is_some_and(|command| command == "draft") {
        let Some(parsed) = draft::parse(&args[1..])? else {
            return Ok(());
        };
        let cwd = std::env::current_dir()?;
        let root = git(&cwd, &["rev-parse", "--show-toplevel"])?;
        return draft::run(Path::new(root.trim_end_matches(['\r', '\n'])), &parsed);
    }
    let cwd = std::env::current_dir()?;
    let root = git(&cwd, &["rev-parse", "--show-toplevel"])?;
    let root = Path::new(root.trim_end_matches(['\r', '\n']));
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["bump", kind] | ["bump", kind, "--dry-run"] => bump::run(root, kind, args.len() == 3),
        ["tag"] | ["tag", "--dry-run"] => create_tag(root, args.len() == 2),
        ["check-tag", "--tag", tag, "--commit", commit] => {
            let version = check_tag(root, tag, commit)?;
            require_published(root, commit, ORIGIN_MAIN)?;
            println!("{version}");
            Ok(())
        }
        // Pre-push supplies the exact outgoing tag object and the destination repository.
        [
            "check-tag",
            "--tag",
            tag,
            "--commit",
            commit,
            "--object",
            object,
            "--remote",
            remote,
        ] => {
            let version = check_tag_object(root, tag, commit, object)?;
            let refs = remote_refs(root, remote, &tag_ref(tag))?;
            if refs
                .tag
                .as_deref()
                .is_some_and(|existing| existing != *object)
            {
                return Err(format!("the remote already has a different {tag} tag").into());
            }
            require_published(root, commit, &refs.main)?;
            println!("{version}");
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

fn command_output(command: &mut Command) -> Result<String> {
    let output = command.output()?;
    if !output.status.success() {
        return Err(format!(
            "{} {} failed ({}): {}",
            command.get_program().to_string_lossy(),
            command
                .get_args()
                .next()
                .unwrap_or_default()
                .to_string_lossy(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim(),
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

fn git_command(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(root)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args(args);
    command
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    command_output(&mut git_command(root, args))
}

fn clean_main(root: &Path) -> Result<String> {
    if git(root, &["symbolic-ref", "-q", "HEAD"])
        .ok()
        .as_deref()
        .map(str::trim)
        != Some(MAIN)
    {
        return Err("check out main before preparing a release tag".into());
    }
    clean_head(root)
}

fn clean_head(root: &Path) -> Result<String> {
    if !git(
        root,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain",
            "--untracked-files=all",
        ],
    )?
    .is_empty()
    {
        return Err("the working tree and index must be clean".into());
    }
    idle_head(root)
}

fn idle_head(root: &Path) -> Result<String> {
    for state in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
    ] {
        let path = git(root, &["rev-parse", "--git-path", state])?;
        if root.join(path.trim_end()).exists() {
            return Err(
                format!("finish the Git operation ({state}) before preparing a release").into(),
            );
        }
    }
    Ok(git(root, &["rev-parse", "--verify", "HEAD"])?
        .trim()
        .to_owned())
}

fn full_object_id(id: &str) -> Result<()> {
    if matches!(id.len(), 40 | 64)
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err("expected a full lowercase Git object ID".into())
    }
}

fn workspace_version<S: AsRef<str>>(manifest: &Document<S>) -> Result<&Item> {
    manifest
        .get("workspace")
        .and_then(|item| item.get("package"))
        .and_then(|item| item.get("version"))
        .filter(|item| item.as_str().is_some())
        .ok_or_else(|| "Cargo.toml is missing [workspace.package].version".into())
}

pub(crate) fn commit_version(root: &Path, commit: &str) -> Result<Version> {
    full_object_id(commit)?;
    if git(root, &["cat-file", "-t", commit])?.trim() != "commit" {
        return Err("requested Git object is not a commit".into());
    }
    let manifest = Document::parse(git(root, &["show", &format!("{commit}:Cargo.toml")])?)?;
    let version = workspace_version(&manifest)?
        .as_str()
        .ok_or("invalid workspace version")?;
    Ok(Version::parse(version)?)
}

fn tag_ref(tag: &str) -> String {
    format!("refs/tags/{tag}")
}

fn tag_version(tag: &str) -> Result<Version> {
    Ok(Version::parse(
        tag.strip_prefix('v')
            .ok_or("release tag must start with v")?,
    )?)
}

pub(crate) fn check_tag(root: &Path, tag: &str, commit: &str) -> Result<Version> {
    tag_version(tag)?;
    let object = git(root, &["rev-parse", "--verify", &tag_ref(tag)])?;
    check_tag_object(root, tag, commit, object.trim())
}

fn check_tag_object(root: &Path, tag: &str, commit: &str, object: &str) -> Result<Version> {
    let version = commit_version(root, commit)?;
    if tag_version(tag)? != version {
        return Err(format!("release tag {tag} does not match workspace version {version}").into());
    }
    full_object_id(object)?;
    if git(root, &["cat-file", "-t", object])?.trim() != "tag" {
        return Err(format!("release tag {tag} must be annotated").into());
    }
    let description = git(root, &["cat-file", "-p", object])?;
    let mut headers = description.lines();
    if headers.next().and_then(|line| line.strip_prefix("object ")) != Some(commit)
        || headers.next() != Some("type commit")
    {
        return Err(format!("release tag {tag} does not point directly to {commit}").into());
    }
    if headers.next().and_then(|line| line.strip_prefix("tag ")) != Some(tag) {
        return Err(format!("annotation name does not match release tag {tag}").into());
    }
    Ok(version)
}

struct RemoteRefs {
    main: String,
    tag: Option<String>,
}

fn remote_refs(root: &Path, remote: &str, tag: &str) -> Result<RemoteRefs> {
    let refs = git(root, &["ls-remote", "--refs", "--", remote, MAIN, tag])?;
    let mut main = None;
    let mut release = None;
    for (object, reference) in refs.lines().filter_map(|line| line.split_once('\t')) {
        full_object_id(object)?;
        if reference == MAIN {
            main = Some(object.to_owned());
        } else if reference == tag {
            release = Some(object.to_owned());
        }
    }
    Ok(RemoteRefs {
        main: main.ok_or("the remote has no published main branch")?,
        tag: release,
    })
}

fn require_published(root: &Path, commit: &str, main: &str) -> Result<()> {
    if git_command(root, &["merge-base", "--is-ancestor", commit, main])
        .output()?
        .status
        .success()
    {
        return Ok(());
    }
    Err(format!("{commit} must be reachable from published main ({main}); fetch main history if the checkout is shallow or stale").into())
}

fn create_tag(root: &Path, dry_run: bool) -> Result<()> {
    let commit = clean_main(root)?;
    let version = commit_version(root, &commit)?;
    let tag = format!("v{version}");
    let reference = tag_ref(&tag);
    let remote = remote_refs(root, "origin", &reference)?;
    // Preparation tags the published tip, while verification also accepts older published commits.
    if commit != remote.main {
        return Err("local main must match the published origin/main tip".into());
    }
    let local =
        git_command(root, &["show-ref", "--hash", "--verify", "--", &reference]).output()?;
    if local.status.success() {
        let object = String::from_utf8(local.stdout)?;
        check_tag_object(root, &tag, &commit, object.trim())?;
        if let Some(remote_tag) = remote.tag {
            if remote_tag != object.trim() {
                return Err(format!("origin already has a different {tag} tag").into());
            }
            println!("{tag} already published at {commit}");
        } else {
            println!("{tag} already prepared at {commit}");
            println!("git push origin {reference}");
        }
        return Ok(());
    }
    if remote.tag.is_some() {
        return Err(format!("origin already has {tag}; fetch the tag before retrying").into());
    }
    if clean_main(root)? != commit {
        return Err("main changed during release preparation; retry from the published tip".into());
    }
    if dry_run {
        println!("Would create annotated tag {tag} at {commit}");
    } else {
        git(
            root,
            &[
                "tag",
                "--annotate",
                "--message",
                &format!("Voidview {version}"),
                &tag,
                &commit,
            ],
        )?;
        println!("Created annotated tag {tag} at {commit}");
    }
    println!("git push origin {reference}");
    Ok(())
}
