use std::collections::{HashSet, VecDeque};
use std::fs::File;
use std::io::Read;
use std::time::Duration;

use capture::matching::{cmdline_is_warframe, comm_is_warframe};
use capture::{
    CaptureError, GameWindow, GameWindowSource, LogicalRect, OutputInfo, Scale120, WindowHandle,
};
use rustix::fs::{Mode, OFlags, open as open_file, openat};
use x11rb::connection::Connection as _;
use x11rb::errors::ReplyError;
use x11rb::protocol::ErrorKind;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::res::{ClientIdMask, ClientIdSpec, ConnectionExt as _};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, GetGeometryReply, MapState, Visualid, Window, WindowClass,
};

use crate::connection::{Connection, open, reply_error, request_error, set_timeout};
use crate::grab::X11Capture;

const DISCOVERY_TIMEOUT: Duration = Duration::from_millis(250);
const MAX_DEPTH: usize = 8;
const MAX_WINDOWS: usize = 256;
const MIN_GAME_EDGE: u16 = 100;

x11rb::atom_manager! {
    pub(crate) Atoms: AtomsCookie {
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST_STACKING,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_FULLSCREEN,
        GAMESCOPE_FOCUSED_WINDOW,
        GAMESCOPE_XWAYLAND_SERVER_ID,
        GAMESCOPE_PID,
    }
}

/// XID and the X server’s local client PID.
pub type WindowIdentity = (u32, Option<u32>);

pub fn identity(game: &GameWindow) -> Option<WindowIdentity> {
    match game.handle {
        WindowHandle::X11 { window } if window > 1 => Some((window, game.pid)),
        _ => None,
    }
}

pub(crate) struct DescribedWindow {
    pub(crate) game: GameWindow,
    pub(crate) geometry: GetGeometryReply,
    pub(crate) visual: Visualid,
    pub(crate) process_start: u64,
}

pub struct X11Source {
    pub(crate) connection: Connection,
    pub(crate) screen: usize,
    pub(crate) atoms: Atoms,
    display: Option<String>,
}

impl X11Source {
    pub fn connect() -> Result<Self, CaptureError> {
        let display =
            std::env::var("DISPLAY").map_err(|_| CaptureError::Unsupported("no X11 display"))?;
        Self::connect_display(&display)
    }

    /// Connect to the game Xwayland server in a Gamescope session.
    pub fn connect_gamescope() -> Result<Self, CaptureError> {
        let display = std::env::var("DISPLAY")
            .map_err(|_| CaptureError::Unsupported("no Gamescope X11 display"))?;
        let game_display = std::env::var("STEAM_GAME_DISPLAY_0").ok();
        Self::connect_gamescope_displays(&display, game_display.as_deref())
    }

    /// Select only displays advertising Gamescope's server identifier.
    pub fn connect_gamescope_displays(
        display: &str,
        game_display: Option<&str>,
    ) -> Result<Self, CaptureError> {
        let source = Self::connect_display(display)?;
        let id = source.gamescope_server_id()?;
        if id == 0
            && let Some(game_display) = game_display.filter(|name| *name != display)
        {
            let game = Self::connect_display(game_display)?;
            if game.gamescope_server_id()? == 0 {
                return Err(CaptureError::Unsupported("invalid Gamescope game display"));
            }
            let root_pid = source.gamescope_pid()?;
            let game_pid = game.gamescope_pid()?;
            if root_pid
                .zip(game_pid)
                .is_some_and(|(root, game)| root != game)
            {
                return Err(CaptureError::Unsupported(
                    "Gamescope displays have different owners",
                ));
            }
            return Ok(game);
        }
        Ok(source)
    }

    fn gamescope_server_id(&self) -> Result<u32, CaptureError> {
        self.scalar(
            self.root(),
            self.atoms.GAMESCOPE_XWAYLAND_SERVER_ID,
            AtomEnum::CARDINAL,
        )?
        .ok_or(CaptureError::Unsupported(
            "display is not Gamescope Xwayland",
        ))
    }

    fn gamescope_pid(&self) -> Result<Option<u32>, CaptureError> {
        self.scalar(self.root(), self.atoms.GAMESCOPE_PID, AtomEnum::CARDINAL)
    }

    /// Connect to an explicitly selected local X server.
    pub fn connect_display(display: &str) -> Result<Self, CaptureError> {
        Self::open(Some(display), DISCOVERY_TIMEOUT)
    }

    pub(crate) fn open(display: Option<&str>, timeout: Duration) -> Result<Self, CaptureError> {
        let (connection, screen) = open(display, timeout)?;
        let atoms = Atoms::new(&connection)
            .map_err(request_error)?
            .reply()
            .map_err(reply_error)?;
        Ok(Self {
            connection,
            screen,
            atoms,
            display: display.map(str::to_owned),
        })
    }

