//! Explicit desktop actions and autostart management.
use crate::args::{AutostartMode, DesktopAction, DesktopCommand};
use platform::desktop::{
    autostart,
    instance::{self, Action},
};
use platform::paths::Paths;

pub fn run(paths: &Paths, command: DesktopCommand) -> Result<(), String> {
    match command {
        DesktopCommand::Action { action } => {
            let action = match action {
                DesktopAction::Show => Action::Show,
                DesktopAction::Quit => Action::Quit,
                DesktopAction::Notify => Action::Notify,
                DesktopAction::Shortcuts => Action::Shortcuts,
            };
            instance::forward(&paths.state, action)
                .map_err(|error| format!("cannot reach Voidview: {error}"))
        }
        DesktopCommand::Autostart { mode } => {
            let executable =
                desktop_executable(&std::env::current_exe().map_err(|error| error.to_string())?);
            if mode == AutostartMode::Enable && !executable.is_file() {
                return Err(format!(
                    "Voidview executable not found at {}",
                    executable.display()
                ));
            }
            let home = std::env::var_os(platform::paths::HOME_ENV)
                .filter(|value| !value.is_empty())
                .map(std::path::absolute)
                .transpose()
                .map_err(|error| error.to_string())?;
            autostart::configure(mode == AutostartMode::Enable, &executable, home.as_deref())
                .map_err(|error| error.to_string())
        }
    }
}

// current_exe resolves symlinks. When launched through an installed release, preserve the
// stable link in the managed unit so upgrades and rollbacks do not pin an old release.
fn desktop_executable(cli: &std::path::Path) -> std::path::PathBuf {
    if let Some(bin) = cli.parent()
        && bin.file_name().is_some_and(|name| name == "bin")
        && let Some(release) = bin.parent()
        && let Some(releases) = release.parent()
        && releases.file_name().is_some_and(|name| name == "releases")
        && let Some(root) = releases.parent()
    {
        let stable_cli = root.join("current/bin/voidview-cli");
        if std::fs::canonicalize(&stable_cli).is_ok_and(|path| path == cli) {
            return root.join("current/bin/voidview");
        }
    }
    crate::commands::sibling_app(cli)
}

#[cfg(all(test, unix))]
mod tests {
    use super::desktop_executable;
    #[test]
    fn installed_autostart_uses_current_and_other_executables_use_sibling() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("with spaces");
        let bin = root.join("releases/1/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("voidview-cli"), "").unwrap();
        symlink("releases/1", root.join("current")).unwrap();
        let cli = std::fs::canonicalize(bin.join("voidview-cli")).unwrap();
        assert_eq!(desktop_executable(&cli), root.join("current/bin/voidview"));
        std::fs::remove_file(root.join("current")).unwrap();
        assert_eq!(desktop_executable(&cli), bin.join("voidview"));
    }
}
