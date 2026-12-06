//! niri v26.04+ cast identity and conservative placement through read-only IPC.

use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use capture::{
    LogicalRect, OutputInfo, Scale120,
    matching::{KNOWN_APP_IDS, comm_is_warframe},
};
use placement::TrackedWindow;
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{Mode, OFlags, open, openat},
    net::{self, AddressFamily, SocketAddrUnix, SocketFlags, SocketType, UCred},
};
use serde::Deserialize;

const IPC_DEADLINE: Duration = Duration::from_millis(250);
const MAX_REPLY_BYTES: usize = 1024 * 1024;

#[derive(Debug)]
pub(crate) struct NiriCapture {
    socket: PathBuf,
    proc_root: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Selection {
    cast: CastIdentity,
    process: ProcessIdentity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CastIdentity {
    peer: UCred,
    node: u32,
    session: u64,
    stream: u64,
    window: u64,
}

#[derive(Debug)]
pub(crate) struct Evidence {
    pub focused: bool,
    pub placement: Option<TrackedWindow>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unavailable;

impl NiriCapture {
    pub(crate) fn for_session() -> Option<Self> {
        let socket = PathBuf::from(std::env::var_os("NIRI_SOCKET")?);
        socket.is_absolute().then_some(Self {
            socket,
            proc_root: PathBuf::from("/proc"),
        })
    }

    pub(crate) fn supports_cast_identity(&self) -> bool {
        Ipc::connect(&self.socket)
            .and_then(|mut ipc| ipc.query(Request::Casts))
            .is_ok_and(|response| matches!(response, Response::Casts(_)))
    }

    pub(crate) fn select(&self, node_id: u32) -> Option<Selection> {
        let mut ipc = Ipc::connect(&self.socket).ok()?;
        let cast = ipc.cast_identity(node_id).ok()??;
        let window = ipc.window(&cast).ok()??;
        let process = window.process_identity(&self.proc_root)?;
        ipc.matches(&cast)
            .ok()?
            .then_some(Selection { cast, process })
    }

    pub(crate) fn verify_source(&self, selection: &Selection) -> Result<bool, Unavailable> {
        let mut ipc = Ipc::connect(&self.socket)?;
        Ok(ipc.matches(&selection.cast)?
            && ipc.window(&selection.cast)?.is_some_and(|window| {
                window.process_identity(&self.proc_root) == Some(selection.process)
            })
            && ipc.matches(&selection.cast)?)
    }

    pub(crate) fn verify(&self, selection: &Selection) -> Result<Option<Evidence>, Unavailable> {
        let mut ipc = Ipc::connect(&self.socket)?;
        if !ipc.matches(&selection.cast)? {
            return Ok(None);
        }
        let Some(window) = ipc.window(&selection.cast)? else {
            return Ok(None);
        };
        let placement = ipc.placement(&window).ok().flatten();
        let Some(current) = ipc.window(&selection.cast)? else {
            return Ok(None);
        };
        if current.process_identity(&self.proc_root) != Some(selection.process)
            || !ipc.matches(&selection.cast)?
        {
            return Ok(None);
        }
        Ok(Some(Evidence {
            focused: current.is_focused,
            placement: placement.filter(|_| current == window),
        }))
    }
}

struct Ipc {
    socket: BufReader<UnixStream>,
    peer: UCred,
    deadline: Instant,
}

impl Ipc {
    fn connect(path: &Path) -> Result<Self, Unavailable> {
        let deadline = Instant::now() + IPC_DEADLINE;
        let addr = SocketAddrUnix::new(path).map_err(|_| Unavailable)?;
        let fd = net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        )
        .map_err(|_| Unavailable)?;
        // Linux reports EAGAIN for a full AF_UNIX listen queue on nonblocking connect.
        // Fail closed rather than waiting on a compositor that is not accepting queries.
        net::connect(&fd, &addr).map_err(|_| Unavailable)?;
        let peer = net::sockopt::socket_peercred(&fd).map_err(|_| Unavailable)?;
        Ok(Self {
            socket: BufReader::new(UnixStream::from(fd)),
            peer,
            deadline,
        })
    }

    fn wait(&self, flags: PollFlags) -> Result<(), Unavailable> {
        let remaining = self
            .deadline
            .checked_duration_since(Instant::now())
            .ok_or(Unavailable)?;
        let mut fds = [PollFd::new(self.socket.get_ref(), flags)];
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: remaining.subsec_nanos().into(),
        };
        let ready = poll(&mut fds, Some(&timeout)).map_err(|_| Unavailable)?;
        (ready != 0 && fds[0].revents().intersects(flags))
            .then_some(())
            .ok_or(Unavailable)
    }

    fn query(&mut self, request: Request) -> Result<Response, Unavailable> {
        let mut bytes = request.bytes();
        while !bytes.is_empty() {
            self.wait(PollFlags::OUT)?;
            match self.socket.get_mut().write(bytes) {
                Ok(0) => return Err(Unavailable),
                Ok(count) => bytes = &bytes[count..],
                Err(error) if error.kind() == ErrorKind::WouldBlock => continue,
                Err(_) => return Err(Unavailable),
            }
        }

        let mut reply = Vec::new();
        loop {
            if self.socket.buffer().is_empty() {
                self.wait(PollFlags::IN)?;
            }
            let chunk = match self.socket.fill_buf() {
                Ok([]) => return Err(Unavailable),
                Ok(chunk) => chunk,
                Err(error) if error.kind() == ErrorKind::WouldBlock => continue,
                Err(_) => return Err(Unavailable),
            };
            let newline = chunk.iter().position(|&byte| byte == b'\n');
            let count = newline.map_or(chunk.len(), |index| index + 1);
            if reply.len() + count > MAX_REPLY_BYTES || Instant::now() >= self.deadline {
                return Err(Unavailable);
            }
            reply.extend_from_slice(&chunk[..count]);
            self.socket.consume(count);
            if newline.is_some() {
                break;
            }
        }
        serde_json::from_slice::<Result<Response, String>>(&reply)
            .map_err(|_| Unavailable)?
            .map_err(|_| Unavailable)
    }

    fn cast_identity(&mut self, node: u32) -> Result<Option<CastIdentity>, Unavailable> {
        let Response::Casts(casts) = self.query(Request::Casts)? else {
            return Err(Unavailable);
        };
        let Some(cast) = unique(
            casts
                .into_iter()
                .filter(|cast| cast.pw_node_id == Some(node)),
        ) else {
            return Ok(None);
        };
        let CastTarget::Window { id } = cast.target else {
            return Ok(None);
        };
        // niri allows dynamic targets to switch away and back between snapshots.
        // Static window casts are bound to their target and stop when it closes.
        Ok(
            (cast.kind == "PipeWire" && !cast.is_dynamic_target).then_some(CastIdentity {
                peer: self.peer,
                node,
                session: cast.session_id,
                stream: cast.stream_id,
                window: id,
            }),
        )
    }

    fn matches(&mut self, selection: &CastIdentity) -> Result<bool, Unavailable> {
        Ok(self.peer == selection.peer
            && self.cast_identity(selection.node)?.as_ref() == Some(selection))
    }

    fn window(&mut self, selection: &CastIdentity) -> Result<Option<Window>, Unavailable> {
        let Response::Windows(windows) = self.query(Request::Windows)? else {
            return Err(Unavailable);
        };
        Ok(unique(
            windows
                .into_iter()
                .filter(|window| window.id == selection.window),
        )
        .filter(Window::is_warframe))
    }

    fn placement(&mut self, window: &Window) -> Result<Option<TrackedWindow>, Unavailable> {
        if !window.is_focused || !window.is_floating || window.workspace_id.is_none() {
            return Ok(None);
        }
        let Some(layout) = window.layout.as_ref() else {
            return Ok(None);
        };
        let Some(size) = layout.full_output_size() else {
            return Ok(None);
        };
        let Response::OverviewState(overview) = self.query(Request::OverviewState)? else {
            return Err(Unavailable);
        };
        if overview.is_open {
            return Ok(None);
        }
        let Response::Workspaces(workspaces) = self.query(Request::Workspaces)? else {
            return Err(Unavailable);
        };
        let Some(workspace) = unique(
            workspaces
                .into_iter()
                .filter(|workspace| Some(workspace.id) == window.workspace_id),
        ) else {
            return Ok(None);
        };
        if !workspace.is_active || workspace.active_window_id != Some(window.id) {
            return Ok(None);
        }
        let Response::Outputs(outputs) = self.query(Request::Outputs)? else {
            return Err(Unavailable);
        };
        Ok(workspace
            .output
            .and_then(|name| outputs.get(&name)?.logical.as_ref()?.placement(name, size)))
    }
}

fn unique<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

enum Request {
    Casts,
    Windows,
    Workspaces,
    Outputs,
    OverviewState,
}

impl Request {
    fn bytes(self) -> &'static [u8] {
        match self {
            Self::Casts => b"\"Casts\"\n",
            Self::Windows => b"\"Windows\"\n",
            Self::Workspaces => b"\"Workspaces\"\n",
            Self::Outputs => b"\"Outputs\"\n",
            Self::OverviewState => b"\"OverviewState\"\n",
        }
    }
}

