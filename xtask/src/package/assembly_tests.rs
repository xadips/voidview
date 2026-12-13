use super::*;
use crate::package::{layout, licenses};
use flate2::read::GzDecoder;
use std::collections::BTreeMap;
use std::io::Read;
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

struct Fixture {
    temp: TempDir,
    repo: PathBuf,
    args: AssembleArgs,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["config", "user.name", "Test"]);
        git(&repo, &["config", "user.email", "test@example.invalid"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        git(&repo, &["config", "tag.gpgsign", "false"]);
        fs::write(
            repo.join("Cargo.toml"),
            "[workspace.package]\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(repo.join("tracked"), "source at tag\n").unwrap();
        // Tagged assembly requires the update trust root.
        fs::create_dir_all(repo.join("packaging/keys")).unwrap();
        fs::write(
            repo.join("packaging/keys/update-signing.pub"),
            "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3\n",
        )
        .unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "fixture"]);
        let commit = git(&repo, &["rev-parse", "HEAD"]);
        git(&repo, &["tag", "-am", "fixture release", "v0.1.0"]);
        let output_dir = temp.path().join("out");
        let linux = write_bundle(temp.path(), Target::Linux, "0.1.0");
        let windows = write_bundle(temp.path(), Target::Windows, "0.1.0");
        let windows_setup = temp.path().join(checksum::installer_name("0.1.0"));
        fs::write(&windows_setup, b"setup fixture").unwrap();
        let args = AssembleArgs {
            tag: Some("v0.1.0".into()),
            commit,
            linux,
            windows,
            windows_setup,
            output_dir,
        };
        Self { temp, repo, args }
    }

    fn assemble(&self) -> Result<()> {
        assemble(&self.repo, &self.args)
    }
}

fn git(repo: &Path, args: &[&str]) -> String {
    capture(command(repo, "git").args(args))
        .unwrap()
        .trim()
        .to_owned()
}

fn bundle_stage(parent: &Path, target: Target) -> PathBuf {
    parent.join(target.triple())
}

fn write_bundle(parent: &Path, target: Target, identity: &str) -> PathBuf {
    let stage = bundle_stage(parent, target);
    let inventory = layout::windows_inventory().unwrap();
    for name in layout::members(target).keys() {
        let path = stage.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let bytes = match name.as_str() {
            layout::WINDOWS_MARKER => layout::WINDOWS_MARKER_BYTES,
            layout::WINDOWS_INVENTORY => inventory.as_slice(),
            _ => b"fixture",
        };
        fs::write(path, bytes).unwrap();
    }
    let stem = archive::stem(identity, target);
    let path = parent.join(format!("{stem}{}", target.suffix()));
    archive::write(&path, &stage, &stem, target).unwrap();
    path
}

#[test]
fn desktop_paths_and_modes_match_each_platform() {
    let fixture = Fixture::new();
    let mut zip = ZipArchive::new(File::open(fixture.args.windows).unwrap()).unwrap();
    let windows = archive::stem("0.1.0", Target::Windows);
    let executable = zip.by_name(&format!("{windows}/voidview.exe")).unwrap();
    assert_eq!(executable.unix_mode(), Some(0o100755));
    drop(executable);
    assert!(zip.by_name(&format!("{windows}/bin/voidview.exe")).is_err());
    let mut inventory = zip
        .by_name(&format!("{windows}/{}", layout::WINDOWS_INVENTORY))
        .unwrap();
    assert_eq!(inventory.system(), zip::System::Unix);
    assert_eq!(inventory.unix_mode(), Some(0o100644));
    let manifest: serde_json::Value = serde_json::from_reader(&mut inventory).unwrap();
    assert_eq!(
        manifest,
        serde_json::json!({"format": 1, "files": layout::members(Target::Windows).into_keys().collect::<Vec<_>>()})
    );
    assert!(!layout::members(Target::Linux).contains_key(layout::WINDOWS_INVENTORY));

    let linux = archive::stem("0.1.0", Target::Linux);
    let mut input = tar::Archive::new(GzDecoder::new(File::open(fixture.args.linux).unwrap()));
    let mut entries = input.entries().unwrap();
    let desktop = entries
        .find_map(|entry| {
            let entry = entry.unwrap();
            (entry.path_bytes().as_ref() == format!("{linux}/bin/voidview").as_bytes())
                .then_some(entry)
        })
        .unwrap();
    assert!(desktop.header().entry_type().is_file());
    assert_eq!(desktop.header().mode().unwrap(), 0o755);
}

#[test]
fn every_layout_ships_the_dependency_licences() {
    let fixture = Fixture::new();
    for target in [Target::Linux, Target::Windows] {
        assert_eq!(
            layout::members(target)[licenses::FILE].mode,
            0o644,
            "{target:?}"
        );
    }
    let name = format!(
        "{}/{}",
        archive::stem("0.1.0", Target::Windows),
        licenses::FILE
    );
    ZipArchive::new(File::open(&fixture.args.windows).unwrap())
        .unwrap()
        .by_name(&name)
        .unwrap();
    let name = format!(
        "{}/{}",
        archive::stem("0.1.0", Target::Linux),
        licenses::FILE
    );
    let mut input = tar::Archive::new(GzDecoder::new(File::open(&fixture.args.linux).unwrap()));
    assert!(
        input
            .entries()
            .unwrap()
            .any(|entry| entry.unwrap().path_bytes().as_ref() == name.as_bytes())
    );
}

