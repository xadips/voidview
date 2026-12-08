//! Explicit opt-in to a user systemd unit tied to the graphical session.
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const UNIT: &str = "io.github.xadips.voidview.service";
const MARKER: &str = "# Managed by Voidview desktop integration\n";

fn quote(value: &str) -> io::Result<String> {
    if value.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "control character in path",
        ));
    }
    Ok(format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
    ))
}

fn unit(executable: &Path, home: Option<&Path>) -> io::Result<String> {
    let executable = executable
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 executable path"))?;
    let environment = match home {
        Some(path) => format!(
            "Environment={}\n",
            quote(&format!(
                "VOIDVIEW_HOME={}",
                path.to_str().ok_or_else(|| io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "non-UTF-8 profile path"
                ))?
            ))?
        ),
        None => String::new(),
    };
    Ok(format!(
        "{MARKER}[Unit]\nDescription=Voidview\nAfter=graphical-session.target\nPartOf=graphical-session.target\n\n[Service]\nType=simple\n{environment}ExecStart={}\n\n[Install]\nWantedBy=graphical-session.target\n",
        quote(executable)?
    ))
}

fn write_unit(path: &Path, content: &str) -> io::Result<()> {
    let temporary = path.with_extension(format!("service.{}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    let result = file
        .write_all(content.as_bytes())
        .and_then(|()| std::fs::rename(&temporary, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

fn systemctl(args: &[&str]) -> io::Result<()> {
    let status = std::process::Command::new("systemctl")
        .arg("--user")
        .args(args)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("systemctl exited with {status}")))
    }
}

pub fn configure(enable: bool, executable: &Path, home: Option<&Path>) -> io::Result<()> {
    let config = dirs::config_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no XDG configuration directory"))?;
    configure_with(&config, enable, executable, home, systemctl)
}

/// Manage the installer unit only when its executable belongs to this installation.
pub fn configure_installer(enable: bool, executable: &Path, home: Option<&Path>) -> io::Result<()> {
    if !executable.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "installed executable must be absolute",
        ));
    }
    let config = dirs::config_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no XDG configuration directory"))?;
    configure_guarded(&config, enable, executable, home, true, systemctl)
}

fn configure_with<F>(
    config: &Path,
    enable: bool,
    executable: &Path,
    home: Option<&Path>,
    run: F,
) -> io::Result<()>
where
    F: FnMut(&[&str]) -> io::Result<()>,
{
    configure_guarded(config, enable, executable, home, false, run)
}

