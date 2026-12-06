//! EE.log discovery across launcher layouts, using temporary homes.
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use monitor::discovery::{Env, Source, candidates, log_identity, resolve, windows_log};
use tempfile::tempdir;

const LOG: &str = "drive_c/users/someone/AppData/Local/Warframe/EE.log";

fn touch(path: &Path, age_secs: u64) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"0.001 Sys [Info]: x\n").unwrap();
    let when = UNIX_EPOCH + Duration::from_secs(2_000_000_000 - age_secs);
    fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(when)
        .unwrap();
    path.to_path_buf()
}

fn found(home: &Path, env: &Env) -> Option<(PathBuf, Source)> {
    resolve(home, env).map(|candidate| (candidate.path, candidate.source))
}

#[test]
fn log_identity_survives_appending_and_changes_when_the_file_is_replaced() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("EE.log");
    fs::write(&path, b"first").unwrap();

    let original = log_identity(&path, &fs::metadata(&path).unwrap());

    // Appending is the normal case: same file, more bytes, and the reader must keep its offset.
    fs::write(&path, b"first and more").unwrap();
    assert_eq!(
        log_identity(&path, &fs::metadata(&path).unwrap()),
        original,
        "appending to the log must not change its identity"
    );
    // Reading the same unmodified file twice is stable too: under Wine the creation time jitters
    // below the second, and a jittering identity reads as a rotation on every poll.
    assert_eq!(log_identity(&path, &fs::metadata(&path).unwrap()), original);

    // A different path is a different log even with identical contents.
    let other = dir.path().join("other-EE.log");
    fs::write(&other, b"first").unwrap();
    assert_ne!(
        log_identity(&other, &fs::metadata(&other).unwrap()),
        original
    );

    // A moved-aside log and the new file that takes its name are different files.
    fs::rename(&path, dir.path().join("EE.prev.log")).unwrap();
    fs::write(&path, b"first").unwrap();
    assert_ne!(log_identity(&path, &fs::metadata(&path).unwrap()), original);
}

#[test]
fn the_windows_log_sits_directly_under_local_appdata() {
    let dir = tempdir().unwrap();
    let local_appdata = dir.path().join("AppData/Local");
    assert!(
        windows_log(&local_appdata).is_none(),
        "a machine that has never run Warframe has no log to find"
    );

    let log = local_appdata.join("Warframe/EE.log");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, b"").unwrap();
    assert_eq!(windows_log(&local_appdata), Some(log.clone()));

    let env = Env::new().with("LOCALAPPDATA", local_appdata.to_string_lossy());
    assert_eq!(found(dir.path(), &env), Some((log, Source::Windows)));
}

#[test]
fn a_directory_named_like_the_log_is_not_the_log() {
    let dir = tempdir().unwrap();
    let local_appdata = dir.path().join("AppData/Local");
    fs::create_dir_all(local_appdata.join("Warframe/EE.log")).unwrap();
    assert!(windows_log(&local_appdata).is_none());
}

#[test]
fn a_machine_without_the_game_finds_nothing() {
    let home = tempdir().unwrap();
    assert!(candidates(home.path(), &Env::new()).is_empty());
}

#[test]
fn steam_proton_under_the_default_data_directory() {
    let home = tempdir().unwrap();
    let log = touch(
        &home
            .path()
            .join(".local/share/Steam/steamapps/compatdata/230410/pfx")
            .join(LOG),
        10,
    );
    assert_eq!(found(home.path(), &Env::new()), Some((log, Source::Steam)));
}

#[test]
fn flatpak_and_snap_steam_are_found() {
    let home = tempdir().unwrap();
    let flatpak = touch(
        &home
            .path()
            .join(".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/compatdata/230410/pfx")
            .join(LOG),
        10,
    );
    assert_eq!(
        found(home.path(), &Env::new()),
        Some((flatpak.clone(), Source::Steam))
    );
    fs::remove_file(&flatpak).unwrap();

    let snap = touch(
        &home
            .path()
            .join("snap/steam/common/.local/share/Steam/steamapps/compatdata/230410/pfx")
            .join(LOG),
        10,
    );
    assert_eq!(found(home.path(), &Env::new()), Some((snap, Source::Steam)));
}

