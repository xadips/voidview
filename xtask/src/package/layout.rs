use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use recognize::models::PPOCR_V6_TINY;

use super::{Result, Target, licenses, set_mode};

pub(super) const WINDOWS_MARKER: &str = ".voidview-managed";
pub(super) const WINDOWS_MARKER_BYTES: &[u8] = b"io.github.xadips.voidview\n";
pub(super) const WINDOWS_INVENTORY: &str = ".voidview-files.json";
pub(super) const MAX_WINDOWS_INVENTORY_BYTES: usize = 64 * 1024;

pub(super) const MODEL_ROOT: &str = "share/voidview/models";
const NOTICES: [&str; 3] = ["LICENSE", "NOTICE", "THIRD_PARTY_NOTICES"];
const FONTS: [&str; 8] = [
    "LICENSE",
    "LiberationMono-Bold.ttf",
    "LiberationMono-Regular.ttf",
    "LiberationSans-Bold.ttf",
    "LiberationSans-Regular.ttf",
    "plex/license.txt",
    "plex/IBMPlexSans-Bold.ttf",
    "plex/IBMPlexSans-Regular.ttf",
];

#[derive(Debug)]
enum Source {
    Desktop,
    Model,
    Licenses,
    WindowsMarker,
    WindowsInventory,
    Repo(String),
}

#[derive(Debug)]
pub(super) struct Member {
    source: Source,
    pub(super) mode: u32,
}

fn repo(path: impl Into<String>) -> Member {
    Member {
        source: Source::Repo(path.into()),
        mode: 0o644,
    }
}

pub(super) fn model_path(name: &str) -> String {
    format!("{MODEL_ROOT}/{}/{name}", PPOCR_V6_TINY.dir_name)
}

pub(super) fn members(target: Target) -> BTreeMap<String, Member> {
    let desktop = match target {
        Target::Linux => "bin/voidview",
        Target::Windows => "voidview.exe",
    };
    let mut files = BTreeMap::from([(
        desktop.to_owned(),
        Member {
            source: Source::Desktop,
            mode: 0o755,
        },
    )]);
    for name in NOTICES {
        files.insert(name.to_owned(), repo(name));
    }
    files.insert(
        licenses::FILE.to_owned(),
        Member {
            source: Source::Licenses,
            mode: 0o644,
        },
    );
    for name in FONTS {
        files.insert(
            format!("share/voidview/fonts/{name}"),
            repo(format!("crates/ui/fonts/{name}")),
        );
    }
    for file in PPOCR_V6_TINY.files {
        files.insert(
            model_path(file.name),
            Member {
                source: Source::Model,
                mode: 0o644,
            },
        );
    }
    files.insert(
        model_path("LICENSE"),
        repo("packaging/licenses/PP-OCRv6-tiny-Apache-2.0.txt"),
    );
    if target == Target::Linux {
        files.extend([
            (
                "install-release.sh".to_owned(),
                Member {
                    mode: 0o755,
                    ..repo("packaging/linux/install-release.sh")
                },
            ),
            (
                "share/applications/io.github.xadips.voidview.desktop".to_owned(),
                repo("packaging/linux/io.github.xadips.voidview.desktop"),
            ),
            (
                "share/icons/hicolor/scalable/apps/io.github.xadips.voidview.svg".to_owned(),
                repo("crates/ui/assets/voidview-dock-icon.svg"),
            ),
        ]);
    } else {
        files.extend([
            (
                WINDOWS_MARKER.to_owned(),
                Member {
                    source: Source::WindowsMarker,
                    mode: 0o644,
                },
            ),
            (
                WINDOWS_INVENTORY.to_owned(),
                Member {
                    source: Source::WindowsInventory,
                    mode: 0o644,
                },
            ),
        ]);
    }
    files
}

pub(super) fn windows_inventory() -> Result<Vec<u8>> {
    #[derive(serde::Serialize)]
    struct Inventory {
        format: u8,
        files: Vec<String>,
    }
    let bytes = serde_json::to_vec(&Inventory {
        format: 1,
        files: members(Target::Windows).into_keys().collect(),
    })?;
    if bytes.len() > MAX_WINDOWS_INVENTORY_BYTES {
        return Err("Windows file inventory exceeds the size limit".into());
    }
    Ok(bytes)
}

