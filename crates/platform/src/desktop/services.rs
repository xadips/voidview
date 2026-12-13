//! Notifications and the explicitly requested global shortcut portal session.
use super::ActionSender;
use super::instance::Action;
use ashpd::desktop::CreateSessionOptions;
use ashpd::desktop::global_shortcuts::{BindShortcutsOptions, GlobalShortcuts, NewShortcut};
use futures_util::StreamExt;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tokio::sync::mpsc;

const SHOW_SHORTCUT: &str = "io.github.xadips.voidview.show";
const IO_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub enum Command {
    Notify,
    Reminder(String),
    BindShortcuts,
}

pub struct Services {
    commands: mpsc::Sender<Command>,
    worker: Option<JoinHandle<()>>,
}

impl Services {
    pub fn start(actions: ActionSender) -> std::io::Result<Self> {
        let (commands, mut receiver) = mpsc::channel(8);
        let worker = thread::Builder::new()
            .name("desktop-services".into())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                runtime.block_on(async move {
                    let mut shortcuts: Option<tokio::task::JoinHandle<()>> = None;
                    while let Some(command) = receiver.recv().await {
                        match command {
                            Command::Notify => {
                                tokio::spawn(notify("Voidview desktop integration is working."));
                            }
                            Command::Reminder(body) => {
                                tokio::spawn(async move {
                                    notify(&escape_markup(&body)).await;
                                });
                            }
                            Command::BindShortcuts
                                if shortcuts
                                    .as_ref()
                                    .is_none_or(tokio::task::JoinHandle::is_finished) =>
                            {
                                shortcuts = Some(tokio::spawn(portal(actions.clone())));
                            }
                            Command::BindShortcuts => (),
                        }
                    }
                    if let Some(task) = shortcuts {
                        task.abort();
                    }
                });
            })?;
        Ok(Self {
            commands,
            worker: Some(worker),
        })
    }
    pub fn send(&self, command: Command) {
        let _ = self.commands.try_send(command);
    }
}