#[test]
fn assembly_rejects_missing_empty_or_wrongly_named_installer() {
    for kind in ["missing", "empty", "wrong name"] {
        let mut fixture = Fixture::new();
        match kind {
            "missing" => fs::remove_file(&fixture.args.windows_setup).unwrap(),
            "empty" => fs::write(&fixture.args.windows_setup, b"").unwrap(),
            _ => {
                fixture.args.windows_setup = fixture.temp.path().join("wrong.exe");
                fs::write(&fixture.args.windows_setup, b"setup").unwrap();
            }
        }
        assert!(fixture.assemble().is_err(), "{kind}");
        assert!(!fixture.args.output_dir.exists(), "{kind}");
    }
}

#[test]
fn source_comes_from_the_tagged_commit_with_reproducible_assets_and_sums() {
    let mut fixture = Fixture::new();
    fs::write(fixture.repo.join("tracked"), b"dirty change\n").unwrap();
    fixture.assemble().unwrap();
    let out = &fixture.args.output_dir;
    let names = [
        fixture.args.windows.file_name().unwrap().to_str().unwrap(),
        "voidview-0.1.0-source.tar.gz",
        fixture.args.linux.file_name().unwrap().to_str().unwrap(),
        windows_update::FEED,
        linux_update::FEED,
        "voidview-0.1.0-windows-x64-setup.exe",
        "voidview-0.1.0-windows-x64-portable.zip",
        "voidview-0.1.0-linux-x64.tar.gz",
    ];
    let first = directory_contents(out);
    let mut sorted = names;
    sorted.sort_unstable();
    let mut listed = vec!["SHA256SUMS"];
    listed.extend(sorted);
    listed.sort_unstable();
    assert_eq!(first.keys().map(String::as_str).collect::<Vec<_>>(), listed);
    let expected_sums = sorted
        .iter()
        .map(|name| format!("{}  {name}\n", recognize::models::sha256_hex(&first[*name])))
        .collect::<String>();
    assert_eq!(first["SHA256SUMS"], expected_sums.as_bytes());
    assert_eq!(first[names[0]], fs::read(&fixture.args.windows).unwrap());
    assert_eq!(first[names[2]], fs::read(&fixture.args.linux).unwrap());
    assert_eq!(first[names[6]], first[names[0]]);
    assert_eq!(first[names[7]], first[names[2]]);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&first[windows_update::FEED]).unwrap(),
        serde_json::json!({
            "version": "0.1.0",
            "filename": names[0],
            "sha256": recognize::models::sha256_hex(&first[names[0]]),
            "size": first[names[0]].len(),
        })
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&first[linux_update::FEED]).unwrap(),
        serde_json::json!({
            "version": "0.1.0",
            "filename": names[2],
            "sha256": recognize::models::sha256_hex(&first[names[2]]),
            "size": first[names[2]].len(),
        })
    );

    let mut source = tar::Archive::new(GzDecoder::new(&first[names[1]][..]));
    let mut tracked = source
        .entries()
        .unwrap()
        .find_map(|file| {
            let file = file.unwrap();
            (file.path_bytes().as_ref() == b"voidview-0.1.0/tracked").then_some(file)
        })
        .unwrap();
    let mut contents = String::new();
    tracked.read_to_string(&mut contents).unwrap();
    assert_eq!(contents, "source at tag\n");
    fixture.args.output_dir = fixture.temp.path().join("out2");
    fs::create_dir(&fixture.args.output_dir).unwrap();
    fixture.assemble().unwrap();
    assert_eq!(first, directory_contents(&fixture.args.output_dir));
}

#[test]
fn wrong_tag_commit_archive_names_and_nonempty_output_are_refused() {
    let mut fixture = Fixture::new();
    fixture.args.tag = Some("v0.2.0".into());
    assert!(fixture.assemble().is_err());
    fixture.args.tag = Some("v0.1.0".into());
    let commit = std::mem::replace(&mut fixture.args.commit, "abc".into());
    assert!(fixture.assemble().is_err());
    fixture.args.commit = commit;
    let linux = std::mem::replace(&mut fixture.args.linux, fixture.args.windows.clone());
    assert!(fixture.assemble().is_err());
    fixture.args.linux = linux;
    assert!(!fixture.args.output_dir.exists());
    fs::create_dir(&fixture.args.output_dir).unwrap();
    fs::write(fixture.args.output_dir.join("unexpected"), "keep me").unwrap();
    assert!(fixture.assemble().is_err());
    assert_eq!(
        directory_contents(&fixture.args.output_dir),
        BTreeMap::from([("unexpected".into(), b"keep me".to_vec())])
    );
}