pub(super) fn stage_assets(root: &Path, stage: &Path, target: Target, bundle: &Path) -> Result<()> {
    for (name, member) in members(target) {
        let destination = stage.join(name);
        match member.source {
            Source::Repo(source) => copy(&root.join(source), &destination, member.mode)?,
            Source::Licenses => licenses::adopt(bundle, &destination)?,
            Source::WindowsMarker => {
                fs::write(&destination, WINDOWS_MARKER_BYTES)?;
                set_mode(&destination, member.mode)?;
            }
            Source::WindowsInventory => {
                fs::write(&destination, windows_inventory()?)?;
                set_mode(&destination, member.mode)?;
            }
            Source::Desktop | Source::Model => {}
        }
    }
    Ok(())
}

pub(super) fn copy(from: &Path, to: &Path, mode: u32) -> Result<()> {
    fs::create_dir_all(
        to.parent()
            .ok_or("release file must have a parent directory")?,
    )?;
    fs::copy(from, to)
        .map_err(|err| format!("copy {} to {}: {err}", from.display(), to.display()))?;
    set_mode(to, mode)?;
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::tempdir;

    use crate::package::{command, run_command};

    #[test]
    fn arch_package_and_linux_archive_ship_the_same_shared_files() {
        let root = crate::workspace_root();
        let temp = tempdir().unwrap();
        let src = temp.path().join("sources");
        let checkout = src.join("voidview");
        let stage = temp.path().join("archive");
        let arch = temp.path().join("arch");
        for (path, member) in members(Target::Linux) {
            let source = match &member.source {
                Source::Desktop => checkout.join("target/release/voidview"),
                Source::Licenses => src.join(licenses::FILE),
                Source::Model => src
                    .join("models")
                    .join(path.strip_prefix("share/voidview/models/").unwrap()),
                Source::Repo(path) => checkout.join(path),
                Source::WindowsMarker | Source::WindowsInventory => {
                    unreachable!("Windows-only member")
                }
            };
            fs::create_dir_all(source.parent().unwrap()).unwrap();
            // Distinct fixture bytes catch swapped sources even when names and modes agree.
            let bytes = if matches!(member.source, Source::Licenses) {
                licenses::fixture()
            } else {
                path.as_bytes().to_vec()
            };
            fs::write(&source, bytes).unwrap();
            if !matches!(member.source, Source::Repo(_)) {
                copy(&source, &stage.join(path), member.mode).unwrap();
            }
        }
        stage_assets(&checkout, &stage, Target::Linux, &src.join(licenses::FILE)).unwrap();
        run_command(
            command(&root, "bash")
                .args(["-eu", "-c", "source packaging/arch/PKGBUILD; package"])
                .env("srcdir", &src)
                .env("pkgdir", &arch),
        )
        .unwrap();
        let mut expected = BTreeMap::new();
        for (path, member) in members(Target::Linux) {
            let arch_path = match path.as_str() {
                "install-release.sh" => continue,
                "share/voidview/fonts/LICENSE" => {
                    "usr/share/licenses/voidview-git/Liberation-Fonts-LICENSE".to_owned()
                }
                "share/voidview/fonts/plex/license.txt" => {
                    "usr/share/licenses/voidview-git/IBM-Plex-LICENSE".to_owned()
                }
                path if path.ends_with(".ttf") => continue, // The desktop embeds the fonts.
                path if NOTICES.contains(&path) || path == licenses::FILE => {
                    format!("usr/share/licenses/voidview-git/{path}")
                }
                path => format!("usr/{path}"),
            };
            expected.insert(
                arch.join(arch_path),
                (fs::read(stage.join(path)).unwrap(), member.mode),
            );
        }
        assert_eq!(installed_files(&arch), expected);
    }

    fn installed_files(dir: &Path) -> BTreeMap<std::path::PathBuf, (Vec<u8>, u32)> {
        let mut files = BTreeMap::new();
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let info = entry.metadata().unwrap();
            if info.is_dir() {
                files.extend(installed_files(&entry.path()));
            } else {
                assert!(entry.file_type().unwrap().is_file());
                files.insert(
                    entry.path(),
                    (
                        fs::read(entry.path()).unwrap(),
                        info.permissions().mode() & 0o7777,
                    ),
                );
            }
        }
        files
    }
}