impl Drop for Services {
    fn drop(&mut self) {
        let (replacement, _) = mpsc::channel(1);
        drop(std::mem::replace(&mut self.commands, replacement));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn escape_markup(body: &str) -> String {
    body.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

async fn notify(body: &str) {
    let result = tokio::time::timeout(
        IO_TIMEOUT,
        notify_rust::Notification::new()
            .appname("Voidview")
            .summary("Voidview")
            .body(body)
            .show_async(),
    )
    .await;
    if !matches!(result, Ok(Ok(_))) {
        tracing::warn!("desktop notification unavailable");
    }
}

async fn portal(actions: ActionSender) {
    if let Err(error) = portal_inner(actions).await {
        tracing::warn!(%error, "global shortcuts unavailable");
    }
}

async fn portal_inner(
    actions: ActionSender,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let connection = tokio::time::timeout(IO_TIMEOUT, zbus::Connection::session()).await??;
    let unique = connection
        .unique_name()
        .ok_or("session bus has no unique name")?
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");
    let session_prefix = format!("/org/freedesktop/portal/desktop/session/{unique}/");
    let portal =
        tokio::time::timeout(IO_TIMEOUT, GlobalShortcuts::with_connection(connection)).await??;
    let session = tokio::time::timeout(
        IO_TIMEOUT,
        portal.create_session(CreateSessionOptions::default()),
    )
    .await??;
    let mut closed = session.receive_closed().await?;
    let mut activated = portal.receive_activated().await?;
    let mut changed = portal.receive_shortcuts_changed().await?;
    let request = portal
        .bind_shortcuts(
            &session,
            &[NewShortcut::new(SHOW_SHORTCUT, "Show Voidview")],
            None,
            BindShortcutsOptions::default(),
        )
        .await?;
    let response = request.response()?;
    for shortcut in response.shortcuts() {
        if shortcut.id() == SHOW_SHORTCUT {
            notify(&format!(
                "Show Voidview: {}",
                shortcut.trigger_description()
            ))
            .await;
        }
    }
    loop {
        tokio::select! {
            _ = closed.next() => return Ok(()),
            event = activated.next() => match event {
                Some(event) if event.session_handle().as_str().starts_with(&session_prefix) && event.shortcut_id() == SHOW_SHORTCUT => { let _ = actions.try_send(Action::Show); }
                None => break,
                _ => (),
            },
            event = changed.next() => match event {
                Some(event) if event.session_handle().as_str().starts_with(&session_prefix) => {
                    for shortcut in event.shortcuts() {
                        if shortcut.id() == SHOW_SHORTCUT { notify(&format!("Show Voidview: {}", shortcut.trigger_description())).await; }
                    }
                }
                None => break,
                _ => (),
            },
        }
    }
    let _ = tokio::time::timeout(IO_TIMEOUT, session.close()).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn reminder_markup_is_escaped() {
        assert_eq!(super::escape_markup("A & <b>"), "A &amp; &lt;b&gt;");
    }

    use super::*;
    use crate::desktop::action_channel;
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Stdio};
    use std::sync::{Arc, Mutex};
    use zbus::{
        Connection, interface,
        message::Header,
        wire::{ObjectPath, OwnedVariant, Str},
    };

    type Props = HashMap<String, OwnedVariant>;
    #[derive(Default)]
    struct State {
        session: String,
        ids: Vec<String>,
        notices: Vec<String>,
        bind_count: usize,
    }
    struct Portal(Arc<Mutex<State>>);

    fn request_paths(header: &Header<'_>, options: &Props) -> (String, String) {
        let sender = header
            .sender()
            .unwrap()
            .as_str()
            .trim_start_matches(':')
            .replace('.', "_");
        let handle: &str = options["handle_token"].downcast_ref().unwrap();
        let session: &str = options
            .get("session_handle_token")
            .and_then(|value| value.downcast_ref().ok())
            .unwrap_or("");
        (
            format!("/org/freedesktop/portal/desktop/request/{sender}/{handle}"),
            format!("/org/freedesktop/portal/desktop/session/{sender}/{session}"),
        )
    }

    #[interface(name = "org.freedesktop.portal.GlobalShortcuts")]
    impl Portal {
        async fn create_session(
            &self,
            options: Props,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> zbus::fdo::Result<ObjectPath<'static>> {
            let (request, session) = request_paths(&header, &options);
            self.0.lock().unwrap().session = session.clone();
            let mut result = Props::new();
            result.insert(
                "session_handle".into(),
                OwnedVariant::from(Str::from(session)),
            );
            connection
                .emit_signal(
                    None::<&str>,
                    request.as_str(),
                    "org.freedesktop.portal.Request",
                    "Response",
                    &(0u32, result),
                )
                .await
                .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?;
            Ok(ObjectPath::try_from(request).unwrap())
        }
        async fn bind_shortcuts(
            &self,
            _session: ObjectPath<'_>,
            shortcuts: Vec<(String, Props)>,
            _parent: &str,
            options: Props,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> zbus::fdo::Result<ObjectPath<'static>> {
            let (request, _) = request_paths(&header, &options);
            {
                let mut state = self.0.lock().unwrap();
                state.ids = shortcuts.into_iter().map(|(id, _)| id).collect();
                state.bind_count += 1;
            }
            connection
                .emit_signal(
                    None::<&str>,
                    request.as_str(),
                    "org.freedesktop.portal.Request",
                    "Response",
                    &(0u32, Props::new()),
                )
                .await
                .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?;
            Ok(ObjectPath::try_from(request).unwrap())
        }
        #[zbus(property)]
        fn version(&self) -> u32 {
            1
        }
    }
    struct Notifications(Arc<Mutex<State>>);
    #[interface(name = "org.freedesktop.Notifications")]
    impl Notifications {
        #[expect(
            clippy::too_many_arguments,
            reason = "the D-Bus notification protocol defines eight fields"
        )]
        fn notify(
            &self,
            _app: &str,
            _id: u32,
            _icon: &str,
            _summary: &str,
            body: &str,
            _actions: Vec<String>,
            _hints: Props,
            _timeout: i32,
        ) -> u32 {
            self.0.lock().unwrap().notices.push(body.into());
            1
        }
    }
    struct Bus(Child);
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn bus_config(root: &std::path::Path) -> String {
        format!(
            r#"<busconfig><type>session</type><listen>unix:path={}/bus</listen><policy context="default"><allow own="*"/><allow send_destination="*"/><allow eavesdrop="true"/></policy></busconfig>"#,
            root.display()
        )
    }

