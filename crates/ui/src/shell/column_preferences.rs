use std::io::{self, Read, Write};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use platform::paths::Paths;

use super::State;
use crate::MainWindow;

const DENSITY_FILE: &str = "density";
const CORNERS_FILE: &str = "rounded-corners";
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

fn load(paths: Option<&Paths>, name: &str, choices: &[i32]) -> i32 {
    let Some(paths) = paths else { return 0 };
    read_preference(&paths.config.join(name))
        .and_then(|text| {
            choices
                .iter()
                .find(|value| text == format!("{value}\n"))
                .copied()
        })
        .unwrap_or(0)
}

fn read_preference(path: &Path) -> Option<String> {
    fn regular(metadata: &std::fs::Metadata) -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return false;
            }
        }
        metadata.is_file() && !metadata.file_type().is_symlink()
    }

    if !regular(&std::fs::symlink_metadata(path).ok()?) {
        return None;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW | O_NONBLOCK: reject swapped symlinks and never wait on a FIFO.
        options.custom_flags(0x20000 | 0x800);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path).ok()?;
    if !regular(&file.metadata().ok()?) {
        return None;
    }
    let mut text = String::new();
    file.take(3).read_to_string(&mut text).ok()?;
    Some(text)
}

fn save(paths: Option<&Paths>, name: &str, choices: &[i32], value: i32) -> io::Result<()> {
    if !choices.contains(&value) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid display preference",
        ));
    }
    if let Some(paths) = paths {
        save_at(&paths.config, name, value)?;
    }
    Ok(())
}

pub(crate) fn save_at(
    directory: &Path,
    name: &str,
    value: impl std::fmt::Display,
) -> io::Result<()> {
    std::fs::create_dir_all(directory)?;
    let temporary = directory.join(format!(
        ".{name}-{}-{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let result = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .and_then(|mut file| writeln!(file, "{value}"))
        .and_then(|()| std::fs::rename(&temporary, directory.join(name)));
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

pub(super) fn load_density(paths: Option<&Paths>) -> i32 {
    load(paths, DENSITY_FILE, &[1, 2])
}

pub(super) fn save_density(paths: Option<&Paths>, value: i32) -> io::Result<()> {
    save(paths, DENSITY_FILE, &[0, 1, 2], value)
}

pub(super) fn wire(ui: &MainWindow, state: &Rc<State>) {
    ui.set_density_preference(load_density(state.paths.as_ref()));
    ui.set_rounded_corners(load(state.paths.as_ref(), CORNERS_FILE, &[1]) == 1);
    ui.on_rounded_corners_selected({
        let weak = Rc::downgrade(state);
        move |value| {
            if let Some(state) = weak.upgrade()
                && let Some(ui) = state.ui.upgrade()
            {
                match save(
                    state.paths.as_ref(),
                    CORNERS_FILE,
                    &[0, 1],
                    i32::from(value),
                ) {
                    Ok(()) => {
                        ui.set_rounded_corners(value);
                        ui.set_setup_corners_result("".into());
                    }
                    Err(error) => {
                        let message = format!("Corners could not be saved: {error}");
                        ui.set_setup_corners_result(message.into());
                    }
                }
            }
        }
    });
    ui.on_density_selected({
        let weak = Rc::downgrade(state);
        move |value| {
            if let Some(state) = weak.upgrade()
                && let Some(ui) = state.ui.upgrade()
                && [0, 1, 2].contains(&value)
            {
                match save_density(state.paths.as_ref(), value) {
                    Ok(()) => {
                        ui.set_density_preference(value);
                        ui.set_setup_density_result("Density applied.".into());
                        if ui
                            .get_footer_left()
                            .starts_with("Density could not be saved:")
                        {
                            ui.set_footer_left("".into());
                        }
                    }
                    Err(error) => {
                        let message = format!("Density could not be saved: {error}");
                        ui.set_setup_density_result(message.clone().into());
                        ui.set_footer_left(message.into());
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_default_off_and_restore_saved_choice() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        assert_eq!(load(Some(&paths), CORNERS_FILE, &[1]), 0);
        for choice in [1, 0] {
            save(Some(&paths), CORNERS_FILE, &[0, 1], choice).unwrap();
            assert_eq!(load(Some(&paths), CORNERS_FILE, &[1]), choice);
        }
        std::fs::write(paths.config.join(CORNERS_FILE), "invalid").unwrap();
        assert_eq!(load(Some(&paths), CORNERS_FILE, &[1]), 0);
    }

    #[test]
    fn corners_reject_oversized_value() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(&paths.config).unwrap();
        std::fs::write(paths.config.join(CORNERS_FILE), b"1\nextra").unwrap();
        assert_eq!(load(Some(&paths), CORNERS_FILE, &[1]), 0);
    }

    #[cfg(unix)]
    #[test]
    fn corners_reject_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(&paths.config).unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, b"1\n").unwrap();
        std::os::unix::fs::symlink(target, paths.config.join(CORNERS_FILE)).unwrap();
        assert_eq!(load(Some(&paths), CORNERS_FILE, &[1]), 0);
    }

    #[test]
    fn density_defaults_to_auto_and_restores_saved_choice() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(&paths.config).unwrap();
        std::fs::write(paths.config.join("timer-columns"), "4\n").unwrap();
        std::fs::write(paths.config.join("riven-columns"), "1\n").unwrap();
        assert_eq!(load_density(Some(&paths)), 0);
        for choice in [1, 2, 0] {
            save_density(Some(&paths), choice).unwrap();
            assert_eq!(load_density(Some(&paths)), choice);
        }
        assert!(save_density(Some(&paths), 99).is_err());
        std::fs::write(paths.config.join(DENSITY_FILE), "invalid").unwrap();
        assert_eq!(load_density(Some(&paths)), 0);
    }
}