#[test]
fn xdg_data_home_moves_steam() {
    let home = tempdir().unwrap();
    let data = home.path().join("elsewhere");
    let log = touch(
        &data.join("Steam/steamapps/compatdata/230410/pfx").join(LOG),
        10,
    );
    let env = Env::new().with("XDG_DATA_HOME", data.to_string_lossy());
    assert_eq!(found(home.path(), &env), Some((log, Source::Steam)));
    assert_eq!(
        found(home.path(), &Env::new()),
        None,
        "without the variable it is not there"
    );
}

#[test]
fn a_second_steam_library_is_followed_from_libraryfolders() {
    let home = tempdir().unwrap();
    let library = home.path().join("mnt/games/SteamLibrary");
    let steam = home.path().join(".local/share/Steam");
    fs::create_dir_all(steam.join("steamapps")).unwrap();
    fs::write(
        steam.join("steamapps/libraryfolders.vdf"),
        format!(
            "\"libraryfolders\"\n{{\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
            library.display()
        ),
    )
    .unwrap();
    let log = touch(
        &library.join("steamapps/compatdata/230410/pfx").join(LOG),
        10,
    );
    assert_eq!(found(home.path(), &Env::new()), Some((log, Source::Steam)));
}

#[test]
fn a_non_steam_shortcut_has_its_own_compatdata_id() {
    let home = tempdir().unwrap();
    let log = touch(
        &home
            .path()
            .join(".local/share/Steam/steamapps/compatdata/3141592653/pfx")
            .join(LOG),
        10,
    );
    assert_eq!(
        found(home.path(), &Env::new()),
        Some((log, Source::SteamShortcut))
    );
}

#[test]
fn heroic_games_config_names_the_prefix() {
    let home = tempdir().unwrap();
    let prefix = home.path().join("Games/Warframe-prefix");
    fs::create_dir_all(home.path().join(".config/heroic/GamesConfig")).unwrap();
    fs::write(
        home.path().join(".config/heroic/GamesConfig/Sorrel.json"),
        format!(
            r#"{{"Sorrel":{{"winePrefix":"{}"}},"version":"v0"}}"#,
            prefix.display()
        ),
    )
    .unwrap();
    let log = touch(&prefix.join(LOG), 10);
    assert_eq!(found(home.path(), &Env::new()), Some((log, Source::Heroic)));
}

#[test]
fn heroic_flatpak_config_and_default_prefix_directory() {
    let home = tempdir().unwrap();
    let prefix = home.path().join("Games/Heroic/Prefixes/default/Warframe");
    let log = touch(&prefix.join("pfx").join(LOG), 10);
    assert_eq!(
        found(home.path(), &Env::new()),
        Some((log.clone(), Source::Heroic))
    );
    fs::remove_file(&log).unwrap();

    let other = home.path().join("elsewhere");
    let dir = home
        .path()
        .join(".var/app/com.heroicgameslauncher.hgl/config/heroic/GamesConfig");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("x.json"),
        format!(r#"{{"x":{{"winePrefix":"{}"}}}}"#, other.display()),
    )
    .unwrap();
    let log = touch(&other.join(LOG), 10);
    assert_eq!(found(home.path(), &Env::new()), Some((log, Source::Heroic)));
}

#[test]
fn lutris_game_yml_names_the_prefix_and_expands_the_tilde() {
    let home = tempdir().unwrap();
    let games = home.path().join(".config/lutris/games");
    fs::create_dir_all(&games).unwrap();
    fs::write(
        games.join("warframe-1700000000.yml"),
        "game:\n  exe: /x/Launcher.exe\n  prefix: ~/Games/warframe\nwine:\n  version: ge\n",
    )
    .unwrap();
    let log = touch(&home.path().join("Games/warframe").join(LOG), 10);
    assert_eq!(found(home.path(), &Env::new()), Some((log, Source::Lutris)));
}

