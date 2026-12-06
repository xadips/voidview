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
    events: Option<EventServer>,
}

/// The `.socket2.sock` side: accepted clients receive each emitted line in order.
struct EventServer {
    enabled: Arc<AtomicBool>,
    clients: Arc<Mutex<Vec<UnixStream>>>,
    thread: Option<JoinHandle<()>>,
}

impl EventServer {
    fn start(socket: PathBuf, stop: Arc<AtomicBool>) -> Self {
        let enabled = Arc::new(AtomicBool::new(true));
        let clients: Arc<Mutex<Vec<UnixStream>>> = Arc::new(Mutex::new(Vec::new()));
        let thread = {
            let (socket, enabled, clients) = (socket.clone(), enabled.clone(), clients.clone());
            std::thread::spawn(move || {
                let mut listener: Option<UnixListener> = None;
                while !stop.load(Ordering::SeqCst) {
                    if enabled.load(Ordering::SeqCst) {
                        if listener.is_none() {
                            let _ = std::fs::remove_file(&socket);
                            let l = UnixListener::bind(&socket).expect("bind .socket2.sock");
                            l.set_nonblocking(true).expect("nonblocking");
                            listener = Some(l);
                        }
                        if let Some(l) = &listener {
                            match l.accept() {
                                Ok((stream, _)) => {
                                    let _ = stream.set_nonblocking(false);
                                    clients.lock().expect("clients").push(stream);
                                }
                                Err(_) => std::thread::sleep(Duration::from_millis(2)),
                            }
                        }
                    } else {
                        if listener.take().is_some() {
                            let _ = std::fs::remove_file(&socket);
                        }
                        clients.lock().expect("clients").clear();
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                let _ = std::fs::remove_file(&socket);
            })
        };
        Self {
            enabled,
            clients,
            thread: Some(thread),
        }
    }
}

impl FakeHyprland {
    pub fn start(replies: impl IntoIterator<Item = (&'static str, String)>) -> Self {
        Self::start_inner(replies, false)
    }

    /// Like [`start`](Self::start), also serving `.socket2.sock` for event tests.
    pub fn start_with_events(replies: impl IntoIterator<Item = (&'static str, String)>) -> Self {
        Self::start_inner(replies, true)
    }

    fn start_inner(
        replies: impl IntoIterator<Item = (&'static str, String)>,
        with_events: bool,
    ) -> Self {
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
        let events =
            with_events.then(|| EventServer::start(dir.path().join(".socket2.sock"), stop.clone()));
        Self {
            _dir: dir,
            socket,
            stop,
            thread: Some(thread),
            replies,
            requests,
            events,
        }
    }

    pub fn ipc(&self) -> HyprlandIpc {
        HyprlandIpc::at(&self.socket)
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

    pub fn set_clients(&self, json: String) {
        self.set("j/clients", Reply::Text(json));
    }

    pub fn set_monitors(&self, json: String) {
        self.set("j/monitors", Reply::Text(json));
    }

    fn events(&self) -> &EventServer {
        self.events
            .as_ref()
            .expect("started with start_with_events")
    }

    /// Sends one event line to every connected event client.
    pub fn emit_event(&self, line: &str) {
        self.emit_raw_bytes(format!("{line}\n").as_bytes());
    }

    pub fn emit_raw_bytes(&self, bytes: &[u8]) {
        let mut clients = self.events().clients.lock().expect("clients");
        clients.retain_mut(|stream| stream.write_all(bytes).is_ok());
    }

    /// Closes the event socket and every connected client until `restore_event_socket`.
    pub fn drop_event_socket(&self) {
        let events = self.events();
        events.enabled.store(false, Ordering::SeqCst);
        events.clients.lock().expect("clients").clear();
    }

    pub fn restore_event_socket(&self) {
        self.events().enabled.store(true, Ordering::SeqCst);
    }
}

impl Drop for FakeHyprland {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(events) = &self.events {
            events.clients.lock().expect("clients").clear();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Some(t) = self.events.as_mut().and_then(|e| e.thread.take()) {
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
