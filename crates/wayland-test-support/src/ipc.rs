//! A canned Hyprland IPC server on a Unix socket in a temporary directory. Tests never touch the
//! real Hyprland socket.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use capture_wayland::HyprlandIpc;

/// An owner-private random directory, removed on drop.
pub struct TempDir(tempfile::TempDir);

impl TempDir {
    pub fn new(label: &str) -> Self {
        Self(
            tempfile::Builder::new()
                .prefix(&format!("voidview-{label}-"))
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir()
                .expect("private temp dir"),
        )
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

#[derive(Clone)]
pub enum Reply {
    Text(String),
    /// Computed per request.
    Dynamic(std::sync::Arc<dyn Fn() -> String + Send + Sync>),
    /// Keep the connection open and never answer.
    Stall,
}

pub struct FakeHyprland {
    _dir: TempDir,
    socket: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    replies: Arc<Mutex<HashMap<String, Reply>>>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl FakeHyprland {
    pub fn start(replies: impl IntoIterator<Item = (&'static str, String)>) -> Self {
        let dir = TempDir::new("hypr");
        let socket = dir.path().join(".socket.sock");
        let listener = UnixListener::bind(&socket).expect("bind fake hyprland socket");
        listener.set_nonblocking(true).expect("nonblocking");
        let replies: HashMap<String, Reply> = replies
            .into_iter()
            .map(|(command, reply)| (command.to_string(), Reply::Text(reply)))
            .collect();
        let replies = Arc::new(Mutex::new(replies));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (replies, requests, stop) = (replies.clone(), requests.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut held: Vec<UnixStream> = Vec::new();
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if let Some(stalled) = serve(stream, &replies, &requests) {
                                held.push(stalled);
                            }
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(1)),
                    }
                }
            })
        };
        Self {
            _dir: dir,
            socket,
            stop,
            thread: Some(thread),
            replies,
            requests,
        }
    }

    pub fn ipc(&self) -> HyprlandIpc {
        HyprlandIpc::at(&self.socket)
    }

    pub fn set_dynamic(&self, command: &str, make: impl Fn() -> String + Send + Sync + 'static) {
        self.set(command, Reply::Dynamic(std::sync::Arc::new(make)));
    }

    pub fn set(&self, command: &str, reply: Reply) {
        self.replies
            .lock()
            .expect("replies")
            .insert(command.to_string(), reply);
    }

    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("requests").clone()
    }
}

impl Drop for FakeHyprland {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Answers one request; a stalled connection is returned so the caller keeps it open.
fn serve(
    mut stream: UnixStream,
    replies: &Mutex<HashMap<String, Reply>>,
    requests: &Mutex<Vec<String>>,
) -> Option<UnixStream> {
    stream.set_nonblocking(false).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(500)))
        .ok()?;
    let mut buf = [0u8; 512];
    let n = stream.read(&mut buf).ok()?;
    let command = String::from_utf8_lossy(&buf[..n]).to_string();
    requests.lock().expect("requests").push(command.clone());
    let reply = replies.lock().expect("replies").get(&command).cloned();
    match reply {
        Some(Reply::Text(text)) => {
            let _ = stream.write_all(text.as_bytes());
            None
        }
        Some(Reply::Dynamic(make)) => {
            let _ = stream.write_all(make().as_bytes());
            None
        }
        Some(Reply::Stall) => Some(stream),
        None => {
            let _ = stream.write_all(b"unknown request");
            None
        }
    }
}

/// A `j/clients` entry shaped like Hyprland 0.57's.
pub struct ClientSpec {
    pub address: u64,
    pub stable_id: &'static str,
    pub class: &'static str,
    pub title: &'static str,
    pub at: [i32; 2],
    pub size: [i32; 2],
    pub monitor: i64,
    pub pid: i64,
    pub fullscreen: u8,
    pub mapped: bool,
}

impl ClientSpec {
    pub fn warframe(identifier: &'static str, address: u64) -> Self {
        Self {
            address,
            stable_id: identifier,
            class: "warframe.x64.exe",
            title: "Warframe",
            at: [0, 0],
            size: [64, 48],
            monitor: 0,
            pid: 4242,
            fullscreen: 0,
            mapped: true,
        }
    }

    pub fn json(&self) -> String {
        format!(
            r#"{{"address": "{:#x}", "mapped": {}, "at": [{}, {}], "size": [{}, {}], "monitor": {}, "class": "{}", "title": "{}", "pid": {}, "fullscreen": {}, "stableId": "{}"}}"#,
            self.address,
            self.mapped,
            self.at[0],
            self.at[1],
            self.size[0],
            self.size[1],
            self.monitor,
            self.class,
            self.title,
            self.pid,
            self.fullscreen,
            self.stable_id
        )
    }
}

pub fn clients_json(clients: &[ClientSpec]) -> String {
    format!(
        "[{}]",
        clients
            .iter()
            .map(ClientSpec::json)
            .collect::<Vec<_>>()
            .join(",")
    )
}

/// A `j/monitors` entry.
pub struct MonitorSpec {
    pub id: i64,
    pub name: &'static str,
    pub size: (u32, u32),
    pub position: (i32, i32),
    pub scale: f64,
}

pub fn monitors_json(monitors: &[MonitorSpec]) -> String {
    let items: Vec<String> = monitors
        .iter()
        .map(|m| {
            format!(
                r#"{{"id": {}, "name": "{}", "width": {}, "height": {}, "x": {}, "y": {}, "scale": {}, "transform": 0, "currentFormat": "XRGB8888", "disabled": false}}"#,
                m.id, m.name, m.size.0, m.size.1, m.position.0, m.position.1, m.scale
            )
        })
        .collect();
    format!("[{}]", items.join(","))
}