    fn fixture_address_matches(address: &str, root: &std::path::Path) -> bool {
        let expected = format!("unix:path={}/bus", root.display());
        let Some(suffix) = address.strip_prefix(&expected) else {
            return false;
        };
        suffix.is_empty()
            || suffix.strip_prefix(",guid=").is_some_and(|guid| {
                guid.len() == 32 && guid.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
    }

    fn private_bus_child() -> bool {
        use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
        let Some(root) =
            std::env::var_os("VOIDVIEW_DESKTOP_TEST_BUS").map(std::path::PathBuf::from)
        else {
            return false;
        };
        let Some(address) =
            std::env::var_os("DBUS_SESSION_BUS_ADDRESS").and_then(|value| value.into_string().ok())
        else {
            return false;
        };
        if root.parent() != Some(std::path::Path::new("/tmp"))
            || std::env::var_os("HOME").as_deref() != Some(root.as_os_str())
            || !fixture_address_matches(&address, &root)
        {
            return false;
        }
        let socket = root.join("bus");
        let uid = rustix::process::geteuid().as_raw();
        let root_ok = std::fs::symlink_metadata(&root).is_ok_and(|meta| {
            meta.is_dir() && meta.uid() == uid && meta.permissions().mode() & 0o077 == 0
        });
        let socket_ok = std::fs::symlink_metadata(&socket)
            .is_ok_and(|meta| meta.file_type().is_socket() && meta.uid() == uid);
        let config_ok = std::fs::read_to_string(root.join("bus.conf"))
            .is_ok_and(|text| text == bus_config(&root));
        root_ok && socket_ok && config_ok
    }

    #[test]
    fn inherited_selector_does_not_trust_a_foreign_bus_address() {
        let root = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "desktop::services::tests::mock_portal_and_notifications",
                "--nocapture",
            ])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root.path())
            .env("VOIDVIEW_DESKTOP_TEST_BUS", "1")
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                "unix:path=/nonexistent-private-bus",
            )
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("invalid private bus fixture"));
        let root = std::path::Path::new("/tmp/fixture");
        assert!(fixture_address_matches("unix:path=/tmp/fixture/bus", root));
        assert!(fixture_address_matches(
            "unix:path=/tmp/fixture/bus,guid=0123456789abcdef0123456789abcdef",
            root
        ));
        assert!(!fixture_address_matches(
            "unix:path=/tmp/fixture/bus,path=/run/user/1/bus",
            root
        ));
        assert!(!fixture_address_matches(
            "unix:path=/tmp/fixture/bus;unix:path=/run/user/1/bus",
            root
        ));
    }

    #[test]
    fn mock_portal_and_notifications() {
        if std::env::var_os("VOIDVIEW_DESKTOP_TEST_BUS").is_some() {
            assert!(private_bus_child(), "invalid private bus fixture");
        } else {
            use std::os::unix::fs::PermissionsExt;
            let root = tempfile::Builder::new()
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir_in("/tmp")
                .unwrap();
            let config = root.path().join("bus.conf");
            std::fs::write(&config, bus_config(root.path())).unwrap();
            let mut daemon = std::process::Command::new("dbus-daemon")
                .arg("--config-file")
                .arg(&config)
                .args(["--nofork", "--print-address=1"])
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .env_remove("WAYLAND_SOCKET")
                .env_remove("XDG_RUNTIME_DIR")
                .env_remove("XDG_CURRENT_DESKTOP")
                .env_remove("DBUS_SESSION_BUS_ADDRESS")
                .env_remove("DBUS_STARTER_ADDRESS")
                .env_remove("XAUTHORITY")
                .env_remove("XDG_SESSION_TYPE")
                .env("HOME", root.path())
                .env("XDG_CONFIG_HOME", root.path().join("config"))
                .env("XDG_DATA_HOME", root.path().join("data"))
                .env("XDG_CACHE_HOME", root.path().join("cache"))
                .env("XDG_STATE_HOME", root.path().join("state"))
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let mut address = String::new();
            BufReader::new(daemon.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            let _bus = Bus(daemon);
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "desktop::services::tests::mock_portal_and_notifications",
                    "--nocapture",
                ])
                .env("DBUS_SESSION_BUS_ADDRESS", address.trim())
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .env_remove("WAYLAND_SOCKET")
                .env_remove("XDG_RUNTIME_DIR")
                .env_remove("XDG_CURRENT_DESKTOP")
                .env_remove("DBUS_STARTER_ADDRESS")
                .env_remove("XAUTHORITY")
                .env_remove("XDG_SESSION_TYPE")
                .env("HOME", root.path())
                .env("XDG_CONFIG_HOME", root.path().join("config"))
                .env("XDG_DATA_HOME", root.path().join("data"))
                .env("XDG_CACHE_HOME", root.path().join("cache"))
                .env("XDG_STATE_HOME", root.path().join("state"))
                .env("VOIDVIEW_DESKTOP_TEST_BUS", root.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "child test was not run"
            );
            return;
        }
        let (actions, _received) = action_channel(8);
        let services = Services::start(actions).unwrap();
        services.send(Command::Notify);
        services.send(Command::BindShortcuts);
        std::thread::sleep(Duration::from_millis(100));
        drop(services);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let state = Arc::new(Mutex::new(State::default()));
            let service = zbus::connection::Builder::session()
                .name("org.freedesktop.portal.Desktop")
                .name("org.freedesktop.Notifications")
                .serve_at("/org/freedesktop/portal/desktop", Portal(state.clone()))
                .serve_at(
                    "/org/freedesktop/Notifications",
                    Notifications(state.clone()),
                )
                .build()
                .await
                .unwrap();
            let (actions, mut received) = action_channel(8);
            let services = Services::start(actions).unwrap();
            services.send(Command::BindShortcuts);
            tokio::time::timeout(Duration::from_secs(5), async {
                while state.lock().unwrap().ids.is_empty() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            services.send(Command::BindShortcuts);
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(state.lock().unwrap().bind_count, 1);
            let session = state.lock().unwrap().session.clone();
            assert_eq!(state.lock().unwrap().ids, [SHOW_SHORTCUT]);
            let path = ObjectPath::try_from(session).unwrap();
            let mut shortcut = Props::new();
            shortcut.insert(
                "description".into(),
                OwnedVariant::from(Str::from("Show Voidview")),
            );
            shortcut.insert(
                "trigger_description".into(),
                OwnedVariant::from(Str::from("Super+V")),
            );
            service
                .emit_signal(
                    None::<&str>,
                    "/org/freedesktop/portal/desktop",
                    "org.freedesktop.portal.GlobalShortcuts",
                    "ShortcutsChanged",
                    &(path.clone(), vec![(SHOW_SHORTCUT, shortcut)]),
                )
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(2), async {
                while !state
                    .lock()
                    .unwrap()
                    .notices
                    .iter()
                    .any(|notice| notice.contains("Super+V"))
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            service
                .emit_signal(
                    None::<&str>,
                    "/org/freedesktop/portal/desktop",
                    "org.freedesktop.portal.GlobalShortcuts",
                    "Activated",
                    &(path.clone(), SHOW_SHORTCUT, 0u64, Props::new()),
                )
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(2), async {
                while !matches!(received.try_recv(), Ok(Action::Show)) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            notify("Mock notification").await;
            assert!(
                state
                    .lock()
                    .unwrap()
                    .notices
                    .iter()
                    .any(|body| body == "Mock notification")
            );
            service
                .emit_signal(
                    None::<&str>,
                    path.as_str(),
                    "org.freedesktop.portal.Session",
                    "Closed",
                    &(Props::new(),),
                )
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            services.send(Command::BindShortcuts);
            tokio::time::timeout(Duration::from_secs(5), async {
                while state.lock().unwrap().bind_count != 2 {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            drop(services);
        });
    }
}
