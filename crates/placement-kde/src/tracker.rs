use super::{Matcher, State, Window};
use std::{
    io::Write,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use zbus::{interface, message::Header};

const PATH: &str = "/io/github/xadips/voidview/KwinEvidence";
const INTERFACE: &str = "io.github.xadips.voidview.KwinEvidence";
const TIMEOUT: Duration = Duration::from_millis(500);

struct Receiver {
    owner: String,
    tx: tokio::sync::mpsc::Sender<(Instant, String)>,
    overflow: Arc<AtomicBool>,
    state: Arc<Mutex<State>>,
    binding: Arc<Binding>,
}
#[interface(name = "io.github.xadips.voidview.KwinEvidence", spawn = false)]
impl Receiver {
    #[zbus(name = "snapshot")]
    fn snapshot(&self, json: &str, #[zbus(header)] header: Header<'_>) {
        if header
            .sender()
            .is_some_and(|sender| sender.as_str() == self.owner)
            && (json.len() > 65536 || self.tx.try_send((Instant::now(), json.to_owned())).is_err())
        {
            self.overflow.store(true, Ordering::Release);
            self.binding.fail_if_pinned();
            *self.state.lock().unwrap() = State::Pending;
        }
    }
}

struct Binding {
    strict: bool,
    pinned: AtomicBool,
    failed: AtomicBool,
}
impl Binding {
    fn fail_if_pinned(&self) {
        if self.strict && self.pinned.load(Ordering::Acquire) {
            self.failed.store(true, Ordering::Release);
        }
    }
}

/// Owns the KWin session connection and joins its worker on stop or drop.
pub struct Tracker {
    state: Arc<Mutex<State>>,
    binding: Arc<Binding>,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}
impl Tracker {
    /// A tracker is bound to one selected portal node for its entire lifetime.
    pub fn start(
        media_name: &str,
        alive: impl Fn() -> bool + Send + 'static,
    ) -> Result<Self, &'static str> {
        let matcher = Matcher::new(media_name).ok_or("unsupported KWin node name")?;
        Self::start_matcher(matcher, alive)
    }
    /// Starts before the portal picker and fails permanently on an ambiguous or lost binding.
    pub fn start_warframe(alive: impl Fn() -> bool + Send + 'static) -> Result<Self, &'static str> {
        Self::start_matcher(Matcher::discovery(), alive)
    }
    fn start_matcher(
        matcher: Matcher,
        alive: impl Fn() -> bool + Send + 'static,
    ) -> Result<Self, &'static str> {
        let binding = Arc::new(Binding {
            strict: matcher.strict,
            pinned: AtomicBool::new(false),
            failed: AtomicBool::new(false),
        });
        let worker_binding = binding.clone();
        let state = Arc::new(Mutex::new(State::Pending));
        let worker_state = state.clone();
        let (stop, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("kwin-placement".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                if let Ok(runtime) = runtime {
                    runtime.block_on(run(
                        matcher,
                        worker_state.clone(),
                        rx,
                        alive,
                        worker_binding.clone(),
                    ));
                }
                *worker_state.lock().unwrap() = if worker_binding.failed.load(Ordering::Acquire) {
                    State::BindingFailed
                } else {
                    State::Unsupported
                };
            })
            .map_err(|_| "failed to start KWin tracker")?;
        Ok(Self {
            state,
            binding,
            stop: Some(stop),
            thread: Some(thread),
        })
    }
    pub fn latest(&self) -> State {
        if self.binding.failed.load(Ordering::Acquire) {
            return State::BindingFailed;
        }
        let state = self.state.lock().unwrap().clone();
        if matches!(&state, State::Available(e) if e.observed_at.elapsed() > Duration::from_millis(250))
        {
            self.binding.fail_if_pinned();
            if self.binding.failed.load(Ordering::Acquire) {
                State::BindingFailed
            } else {
                State::Pending
            }
        } else {
            state
        }
    }
    pub fn stop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        *self.state.lock().unwrap() = State::Unsupported;
    }
}
impl Drop for Tracker {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn run(
    matcher: Matcher,
    state: Arc<Mutex<State>>,
    stop: mpsc::Receiver<()>,
    alive: impl Fn() -> bool,
    binding: Arc<Binding>,
) {
    let result = tokio::time::timeout(TIMEOUT, zbus::Connection::session()).await;
    let Ok(Ok(connection)) = result else { return };
    run_on_connection(connection, matcher, state, stop, alive, binding).await;
}

async fn run_on_connection(
    connection: zbus::Connection,
    mut matcher: Matcher,
    state: Arc<Mutex<State>>,
    mut stop: mpsc::Receiver<()>,
    alive: impl Fn() -> bool,
    binding: Arc<Binding>,
) {
    let Ok(Ok(bus)) = tokio::time::timeout(TIMEOUT, zbus::fdo::DBusProxy::new(&connection)).await
    else {
        return;
    };
    let Ok(Ok(owner)) = tokio::time::timeout(
        TIMEOUT,
        bus.get_name_owner("org.kde.KWin".try_into().unwrap()),
    )
    .await
    else {
        return;
    };
    let owner = owner.to_string();
    let Some(destination) = connection.unique_name().map(ToString::to_string) else {
        return;
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let overflow = Arc::new(AtomicBool::new(false));
    if connection
        .object_server()
        .at(
            PATH,
            Receiver {
                owner: owner.clone(),
                tx,
                overflow: overflow.clone(),
                state: state.clone(),
                binding: binding.clone(),
            },
        )
        .await
        .is_err()
    {
        return;
    }
    let Ok(mut file) = tempfile::NamedTempFile::new() else {
        return;
    };
    let Some(path) = file.path().to_str().map(str::to_owned) else {
        return;
    };
    let plugin = file
        .path()
        .file_stem()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let Ok(Ok(proxy)) = tokio::time::timeout(
        TIMEOUT,
        zbus::Proxy::new(
            &connection,
            owner.as_str(),
            "/Scripting",
            "org.kde.kwin.Scripting",
        ),
    )
    .await
    else {
        return;
    };
    if file
        .write_all(script(&destination, matcher.desktop.as_deref(), &owner, &plugin).as_bytes())
        .is_err()
        || file.flush().is_err()
    {
        return;
    }
    if stop.try_recv().is_ok() || !alive() {
        return;
    }
    let loaded: Result<Result<i32, _>, _> = tokio::time::timeout(
        TIMEOUT,
        proxy.call("loadScript", &(path.as_str(), plugin.as_str())),
    )
    .await;
    if let Ok(Ok(id)) = loaded
        && id >= 0
        && stop.try_recv().is_err()
        && alive()
    {
        let object = format!("/Scripting/Script{id}");
        let run = async {
            let stop = &mut stop;
            let p = zbus::Proxy::new(
                &connection,
                owner.as_str(),
                object.as_str(),
                "org.kde.kwin.Script",
            )
            .await?;
            if stop.try_recv().is_ok() || !alive() {
                return Ok(false);
            }
            p.call::<_, _, ()>("run", &()).await.map(|()| true)
        };
        if matches!(tokio::time::timeout(TIMEOUT, run).await, Ok(Ok(true))) {
            let mut watch = Watch {
                matcher: &mut matcher,
                state: &state,
                stop: &mut stop,
                alive: &alive,
                binding: &binding,
                overflow: &overflow,
            };
            watch.run(&bus, &owner, &mut rx).await;
        }
    }
    binding.fail_if_pinned();
    *state.lock().unwrap() = if binding.failed.load(Ordering::Acquire) {
        State::BindingFailed
    } else {
        State::Pending
    };
    // Also try after a timed-out load, which may have completed remotely.
    let _: Result<Result<bool, _>, _> =
        tokio::time::timeout(TIMEOUT, proxy.call("unloadScript", &(plugin.as_str(),))).await;
}

struct Watch<'a, F> {
    matcher: &'a mut Matcher,
    state: &'a Arc<Mutex<State>>,
    stop: &'a mut mpsc::Receiver<()>,
    alive: &'a F,
    binding: &'a Arc<Binding>,
    overflow: &'a Arc<AtomicBool>,
}
impl<F: Fn() -> bool> Watch<'_, F> {
    async fn run(
        &mut self,
        bus: &zbus::fdo::DBusProxy<'_>,
        owner: &str,
        rx: &mut tokio::sync::mpsc::Receiver<(Instant, String)>,
    ) {
        let mut sequence = 0;
        let mut last_owner_check = Instant::now();
        let mut last_message = Instant::now();
        while self.stop.try_recv().is_err()
            && (self.alive)()
            && !self.overflow.load(Ordering::Acquire)
            && !self.binding.failed.load(Ordering::Acquire)
        {
            if last_message.elapsed() > Duration::from_millis(250)
                && self.matcher.pinned.is_some()
                && self.matcher.strict
            {
                self.binding.fail_if_pinned();
                break;
            }
            if last_owner_check.elapsed() >= Duration::from_millis(100) {
                let current = tokio::time::timeout(
                    TIMEOUT,
                    bus.get_name_owner("org.kde.KWin".try_into().unwrap()),
                )
                .await;
                if !matches!(current, Ok(Ok(ref name)) if name.as_str() == owner) {
                    break;
                }
                last_owner_check = Instant::now();
            }
            if let Ok(Some((received_at, json))) =
                tokio::time::timeout(Duration::from_millis(50), rx.recv()).await
            {
                if received_at.elapsed() > Duration::from_millis(250) {
                    self.matcher.geometry = None;
                    self.matcher.pixels = None;
                    *self.state.lock().unwrap() = State::Pending;
                    continue;
                }
                if let Some((received, observation)) =
                    apply_message(self.matcher, self.binding, &json, received_at, sequence)
                {
                    sequence = received;
                    last_message = received_at;
                    *self.state.lock().unwrap() = observation;
                }
            }
            if last_message.elapsed() > Duration::from_millis(250) {
                self.matcher.geometry = None;
                self.matcher.pixels = None;
                *self.state.lock().unwrap() = State::Pending;
            }
        }
    }
}