fn configure_guarded<F>(
    config: &Path,
    enable: bool,
    executable: &Path,
    home: Option<&Path>,
    guard: bool,
    mut run: F,
) -> io::Result<()>
where
    F: FnMut(&[&str]) -> io::Result<()>,
{
    let directory = config.join("systemd/user");
    std::fs::create_dir_all(&directory)?;
    // Never unlink this file: all processes must serialize on the same inode.
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(directory.join(".voidview-autostart.lock"))?;
    lock.lock()?;
    let path: PathBuf = directory.join(UNIT);
    if std::fs::symlink_metadata(&path).is_ok_and(|metadata| !metadata.file_type().is_file()) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "autostart unit is not a regular file",
        ));
    }
    let previous = match std::fs::read_to_string(&path) {
        Ok(text) if text.starts_with(MARKER) => Some(text),
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "an unrelated unit already exists",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if guard && let Some(ref text) = previous {
        let expected = format!(
            "ExecStart={}",
            quote(executable.to_str().ok_or_else(|| io::Error::new(
                io::ErrorKind::InvalidInput,
                "non-UTF-8 executable path"
            ))?)?
        );
        let mut lines = text.lines().filter(|line| line.starts_with("ExecStart="));
        if lines.next() != Some(expected.as_str()) || lines.next().is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "autostart belongs to another installation",
            ));
        }
    }
    if enable {
        let content = unit(executable, home)?;
        write_unit(&path, &content)?;
        if let Err(error) = run(&["daemon-reload"]).and_then(|()| run(&["enable", UNIT])) {
            if let Some(previous) = previous {
                let _ = write_unit(&path, &previous);
            } else {
                let _ = std::fs::remove_file(&path);
            }
            let _ = run(&["daemon-reload"]);
            return Err(error);
        }
    } else if previous.is_some() {
        run(&["disable", UNIT])?;
        std::fs::remove_file(&path)?;
        run(&["daemon-reload"])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unit_paths_quote_special_characters_without_changing_dollars() {
        let text = unit(
            Path::new("/tmp/void $view%\"\\app"),
            Some(Path::new("/tmp/my $profile%\"\\dir")),
        )
        .unwrap();
        assert!(
            text.contains(r#"ExecStart="/tmp/void $view%%\"\\app""#),
            "{text}"
        );
        assert!(
            text.contains(r#"Environment="VOIDVIEW_HOME=/tmp/my $profile%%\"\\dir""#),
            "{text}"
        );
        assert!(!text.contains("$$"));
    }

    #[test]
    fn opt_in_and_disable_only_touch_owned_unit() {
        let root = tempfile::tempdir().unwrap();
        let other = root.path().join("systemd/user/other.service");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::fs::write(&other, "unrelated").unwrap();
        let mut calls = Vec::new();
        configure_with(
            root.path(),
            true,
            Path::new("/tmp/void view"),
            Some(Path::new("/tmp/profile")),
            |args| {
                calls.push(args.join(" "));
                Ok(())
            },
        )
        .unwrap();
        let text = std::fs::read_to_string(other.parent().unwrap().join(UNIT)).unwrap();
        assert!(text.contains("WantedBy=graphical-session.target"));
        assert!(text.contains("ExecStart=\"/tmp/void view\""));
        configure_with(
            root.path(),
            false,
            Path::new("/tmp/voidview"),
            None,
            |args| {
                calls.push(args.join(" "));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            calls,
            [
                "daemon-reload",
                "enable io.github.xadips.voidview.service",
                "disable io.github.xadips.voidview.service",
                "daemon-reload"
            ]
        );
        assert_eq!(std::fs::read_to_string(other).unwrap(), "unrelated");
    }
    #[test]
    fn concurrent_enable_and_disable_are_serialized() {
        use std::sync::mpsc;
        use std::time::Duration;
        let root = tempfile::tempdir().unwrap();
        let config = root.path().to_owned();
        let (inside, entered) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        let enable_config = config.clone();
        let enable = std::thread::spawn(move || {
            configure_with(
                &enable_config,
                true,
                Path::new("/tmp/voidview"),
                None,
                |args| {
                    if args[0] == "enable" {
                        inside.send(()).unwrap();
                        wait.recv_timeout(Duration::from_secs(30)).unwrap();
                    }
                    Ok(())
                },
            )
        });
        entered.recv_timeout(Duration::from_secs(30)).unwrap();
        let (called, calls) = mpsc::channel();
        let disable_config = config.clone();
        let disable = std::thread::spawn(move || {
            configure_with(
                &disable_config,
                false,
                Path::new("/tmp/voidview"),
                None,
                |args| {
                    called.send(args[0].to_owned()).unwrap();
                    Ok(())
                },
            )
        });
        assert!(calls.recv_timeout(Duration::from_millis(150)).is_err());
        resume.send(()).unwrap();
        enable.join().unwrap().unwrap();
        disable.join().unwrap().unwrap();
        assert_eq!(
            calls.try_iter().collect::<Vec<_>>(),
            ["disable", "daemon-reload"]
        );
        assert!(!config.join("systemd/user").join(UNIT).exists());
    }

    #[test]
    fn installer_guard_rejects_other_executable_and_multiple_exec_lines() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("systemd/user").join(UNIT);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = unit(Path::new("/other/current/bin/voidview"), None).unwrap();
        std::fs::write(&path, &original).unwrap();
        for enable in [true, false] {
            assert!(
                configure_guarded(
                    root.path(),
                    enable,
                    Path::new("/ours/current/bin/voidview"),
                    None,
                    true,
                    |_| panic!()
                )
                .is_err()
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        }
        let duplicate = format!(
            "{}ExecStart=\"/other\"\n",
            unit(Path::new("/ours/current/bin/voidview"), None).unwrap()
        );
        std::fs::write(&path, &duplicate).unwrap();
        assert!(
            configure_guarded(
                root.path(),
                false,
                Path::new("/ours/current/bin/voidview"),
                None,
                true,
                |_| panic!()
            )
            .is_err()
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), duplicate);
    }

    #[test]
    fn refuses_to_replace_unrelated_unit() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("systemd/user").join(UNIT);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "unrelated").unwrap();
        assert!(
            configure_with(
                root.path(),
                true,
                Path::new("/tmp/voidview"),
                None,
                |_| panic!()
            )
            .is_err()
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), "unrelated");
    }
}
