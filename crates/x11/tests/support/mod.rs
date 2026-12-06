use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use rustix::event::{PollFd, PollFlags, Timespec, poll};

/// An isolated X server whose display number is allocated by Xvfb.
pub struct Xvfb {
    child: Child,
    pub display: String,
}

impl Xvfb {
    pub fn spawn() -> Self {
        assert_eq!(std::env::var("VOIDVIEW_XVFB_SMOKE").as_deref(), Ok("1"));
        let child = Command::new("Xvfb")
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
            display: String::new(),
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
        server.display = format!(
            ":{}",
            display
                .trim()
                .parse::<u16>()
                .expect("valid Xvfb display number")
        );
        server
    }
}

impl Drop for Xvfb {
    fn drop(&mut self) {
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