#[derive(serde::Deserialize)]
struct WireWindow {
    uuid: String,
    desktop_file_name: String,
    app_id: String,
    client: Option<super::Rect>,
    frame: Option<super::Rect>,
    output: Option<super::Output>,
    active: Option<bool>,
    minimized: Option<bool>,
    popup: Option<bool>,
}
impl WireWindow {
    fn into_window(self) -> Window {
        let empty = || super::Rect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
        };
        let complete = self.client.is_some()
            && self.frame.is_some()
            && self.output.is_some()
            && self.active.is_some()
            && self.minimized.is_some()
            && self.popup.is_some();
        Window {
            uuid: self.uuid,
            desktop_file_name: self.desktop_file_name,
            app_id: self.app_id,
            client: if complete {
                self.client.unwrap_or_else(empty)
            } else {
                empty()
            },
            frame: self.frame.unwrap_or_else(empty),
            output: self.output.unwrap_or_else(|| super::Output {
                name: String::new(),
                geometry: empty(),
                scale: 0.0,
            }),
            active: self.active.unwrap_or(false),
            minimized: self.minimized.unwrap_or(true),
            popup: self.popup.unwrap_or(true),
        }
    }
}
fn apply_message(
    matcher: &mut Matcher,
    binding: &Binding,
    json: &str,
    received_at: Instant,
    previous: u64,
) -> Option<(u64, State)> {
    let bad = |matcher: &mut Matcher| {
        matcher.geometry = None;
        matcher.pixels = None;
        binding.fail_if_pinned();
        if binding.failed.load(Ordering::Acquire) {
            State::BindingFailed
        } else {
            State::Pending
        }
    };
    let Ok((sequence, value)) = serde_json::from_str::<(u64, serde_json::Value)>(json) else {
        return Some((previous, bad(matcher)));
    };
    if sequence <= previous {
        return None;
    }
    if sequence != previous + 1 && binding.strict && binding.pinned.load(Ordering::Acquire) {
        return Some((sequence, bad(matcher)));
    }
    if value == "move" {
        matcher.geometry = None;
        return Some((sequence, State::Pending));
    }
    let Ok(windows) = serde_json::from_value::<Vec<WireWindow>>(value) else {
        return Some((sequence, bad(matcher)));
    };
    let mut observation =
        matcher.observe(windows.into_iter().map(WireWindow::into_window).collect());
    if matcher.pinned.is_some() {
        binding.pinned.store(true, Ordering::Release);
    }
    if observation == State::BindingFailed {
        binding.failed.store(true, Ordering::Release);
    }
    if let State::Available(e) = &mut observation {
        Arc::make_mut(e).observed_at = received_at;
    }
    Some((sequence, observation))
}

