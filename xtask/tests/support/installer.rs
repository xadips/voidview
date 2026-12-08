use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::TempDir;

pub(super) const DESKTOP: &str = "io.github.xadips.voidview";

pub(super) struct Fixture {
    pub(super) temp: TempDir,
    pub(super) source: PathBuf,
    data: PathBuf,
    config: PathBuf,
}

impl Fixture {
    pub(super) fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("voidview-1.0-x86_64-unknown-linux-gnu");
        let data = temp.path().join("data with spaces");
        let config = temp.path().join("config with spaces");
        let fixture = Self {
            temp,
            source,
            data,
            config,
        };
        for dir in [
            "home",
            "runtime",
            "cache",
            "state",
            "unrelated working directory",
        ] {
            fs::create_dir(fixture.temp.path().join(dir)).unwrap();
        }
        fs::set_permissions(
            fixture.temp.path().join("runtime"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        fs::create_dir_all(fixture.root()).unwrap();
        fs::create_dir_all(&fixture.config).unwrap();
        fs::write(fixture.root().join("profile.db"), "profile").unwrap();
        fs::create_dir_all(fixture.source.join("bin")).unwrap();
        let icon = fixture
            .source
            .join(format!("share/icons/hicolor/scalable/apps/{DESKTOP}.svg"));
        fs::create_dir_all(icon.parent().unwrap()).unwrap();
        fs::write(icon, "icon").unwrap();
        let model = fixture.source.join("share/voidview/models/model");
        fs::create_dir_all(model.parent().unwrap()).unwrap();
        fs::write(model, "model").unwrap();
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../packaging/linux/install-release.sh");
        fs::copy(script, fixture.source.join("install-release.sh")).unwrap();
        let desktop = fixture.source.join("bin/voidview");
        fs::write(&desktop, include_str!("../fixtures/installer-desktop.sh")).unwrap();
        fs::set_permissions(desktop, fs::Permissions::from_mode(0o755)).unwrap();
        fixture
    }

    pub(super) fn root(&self) -> PathBuf {
        self.data.join("voidview")
    }
    pub(super) fn entry(&self) -> PathBuf {
        self.data.join(format!("applications/{DESKTOP}.desktop"))
    }
    pub(super) fn icon(&self) -> PathBuf {
        self.data
            .join(format!("icons/hicolor/scalable/apps/{DESKTOP}.svg"))
    }
    pub(super) fn unit(&self) -> PathBuf {
        self.config.join(format!("systemd/user/{DESKTOP}.service"))
    }

    pub(super) fn command(&self, program: impl AsRef<Path>) -> Command {
        let mut command = Command::new(program.as_ref());
        command
            .current_dir(self.temp.path().join("unrelated working directory"))
            .env("HOME", self.temp.path().join("home"))
            .env("XDG_DATA_HOME", &self.data)
            .env("XDG_CONFIG_HOME", &self.config)
            .env("XDG_RUNTIME_DIR", self.temp.path().join("runtime"))
            .env("XDG_CACHE_HOME", self.temp.path().join("cache"))
            .env("XDG_STATE_HOME", self.temp.path().join("state"))
            .env("LAUNCH_LOG", self.temp.path().join("launch.log"))
            .env_remove("FAIL_AUTOSTART")
            .env_remove("SIGNAL_INSTALL")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS");
        command
    }

    pub(super) fn installer(&self) -> Command {
        self.command(self.source.join("install-release.sh"))
    }

    pub(super) fn at(&self, prefix: &Path) -> Command {
        let mut command = self.installer();
        command.arg("--prefix").arg(prefix);
        command
    }

    pub(super) fn install_pair(&self) {
        succeeds(&mut self.installer());
        succeeds(self.installer().args(["--version", "2.0", "--autostart"]));
        succeeds(self.installer().arg("rollback"));
    }

    pub(super) fn removed(&self, prefix: &Path) {
        for path in [
            prefix.join("current"),
            prefix.join("previous"),
            self.entry(),
            self.icon(),
            self.unit(),
        ] {
            absent(&path);
        }
        assert_eq!(
            fs::read_to_string(self.root().join("profile.db")).unwrap(),
            "profile"
        );
    }
}

fn output(command: &mut Command) -> Output {
    // Another parallel test can briefly inherit a newly written executable at fork.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match command.output() {
            Ok(output) => return output,
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("{command:?}: {error}"),
        }
    }
}

pub(super) fn succeeds(command: &mut Command) {
    let output = output(command);
    assert!(
        output.status.success(),
        "{command:?} failed: {}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

pub(super) fn fails(command: &mut Command, code: i32, message: &str) {
    let output = output(command);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(code),
        "{command:?} had unexpected status: {}\nstdout: {}\nstderr: {stderr}",
        output.status,
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        stderr.contains(message),
        "{command:?} did not report {message:?}: {stderr}"
    );
}

pub(super) fn absent(path: &Path) {
    assert!(
        fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
        "{} still exists",
        path.display()
    );
}

pub(super) fn link(path: &Path, target: &str) {
    assert_eq!(fs::read_link(path).unwrap(), Path::new(target));
}

pub(super) fn tool_available(name: &str) -> bool {
    let found = std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            let candidate = dir.join(name);
            fs::metadata(candidate).is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
    });
    if !found {
        assert!(
            std::env::var_os("VOIDVIEW_REQUIRE_DESKTOP_TOOLS").is_none(),
            "{name} is required for the release smoke"
        );
        eprintln!("Skipping optional {name} check: executable is unavailable");
    }
    found
}