#[test]
fn a_relative_prefix_is_not_resolved_against_the_working_directory() {
    let home = tempdir().unwrap();
    let games = home.path().join(".config/lutris/games");
    fs::create_dir_all(&games).unwrap();
    fs::write(games.join("w.yml"), "game:\n  prefix: relative/prefix\n").unwrap();
    assert!(candidates(home.path(), &Env::new()).is_empty());
}

#[test]
fn bottles_and_plain_wine_are_found() {
    let home = tempdir().unwrap();
    let bottle = touch(
        &home
            .path()
            .join(".local/share/bottles/bottles/Warframe")
            .join(LOG),
        20,
    );
    assert_eq!(
        found(home.path(), &Env::new()),
        Some((bottle.clone(), Source::Bottles))
    );
    fs::remove_file(&bottle).unwrap();

    let flatpak_bottle = touch(
        &home
            .path()
            .join(".var/app/com.usebottles.bottles/data/bottles/bottles/Warframe")
            .join(LOG),
        20,
    );
    assert_eq!(
        found(home.path(), &Env::new()),
        Some((flatpak_bottle.clone(), Source::Bottles))
    );
    fs::remove_file(&flatpak_bottle).unwrap();

    let wine = touch(&home.path().join(".wine").join(LOG), 20);
    assert_eq!(found(home.path(), &Env::new()), Some((wine, Source::Wine)));
}

#[test]
fn the_wineprefix_variable_names_a_prefix() {
    let home = tempdir().unwrap();
    let prefix = home.path().join("custom");
    let log = touch(&prefix.join(LOG), 10);
    let env = Env::new().with("WINEPREFIX", prefix.to_string_lossy());
    assert_eq!(found(home.path(), &env), Some((log, Source::Wine)));
}

#[test]
fn the_newest_log_wins_and_ties_are_stable() {
    let home = tempdir().unwrap();
    let steam = touch(
        &home
            .path()
            .join(".local/share/Steam/steamapps/compatdata/230410/pfx")
            .join(LOG),
        1_000,
    );
    let wine = touch(&home.path().join(".wine").join(LOG), 5);
    assert_eq!(
        found(home.path(), &Env::new()),
        Some((wine.clone(), Source::Wine))
    );

    touch(&steam, 1);
    assert_eq!(
        found(home.path(), &Env::new()),
        Some((steam.clone(), Source::Steam))
    );

    touch(&steam, 3);
    touch(&wine, 3);
    let order: Vec<_> = candidates(home.path(), &Env::new())
        .into_iter()
        .map(|candidate| candidate.path)
        .collect();
    assert_eq!(
        order,
        [steam, wine],
        "equal ages break by source, then path"
    );
}

/// `~/.steam/steam` is usually a symlink to the data directory: one file is one candidate.
#[cfg(unix)]
#[test]
fn a_symlinked_steam_root_is_one_candidate() {
    let home = tempdir().unwrap();
    let data = home.path().join(".local/share/Steam");
    touch(&data.join("steamapps/compatdata/230410/pfx").join(LOG), 10);
    fs::create_dir_all(home.path().join(".steam")).unwrap();
    std::os::unix::fs::symlink(&data, home.path().join(".steam/steam")).unwrap();
    assert_eq!(candidates(home.path(), &Env::new()).len(), 1);
}

#[test]
fn the_override_names_the_log_and_ignores_everything_else() {
    let home = tempdir().unwrap();
    touch(&home.path().join(".wine").join(LOG), 1);
    let custom = touch(&home.path().join("custom/EE.log"), 500);
    let env = Env::new().with("VOIDVIEW_EE_LOG", custom.to_string_lossy());
    assert_eq!(found(home.path(), &env), Some((custom, Source::Override)));

    let missing = Env::new().with(
        "VOIDVIEW_EE_LOG",
        home.path().join("nope.log").to_string_lossy(),
    );
    assert_eq!(
        found(home.path(), &missing),
        None,
        "a missing override is not a reason to look elsewhere"
    );
}

#[test]
fn a_relative_home_is_not_searched() {
    let dir = tempdir().unwrap();
    let relative = Path::new("relative-home");
    touch(&dir.path().join(".wine").join(LOG), 10);
    assert!(candidates(relative, &Env::new()).is_empty());
}