fn script(destination: &str, desktop: Option<&str>, owner: &str, plugin: &str) -> String {
    let destination = serde_json::to_string(destination).unwrap();
    let desktop = serde_json::to_string(&desktop.map(str::to_ascii_lowercase)).unwrap();
    let known = serde_json::to_string(&capture::matching::KNOWN_APP_IDS).unwrap();
    let owner = serde_json::to_string(owner).unwrap();
    let plugin = serde_json::to_string(plugin).unwrap();
    format!(
        r#"
var voidviewTimer = new QTimer();
var voidviewWanted = {desktop};
var voidviewKnown = {known};
var voidviewSequence = 0;
var voidviewMissed = 0;
var voidviewWindows = [];
var voidviewIdentityWindows = [];
var voidviewOutputs = [];
function voidviewSend(result) {{
    callDBus({destination}, "{PATH}", "{INTERFACE}", "snapshot", JSON.stringify([++voidviewSequence, result]), function() {{ voidviewMissed = 0; }});
}}
function voidviewInvalid() {{ voidviewSend(null); }}
function voidviewConnect(object, signal, callback) {{
    if (object && object[signal]) object[signal].connect(callback);
}}
function voidviewWatchOutput(o) {{
    if (!o || voidviewOutputs.indexOf(o) !== -1) return;
    voidviewOutputs.push(o);
    voidviewConnect(o, "geometryChanged", voidviewSnapshot);
    voidviewConnect(o, "scaleChanged", voidviewSnapshot);
    voidviewConnect(o, "transformChanged", voidviewInvalid);
}}
function voidviewWatchIdentity(w) {{
    if (voidviewIdentityWindows.indexOf(w) !== -1) return;
    voidviewIdentityWindows.push(w);
    voidviewConnect(w, "desktopFileNameChanged", voidviewSnapshot);
}}
function voidviewWatch(w) {{
    if (voidviewWindows.indexOf(w) !== -1) return;
    voidviewWindows.push(w);
    ["frameGeometryChanged", "clientGeometryChanged", "outputChanged", "activeChanged", "minimizedChanged", "desktopFileNameChanged", "windowClassChanged"].forEach(s => voidviewConnect(w, s, voidviewSnapshot));
    voidviewConnect(w, "frameGeometryAboutToChange", function() {{ voidviewSend("move"); }});
    voidviewConnect(w, "closed", voidviewInvalid);
}}
function voidviewRect(r) {{
    if (!r || ![r.x,r.y,r.width,r.height].every(n => typeof n === "number" && isFinite(n))) return null;
    return {{x:r.x,y:r.y,width:r.width,height:r.height}};
}}
function voidviewSnapshot() {{
    try {{
        const all = workspace.windowList();
        all.forEach(voidviewWatchIdentity);
        const windows = all.filter(w => {{
            const id = String(w.desktopFileName).toLowerCase();
            const base = id.endsWith(".desktop") ? id.slice(0, -8) : id;
            return voidviewKnown.indexOf(base) !== -1 && (voidviewWanted === null || id === voidviewWanted);
        }});
        const result = windows.map(w => {{
            voidviewWatch(w);
            const o = w.output;
            voidviewWatchOutput(o);
            const outputGeometry = o ? voidviewRect(o.geometry) : null;
            const output = outputGeometry && typeof o.devicePixelRatio === "number" && isFinite(o.devicePixelRatio)
                ? {{name:String(o.name),geometry:outputGeometry,scale:o.devicePixelRatio}} : null;
            return {{uuid:w.internalId ? String(w.internalId) : null,desktop_file_name:String(w.desktopFileName),app_id:String(w.resourceClass),
                client:voidviewRect(w.clientGeometry),frame:voidviewRect(w.frameGeometry),output:output,
                active:w.active,minimized:w.minimized,popup:w.popupWindow}};
        }});
        voidviewSend(result);
    }} catch (_) {{ voidviewInvalid(); }}
}}
["windowAdded", "windowRemoved", "windowActivated", "screensChanged", "currentDesktopChanged", "currentActivityChanged"].forEach(s => voidviewConnect(workspace, s, voidviewSnapshot));
voidviewTimer.interval = 100;
voidviewTimer.timeout.connect(function() {{
    if (++voidviewMissed > 20) {{
        voidviewTimer.stop();
        callDBus({owner}, "/Scripting", "org.kde.kwin.Scripting", "unloadScript", {plugin});
        return;
    }}
    voidviewSnapshot();
}});
voidviewTimer.start();
voidviewSnapshot();
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn script_is_scoped_and_data_goes_to_unique_destination() {
        let s = script(":1.42", Some("warframe.x64.exe"), ":1.1", "voidview-test");
        assert!(s.contains("\":1.42\""));
        assert!(s.contains("voidviewKnown.indexOf(base)"));
        assert!(s.contains("JSON.stringify([++voidviewSequence, result])"));
        assert!(!s.contains("caption"));
    }
    #[derive(Default)]
    struct MockState {
        destination: Option<String>,
        loads: usize,
        unloads: usize,
        runs: usize,
        cancel_on_load: Option<Arc<AtomicBool>>,
    }
    struct MockScripting(Arc<Mutex<MockState>>);
    #[interface(name = "org.kde.kwin.Scripting")]
    impl MockScripting {
        #[zbus(name = "loadScript")]
        fn load_script(&self, path: &str, _plugin: &str) -> i32 {
            let script = std::fs::read_to_string(path).unwrap();
            let quoted = script
                .split("callDBus(")
                .nth(1)
                .unwrap()
                .split(',')
                .next()
                .unwrap();
            let destination: String = serde_json::from_str(quoted).unwrap();
            let mut s = self.0.lock().unwrap();
            s.loads += 1;
            if let Some(cancel) = &s.cancel_on_load {
                cancel.store(false, Ordering::Release);
            }
            s.destination = Some(destination);
            1
        }
        #[zbus(name = "unloadScript")]
        fn unload_script(&self, _plugin: &str) -> bool {
            self.0.lock().unwrap().unloads += 1;
            true
        }
    }
    struct MockScript(Arc<Mutex<MockState>>);
    #[interface(name = "org.kde.kwin.Script")]
    impl MockScript {
        #[zbus(name = "run")]
        fn run(&self) {
            self.0.lock().unwrap().runs += 1;
        }
    }

    struct Daemon(std::process::Child);
    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn private_bus_checks_sender_events_lease_and_single_load() {
        use std::{
            io::{BufRead, BufReader},
            process::{Command, Stdio},
        };
        let mut daemon = Daemon(
            Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--print-address=1"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("dbus-daemon required"),
        );
        let mut address = String::new();
        BufReader::new(daemon.0.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let address = address.trim().to_owned();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mock = Arc::new(Mutex::new(MockState::default()));
            let service = zbus::connection::Builder::address(address.as_str())
                .name("org.kde.KWin")
                .serve_at("/Scripting", MockScripting(mock.clone()))
                .serve_at("/Scripting/Script1", MockScript(mock.clone())).build().await.unwrap();
            let client = zbus::connection::Builder::address(address.as_str()).build().await.unwrap();
            let attacker = zbus::connection::Builder::address(address.as_str()).build().await.unwrap();
            let state = Arc::new(Mutex::new(State::Pending));
            let (stop, stop_rx) = mpsc::channel();
            let worker = tokio::spawn(run_on_connection(client, Matcher::discovery(), state.clone(), stop_rx, || true, Arc::new(Binding { strict: true, pinned: AtomicBool::new(false), failed: AtomicBool::new(false) })));
            let destination = tokio::time::timeout(Duration::from_secs(2), async { loop {
                if let Some(dest) = mock.lock().unwrap().destination.clone() { break dest; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }}).await.expect("mock KWin did not load script");
            let window = r#"{"uuid":"id","desktop_file_name":"warframe.x64.exe","app_id":"warframe.x64.exe","client":{"x":0,"y":0,"width":100,"height":100},"frame":{"x":0,"y":0,"width":100,"height":100},"output":{"name":"DP-1","geometry":{"x":0,"y":0,"width":1920,"height":1080},"scale":1.0},"active":true,"minimized":false,"popup":false}"#;
            let send = |conn: &zbus::Connection, body: String| { let conn = conn.clone(); let dest = destination.clone(); async move {
                conn.call_method(Some(dest.as_str()), PATH, Some(INTERFACE), "snapshot", &(body,)).await.unwrap();
            }};
            send(&attacker, format!("[1,[{window}]]")).await;
            tokio::time::sleep(Duration::from_millis(40)).await;
            assert_eq!(*state.lock().unwrap(), State::Pending);
            send(&service, format!("[1,[{window}]]")).await;
            tokio::time::sleep(Duration::from_millis(40)).await;
            assert!(matches!(*state.lock().unwrap(), State::Available(_)));
            send(&service, "[2,\"move\"]".into()).await;
            tokio::time::sleep(Duration::from_millis(40)).await;
            assert_eq!(*state.lock().unwrap(), State::Pending);
            send(&service, format!("[3,[{window}]]")).await;
            tokio::time::sleep(Duration::from_millis(40)).await;
            assert!(matches!(*state.lock().unwrap(), State::Available(_)));
            tokio::time::sleep(Duration::from_millis(350)).await;
            assert_eq!(*state.lock().unwrap(), State::BindingFailed);
            let late = service.call_method(Some(destination.as_str()), PATH, Some(INTERFACE), "snapshot", &(format!("[4,[{window}]]"),)).await;
            assert!(late.is_err());
            assert_eq!(*state.lock().unwrap(), State::BindingFailed);
            let _ = stop.send(());
            tokio::time::timeout(Duration::from_secs(2), worker).await.unwrap().unwrap();
            {
                let m = mock.lock().unwrap();
                assert_eq!((m.loads, m.runs, m.unloads), (1, 1, 1));
            }
            let client = zbus::connection::Builder::address(address.as_str()).build().await.unwrap();
            let (stop2, rx2) = mpsc::channel();
            let binding = Arc::new(Binding { strict: true, pinned: AtomicBool::new(false), failed: AtomicBool::new(false) });
            run_on_connection(client, Matcher::discovery(), Arc::new(Mutex::new(State::Pending)), rx2, || false, binding).await;
            assert_eq!(mock.lock().unwrap().loads, 1);
            drop(stop2);
            let alive = Arc::new(AtomicBool::new(true));
            mock.lock().unwrap().cancel_on_load = Some(alive.clone());
            let client = zbus::connection::Builder::address(address.as_str()).build().await.unwrap();
            let (stop3, rx3) = mpsc::channel();
            let binding = Arc::new(Binding { strict: true, pinned: AtomicBool::new(false), failed: AtomicBool::new(false) });
            run_on_connection(client, Matcher::discovery(), Arc::new(Mutex::new(State::Pending)), rx3, move || alive.load(Ordering::Acquire), binding).await;
            drop(stop3);
            let m = mock.lock().unwrap();
            assert_eq!((m.loads, m.runs, m.unloads), (2, 1, 2));
        });
    }
    #[test]
    fn incomplete_geometry_keeps_identity_but_bad_message_fails_binding() {
        let mut matcher = Matcher::discovery();
        let binding = Binding {
            strict: true,
            pinned: AtomicBool::new(false),
            failed: AtomicBool::new(false),
        };
        let valid = r#"[1,[{"uuid":"id","desktop_file_name":"warframe.x64.exe","app_id":"warframe.x64.exe","client":null,"frame":null,"output":null,"active":true,"minimized":false,"popup":false}]]"#;
        assert_eq!(
            apply_message(&mut matcher, &binding, valid, Instant::now(), 0)
                .unwrap()
                .1,
            State::Hidden
        );
        assert!(binding.pinned.load(Ordering::Acquire));
        assert_eq!(
            apply_message(&mut matcher, &binding, "[2,null]", Instant::now(), 1)
                .unwrap()
                .1,
            State::BindingFailed
        );
        assert!(binding.failed.load(Ordering::Acquire));
    }

    #[test]
    fn a_gap_after_pinning_fails_closed_even_for_a_geometry_notification() {
        let binding = Binding {
            strict: true,
            pinned: AtomicBool::new(true),
            failed: AtomicBool::new(false),
        };
        let mut matcher = Matcher::discovery();
        let now = Instant::now();
        assert_eq!(
            apply_message(&mut matcher, &binding, r#"[2,"move"]"#, now, 1),
            Some((2, State::Pending))
        );
        assert_eq!(
            apply_message(&mut matcher, &binding, r#"[4,"move"]"#, now, 2),
            Some((4, State::BindingFailed))
        );
        assert!(binding.failed.load(Ordering::Acquire));
    }
}