    pub fn capture_backend(&self) -> X11Capture {
        X11Capture::for_display(self.display.clone())
    }

    pub fn foreground(&self) -> Result<Option<GameWindow>, CaptureError> {
        set_timeout(&self.connection, DISCOVERY_TIMEOUT)?;
        self.foreground_inner()
    }

    pub(crate) fn foreground_inner(&self) -> Result<Option<GameWindow>, CaptureError> {
        let root = self.root();
        let focus = self
            .connection
            .get_input_focus()
            .map_err(request_error)?
            .reply()
            .map_err(reply_error)?
            .focus;
        if focus <= 1 || focus == root {
            return Ok(None);
        }
        let active = self.scalar(root, self.atoms._NET_ACTIVE_WINDOW, AtomEnum::WINDOW)?;
        let mut current = focus;
        for _ in 0..MAX_DEPTH {
            if let Some(window) = self.describe(current)? {
                return Ok(Some(window.game));
            }
            // A Wine virtual desktop can have focus on its container while the game is a child.
            // Restrict that walk to a Wine desktop container in the actual focus ancestry.
            if (current == focus || Some(current) == active) && self.is_wine_desktop(current)? {
                return self.find_descendants([current], MAX_DEPTH);
            }
            let Some(tree) = window_reply(
                self.connection
                    .query_tree(current)
                    .map_err(request_error)?
                    .reply(),
            )?
            else {
                break;
            };
            current = tree.parent;
            if current <= 1 || current == root {
                break;
            }
        }
        Ok(None)
    }

    pub(crate) fn root(&self) -> Window {
        self.connection.setup().roots[self.screen].root
    }

    pub(crate) fn describe(&self, window: Window) -> Result<Option<DescribedWindow>, CaptureError> {
        if window <= 1 || window == self.root() {
            return Ok(None);
        }
        let Some(app_id) = self.game_class(window)? else {
            return Ok(None);
        };
        let attrs = self
            .connection
            .get_window_attributes(window)
            .map_err(request_error)?;
        let geometry = self
            .connection
            .get_geometry(window)
            .map_err(request_error)?;
        let Some(attrs) = window_reply(attrs.reply())? else {
            return Ok(None);
        };
        let Some(geometry) = window_reply(geometry.reply())? else {
            return Ok(None);
        };
        if attrs.class != WindowClass::INPUT_OUTPUT
            || attrs.map_state != MapState::VIEWABLE
            || geometry.root != self.root()
            || geometry.width < MIN_GAME_EDGE
            || geometry.height < MIN_GAME_EDGE
        {
            return Ok(None);
        }
        let coords = self
            .connection
            .translate_coordinates(window, self.root(), 0, 0)
            .map_err(request_error)?;
        let Some((pid, process_start)) = self.game_process(window)? else {
            return Ok(None);
        };
        let state = self
            .connection
            .get_property(
                false,
                window,
                self.atoms._NET_WM_STATE,
                AtomEnum::ATOM,
                0,
                32,
            )
            .map_err(request_error)?;
        let Some(coords) = window_reply(coords.reply())? else {
            return Ok(None);
        };
        if !coords.same_screen {
            return Ok(None);
        }
        let rect = LogicalRect::new(
            i32::from(coords.dst_x),
            i32::from(coords.dst_y),
            u32::from(geometry.width),
            u32::from(geometry.height),
        );
        let fullscreen = window_reply(state.reply())?
            .and_then(|state| {
                state
                    .value32()
                    .map(|mut atoms| atoms.any(|atom| atom == self.atoms._NET_WM_STATE_FULLSCREEN))
            })
            .unwrap_or(false);
        let Some(output) = self.output_for(rect)? else {
            return Ok(None);
        };
        Ok(Some(DescribedWindow {
            game: GameWindow {
                handle: WindowHandle::X11 { window },
                app_id: app_id.to_owned(),
                title: "Warframe".into(),
                pid: Some(pid),
                logical_rect: rect,
                fullscreen: fullscreen || rect == output.logical_rect,
                output,
            },
            geometry,
            visual: attrs.visual,
            process_start,
        }))
    }

    pub(crate) fn game_process(&self, window: Window) -> Result<Option<(u32, u64)>, CaptureError> {
        Ok(self
            .client_pid(window)?
            .and_then(|pid| warframe_process_start(pid).map(|start| (pid, start))))
    }

