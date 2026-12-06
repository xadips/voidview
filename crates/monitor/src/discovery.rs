//! Find EE.log under known launcher prefixes in the supplied home directory and environment.
//! The newest candidate wins when a player has logs from multiple installations.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Warframe's Steam app id; it names the Proton prefix directory.
pub const STEAM_APP_ID: &str = "230410";

/// The environment variables discovery reads. A plain map so a test supplies exactly the ones it
/// means.
#[derive(Clone, Debug, Default)]
pub struct Env(BTreeMap<String, String>);

impl Env {
    pub fn new() -> Self {
        Self::default()
    }

    /// The process environment, for the entries discovery reads.
    pub fn from_process() -> Self {
        let mut env = Self::new();
        for key in [
            ENV_EE_LOG,
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "WINEPREFIX",
            "LOCALAPPDATA",
            "PROTON_LOG_DIR",
        ] {
            if let Ok(value) = std::env::var(key) {
                env.0.insert(key.to_owned(), value);
            }
        }
        env
    }

    #[must_use]
    pub fn with(mut self, key: &str, value: impl Into<String>) -> Self {
        self.0.insert(key.to_owned(), value.into());
        self
    }

    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.0
            .get(key)
            .map(String::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    }
}

/// Names a log to follow instead of looking for one; for custom installs and tests.
pub const ENV_EE_LOG: &str = "VOIDVIEW_EE_LOG";

/// Where a candidate log came from.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Source {
    /// `VOIDVIEW_EE_LOG`.
    Override,
    /// Steam's prefix for Warframe itself (`compatdata/230410`), native, Flatpak or Snap.
    Steam,
    /// Steam's prefix for another app id, such as Warframe added as a non-Steam game.
    SteamShortcut,
    Heroic,
    Lutris,
    Bottles,
    Wine,
    /// `%LOCALAPPDATA%\Warframe`.
    Windows,
}

/// An `EE.log` that exists.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Candidate {
    pub path: PathBuf,
    pub source: Source,
    pub modified: SystemTime,
}

/// The newest `EE.log` that exists, or `None`. An override wins when it names a file.
pub fn resolve(home: &Path, env: &Env) -> Option<Candidate> {
    candidates(home, env).into_iter().next()
}

/// Every `EE.log` found, newest first; ties break by path, so the answer does not flap between
/// polls.
pub fn candidates(home: &Path, env: &Env) -> Vec<Candidate> {
    if let Some(path) = env.get(ENV_EE_LOG) {
        let path = PathBuf::from(path);
        return match file_modified(&path) {
            Some(modified) => vec![Candidate {
                path,
                source: Source::Override,
                modified,
            }],
            None => Vec::new(),
        };
    }
    let mut found: Vec<(PathBuf, Source)> = Vec::new();
    if let Some(local_appdata) = env.get("LOCALAPPDATA") {
        found.extend(windows_log(Path::new(local_appdata)).map(|path| (path, Source::Windows)));
    }
    // Without a known home there is nothing to look under: a relative path would mean wherever
    // Voidview happens to run.
    if home.is_absolute() {
        found.extend(steam_logs(home, env));
        found.extend(launcher_logs(home, env));
    }
    let mut seen = BTreeSet::new();
    let mut found: Vec<Candidate> = found
        .into_iter()
        .filter_map(|(path, source)| {
            let modified = file_modified(&path)?;
            let identity = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            seen.insert(identity).then_some(Candidate {
                path,
                source,
                modified,
            })
        })
        .collect();
    found.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.path.cmp(&b.path))
    });
    found
}

/// The log under a given `%LOCALAPPDATA%`, if the game has written one.
///
/// `is_file` and not `exists`: an uninstall can leave the folder behind, and taking a directory
/// for the log turns every later read into a permission error instead of "the game has not run".
pub fn windows_log(local_appdata: &Path) -> Option<PathBuf> {
    let path = local_appdata.join("Warframe").join("EE.log");
    path.is_file().then_some(path)
}

fn file_modified(path: &Path) -> Option<SystemTime> {
    let metadata = fs::metadata(path).ok()?;
    metadata
        .is_file()
        .then(|| metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH))
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    paths
}

/// Configuration files are small; anything bigger is not one.
const CONFIG_LIMIT: u64 = 1024 * 1024;

fn read_text(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut text = String::new();
    file.take(CONFIG_LIMIT).read_to_string(&mut text).ok()?;
    Some(text)
}

fn flatpak(home: &Path, app: &str) -> PathBuf {
    home.join(".var").join("app").join(app)
}

