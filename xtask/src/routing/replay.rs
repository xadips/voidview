use std::collections::HashMap;
use std::error::Error;
use std::fs;
use std::io::Read;
use std::path::Path;

use serde::Deserialize;

use super::Mode;

#[derive(Deserialize)]
struct ReplayScope {
    mode: Mode,
    #[serde(default)]
    replay: Vec<String>,
    #[serde(default)]
    replay_only: bool,
}

#[derive(Deserialize)]
struct Profiles {
    profile: HashMap<String, Profile>,
}

#[derive(Deserialize)]
struct Profile {
    #[serde(rename = "default-filter")]
    default_filter: Option<String>,
}

impl Profiles {
    fn filter(&self, name: &str) -> Result<&str, String> {
        self.profile
            .get(name)
            .and_then(|profile| profile.default_filter.as_deref())
            .ok_or_else(|| format!("nextest profile {name} has no default filter"))
    }
}

pub(super) fn valid_binary(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-'))
}

pub(super) fn filter(root: &Path, input: impl Read) -> Result<String, Box<dyn Error>> {
    let scope: ReplayScope = serde_json::from_reader(input)?;
    if scope.mode != Mode::Packages || scope.replay.is_empty() {
        return Ok(String::new());
    }

    let config = fs::read_to_string(root.join(".config/nextest.toml"))?;
    let profiles: Profiles = toml::from_str(&config)?;
    let mut replay = Vec::new();
    let mut overlay = false;
    const OVERLAY: &str = "package(=backends) & test(/^overlay_host::riven_fixture::/)";
    for target in &scope.replay {
        match target.as_str() {
            "corpus-bench" => replay.push(format!(
                "(package(=corpus-bench) & ({}))",
                profiles.filter("corpus-affected")?
            )),
            "corpus-bench/full" => replay.push("package(=corpus-bench)".into()),
            "recognize" => replay.push("package(=recognize)".into()),
            "backends/overlay_host_riven_fixture" => overlay = true,
            _ => match target.strip_prefix("recognize/") {
                Some(binary) if valid_binary(binary) => {
                    replay.push(format!("(package(=recognize) & binary(={binary}))"));
                }
                Some(_) => return Err(format!("invalid replay binary: {target}").into()),
                None => return Err(format!("unknown replay target: {target}").into()),
            },
        }
    }
    if scope.replay_only && overlay && replay.is_empty() {
        return Ok(OVERLAY.into());
    }
    let mut selected = format!("({})", profiles.filter("hosted")?);
    if !replay.is_empty() {
        selected = format!("{selected} | ({})", replay.join(" | "));
    }
    selected = format!("({selected}) & ({})", profiles.filter("hosted-ocr")?);
    if overlay {
        selected = format!("({selected}) | ({OVERLAY})");
    }
    Ok(selected)
}