#[test]
fn rehearsal_requires_matching_clean_development_archives() {
    let mut fixture = Fixture::new();
    let identity = format!("0.1.0-dev+g{}.release", &fixture.args.commit[..9]);
    fixture.args.linux = write_bundle(fixture.temp.path(), Target::Linux, &identity);
    fixture.args.windows = write_bundle(fixture.temp.path(), Target::Windows, &identity);
    fixture.args.windows_setup = fixture
        .temp
        .path()
        .join(checksum::installer_name(&identity));
    fs::write(&fixture.args.windows_setup, b"setup fixture").unwrap();
    fixture.args.tag = None;
    fixture.assemble().unwrap();
    assert!(!fixture.args.output_dir.join(windows_update::FEED).exists());
    assert!(!fixture.args.output_dir.join(linux_update::FEED).exists());
    assert!(
        fixture
            .args
            .output_dir
            .join(format!("voidview-{identity}-source.tar.gz"))
            .is_file()
    );
    fixture.args.output_dir = fixture.temp.path().join("out2");
    let bad_revision = if fixture.args.commit.starts_with('0') {
        "1111111"
    } else {
        "0000000"
    };
    let wrong = format!("0.1.0-dev+g{bad_revision}.release");
    let linux = std::mem::replace(
        &mut fixture.args.linux,
        write_bundle(fixture.temp.path(), Target::Linux, &wrong),
    );
    assert!(
        fixture
            .assemble()
            .unwrap_err()
            .to_string()
            .contains("does not match the requested commit")
    );
    fixture.args.linux = linux;
    fs::write(fixture.repo.join("tracked"), b"dirty\n").unwrap();
    assert!(
        fixture
            .assemble()
            .unwrap_err()
            .to_string()
            .contains("clean checkout")
    );
}

#[test]
fn duplicate_extra_and_outside_zip_members_are_refused() {
    let fixture = Fixture::new();
    let windows = archive::stem("0.1.0", Target::Windows);
    for variant in [
        "extra",
        "duplicate",
        "outside",
        "missing-marker",
        "bad-marker",
        "missing-inventory",
        "bad-inventory",
        "oversized-inventory",
        "missing-licenses",
    ] {
        let _ = fs::remove_file(&fixture.args.windows);
        let mut zip = ZipWriter::new(File::create_new(&fixture.args.windows).unwrap());
        let inventory = layout::windows_inventory().unwrap();
        let oversized = vec![b' '; layout::MAX_WINDOWS_INVENTORY_BYTES + 1];
        for (name, member) in layout::members(Target::Windows) {
            let bytes = match (variant, name.as_str()) {
                ("missing-marker", layout::WINDOWS_MARKER)
                | ("missing-inventory", layout::WINDOWS_INVENTORY)
                | ("missing-licenses", licenses::FILE) => continue,
                ("bad-inventory", layout::WINDOWS_INVENTORY) => {
                    br#"{"format":1,"files":["voidview.exe"]}"#
                }
                ("oversized-inventory", layout::WINDOWS_INVENTORY) => oversized.as_slice(),
                (_, layout::WINDOWS_INVENTORY) => inventory.as_slice(),
                ("bad-marker", layout::WINDOWS_MARKER) => b"invalid",
                (_, layout::WINDOWS_MARKER) => layout::WINDOWS_MARKER_BYTES,
                _ => b"fixture",
            };
            let name = match (variant, name.as_str()) {
                ("duplicate", "LICENSE") => format!("{windows}/AOTICE"),
                ("outside", "LICENSE") => format!("{windows}/../../escaped"),
                _ => format!("{windows}/{name}"),
            };
            zip.start_file(
                name,
                SimpleFileOptions::default()
                    .system(zip::System::Unix)
                    .unix_permissions(member.mode),
            )
            .unwrap();
            zip.write_all(bytes).unwrap();
        }
        if variant == "extra" {
            zip.start_file("extra", SimpleFileOptions::default())
                .unwrap();
        }
        drop(zip.finish().unwrap());
        if variant == "duplicate" {
            // ZipWriter refuses duplicates, so rename one stored entry in both ZIP headers.
            let mut bytes = fs::read(&fixture.args.windows).unwrap();
            while let Some(index) = memchr::memmem::find(&bytes, b"AOTICE") {
                bytes[index] = b'N';
            }
            fs::write(&fixture.args.windows, bytes).unwrap();
        }
        let error = fixture.assemble().expect_err(variant).to_string();
        if variant == "oversized-inventory" {
            assert!(
                error.contains("inventory exceeds the size limit"),
                "{error}"
            );
        } else if variant == "bad-inventory" {
            assert!(error.contains("invalid Windows file inventory"), "{error}");
        }
        assert!(!fixture.args.output_dir.exists());
        assert!(!fixture.temp.path().join("escaped").exists());
    }
}

fn directory_contents(path: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(path)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.file_name().into_string().unwrap(),
                fs::read(entry.path()).unwrap(),
            )
        })
        .collect()
}
