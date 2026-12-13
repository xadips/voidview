#![cfg(unix)]

#[path = "support/repo.rs"]
mod repo;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Output;

use recognize::models::sha256_hex;
use repo::{Repo, ok};
use serde_json::{Value, json};

const VERSION: &str = "0.1.0";
const TAG: &str = "v0.1.0";
const MOCK: &str = r#"#!/bin/sh
set -eu
printf '%s\0' "$@" > "$MOCK_GH_DIR/args"
if ! "$MOCK_GH_TEST" --exact fake_gh > "$MOCK_GH_DIR/test.log" 2>&1; then
    cat "$MOCK_GH_DIR/test.log" >&2
    exit 1
fi
cat "$MOCK_GH_DIR/stdout"
test ! -e "$MOCK_GH_DIR/interrupted"
"#;

struct Draft {
    repo: Repo,
    bin: PathBuf,
    assets: PathBuf,
    commit: String,
    annotation: String,
    tag: String,
}

impl Draft {
    fn new() -> Self {
        Self::for_version(VERSION)
    }

    fn for_version(version: &str) -> Self {
        let repo = Repo::new();
        repo.git(["commit", "-qm", "fixture", "--allow-empty"]);
        let commit = repo.git(["rev-parse", "HEAD"]);
        let tag = format!("v{version}");
        repo.git(["tag", "-a", &tag, "-m", "fixture"]);
        let annotation = repo.git(["rev-parse", &tag]);
        repo.git(["remote", "add", "origin", "."]);
        let assets = repo.path.join("release assets");
        fs::create_dir(&assets).unwrap();
        let mut sums = Vec::new();
        for suffix in [
            "source.tar.gz",
            "x86_64-pc-windows-msvc.zip",
            "x86_64-unknown-linux-gnu.tar.gz",
        ] {
            let name = format!("voidview-{version}-{suffix}");
            let bytes = if name.ends_with(".zip") {
                windows_fixture(version, false)
            } else {
                name.as_bytes().to_vec()
            };
            fs::write(assets.join(&name), &bytes).unwrap();
            sums.push((name.clone(), sha256_hex(&bytes)));
            if suffix.ends_with("linux-gnu.tar.gz") {
                let manifest = json!({
                    "version": version, "filename": name,
                    "sha256": sha256_hex(&bytes), "size": bytes.len(),
                })
                .to_string();
                fs::write(assets.join("linux-update.json"), &manifest).unwrap();
                sums.push((
                    "linux-update.json".to_owned(),
                    sha256_hex(manifest.as_bytes()),
                ));
            }
        }
        for (alias, original) in [
            (
                format!("voidview-{version}-windows-x64-portable.zip"),
                format!("voidview-{version}-x86_64-pc-windows-msvc.zip"),
            ),
            (
                format!("voidview-{version}-linux-x64.tar.gz"),
                format!("voidview-{version}-x86_64-unknown-linux-gnu.tar.gz"),
            ),
        ] {
            let bytes = fs::read(assets.join(original)).unwrap();
            fs::write(assets.join(&alias), &bytes).unwrap();
            sums.push((alias, sha256_hex(&bytes)));
        }
        let setup = format!("voidview-{version}-windows-x64-setup.exe");
        fs::write(assets.join(&setup), b"setup").unwrap();
        sums.push((setup, sha256_hex(b"setup")));
        sums.sort();
        let sums: String = sums
            .iter()
            .map(|(name, hash)| format!("{hash}  {name}\n"))
            .collect();
        fs::write(assets.join("SHA256SUMS"), sums).unwrap();
        let bin = repo.temp.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let fake = bin.join("gh");
        fs::write(&fake, MOCK).unwrap();
        fs::set_permissions(fake, fs::Permissions::from_mode(0o755)).unwrap();
        let draft = Self {
            repo,
            bin,
            assets,
            commit,
            annotation,
            tag,
        };
        draft.write(&json!({
            "tag_ref": {"ref": format!("refs/tags/{}", draft.tag),
                        "object": {"type": "tag", "sha": draft.annotation}},
            "releases": [], "assets": []
        }));
        draft
    }

    fn write(&self, state: &Value) {
        fs::write(self.repo.temp.path().join("state.json"), state.to_string()).unwrap();
    }

