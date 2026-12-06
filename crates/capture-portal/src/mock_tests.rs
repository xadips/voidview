//! These tests use a private bus and never connect to the desktop session.
use crate::service::negotiate;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use zbus::{
    interface,
    message::Header,
    wire::{ObjectPath, OwnedObjectPath, OwnedVariant},
};

type Options = HashMap<String, OwnedVariant>;
#[derive(Default)]
struct Observed {
    started: AtomicBool,
    closed: AtomicBool,
    selected_window: AtomicBool,
    session: Mutex<String>,
    hang_close: AtomicBool,
}
struct Session(Arc<Observed>);
#[interface(name = "org.freedesktop.portal.Session")]
impl Session {
    async fn close(&self) {
        self.0.closed.store(true, Ordering::SeqCst);
        if self.0.hang_close.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    }
}
struct Portal(Arc<Observed>);
fn paths(header: &Header<'_>, options: &Options) -> (String, String) {
    let sender = header
        .sender()
        .unwrap()
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");
    let token: String = options
        .get("handle_token")
        .unwrap()
        .try_clone()
        .unwrap()
        .try_into()
        .unwrap();
    let req = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    let sess = options
        .get("session_handle_token")
        .map(|v| {
            let token: String = v.try_clone().unwrap().try_into().unwrap();
            format!("/org/freedesktop/portal/desktop/session/{sender}/{token}")
        })
        .unwrap_or_default();
    (req, sess)
}
fn respond(connection: zbus::Connection, path: String, data: Options) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        connection
            .emit_signal(
                None::<&str>,
                path.as_str(),
                "org.freedesktop.portal.Request",
                "Response",
                &(0_u32, data),
            )
            .await
            .unwrap();
    });
}
#[interface(name = "org.freedesktop.portal.ScreenCast")]
impl Portal {
    #[zbus(property)]
    fn version(&self) -> u32 {
        4
    }
    async fn create_session(
        &self,
        options: Options,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> OwnedObjectPath {
        let (req, session) = paths(&header, &options);
        connection
            .object_server()
            .at(session.as_str(), Session(Arc::clone(&self.0)))
            .await
            .unwrap();
        let mut data = Options::new();
        data.insert(
            "session_handle".into(),
            OwnedVariant::from(ObjectPath::try_from(session).unwrap()),
        );
        respond(connection.clone(), req.clone(), data);
        OwnedObjectPath::try_from(req).unwrap()
    }
    fn select_sources(
        &self,
        _session: OwnedObjectPath,
        options: Options,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> OwnedObjectPath {
        let window: u32 = options
            .get("types")
            .unwrap()
            .try_clone()
            .unwrap()
            .try_into()
            .unwrap();
        let cursor: u32 = options
            .get("cursor_mode")
            .unwrap()
            .try_clone()
            .unwrap()
            .try_into()
            .unwrap();
        let multiple: bool = options
            .get("multiple")
            .unwrap()
            .try_clone()
            .unwrap()
            .try_into()
            .unwrap();
        self.0
            .selected_window
            .store(window == 2 && cursor == 1 && !multiple, Ordering::SeqCst);
        let (req, _) = paths(&header, &options);
        respond(connection.clone(), req.clone(), Options::new());
        OwnedObjectPath::try_from(req).unwrap()
    }
    fn start(
        &self,
        session: OwnedObjectPath,
        _parent: &str,
        options: Options,
        #[zbus(header)] header: Header<'_>,
    ) -> OwnedObjectPath {
        *self.0.session.lock().unwrap() = session.to_string();
        self.0.started.store(true, Ordering::SeqCst);
        let (req, _) = paths(&header, &options);
        // Deliberately leave the picker open until the session is closed.
        OwnedObjectPath::try_from(req).unwrap()
    }
}
struct Bus(Child);
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn exercise_picker(closed_signal: bool, hang_close: bool) {
    let mut child = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut address = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let _bus = Bus(child);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let observed = Arc::new(Observed::default());
        observed.hang_close.store(hang_close, Ordering::SeqCst);
        let server = zbus::connection::Builder::address(address.trim())
            .name("org.freedesktop.portal.Desktop")
            .serve_at(
                "/org/freedesktop/portal/desktop",
                Portal(Arc::clone(&observed)),
            )
            .build()
            .await
            .unwrap();
        let client = zbus::connection::Builder::address(address.trim())
            .build()
            .await
            .unwrap();
        let portal = ashpd::desktop::screencast::Screencast::with_connection(client)
            .await
            .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn(negotiate(portal, Arc::clone(&cancel), Arc::new(|| {})));
        tokio::time::timeout(Duration::from_secs(5), async {
            while !observed.started.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(observed.selected_window.load(Ordering::SeqCst));
        if closed_signal {
            let path = observed.session.lock().unwrap().clone();
            server
                .emit_signal(
                    None::<&str>,
                    path.as_str(),
                    "org.freedesktop.portal.Session",
                    "Closed",
                    &(Options::new(),),
                )
                .await
                .unwrap();
        } else {
            cancel.store(true, Ordering::SeqCst);
        }
        assert!(
            tokio::time::timeout(Duration::from_secs(3), task)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        assert!(observed.closed.load(Ordering::SeqCst));
    });
}

#[test]
fn picker_cancellation_closes_session_on_private_bus() {
    exercise_picker(false, false);
}

#[test]
fn portal_closed_signal_ends_pending_picker() {
    exercise_picker(true, false);
}

#[test]
fn a_wedged_close_cannot_stall_cancellation() {
    exercise_picker(false, true);
}