    fn client_pid(&self, window: Window) -> Result<Option<u32>, CaptureError> {
        let local = self
            .connection
            .res_query_client_ids(&[ClientIdSpec {
                client: window,
                mask: ClientIdMask::LOCAL_CLIENT_PID,
            }])
            .map_err(request_error)?
            .reply()
            .map_err(reply_error)?;
        let [id] = local.ids.as_slice() else {
            return Ok(None);
        };
        let [pid] = id.value.as_slice() else {
            return Ok(None);
        };
        if *pid == 0 || id.spec.mask != ClientIdMask::LOCAL_CLIENT_PID {
            return Ok(None);
        }
        let advertised = self
            .connection
            .get_property(false, window, self.atoms._NET_WM_PID, AtomEnum::ANY, 0, 1)
            .map_err(request_error)?
            .reply();
        let Some(advertised) = window_reply(advertised)? else {
            return Ok(None);
        };
        if advertised.type_ != u32::from(AtomEnum::NONE)
            && (advertised.type_ != u32::from(AtomEnum::CARDINAL)
                || advertised.value_len != 1
                || advertised.bytes_after != 0
                || advertised.value32().and_then(|mut values| values.next()) != Some(*pid))
        {
            return Ok(None);
        }
        Ok(Some(*pid))
    }

    fn scalar(
        &self,
        window: Window,
        atom: Atom,
        kind: AtomEnum,
    ) -> Result<Option<u32>, CaptureError> {
        let property = self
            .connection
            .get_property(false, window, atom, kind, 0, 1)
            .map_err(request_error)?
            .reply();
        Ok(window_reply(property)?.and_then(|property| {
            (property.value_len == 1
                && property.bytes_after == 0
                && property.type_ == u32::from(kind))
            .then(|| property.value32()?.next())
            .flatten()
        }))
    }

    fn class(&self, window: Window) -> Result<Vec<u8>, CaptureError> {
        let property = self
            .connection
            .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 64)
            .map_err(request_error)?
            .reply();
        Ok(window_reply(property)?
            .filter(|property| {
                property.bytes_after == 0
                    && property.type_ == u32::from(AtomEnum::STRING)
                    && property.format == 8
            })
            .map_or_else(Vec::new, |property| property.value))
    }

    fn game_class(&self, window: Window) -> Result<Option<&'static str>, CaptureError> {
        let class = self.class(window)?;
        Ok(class.split(|&byte| byte == 0).take(2).find_map(|part| {
            capture::matching::KNOWN_APP_IDS
                .into_iter()
                .chain(["steam_app_warframe"])
                .find(|app_id| part.eq_ignore_ascii_case(app_id.as_bytes()))
        }))
    }

    fn is_wine_desktop(&self, window: Window) -> Result<bool, CaptureError> {
        Ok(self
            .class(window)?
            .split(|&byte| byte == 0)
            .take(2)
            .any(|part| {
                part.eq_ignore_ascii_case(b"explorer.exe") || part.eq_ignore_ascii_case(b"wine")
            }))
    }

    fn output_for(&self, rect: LogicalRect) -> Result<Option<OutputInfo>, CaptureError> {
        let monitors = match self.connection.randr_get_monitors(self.root(), true) {
            Ok(cookie) => match cookie.reply() {
                Ok(reply) => reply.monitors,
                Err(ReplyError::X11Error(error)) if error.error_kind == ErrorKind::Request => {
                    return self.screen_output(rect);
                }
                Err(error) => return Err(reply_error(error)),
            },
            Err(x11rb::errors::ConnectionError::UnsupportedExtension) => {
                return self.screen_output(rect);
            }
            Err(error) => return Err(request_error(error)),
        };
        if monitors.is_empty() {
            return self.screen_output(rect);
        }
        let best = monitors
            .into_iter()
            .filter_map(|monitor| {
                let bounds = LogicalRect::new(
                    i32::from(monitor.x),
                    i32::from(monitor.y),
                    u32::from(monitor.width),
                    u32::from(monitor.height),
                );
                let overlap = rect.intersect(&bounds)?;
                let area = u64::from(overlap.width) * u64::from(overlap.height);
                Some(((area, monitor.primary), monitor.name, bounds))
            })
            .max_by_key(|(score, _, _)| *score);
        let Some((_, name, logical_rect)) = best else {
            return Ok(None);
        };
        let name = self
            .connection
            .get_atom_name(name)
            .map_err(request_error)?
            .reply()
            .map_err(reply_error)?
            .name;
        Ok(Some(OutputInfo {
            name: String::from_utf8_lossy(&name).into_owned(),
            logical_rect,
            scale: Scale120::ONE,
        }))
    }

    fn screen_output(&self, rect: LogicalRect) -> Result<Option<OutputInfo>, CaptureError> {
        let dimensions = self
            .connection
            .get_geometry(self.root())
            .map_err(request_error)?
            .reply()
            .map_err(reply_error)?;
        let logical_rect =
            LogicalRect::new(0, 0, dimensions.width.into(), dimensions.height.into());
        Ok(rect.intersect(&logical_rect).map(|_| OutputInfo {
            name: format!("X11 screen {}", self.screen),
            logical_rect,
            scale: Scale120::ONE,
        }))
    }

    fn find_descendants(
        &self,
        seeds: impl IntoIterator<Item = Window>,
        depth: usize,
    ) -> Result<Option<GameWindow>, CaptureError> {
        let mut seen = HashSet::new();
        let mut queue = VecDeque::new();
        let mut best = None;
        for seed in seeds.into_iter().take(MAX_WINDOWS) {
            if seen.insert(seed) {
                queue.push_back((seed, 0));
            }
        }
        while let Some((window, level)) = queue.pop_front() {
            if let Some(window) = self.describe(window)? {
                let candidate = window.game;
                let area = u64::from(candidate.logical_rect.width)
                    * u64::from(candidate.logical_rect.height);
                if best.as_ref().is_none_or(|(largest, _)| area > *largest) {
                    best = Some((area, candidate));
                }
            }
            if level < depth
                && seen.len() < MAX_WINDOWS
                && let Some(tree) = window_reply(
                    self.connection
                        .query_tree(window)
                        .map_err(request_error)?
                        .reply(),
                )?
            {
                for child in tree.children.into_iter().rev() {
                    if seen.insert(child) {
                        queue.push_back((child, level + 1));
                    }
                    if seen.len() == MAX_WINDOWS {
                        break;
                    }
                }
            }
        }
        Ok(best.map(|(_, game)| game))
    }
}