#[derive(Deserialize)]
enum Response {
    Casts(Vec<Cast>),
    Windows(Vec<Window>),
    Workspaces(Vec<Workspace>),
    Outputs(HashMap<String, Output>),
    OverviewState(Overview),
}

#[derive(Deserialize)]
struct Cast {
    stream_id: u64,
    session_id: u64,
    kind: String,
    target: CastTarget,
    is_dynamic_target: bool,
    pw_node_id: Option<u32>,
}

#[derive(Deserialize)]
enum CastTarget {
    Window { id: u64 },
    Output {},
    Nothing {},
}

#[derive(Deserialize, PartialEq)]
struct Window {
    id: u64,
    app_id: Option<String>,
    pid: Option<i32>,
    workspace_id: Option<u64>,
    is_focused: bool,
    is_floating: bool,
    layout: Option<WindowLayout>,
}

impl Window {
    fn process_identity(&self, proc_root: &Path) -> Option<ProcessIdentity> {
        let pid = u32::try_from(self.pid?).ok().filter(|&pid| pid != 0)?;
        ProcessIdentity::read(proc_root, pid)
    }

    fn is_warframe(&self) -> bool {
        self.app_id.as_deref().is_some_and(|app_id| {
            let id = app_id.to_ascii_lowercase();
            KNOWN_APP_IDS.contains(&id.strip_suffix(".desktop").unwrap_or(&id))
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProcessIdentity {
    pid: u32,
    started: u64,
}

impl ProcessIdentity {
    fn read(root: &Path, pid: u32) -> Option<Self> {
        // Hold one procfs directory open so both reads refer to the same PID instance.
        let dir = open(
            root.join(pid.to_string()),
            OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let read = |name, limit| {
            let fd = openat(
                &dir,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .ok()?;
            let mut value = String::new();
            File::from(fd).take(limit).read_to_string(&mut value).ok()?;
            Some(value)
        };
        let comm = read("comm", 64)?;
        if !comm_is_warframe(&comm)
            || !capture::matching::cmdline_is_warframe(read("cmdline", 8192)?.as_bytes())
        {
            return None;
        }
        let stat = read("stat", 4096)?;
        // Field 2 is parenthesized and can contain whitespace and closing parentheses.
        let mut fields = stat.rsplit_once(") ")?.1.split_ascii_whitespace();
        if matches!(fields.next()?, "Z" | "X" | "x") {
            return None;
        }
        // State is field 3 and the start time is field 22.
        let started = fields.nth(18)?.parse().ok()?;
        Some(Self { pid, started })
    }
}

#[derive(Deserialize, PartialEq)]
struct WindowLayout {
    tile_size: (f64, f64),
    window_size: (u32, u32),
    tile_pos_in_workspace_view: Option<(f64, f64)>,
    window_offset_in_tile: (f64, f64),
}

impl WindowLayout {
    fn full_output_size(&self) -> Option<(u32, u32)> {
        let (width, height) = self.window_size;
        // Tiled niri windows have no workspace-view position. For floating
        // windows niri omits animated render offsets, so this is the layout
        // target and downstream must wait for stable geometry.
        (self.tile_pos_in_workspace_view == Some((0.0, 0.0))
            && self.window_offset_in_tile == (0.0, 0.0)
            && self.tile_size == (f64::from(width), f64::from(height))
            && width > 0
            && height > 0)
            .then_some((width, height))
    }
}

#[derive(Deserialize)]
struct Overview {
    is_open: bool,
}

#[derive(Deserialize)]
struct Workspace {
    id: u64,
    output: Option<String>,
    is_active: bool,
    active_window_id: Option<u64>,
}

#[derive(Deserialize)]
struct Output {
    logical: Option<LogicalOutput>,
}

#[derive(Deserialize)]
struct LogicalOutput {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale: f64,
    transform: String,
}

impl LogicalOutput {
    fn placement(&self, name: String, window_size: (u32, u32)) -> Option<TrackedWindow> {
        let scale = Scale120::from_f64(self.scale)?;
        if self.transform != "Normal"
            || window_size != (self.width, self.height)
            || name.is_empty()
            || (self.scale - scale.as_f64()).abs() > 0.0001
        {
            return None;
        }
        let logical_rect = LogicalRect::new(self.x, self.y, self.width, self.height);
        Some(TrackedWindow {
            hyprland_address: None,
            foreign_toplevel: None,
            x11_identity: None,
            logical_rect,
            output: OutputInfo {
                name,
                logical_rect,
                scale,
            },
            fullscreen: true,
            floating: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::net::UnixListener, thread};

    const CAST: &str = r#"{"stream_id":5,"session_id":4,"kind":"PipeWire","target":{"Window":{"id":3}},"is_dynamic_target":false,"pw_node_id":2}"#;
    const GAME: &str = r#"{"id":3,"app_id":"steam_app_230410","pid":42,"workspace_id":1,"is_focused":true,"is_floating":true,"layout":{"tile_size":[1920,1080],"window_size":[1920,1080],"tile_pos_in_workspace_view":[0,0],"window_offset_in_tile":[0,0]}}"#;

    fn response(variant: &str, body: &str) -> String {
        format!("{{\"Ok\":{{\"{variant}\":{body}}}}}\n")
    }

    fn casts(body: &str) -> String {
        response("Casts", &format!("[{body}]"))
    }

    fn windows(body: &str) -> String {
        response("Windows", &format!("[{body}]"))
    }

    fn server(connections: Vec<Vec<(Request, String)>>, check: impl FnOnce(&NiriCapture)) {
        let dir = tempfile::tempdir().unwrap();
        let capture = NiriCapture {
            socket: dir.path().join("niri"),
            proc_root: dir.path().join("proc"),
        };
        write_process(&capture.proc_root, "Warframe.x64.e\n", 100);
        let listener = UnixListener::bind(&capture.socket).unwrap();
        let worker = thread::spawn(move || {
            for exchange in connections {
                let (stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut stream = BufReader::new(stream);
                for (request, reply) in exchange {
                    let mut line = Vec::new();
                    stream.read_until(b'\n', &mut line).unwrap();
                    assert_eq!(line, request.bytes());
                    if let Err(error) = stream.get_mut().write_all(reply.as_bytes()) {
                        assert!(
                            reply.len() > MAX_REPLY_BYTES && error.kind() == ErrorKind::BrokenPipe
                        );
                    }
                }
            }
        });
        check(&capture);
        worker.join().unwrap();
    }

    fn write_process(root: &Path, comm: &str, started: u64) {
        let process = root.join("42");
        std::fs::create_dir_all(&process).unwrap();
        std::fs::write(process.join("comm"), comm).unwrap();
        std::fs::write(process.join("cmdline"), b"Z:\\Warframe.x64.exe\0").unwrap();
        std::fs::write(
            process.join("stat"),
            format!("42 (name with ) spaces) R {}{started} 0", "0 ".repeat(18)),
        )
        .unwrap();
    }

    #[test]
    fn rejects_missing_or_unrelated_process_at_selection() {
        let unknown_pid = GAME.replace("\"pid\":42", "\"pid\":null");
        server(
            vec![
                vec![
                    (Request::Casts, casts(CAST)),
                    (Request::Windows, windows(&unknown_pid)),
                ],
                vec![
                    (Request::Casts, casts(CAST)),
                    (Request::Windows, windows(GAME)),
                ],
            ],
            |capture| {
                assert!(capture.select(2).is_none());
                write_process(&capture.proc_root, "unrelated\n", 100);
                assert!(capture.select(2).is_none());
            },
        );
    }

    #[test]
    fn rejects_reused_pid_on_the_same_window_and_stream() {
        server(
            vec![
                selection_exchange(),
                vec![
                    (Request::Casts, casts(CAST)),
                    (Request::Windows, windows(GAME)),
                ],
            ],
            |capture| {
                let selection = capture.select(2).unwrap();
                write_process(&capture.proc_root, "Warframe.x64.e\n", 101);
                assert!(!capture.verify_source(&selection).unwrap());
            },
        );
    }

    fn selection_exchange() -> Vec<(Request, String)> {
        vec![
            (Request::Casts, casts(CAST)),
            (Request::Windows, windows(GAME)),
            (Request::Casts, casts(CAST)),
        ]
    }

    #[test]
    fn rejects_different_cast_same_node_after_authorization() {
        let replaced = CAST.replace("\"stream_id\":5", "\"stream_id\":6");
        server(
            vec![
                selection_exchange(),
                vec![(Request::Casts, casts(&replaced))],
            ],
            |capture| {
                let selection = capture.select(2).unwrap();
                assert!(!capture.verify_source(&selection).unwrap());
            },
        );
    }

    #[test]
    fn rejects_retargeting_during_authorization_and_dynamic_casts() {
        let other_target = CAST.replace("\"id\":3", "\"id\":6");
        let dynamic = CAST.replace("false", "true");
        let output = CAST.replace(r#""Window":{"id":3}"#, r#""Output":{"name":"DP-1"}"#);
        let duplicate = format!("{CAST},{CAST}");
        server(
            vec![
                vec![
                    (Request::Casts, casts(CAST)),
                    (Request::Windows, windows(GAME)),
                    (Request::Casts, casts(&other_target)),
                ],
                vec![(Request::Casts, casts(&dynamic))],
                vec![(Request::Casts, casts(&output))],
                vec![(Request::Casts, casts(&duplicate))],
            ],
            |capture| {
                for _ in 0..4 {
                    assert!(capture.select(2).is_none());
                }
            },
        );
    }

    #[test]
    fn never_substitutes_another_window_for_the_cast_target() {
        let other_app = GAME.replace("steam_app_230410", "another-window");
        let other_window = GAME.replace("\"id\":3", "\"id\":6");
        server(
            vec![vec![
                (Request::Casts, casts(CAST)),
                (
                    Request::Windows,
                    windows(&format!("{other_app},{other_window}")),
                ),
            ]],
            |capture| assert!(capture.select(2).is_none()),
        );
    }

    #[test]
    fn oversized_or_malformed_reply_is_unavailable() {
        let oversized = format!("{}\n", " ".repeat(MAX_REPLY_BYTES));
        server(
            vec![
                selection_exchange(),
                vec![(Request::Casts, oversized)],
                vec![(
                    Request::Casts,
                    r#"{"Err":"unsupported request"}"#.to_owned() + "\n",
                )],
            ],
            |capture| {
                let selection = capture.select(2).unwrap();
                assert!(capture.verify_source(&selection).is_err());
                assert!(capture.verify_source(&selection).is_err());
            },
        );
    }

    #[test]
    fn full_output_geometry_requires_focused_active_window_with_explicit_position() {
        let tiled = GAME.replace("[0,0],\"window_offset", "null,\"window_offset");
        server(
            vec![
                selection_exchange(),
                vec![
                    (Request::Casts, casts(CAST)),
                    (Request::Windows, windows(GAME)),
                    (
                        Request::OverviewState,
                        response("OverviewState", r#"{"is_open":false}"#),
                    ),
                    (
                        Request::Workspaces,
                        response(
                            "Workspaces",
                            r#"[{"id":1,"output":"DP-1","is_active":true,"active_window_id":3}]"#,
                        ),
                    ),
                    (
                        Request::Outputs,
                        response(
                            "Outputs",
                            r#"{"DP-1":{"logical":{"x":-1920,"y":0,"width":1920,"height":1080,"scale":1.0,"transform":"Normal"}}}"#,
                        ),
                    ),
                    (Request::Windows, windows(GAME)),
                    (Request::Casts, casts(CAST)),
                ],
                vec![
                    (Request::Casts, casts(CAST)),
                    (Request::Windows, windows(&tiled)),
                    (Request::Windows, windows(&tiled)),
                    (Request::Casts, casts(CAST)),
                ],
            ],
            |capture| {
                let selection = capture.select(2).unwrap();
                let evidence = capture.verify(&selection).unwrap().unwrap();
                assert!(evidence.focused);
                assert_eq!(
                    evidence.placement.unwrap().logical_rect,
                    LogicalRect::new(-1920, 0, 1920, 1080)
                );
                let evidence = capture.verify(&selection).unwrap().unwrap();
                assert!(evidence.focused);
                assert!(evidence.placement.is_none());
            },
        );
    }
}
