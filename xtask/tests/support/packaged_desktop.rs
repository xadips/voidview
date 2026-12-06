use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use super::installer::{Fixture, absent, link, succeeds};

fn command(fixture: &Fixture, program: impl AsRef<Path>) -> Command {
    let mut command = fixture.command(program);
    let mock = fixture.temp.path().join("mock");
    let path = env::var_os("PATH").unwrap_or_default();
    let paths = std::iter::once(mock).chain(env::split_paths(&path));
    command
        .env("PATH", env::join_paths(paths).unwrap())
        .env("SYSTEMCTL_LOG", fixture.temp.path().join("systemctl.log"))
        .env("VOIDVIEW_HOME", fixture.temp.path().join("custom profile"));
    command
}

pub(super) fn run() {
    let input = env::var_os("VOIDVIEW_TEST_DESKTOP").expect(
        "set VOIDVIEW_TEST_DESKTOP to an absolute extracted release or desktop executable path",
    );
    let input = Path::new(&input);
    assert!(
        input.is_absolute(),
        "VOIDVIEW_TEST_DESKTOP must be absolute"
    );
    let mut fixture = Fixture::new();
    if input.is_dir() {
        assert!(input.join("install-release.sh").is_file());
        assert!(input.join("bin/voidview").is_file());
        assert!(input.join("share/voidview").is_dir());
        fixture.source = input.to_owned();
    } else {
        assert!(input.is_file(), "desktop executable does not exist");
        let staged = fixture.source.join("bin/voidview");
        fs::copy(input, &staged).unwrap();
        fs::set_permissions(staged, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mock = fixture.temp.path().join("mock");
    fs::create_dir(&mock).unwrap();
    let systemctl = mock.join("systemctl");
    fs::write(
        &systemctl,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$SYSTEMCTL_LOG\"\n",
    )
    .unwrap();
    fs::set_permissions(systemctl, fs::Permissions::from_mode(0o755)).unwrap();
    let log = fixture.temp.path().join("systemctl.log");
    let installer = fixture.source.join("install-release.sh");
    let root = fixture.root();
    let installed = root.join("current/bin/voidview");
    let installed_installer = root.join("current/install-release.sh");
    let data = root.join("models/user-model");
    fs::create_dir_all(data.parent().unwrap()).unwrap();
    fs::write(&data, "user data").unwrap();

    succeeds(command(&fixture, &installer).args(["--version", "1"]));
    absent(&log);
    succeeds(
        command(&fixture, "cmp")
            .arg(fixture.source.join("bin/voidview"))
            .arg(&installed),
    );
    succeeds(command(&fixture, &installed).arg("--version"));
    succeeds(command(&fixture, &installed).arg("--help"));
    succeeds(
        command(&fixture, "diff")
            .arg("-r")
            .arg(fixture.source.join("share/voidview"))
            .arg(root.join("current/share/voidview")),
    );

    // Replace the directory entry without modifying the supplied executable, even if linked.
    fs::remove_file(&installed).unwrap();
    fs::write(&installed, "#!/bin/sh\nexit 2\n").unwrap();
    fs::set_permissions(&installed, fs::Permissions::from_mode(0o755)).unwrap();
    succeeds(command(&fixture, &installer).args(["--version", "2", "--autostart"]));
    link(&root.join("current"), "releases/2");
    link(&root.join("previous"), "releases/1");
    let unit = fs::read_to_string(fixture.unit()).unwrap();
    assert!(unit.lines().any(|line| line
        == format!(
            "Environment=\"VOIDVIEW_HOME={}\"",
            fixture.temp.path().join("custom profile").display()
        )));
    assert!(
        unit.lines()
            .any(|line| line == format!("ExecStart=\"{}\"", installed.display()))
    );
    succeeds(command(&fixture, &installed_installer).arg("rollback"));
    link(&root.join("current"), "releases/1");
    link(&root.join("previous"), "releases/2");
    assert_eq!(fs::read_to_string(fixture.unit()).unwrap(), unit);
    succeeds(command(&fixture, &installed_installer).arg("uninstall"));
    fixture.removed(&root);
    assert_eq!(fs::read_to_string(&data).unwrap(), "user data");
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        "--user daemon-reload\n--user enable io.github.xadips.voidview.service\n--user disable io.github.xadips.voidview.service\n--user daemon-reload\n"
    );
    fs::remove_file(&log).unwrap();
    succeeds(command(&fixture, &installer).args(["--version", "3"]));
    succeeds(command(&fixture, &installer).arg("uninstall"));
    absent(&log);
    fixture.removed(&root);
    assert_eq!(fs::read_to_string(data).unwrap(), "user data");
}