    fn read(&self) -> Value {
        serde_json::from_slice(&fs::read(self.repo.temp.path().join("state.json")).unwrap())
            .unwrap()
    }

    fn prepare(&self, commit: &str) -> Output {
        let path = std::env::join_paths(
            std::iter::once(self.bin.clone())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        self.repo
            .command(env!("CARGO_BIN_EXE_xtask"), &self.repo.path)
            .args([
                "release",
                "draft",
                "--tag",
                &self.tag,
                "--commit",
                commit,
                "--annotation",
            ])
            .arg(&self.annotation)
            .arg("--assets")
            .arg(&self.assets)
            .env("PATH", path)
            .env("GITHUB_REPOSITORY", "fixture/voidview")
            .env("VOIDVIEW_RELEASE_DRAFT_PAUSE_UNIT_MS", "0")
            .env("MOCK_GH_DIR", self.repo.temp.path())
            .env("MOCK_GH_TEST", std::env::current_exe().unwrap())
            .output()
            .unwrap()
    }

    fn run(&self) -> Output {
        self.prepare(&self.commit)
    }
}

#[test]
fn interrupted_upload_resumes_and_completed_draft_is_reusable() {
    let draft = Draft::new();
    let mut state = draft.read();
    state["interrupt"] = json!(true);
    draft.write(&state);
    assert!(!draft.run().status.success());
    let partial = draft.read();
    assert_eq!(partial["assets"][0]["state"], "uploaded");
    assert_eq!(partial["assets"][1]["state"], "starter");
    ok(draft.run());
    let complete = draft.read();
    assert_eq!(complete["assets"].as_array().unwrap().len(), 8);
    ok(draft.run());
    assert_eq!(complete, draft.read());
}

#[test]
fn new_draft_identifies_platform_downloads() {
    let draft = Draft::new();
    ok(draft.run());
    let notes = draft.read()["releases"][0]["notes"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(notes.contains("https://github.com/fixture/voidview/releases/download/v0.1.0/voidview-0.1.0-windows-x64-setup.exe"));
    assert!(notes.contains("https://github.com/fixture/voidview/releases/download/v0.1.0/voidview-0.1.0-windows-x64-portable.zip"));
    assert!(notes.contains("https://github.com/fixture/voidview/releases/download/v0.1.0/voidview-0.1.0-linux-x64.tar.gz"));
    assert!(notes.contains("[Windows x64 Setup (recommended)]"));
    assert!(notes.contains("[Linux x64 (tar.gz)]"));
    assert!(notes.contains("Checksums and signatures"));
    let state = draft.read();
    let assets = state["assets"].as_array().unwrap();
    assert!(assets.iter().any(|asset| {
        asset["name"] == "voidview-0.1.0-x86_64-unknown-linux-gnu.tar.gz"
            && asset["label"] == "Linux x64 (in-app updates)"
    }));
    assert!(assets.iter().any(|asset| {
        asset["name"] == "voidview-0.1.0-x86_64-pc-windows-msvc.zip"
            && asset["label"] == "Windows x64 (in-app updates)"
    }));
    ok(draft.run());
    assert_eq!(draft.read()["releases"][0]["notes"], notes);
}

#[test]
fn draft_missing_from_the_first_lookups_after_creation_is_awaited() {
    let draft = Draft::new();
    let mut state = draft.read();
    // The default schedule allows five paused lookups before the sixth, final one.
    state["release_list_lag"] = json!(5);
    draft.write(&state);
    ok(draft.run());
    let complete = draft.read();
    assert_eq!(complete["release_list_lag"], 0);
    assert_eq!(complete["releases"].as_array().unwrap().len(), 1);
    let assets = complete["assets"].as_array().unwrap();
    assert_eq!(assets.len(), 8);
    assert!(assets.iter().all(|asset| asset["state"] == "uploaded"));
}

#[test]
fn draft_missing_after_the_lookup_budget_keeps_the_created_draft() {
    let draft = Draft::new();
    let mut state = draft.read();
    state["release_list_lag"] = json!(6);
    draft.write(&state);
    rejected(
        draft.run(),
        "expected exactly one release for tag after creation",
    );
    let created = draft.read();
    assert_eq!(created["release_list_lag"], 0);
    assert_eq!(created["releases"].as_array().unwrap().len(), 1);
    assert!(created["assets"].as_array().unwrap().is_empty());
}

#[test]
fn prerelease_flag_follows_semver_even_with_build_metadata() {
    for (version, prerelease) in [("0.2.0-rc.1+test", true), ("0.2.0+build-1", false)] {
        let draft = Draft::for_version(version);
        ok(draft.run());
        assert_eq!(draft.read()["releases"][0]["prerelease"], prerelease);
    }
}

#[test]
fn existing_different_assets_and_published_release_are_preserved() {
    let draft = Draft::new();
    ok(draft.run());
    let mut state = draft.read();
    state["assets"][0]["digest"] = json!("sha256:different");
    draft.write(&state);
    rejected(draft.run(), "differ from");
    assert_eq!(draft.read(), state);
    state["releases"][0]["draft"] = json!(false);
    draft.write(&state);
    rejected(draft.run(), "published release");
    assert_eq!(draft.read(), state);
}

#[test]
fn conflicting_remote_state_on_later_pages_is_preserved() {
    let draft = Draft::new();
    ok(draft.run());
    let complete = draft.read();

    let mut duplicates = complete.clone();
    let duplicate = duplicates["releases"][0].clone();
    duplicates["releases"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    draft.write(&duplicates);
    assert!(!draft.run().status.success());
    assert_eq!(draft.read(), duplicates);

    let mut conflict = complete.clone();
    conflict["assets"][0]["state"] = json!("starter");
    conflict["assets"][0]["size"] = json!(0);
    conflict["assets"][3]["digest"] = json!("sha256:different");
    draft.write(&conflict);
    assert!(!draft.run().status.success());
    assert_eq!(draft.read(), conflict);

    let mut unknown_size = complete;
    unknown_size["assets"][0]["state"] = json!("starter");
    unknown_size["assets"][0]
        .as_object_mut()
        .unwrap()
        .remove("size");
    draft.write(&unknown_size);
    assert!(!draft.run().status.success());
    assert_eq!(draft.read(), unknown_size);
}

fn windows_fixture(version: &str, managed: bool) -> Vec<u8> {
    use std::io::{Cursor, Write};
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let stem = format!("voidview-{version}-x86_64-pc-windows-msvc");
    zip.start_file(format!("{stem}/voidview.exe"), SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"desktop").unwrap();
    if managed {
        zip.start_file(
            format!("{stem}/.voidview-managed"),
            SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"io.github.xadips.voidview\n").unwrap();
        zip.start_file(
            format!("{stem}/.voidview-files.json"),
            SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(
            br#"{"format":1,"files":[".voidview-files.json",".voidview-managed","voidview.exe"]}"#,
        )
        .unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn managed_draft_requires_a_feed_matching_the_windows_archive() {
    let draft = Draft::new();
    let before = draft.read();
    let filename = format!("voidview-{VERSION}-x86_64-pc-windows-msvc.zip");
    let archive = windows_fixture(VERSION, true);
    fs::write(draft.assets.join(&filename), &archive).unwrap();
    fs::write(
        draft
            .assets
            .join(format!("voidview-{VERSION}-windows-x64-portable.zip")),
        &archive,
    )
    .unwrap();

    rejected(draft.run(), "expected a regular windows-update.json");
    assert_eq!(draft.read(), before);
    let valid = json!({
        "version": VERSION,
        "filename": filename,
        "sha256": sha256_hex(&archive),
        "size": archive.len(),
    });
    let write = |feed: &Value| {
        fs::write(draft.assets.join("windows-update.json"), feed.to_string()).unwrap();
        let mut files: Vec<_> = fs::read_dir(&draft.assets)
            .unwrap()
            .map(|file| file.unwrap().path())
            .collect();
        files.sort();
        let mut sums = String::new();
        for path in files {
            let name = path.file_name().unwrap().to_str().unwrap();
            if name != "SHA256SUMS" {
                sums.push_str(&format!(
                    "{}  {name}\n",
                    sha256_hex(&fs::read(path.parent().unwrap().join(name)).unwrap())
                ));
            }
        }
        fs::write(draft.assets.join("SHA256SUMS"), sums).unwrap();
    };
    for (field, wrong, message) in [
        ("version", json!("9.0.0"), "identity or size"),
        ("filename", json!("different.zip"), "identity or size"),
        ("size", json!(1), "identity or size"),
        ("sha256", json!("0".repeat(64)), "assembled SHA-256 digests"),
    ] {
        let mut feed = valid.clone();
        feed[field] = wrong;
        write(&feed);
        rejected(draft.run(), message);
        assert_eq!(draft.read(), before);
    }
    write(&valid);
    assert!(draft.run().status.success());
    assert_eq!(draft.read()["assets"].as_array().unwrap().len(), 9);
}

#[test]
fn draft_requires_a_linux_feed_matching_the_linux_archive() {
    let draft = Draft::new();
    let before = draft.read();
    let feed = draft.assets.join("linux-update.json");
    let valid = fs::read_to_string(&feed).unwrap();
    let sign = |text: &str| {
        fs::write(&feed, text).unwrap();
        let mut sums = String::new();
        let mut files: Vec<_> = fs::read_dir(&draft.assets)
            .unwrap()
            .map(|file| file.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        for name in files.iter().filter(|name| *name != "SHA256SUMS") {
            let bytes = fs::read(draft.assets.join(name)).unwrap();
            sums.push_str(&format!("{}  {name}\n", sha256_hex(&bytes)));
        }
        fs::write(draft.assets.join("SHA256SUMS"), sums).unwrap();
    };
    fs::remove_file(&feed).unwrap();
    rejected(draft.run(), "expected a regular linux-update.json");
    assert_eq!(draft.read(), before);
    for (field, wrong, message) in [
        ("version", json!("9.0.0"), "identity or size"),
        ("filename", json!("different.tar.gz"), "identity or size"),
        ("size", json!(1), "identity or size"),
        ("sha256", json!("0".repeat(64)), "assembled SHA-256 digests"),
    ] {
        let mut changed: Value = serde_json::from_str(&valid).unwrap();
        changed[field] = wrong;
        sign(&changed.to_string());
        rejected(draft.run(), message);
        assert_eq!(draft.read(), before);
    }
    sign(&valid);
    ok(draft.run());
}

#[test]
fn draft_rejects_an_alias_with_a_valid_checksum_but_different_content() {
    let draft = Draft::new();
    let before = draft.read();
    let name = format!("voidview-{VERSION}-windows-x64-portable.zip");
    let alias = draft.assets.join(&name);
    let old = sha256_hex(&fs::read(&alias).unwrap());
    fs::write(&alias, b"different archive").unwrap();
    let sums = draft.assets.join("SHA256SUMS");
    let content = fs::read_to_string(&sums).unwrap().replace(
        &format!("{old}  {name}"),
        &format!("{}  {name}", sha256_hex(b"different archive")),
    );
    fs::write(sums, content).unwrap();
    rejected(draft.run(), "does not match");
    assert_eq!(draft.read(), before);
}

#[test]
fn changed_tag_or_assets_stop_before_draft_creation() {
    let draft = Draft::new();
    let original = draft.read();
    rejected(draft.prepare(&"0".repeat(40)), "does not resolve");
    assert_eq!(draft.read(), original);
    let source = draft
        .assets
        .join(format!("voidview-{VERSION}-source.tar.gz"));
    fs::write(source, "changed after assembly").unwrap();
    rejected(draft.run(), "checksums differ");
    assert_eq!(draft.read(), original);
}

#[test]
fn lightweight_tag_is_refused_before_draft_creation() {
    let draft = Draft::new();
    let original = draft.read();
    draft.repo.git(["tag", "-d", TAG]);
    draft.repo.git(["tag", TAG]);
    rejected(draft.run(), "must be annotated");
    assert_eq!(draft.read(), original);
}

#[test]
fn replacing_the_preflight_annotation_at_the_same_commit_stops_the_draft() {
    let draft = Draft::new();
    let original = draft.read();
    draft
        .repo
        .git(["tag", "-f", "-a", TAG, "-m", "changed annotation"]);
    rejected(draft.run(), "differs from the preflight annotation");
    assert_eq!(draft.read(), original);
}

#[test]
fn matching_origin_cannot_authorize_a_draft_in_a_different_repository() {
    let draft = Draft::new();
    let mut recipient = draft.read();
    recipient["tag_ref"]["object"]["sha"] = json!("f".repeat(40));
    draft.write(&recipient);
    assert!(!draft.run().status.success());
    assert_eq!(draft.read(), recipient);
}

fn rejected(result: Output, expected: &str) {
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(error.contains(expected), "{error}");
}

// Invoked by the fake gh executable, with a private state directory for each fixture.
#[test]
fn fake_gh() {
    let Some(directory) = std::env::var_os("MOCK_GH_DIR").map(PathBuf::from) else {
        return;
    };
    let args = fs::read_to_string(directory.join("args")).unwrap();
    let args = args.trim_end_matches('\0').split('\0').collect::<Vec<_>>();
    let state_path = directory.join("state.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&state_path).unwrap()).unwrap();
    let _ = fs::remove_file(directory.join("interrupted"));
    let output = match args.as_slice() {
        ["api", reference] => {
            let tag_ref = &state["tag_ref"];
            let tag = tag_ref["ref"]
                .as_str()
                .unwrap()
                .strip_prefix("refs/")
                .unwrap();
            assert_eq!(*reference, format!("repos/fixture/voidview/git/ref/{tag}"));
            tag_ref.to_string()
        }
        ["api", "--method", "DELETE", reference] => {
            let id: u64 = reference.rsplit('/').next().unwrap().parse().unwrap();
            state["assets"]
                .as_array_mut()
                .unwrap()
                .retain(|asset| asset["id"] != id);
            String::new()
        }
        ["api", "--paginate", "--slurp", reference] => {
            let collection = if reference.contains("/assets?") {
                "assets"
            } else {
                "releases"
            };
            // After creation, the release list can hide the new draft for its first lookups.
            let lag = state["release_list_lag"].as_u64().unwrap_or(0);
            let hidden = collection == "releases"
                && lag > 0
                && !state["releases"].as_array().unwrap().is_empty();
            if hidden {
                state["release_list_lag"] = json!(lag - 1);
            }
            let entries = state[collection].as_array().unwrap();
            if hidden || entries.is_empty() {
                json!([[]]).to_string()
            } else {
                serde_json::to_string(&entries.chunks(1).collect::<Vec<_>>()).unwrap()
            }
        }
        ["release", "create", flags @ .., tag] => {
            assert!(flags.contains(&"--draft") && flags.contains(&"--verify-tag"));
            assert!(flags.contains(&"--generate-notes"));
            let notes_index = flags
                .iter()
                .position(|flag| *flag == "--notes-file")
                .unwrap();
            let notes = fs::read_to_string(flags[notes_index + 1]).unwrap();
            assert!(state["releases"].as_array().unwrap().is_empty());
            assert!(!flags.contains(&"--target"));
            state["releases"] = json!([{
                "id": 1, "tag_name": tag, "draft": true, "prerelease": flags.contains(&"--prerelease"),
                "target_commitish": "main", "html_url": "fixture draft", "notes": notes,
            }]);
            String::new()
        }
        ["release", "upload", "--repo", _, tag, files @ ..] => {
            assert_eq!(state["releases"][0]["tag_name"], *tag);
            upload(files, &mut state, &directory);
            String::new()
        }
        _ => panic!("unexpected gh arguments {args:?}"),
    };
    fs::write(directory.join("stdout"), output).unwrap();
    fs::write(state_path, state.to_string()).unwrap();
}

fn upload(files: &[&str], state: &mut Value, directory: &std::path::Path) {
    let interrupt = state["interrupt"] == true;
    let assets = state["assets"].as_array_mut().unwrap();
    for arg in files {
        let (file, label) = arg.split_once('#').unwrap_or((arg, ""));
        assert!(!assets.iter().any(|asset| asset["name"] == file));
        let id = assets
            .iter()
            .filter_map(|asset| asset["id"].as_u64())
            .max()
            .unwrap_or(0)
            + 1;
        if interrupt && !assets.is_empty() {
            assets.push(json!({"id": id, "name": file, "state": "starter", "size": 0}));
            state["interrupt"] = json!(false);
            fs::write(directory.join("interrupted"), []).unwrap();
            break;
        }
        let digest = sha256_hex(&fs::read(file).unwrap());
        assets.push(json!({"id": id, "name": file, "label": label, "state": "uploaded", "digest": format!("sha256:{digest}")}));
    }
}