impl GameWindowSource for X11Source {
    fn find(&mut self) -> Result<Option<GameWindow>, CaptureError> {
        set_timeout(&self.connection, DISCOVERY_TIMEOUT)?;
        if let Some(game) = self.foreground_inner()? {
            return Ok(Some(game));
        }
        let root = self.root();
        if let Some(focused) = self.scalar(
            root,
            self.atoms.GAMESCOPE_FOCUSED_WINDOW,
            AtomEnum::CARDINAL,
        )? && let Some(game) = self.find_descendants([focused], MAX_DEPTH)?
        {
            return Ok(Some(game));
        }
        let clients = self
            .connection
            .get_property(
                false,
                root,
                self.atoms._NET_CLIENT_LIST_STACKING,
                AtomEnum::WINDOW,
                0,
                MAX_WINDOWS as u32,
            )
            .map_err(request_error)?
            .reply()
            .map_err(reply_error)?;
        if let Some(ids) = clients.value32()
            && let Some(game) =
                self.find_descendants(ids.collect::<Vec<_>>().into_iter().rev(), 0)?
        {
            return Ok(Some(game));
        }
        self.find_descendants([root], MAX_DEPTH)
    }
}

fn window_reply<T>(result: Result<T, ReplyError>) -> Result<Option<T>, CaptureError> {
    match result {
        Ok(reply) => Ok(Some(reply)),
        Err(ReplyError::X11Error(error))
            if error.error_kind == ErrorKind::Window || error.error_kind == ErrorKind::Drawable =>
        {
            Ok(None)
        }
        Err(error) => Err(reply_error(error)),
    }
}

fn warframe_process_start(pid: u32) -> Option<u64> {
    // All reads use one proc directory so a reused PID cannot mix process metadata.
    let directory = open_file(
        format!("/proc/{pid}"),
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let read = |name, limit: u64| {
        let fd = openat(
            &directory,
            name,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let mut bytes = Vec::new();
        File::from(fd)
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() as u64 <= limit).then_some(bytes)
    };
    let comm = read("comm", 64)?;
    if !comm_is_warframe(std::str::from_utf8(&comm).ok()?) {
        return None;
    }
    let cmdline = read("cmdline", 8192)?;
    if !cmdline.ends_with(&[0]) || !cmdline_is_warframe(&cmdline) {
        return None;
    }
    let stat = read("stat", 4096)?;
    // Locate the end of field 2 even if the command name includes a closing parenthesis.
    let mut fields = std::str::from_utf8(&stat)
        .ok()?
        .rsplit_once(") ")?
        .1
        .split_ascii_whitespace();
    if matches!(fields.next()?, "Z" | "X" | "x") {
        return None;
    }
    fields.nth(18)?.parse().ok()
}
