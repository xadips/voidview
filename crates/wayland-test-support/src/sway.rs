//! Isolated headless Sway process shared by private compositor tests.

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use wayland_client::Connection;

const START_TIMEOUT: Duration = Duration::from_secs(15);

/// i3-ipc message types.
pub const RUN_COMMAND: u32 = 0;
pub const GET_TREE: u32 = 4;
pub const GET_SEATS: u32 = 101;

/// A headless sway that is killed on drop.
pub struct Sway {
    child: Child,
    runtime: tempfile::TempDir,
    socket: PathBuf,
}

impl Sway {
    pub fn start() -> Self {
        let runtime = tempfile::Builder::new()
            .prefix("voidview-sway-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .expect("private runtime dir");
        std::fs::set_permissions(runtime.path(), std::fs::Permissions::from_mode(0o700))
            .expect("private runtime dir");
        let config = runtime.path().join("sway.conf");
        std::fs::write(&config, "xwayland disable\n").expect("config");
        let log = std::fs::File::create(runtime.path().join("sway.log")).expect("log");
        let child = Command::new("sway")
            .arg("-c")
            .arg(&config)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", runtime.path())
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env("LIBSEAT_BACKEND", "noop")
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("WLR_HEADLESS_OUTPUTS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone().expect("log handle")))
            .stderr(Stdio::from(log))
            .spawn()
            .expect("cannot start sway: is it installed (1.12 or newer)?");
        let mut sway = Self {
            child,
            runtime,
            socket: PathBuf::new(),
        };
        // Sway ignores a preset WAYLAND_DISPLAY and picks the first free wayland-N.
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            if let Some(status) = sway.child.try_wait().expect("poll sway") {
                panic!("sway exited early ({status}):\n{}", sway.log());
            }
            if let Some(socket) = find_socket(sway.runtime.path())
                && sway.try_ipc_socket().is_some()
            {
                sway.socket = socket;
                return sway;
            }
            assert!(
                Instant::now() < deadline,
                "sway made no wayland socket in {START_TIMEOUT:?}:\n{}",
                sway.log()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn runtime_dir(&self) -> &Path {
        self.runtime.path()
    }

    pub fn ipc_socket(&self) -> PathBuf {
        self.try_ipc_socket().expect("private Sway IPC socket")
    }

    fn try_ipc_socket(&self) -> Option<PathBuf> {
        std::fs::read_dir(self.runtime.path())
            .expect("private runtime")
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("sway-ipc."))
                    && path.extension().is_some_and(|ext| ext == "sock")
            })
    }

    /// One i3-ipc request of `kind` and its raw (JSON) reply body.
    pub fn ipc_request(&self, kind: u32, payload: &str) -> Vec<u8> {
        let mut stream = UnixStream::connect(self.ipc_socket()).expect("connect to the sway ipc");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        let mut request = b"i3-ipc".to_vec();
        request.extend_from_slice(&(payload.len() as u32).to_ne_bytes());
        request.extend_from_slice(&kind.to_ne_bytes());
        request.extend_from_slice(payload.as_bytes());
        stream.write_all(&request).expect("send");
        let mut header = [0u8; 14];
        stream.read_exact(&mut header).expect("ipc header");
        let len = u32::from_ne_bytes(header[6..10].try_into().expect("length")) as usize;
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).expect("ipc body");
        body
    }

    /// Runs one sway command through i3-ipc.
    pub fn run_command(&self, payload: &str) {
        self.ipc_request(RUN_COMMAND, payload);
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.runtime.path().join("sway.log")).unwrap_or_default()
    }

    pub fn stream(&self) -> UnixStream {
        UnixStream::connect(&self.socket).expect("connect to sway")
    }

    pub fn connection(&self) -> Connection {
        Connection::from_socket(self.stream()).expect("connection")
    }
}

impl Drop for Sway {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn find_socket(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        (name.starts_with("wayland-") && !name.ends_with(".lock")).then(|| entry.path())
    })
}

/// Marker used only by the isolated entry-test child process.
pub const ENTRY_CHILD: &str = "VOIDVIEW_PRIVATE_SWAY_ENTRY_CHILD";

impl Sway {
    /// Runs one ignored entry test in an env-cleared child using only this private compositor.
    pub fn run_entry_child(&self, test_name: &str) {
        self.run_isolated_entry_child(test_name, false);
    }

    pub fn run_native_entry_child(&self, test_name: &str) {
        self.run_isolated_entry_child(test_name, true);
    }

    fn run_isolated_entry_child(&self, test_name: &str, native: bool) {
        let mut command = Command::new(std::env::current_exe().expect("test executable"));
        command
            .args(["--ignored", "--exact", test_name, "--nocapture"])
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.runtime.path())
            .env("XDG_RUNTIME_DIR", self.runtime.path())
            .env("WAYLAND_DISPLAY", &self.socket);
        if native {
            command
                .arg0("Warframe.x64.exe")
                .env("SWAYSOCK", self.ipc_socket())
                .env("XDG_CURRENT_DESKTOP", "sway")
                .env(ENTRY_CHILD, "sway-native");
        } else {
            command
                .env("HYPRLAND_INSTANCE_SIGNATURE", "voidview-test")
                .env(ENTRY_CHILD, "r4-overlay-host");
        }
        let mut child = command.spawn().expect("start entry test child");
        let deadline = Instant::now() + START_TIMEOUT;
        let status = loop {
            if let Some(status) = child.try_wait().expect("poll entry child") {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("private entry child timed out");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success(), "private entry child failed: {status}");
        assert!(
            self.runtime.path().join("entry-completed").is_file(),
            "entry child did not execute the requested test"
        );
    }
}

/// Marks a successful entry test after it has exercised the actual host.
pub fn finish_entry_child() {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").expect("private runtime");
    std::fs::write(PathBuf::from(runtime).join("entry-completed"), b"ok")
        .expect("entry test marker");
}

/// Exposes the synthetic server under the child's private Hyprland instance directory.
pub fn link_fake_hyprland(server: &crate::ipc::FakeHyprland) {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").expect("private runtime");
    let directory = PathBuf::from(runtime).join("hypr/voidview-test");
    std::fs::create_dir_all(&directory).expect("private hyprland directory");
    std::os::unix::fs::symlink(server.ipc().socket(), directory.join(".socket.sock"))
        .expect("private IPC link");
}

/// Waits for a synthetic IPC request, proving the tracker passed Wayland startup.
pub fn wait_for_hyprland(server: &crate::ipc::FakeHyprland) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while server.requests().is_empty() {
        assert!(
            Instant::now() < deadline,
            "overlay tracker did not query synthetic Hyprland"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
