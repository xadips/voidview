use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, Signal, kill_process};

// Keep concurrent test processes off the same display while Xvfb starts and runs.
pub(super) struct Reservation(PathBuf);

impl Drop for Reservation {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

pub(super) fn reserve_display(tmp: &Path) -> (u16, Reservation) {
    const FIRST: u32 = 20_000;
    const COUNT: u32 = 40_000;
    let start = std::process::id() % COUNT;
    for offset in 0..COUNT {
        let number = FIRST + (start + offset) % COUNT;
        let reservation = tmp.join(format!("voidview-xvfb-{number}.reserve"));
        match std::fs::create_dir(&reservation) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("reserve Xvfb display: {error}"),
        }
        let reservation = Reservation(reservation);
        let paths = [
            tmp.join(format!(".X{number}-lock")),
            tmp.join(format!(".X11-unix/X{number}")),
        ];
        // Metadata errors other than NotFound are treated as occupied, as are dangling symlinks.
        if paths.iter().all(|path| {
            std::fs::symlink_metadata(path)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        }) {
            return (number as u16, reservation);
        }
    }
    panic!("no free Xvfb display in the test range")
}

/// An X server on a reserved high display for the fixture.
pub struct Xvfb {
    child: Child,
    pub display: String,
    _reservation: Reservation,
}

impl Xvfb {
    pub fn spawn() -> Self {
        assert_eq!(std::env::var("VOIDVIEW_XVFB_SMOKE").as_deref(), Ok("1"));
        let (number, reservation) = reserve_display(Path::new("/tmp"));
        let display = format!(":{number}");
        let child = Command::new("Xvfb")
            .arg(&display)
            .args([
                "-displayfd",
                "1",
                "-nolisten",
                "tcp",
                "-screen",
                "0",
                "800x600x24",
                "-noreset",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .expect("start private Xvfb");
        let mut server = Self {
            child,
            display,
            _reservation: reservation,
        };
        let stdout = server.child.stdout.take().expect("Xvfb display pipe");
        let timeout = Timespec {
            tv_sec: 5,
            tv_nsec: 0,
        };
        let mut fds = [PollFd::new(&stdout, PollFlags::IN)];
        assert_eq!(
            poll(&mut fds, Some(&timeout)).expect("poll Xvfb display pipe"),
            1
        );
        let mut reader = BufReader::new(stdout);
        let mut display = String::new();
        reader
            .read_line(&mut display)
            .expect("read Xvfb display number");
        assert_eq!(
            display.trim(),
            number.to_string(),
            "Xvfb selected a different display"
        );
        server
    }
}

impl Drop for Xvfb {
    fn drop(&mut self) {
        // SIGTERM lets Xvfb remove its socket and lock. Bound the wait in case it is stuck.
        let _ = kill_process(Pid::from_child(&self.child), Signal::TERM);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Reruns the test through an executable name that will appear in Linux comm and cmdline.
pub fn run_as_warframe(test_name: &str) -> bool {
    const CHILD: &str = "VOIDVIEW_XVFB_WARFRAME_TEST";
    if std::env::var(CHILD).as_deref() == Ok(test_name) {
        return true;
    }
    let directory = tempfile::tempdir().expect("private fixture directory");
    let executable = directory.path().join("Warframe.x64.exe");
    std::os::unix::fs::symlink(
        std::env::current_exe().expect("test executable"),
        &executable,
    )
    .expect("named executable symlink");
    let status = Command::new(executable)
        .args(["--ignored", "--exact", test_name, "--nocapture"])
        .env(CHILD, test_name)
        .status()
        .expect("run fixture as Warframe");
    assert!(status.success(), "Warframe fixture failed: {status}");
    false
}
