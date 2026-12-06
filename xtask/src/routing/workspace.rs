use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

#[derive(Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    workspace_members: HashSet<String>,
    packages: Vec<MetadataPackage>,
}

#[derive(Deserialize)]
struct MetadataPackage {
    id: String,
    name: String,
    version: String,
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Dependency {
    path: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
    name: String,
    src_path: PathBuf,
}

pub(super) struct Package {
    pub(super) dependents: BTreeSet<String>,
    pub(super) tests: HashMap<PathBuf, String>,
    pub(super) has_library: bool,
    pub(super) version: String,
}

pub(super) struct Workspace {
    owners: HashMap<PathBuf, String>,
    pub(super) packages: HashMap<String, Package>,
    pub(super) build_scripts: HashSet<PathBuf>,
}

impl Workspace {
    pub(super) fn load(root: &Path) -> Result<Self, String> {
        // Unfiltered manifest data preserves optional, platform, dev and build edges
        // without resolving or fetching third-party dependencies.
        let output = Command::new("cargo")
            .args(["metadata", "--locked", "--format-version", "1", "--no-deps"])
            .current_dir(root)
            .stderr(Stdio::null())
            .output()
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err("cargo could not establish the affected scope".into());
        }
        let metadata: Metadata = serde_json::from_slice(&output.stdout)
            .map_err(|error| format!("invalid cargo metadata: {error}"))?;
        Self::from_metadata(root, metadata)
    }

    fn from_metadata(root: &Path, metadata: Metadata) -> Result<Self, String> {
        let workspace = metadata.workspace_root;
        if workspace
            .canonicalize()
            .map_err(|error| error.to_string())?
            != root.canonicalize().map_err(|error| error.to_string())?
        {
            return Err("selector must run in the workspace root".into());
        }
        let members: Vec<_> = metadata
            .packages
            .into_iter()
            .filter(|package| metadata.workspace_members.contains(&package.id))
            .collect();
        let package_ids: HashSet<_> = members.iter().map(|package| &package.id).collect();
        if members.is_empty() || package_ids.len() != metadata.workspace_members.len() {
            return Err("incomplete workspace metadata".into());
        }
        let mut owners = HashMap::new();
        let mut packages = HashMap::new();
        let mut build_scripts = HashSet::new();
        for member in &members {
            for target in &member.targets {
                if target.kind.iter().any(|kind| kind == "custom-build") {
                    let path = target
                        .src_path
                        .strip_prefix(&workspace)
                        .map_err(|_| "workspace has an unsupported build script path")?;
                    build_scripts.insert(path.to_owned());
                }
            }
            let directory = member
                .manifest_path
                .parent()
                .and_then(|path| path.strip_prefix(&workspace).ok())
                .filter(|path| !path.as_os_str().is_empty())
                .ok_or("workspace has an unsupported package root")?;
            let package = Self::package(&workspace, member)?;
            if owners
                .insert(directory.to_owned(), member.name.clone())
                .is_some()
                || packages.insert(member.name.clone(), package).is_some()
            {
                return Err("workspace package roots or names are ambiguous".into());
            }
        }
        for member in members {
            for path in member.dependencies.into_iter().filter_map(|dep| dep.path) {
                let provider = path
                    .strip_prefix(&workspace)
                    .ok()
                    .and_then(|directory| owners.get(directory))
                    .ok_or("workspace has an untracked path dependency")?;
                packages
                    .get_mut(provider)
                    .ok_or("incomplete workspace metadata")?
                    .dependents
                    .insert(member.name.clone());
            }
        }
        Ok(Self {
            owners,
            packages,
            build_scripts,
        })
    }

    fn package(root: &Path, member: &MetadataPackage) -> Result<Package, String> {
        let mut tests = HashMap::new();
        let mut has_library = false;
        for target in &member.targets {
            if target.kind == ["test"] {
                let relative = target
                    .src_path
                    .strip_prefix(root)
                    .map_err(|_| "workspace has an unsupported test target path")?;
                tests.insert(relative.to_owned(), target.name.clone());
            }
            has_library |= target.kind.iter().any(|kind| {
                !matches!(
                    kind.as_str(),
                    "bin" | "test" | "example" | "bench" | "custom-build"
                )
            });
        }
        Ok(Package {
            dependents: BTreeSet::new(),
            tests,
            has_library,
            version: member.version.clone(),
        })
    }

    pub(super) fn owner<'a>(&'a self, path: &'a Path) -> Option<(&'a Path, &'a str)> {
        path.ancestors()
            .skip(1)
            .find_map(|dir| self.owners.get(dir).map(|name| (dir, name.as_str())))
    }
}
