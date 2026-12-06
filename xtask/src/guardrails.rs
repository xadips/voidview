use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

use serde::Deserialize;

const ACQUISITION_CONSUMERS: &[&str] = &["backends", "cli", "runtime", "ui"];
const PROVIDER_INSTALL: &str = "install_default";

const EXISTING_PROVIDER_INSTALLS: &[&str] = &["crates/net/src/lib.rs"];

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    kind: Option<String>,
    features: Vec<String>,
}

pub(super) fn dependencies(root: &Path, log: &mut File) -> io::Result<bool> {
    let output = Command::new("cargo")
        .args(["metadata", "--locked", "--format-version", "1", "--no-deps"])
        .current_dir(root)
        .output()?;
    log.write_all(&output.stderr)?;
    if !output.status.success() {
        return Ok(false);
    }
    let metadata: Metadata = serde_json::from_slice(&output.stdout).map_err(io::Error::other)?;
    let mut passed = true;
    for package in &metadata.packages {
        for dependency in &package.dependencies {
            if let Some(reason) = forbidden_edge(package, dependency) {
                writeln!(log, "{} -> {}: {reason}", package.name, dependency.name)?;
                passed = false;
            }
        }
    }
    Ok(passed)
}

fn forbidden_edge(package: &Package, dependency: &Dependency) -> Option<&'static str> {
    let dependency_name = dependency.name.as_str();
    match (package.name.as_str(), dependency_name) {
        ("runtime-api", _) => return Some("runtime-api uses only the standard library"),
        ("monitor", "runtime" | "backends") => {
            return Some("monitor consumes the contracts in runtime-api");
        }
        (
            "runtime",
            "atomicwrites" | "backends" | "lzma-rs" | "monitor" | "net" | "nix" | "reqwest",
        ) => return Some("live adapters belong outside runtime"),
        (
            "runtime",
            "warframe-acquisition" | "warframe-market" | "warframe-status" | "warframe-worldstate",
        ) if dependency
            .features
            .iter()
            .any(|feature| matches!(feature.as_str(), "live" | "test-fixtures")) =>
        {
            return Some("runtime consumes providers without live I/O features");
        }
        _ => {}
    }
    match dependency_name {
        "warframe-acquisition" if !ACQUISITION_CONSUMERS.contains(&package.name.as_str()) => {
            Some("new consumers of warframe-acquisition require an architecture decision")
        }
        "recognize" if matches!(package.name.as_str(), "overlay" | "placement") => {
            Some("overlay and placement use hud-geometry directly")
        }
        "corpus"
            if !matches!(package.name.as_str(), "cli" | "corpus-bench")
                && dependency.kind.as_deref() != Some("dev") =>
        {
            Some("only cli and corpus-bench may depend on corpus outside dev-dependencies")
        }
        _ => None,
    }
}

pub(super) fn http_builders(root: &Path, log: &mut File) -> io::Result<bool> {
    let pattern = format!(
        r"\b(Client(Builder)?[[:space:]]*::[[:space:]]*default\b|{PROVIDER_INSTALL}[[:space:]]*\()"
    );
    let output = Command::new("git")
        .args(["grep", "-n", "-o", "-E", &pattern, "--", "*.rs"])
        .current_dir(root)
        .output()?;
    log.write_all(&output.stderr)?;
    if !matches!(output.status.code(), Some(0 | 1)) {
        return Ok(false);
    }
    let mut used_provider_sites = BTreeSet::new();
    let mut passed = true;
    let matches = String::from_utf8_lossy(&output.stdout);
    for line in matches.lines() {
        let file = line.split(':').next().unwrap_or_default();
        if line
            .rsplit_once(':')
            .and_then(|(_, call)| call.strip_suffix('('))
            .is_some_and(|call| call.trim_end() == PROVIDER_INSTALL)
            && EXISTING_PROVIDER_INSTALLS.contains(&file)
            && used_provider_sites.insert(file)
        {
            continue;
        }
        writeln!(log, "{line}")?;
        passed = false;
    }
    Ok(passed)
}