/// `$XDG_DATA_HOME` if set and absolute, else `~/.local/share`.
fn data_home(home: &Path, env: &Env) -> PathBuf {
    env.get("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local").join("share"))
}

fn config_home(home: &Path, env: &Env) -> PathBuf {
    env.get("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
}

/// Where Steam keeps its data: native, Flatpak and Snap.
fn steam_roots(home: &Path, env: &Env) -> Vec<PathBuf> {
    vec![
        data_home(home, env).join("Steam"),
        home.join(".steam").join("steam"),
        home.join(".steam").join("root"),
        flatpak(home, "com.valvesoftware.Steam")
            .join(".local")
            .join("share")
            .join("Steam"),
        home.join("snap")
            .join("steam")
            .join("common")
            .join(".local")
            .join("share")
            .join("Steam"),
    ]
}

/// Every `"path"` value in a `libraryfolders.vdf`, without a VDF parser.
pub fn parse_steam_library_paths(vdf: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in vdf.lines() {
        let mut quoted = line.split('"').skip(1).step_by(2);
        if quoted.next() == Some("path")
            && let Some(value) = quoted.next()
        {
            paths.push(value.replace("\\\\", "\\"));
        }
    }
    paths
}

fn steam_logs(home: &Path, env: &Env) -> Vec<(PathBuf, Source)> {
    let mut libraries = Vec::new();
    for root in steam_roots(home, env) {
        if !root.is_dir() {
            continue;
        }
        if let Some(vdf) = read_text(&root.join("steamapps").join("libraryfolders.vdf")) {
            for library in parse_steam_library_paths(&vdf) {
                let library = PathBuf::from(library);
                if library.is_absolute() && !libraries.contains(&library) {
                    libraries.push(library);
                }
            }
        }
        if !libraries.contains(&root) {
            libraries.push(root);
        }
    }
    let mut found = Vec::new();
    for library in libraries {
        // Every id, since Warframe added as a non-Steam game gets a random one.
        for prefix in subdirs(&library.join("steamapps").join("compatdata")) {
            let source = if prefix.file_name().is_some_and(|name| name == STEAM_APP_ID) {
                Source::Steam
            } else {
                Source::SteamShortcut
            };
            found.extend(logs_in_prefix(&prefix).into_iter().map(|log| (log, source)));
        }
    }
    found
}

/// The `winePrefix` of every game in one Heroic `GamesConfig` file.
fn parse_heroic_prefixes(json: &str) -> Vec<String> {
    let Ok(serde_json::Value::Object(games)) = serde_json::from_str(json) else {
        return Vec::new();
    };
    games
        .values()
        .filter_map(|game| game.get("winePrefix")?.as_str())
        .filter(|prefix| !prefix.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The `prefix:` entry of a Lutris game configuration.
fn parse_lutris_prefix(yaml: &str) -> Option<String> {
    let line = yaml
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("prefix:"))?;
    let value = line.trim();
    let value = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .or_else(|| {
            value
                .strip_prefix('\'')
                .and_then(|rest| rest.strip_suffix('\''))
        })
        .unwrap_or(value);
    (!value.is_empty()).then(|| value.to_owned())
}

/// Wine prefixes of Heroic (Warframe is also on Epic), Lutris, Bottles and plain Wine, with the
/// launcher each belongs to.
fn launcher_prefixes(home: &Path, env: &Env) -> Vec<(PathBuf, Source)> {
    let mut prefixes: Vec<(String, Source)> = Vec::new();
    let heroic_configs = [
        config_home(home, env).join("heroic").join("GamesConfig"),
        flatpak(home, "com.heroicgameslauncher.hgl")
            .join("config")
            .join("heroic")
            .join("GamesConfig"),
    ];
    for dir in heroic_configs {
        for file in subdirs(&dir) {
            if file
                .extension()
                .is_some_and(|extension| extension == "json")
                && let Some(text) = read_text(&file)
            {
                prefixes.extend(
                    parse_heroic_prefixes(&text)
                        .into_iter()
                        .map(|prefix| (prefix, Source::Heroic)),
                );
            }
        }
    }
    for prefix in subdirs(
        &home
            .join("Games")
            .join("Heroic")
            .join("Prefixes")
            .join("default"),
    ) {
        prefixes.push((prefix.to_string_lossy().into_owned(), Source::Heroic));
    }
    let lutris_dirs = [
        config_home(home, env).join("lutris").join("games"),
        data_home(home, env).join("lutris").join("games"),
        flatpak(home, "net.lutris.Lutris")
            .join("config")
            .join("lutris")
            .join("games"),
        flatpak(home, "net.lutris.Lutris")
            .join("data")
            .join("lutris")
            .join("games"),
    ];
    for dir in lutris_dirs {
        for file in subdirs(&dir) {
            let is_yaml = file
                .extension()
                .is_some_and(|extension| extension == "yml" || extension == "yaml");
            if is_yaml
                && let Some(prefix) = read_text(&file).as_deref().and_then(parse_lutris_prefix)
            {
                prefixes.push((prefix, Source::Lutris));
            }
        }
    }
    let bottles = [
        data_home(home, env).join("bottles").join("bottles"),
        flatpak(home, "com.usebottles.bottles")
            .join("data")
            .join("bottles")
            .join("bottles"),
    ];
    for dir in bottles {
        for bottle in subdirs(&dir) {
            prefixes.push((bottle.to_string_lossy().into_owned(), Source::Bottles));
        }
    }
    if let Some(prefix) = env.get("WINEPREFIX") {
        prefixes.push((prefix.to_owned(), Source::Wine));
    }
    prefixes.push((
        home.join(".wine").to_string_lossy().into_owned(),
        Source::Wine,
    ));

    // A relative prefix would resolve against wherever Voidview was started.
    prefixes
        .into_iter()
        .map(|(prefix, source)| {
            let expanded = if prefix == "~" {
                home.to_path_buf()
            } else if let Some(rest) = prefix.strip_prefix("~/") {
                home.join(rest)
            } else {
                PathBuf::from(prefix)
            };
            (expanded, source)
        })
        .filter(|(prefix, _)| prefix.is_absolute())
        .collect()
}

fn launcher_logs(home: &Path, env: &Env) -> Vec<(PathBuf, Source)> {
    launcher_prefixes(home, env)
        .into_iter()
        .flat_map(|(prefix, source)| {
            logs_in_prefix(&prefix)
                .into_iter()
                .map(move |log| (log, source))
        })
        .collect()
}

/// `EE.log` under any Windows user of a prefix; a Proton-run prefix nests it in `pfx`.
pub fn logs_in_prefix(prefix: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for root in [prefix.to_path_buf(), prefix.join("pfx")] {
        for user in subdirs(&root.join("drive_c").join("users")) {
            for relative in [
                "AppData/Local/Warframe/EE.log",
                "Local Settings/Application Data/Warframe/EE.log",
            ] {
                let path = user.join(relative);
                if path.is_file() {
                    found.push(path);
                }
            }
        }
    }
    found
}

/// Distinguish an appended log from a replacement at the same path. Uses creation time rounded to
/// seconds (Wine jitters within a second) and, on Unix, the inode. The caller's length check also
/// catches a replacement whose timestamp shares a second with the previous file.
pub fn log_identity(path: &Path, metadata: &fs::Metadata) -> String {
    let created = metadata
        .created()
        .ok()
        .and_then(|created| created.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|since| since.as_secs());
    let mut identity = path.display().to_string();
    if let Some(created) = created {
        identity.push_str(&format!(":{created}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        identity.push_str(&format!(":{}", metadata.ino()));
    }
    identity
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_paths_come_out_of_the_vdf() {
        let vdf = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"/home/u/.local/share/Steam"
		"label"		""
	}
	"1"
	{
		"path"		"/mnt/games/SteamLibrary"
	}
}"#;
        assert_eq!(
            parse_steam_library_paths(vdf),
            ["/home/u/.local/share/Steam", "/mnt/games/SteamLibrary"]
        );
    }

    #[test]
    fn lutris_prefixes_may_be_quoted_or_bare() {
        assert_eq!(
            parse_lutris_prefix("game:\n  prefix: /home/u/Games/wf\n  arch: win64\n").as_deref(),
            Some("/home/u/Games/wf")
        );
        assert_eq!(
            parse_lutris_prefix("  prefix: \"~/Games/wf\"\n").as_deref(),
            Some("~/Games/wf")
        );
        assert_eq!(parse_lutris_prefix("game:\n  exe: a.exe\n"), None);
        assert_eq!(parse_lutris_prefix("  prefix:\n"), None);
    }

    #[test]
    fn heroic_configs_name_prefixes_per_game() {
        let json = r#"{"Sorrel":{"winePrefix":"/home/u/Games/Heroic/Prefixes/default/Warframe",
            "wineVersion":{}},"Other":{"nothing":1},"version":"v0","explicit":false}"#;
        assert_eq!(
            parse_heroic_prefixes(json),
            ["/home/u/Games/Heroic/Prefixes/default/Warframe"]
        );
        assert!(parse_heroic_prefixes("not json").is_empty());
    }
}
