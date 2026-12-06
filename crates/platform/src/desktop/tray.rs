//! StatusNotifierItem and DBusMenu on a dedicated Tokio thread.
use super::ActionSender;
use super::instance::Action;
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use zbus::{
    Connection, interface,
    wire::{ObjectPath, OwnedVariant, Str, Structure},
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";
const TIMEOUT: Duration = Duration::from_millis(800);
const ROOT_ID: i32 = 0;
const SHOW_ID: i32 = 1;
const QUIT_ID: i32 = 3;
const VERSION_ID: i32 = 4;
const ITEM_IDS: [i32; 4] = [ROOT_ID, VERSION_ID, SHOW_ID, QUIT_ID];
const MAX_GROUP_SIZE: usize = 128;

type Props = HashMap<String, OwnedVariant>;
type Layout = (i32, Props, Vec<OwnedVariant>);
type MenuEvent = (i32, String, OwnedVariant, u32);
type Pixmaps = Vec<(i32, i32, Vec<u8>)>;

// Regenerate each icon-{size}.argb from the user-provided SVG with:
// rsvg-convert -w "$size" -h "$size" crates/ui/assets/voidview-dock-icon.svg |
// python -c 'import sys; from PIL import Image; i = Image.open(sys.stdin.buffer).convert("RGBA"); r,g,b,a = i.split(); sys.stdout.buffer.write(Image.merge("RGBA", (a,r,g,b)).tobytes())'
// The output is unpremultiplied ARGB32 in network byte order, as required by StatusNotifierItem.
const ICON_32: &[u8; 32 * 32 * 4] = include_bytes!("tray/icon-32.argb");
const ICON_64: &[u8; 64 * 64 * 4] = include_bytes!("tray/icon-64.argb");

struct Item {
    actions: ActionSender,
}
#[interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    fn activate(&self, _x: i32, _y: i32) {
        let _ = self.actions.try_send(Action::Show);
    }
    fn secondary_activate(&self, _x: i32, _y: i32) {
        let _ = self.actions.try_send(Action::Show);
    }
    fn context_menu(&self, _x: i32, _y: i32) {}
    fn scroll(&self, _delta: i32, _orientation: &str) {}
    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }
    #[zbus(property)]
    fn id(&self) -> &str {
        crate::paths::APP_ID
    }
    #[zbus(property)]
    fn title(&self) -> &str {
        "Voidview"
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }
    #[zbus(property)]
    fn icon_name(&self) -> &str {
        crate::paths::APP_ID
    }
    #[zbus(property)]
    fn window_id(&self) -> u32 {
        0
    }
    #[zbus(property)]
    fn icon_pixmap(&self) -> Pixmaps {
        vec![(32, 32, ICON_32.to_vec()), (64, 64, ICON_64.to_vec())]
    }
    #[zbus(property)]
    fn overlay_icon_name(&self) -> &str {
        ""
    }
    #[zbus(property)]
    fn overlay_icon_pixmap(&self) -> Pixmaps {
        Vec::new()
    }
    #[zbus(property)]
    fn attention_icon_name(&self) -> &str {
        ""
    }
    #[zbus(property)]
    fn attention_icon_pixmap(&self) -> Pixmaps {
        Vec::new()
    }
    #[zbus(property)]
    fn attention_movie_name(&self) -> &str {
        ""
    }
    #[zbus(property)]
    fn tool_tip(&self) -> (&str, Pixmaps, &str, &str) {
        (
            crate::paths::APP_ID,
            Vec::new(),
            "Voidview",
            "Open Voidview",
        )
    }
    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'static> {
        ObjectPath::try_from(MENU_PATH).expect("menu path")
    }
}

struct Menu {
    actions: ActionSender,
    version_label: String,
}

impl Menu {
    fn new(actions: ActionSender, build_id: &str) -> Self {
        Self {
            actions,
            version_label: format!("Voidview {build_id}"),
        }
    }

    fn properties(&self, id: i32) -> Props {
        let mut props = Props::new();
        if let Some(label) = match id {
            VERSION_ID => Some(self.version_label.as_str()),
            SHOW_ID => Some("Show Voidview"),
            QUIT_ID => Some("Quit"),
            _ => None,
        } {
            props.insert("label".into(), OwnedVariant::from(Str::from(label)));
        } else if id == ROOT_ID {
            props.insert(
                "children-display".into(),
                OwnedVariant::from(Str::from("submenu")),
            );
        }
        if id == VERSION_ID {
            props.insert("enabled".into(), OwnedVariant::from(false));
            props.insert("visible".into(), OwnedVariant::from(true));
        }
        props
    }

    fn layout(&self, id: i32, depth: i32) -> Layout {
        let children = if id == ROOT_ID && depth != 0 {
            ITEM_IDS
                .into_iter()
                .filter(|id| *id != ROOT_ID)
                .map(|id| {
                    let item: Layout = (id, self.properties(id), Vec::new());
                    OwnedVariant::try_from(Structure::from(item)).expect("static menu layout")
                })
                .collect()
        } else {
            Vec::new()
        };
        (id, self.properties(id), children)
    }

    fn dispatch_event(&self, id: i32, event_id: &str) {
        if event_id != "clicked" {
            return;
        }
        let action = match id {
            SHOW_ID => Action::Show,
            QUIT_ID => Action::Quit,
            _ => return,
        };
        let _ = self.actions.try_send(action);
    }
}

fn group_id_errors(ids: impl ExactSizeIterator<Item = i32>) -> zbus::fdo::Result<Vec<i32>> {
    let count = ids.len();
    if count > MAX_GROUP_SIZE {
        return Err(zbus::fdo::Error::InvalidArgs(
            "menu request too large".into(),
        ));
    }
    let unknown: Vec<_> = ids.filter(|id| !ITEM_IDS.contains(id)).collect();
    if count != 0 && unknown.len() == count {
        return Err(zbus::fdo::Error::InvalidArgs("unknown menu item".into()));
    }
    Ok(unknown)
}

#[interface(name = "com.canonical.dbusmenu")]
impl Menu {
    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> zbus::fdo::Result<(u32, Layout)> {
        if !ITEM_IDS.contains(&parent_id) {
            return Err(zbus::fdo::Error::InvalidArgs("unknown menu item".into()));
        }
        Ok((1, self.layout(parent_id, recursion_depth)))
    }
    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        names: Vec<String>,
    ) -> zbus::fdo::Result<Vec<(i32, Props)>> {
        if ids.len() > MAX_GROUP_SIZE
            || names.len() > MAX_GROUP_SIZE
            || names.iter().any(|name| name.len() > 128)
        {
            return Err(zbus::fdo::Error::InvalidArgs(
                "menu request too large".into(),
            ));
        }
        Ok(ITEM_IDS
            .into_iter()
            .filter(|id| ids.contains(id))
            .map(|id| {
                let mut props = self.properties(id);
                if !names.is_empty() {
                    props.retain(|key, _| names.contains(key));
                }
                (id, props)
            })
            .collect())
    }
    fn get_property(&self, id: i32, name: &str) -> zbus::fdo::Result<OwnedVariant> {
        self.properties(id)
            .remove(name)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs("unknown menu property".into()))
    }
    fn event(&self, id: i32, event_id: &str, _data: OwnedVariant, _timestamp: u32) {
        self.dispatch_event(id, event_id);
    }
    fn event_group(&self, events: Vec<MenuEvent>) -> zbus::fdo::Result<Vec<i32>> {
        let errors = group_id_errors(events.iter().map(|(id, ..)| *id))?;
        for (id, event_id, _, _) in events {
            self.dispatch_event(id, &event_id);
        }
        Ok(errors)
    }
    fn about_to_show(&self, _id: i32) -> bool {
        false
    }
    #[zbus(out_args("updates_needed", "id_errors"))]
    fn about_to_show_group(&self, ids: Vec<i32>) -> zbus::fdo::Result<(Vec<i32>, Vec<i32>)> {
        Ok((Vec::new(), group_id_errors(ids.into_iter())?))
    }
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }
    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }
    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }
}

pub struct Tray {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    pub available: Arc<AtomicBool>,
}

impl Tray {
    pub fn start(actions: ActionSender, build_id: &str) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let available = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker_available = Arc::clone(&available);
        let menu = Menu::new(actions, build_id);
        let worker = thread::Builder::new()
            .name("desktop-tray".into())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                runtime.block_on(run(worker_stop, worker_available, menu));
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
            available,
        })
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn run(stop: Arc<AtomicBool>, available: Arc<AtomicBool>, menu: Menu) {
    let actions = menu.actions.clone();
    let builder = zbus::connection::Builder::session()
        .serve_at(
            ITEM_PATH,
            Item {
                actions: actions.clone(),
            },
        )
        .serve_at(MENU_PATH, menu);
    let connection = tokio::time::timeout(TIMEOUT, builder.build()).await;
    let Ok(Ok(connection)) = connection else {
        return;
    };
    run_connected(connection, stop, available, actions).await;
}

async fn run_connected(
    connection: Connection,
    stop: Arc<AtomicBool>,
    available: Arc<AtomicBool>,
    actions: ActionSender,
) {
    let Ok(proxy) = zbus::proxy::Builder::<zbus::Proxy<'_>>::new(&connection)
        .destination(WATCHER)
        .path(WATCHER_PATH)
        .interface(WATCHER)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
    else {
        return;
    };
    let mut registered = false;
    let mut watcher_owner = String::new();
    while !stop.load(Ordering::Acquire) {
        let owner = tokio::time::timeout(
            TIMEOUT,
            connection.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetNameOwner",
                &(WATCHER,),
            ),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|reply| reply.body().deserialize::<String>().ok())
        .unwrap_or_default();
        if owner != watcher_owner {
            registered = false;
            watcher_owner = owner;
        }
        let present = !watcher_owner.is_empty()
            && matches!(
                tokio::time::timeout(
                    TIMEOUT,
                    proxy.get_property::<bool>("IsStatusNotifierHostRegistered")
                )
                .await,
                Ok(Ok(true))
            );
        if present && !registered {
            let name = connection
                .unique_name()
                .map(|name| name.as_str())
                .unwrap_or("");
            registered = matches!(
                tokio::time::timeout(
                    TIMEOUT,
                    proxy.call::<_, _, ()>("RegisterStatusNotifierItem", &(name,))
                )
                .await,
                Ok(Ok(()))
            );
        } else if !present {
            registered = false;
        }
        let now = present && registered;
        if available.swap(now, Ordering::AcqRel) && !now {
            let _ = actions.try_send(Action::Show);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    available.store(false, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::action_channel;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::AtomicUsize;

    struct Bus(Child);
    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    struct Watcher {
        host: Arc<AtomicBool>,
        registrations: Arc<AtomicUsize>,
    }
    #[interface(name = "org.kde.StatusNotifierWatcher")]
    impl Watcher {
        fn register_status_notifier_item(&self, _service: &str) {
            self.registrations.fetch_add(1, Ordering::AcqRel);
        }
        #[zbus(property)]
        fn is_status_notifier_host_registered(&self) -> bool {
            self.host.load(Ordering::Acquire)
        }
    }

    async fn wait_for(mut predicate: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !predicate() {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("condition timed out");
    }

    #[test]
    fn watcher_restarts_host_loss_activation_and_menu_on_private_bus() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap();
        let config = root.path().join("bus.conf");
        std::fs::write(&config, format!(r#"<busconfig><type>session</type><listen>unix:path={}/bus</listen><policy context="default"><allow own="*"/><allow send_destination="*"/><allow eavesdrop="true"/></policy></busconfig>"#, root.path().display())).unwrap();
        let mut daemon = Command::new("dbus-daemon")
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
        let address = address.trim().to_owned();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let host = Arc::new(AtomicBool::new(true));
            let registrations = Arc::new(AtomicUsize::new(0));
            let watcher = zbus::connection::Builder::address(address.as_str())
                .name(WATCHER)
                .serve_at(
                    WATCHER_PATH,
                    Watcher {
                        host: host.clone(),
                        registrations: registrations.clone(),
                    },
                )
                .build()
                .await
                .unwrap();
            let (sender, mut receiver) = action_channel(16);
            let item = zbus::connection::Builder::address(address.as_str())
                .serve_at(
                    ITEM_PATH,
                    Item {
                        actions: sender.clone(),
                    },
                )
                .serve_at(MENU_PATH, Menu::new(sender.clone(), "0.1.0-dev.test"))
                .build()
                .await
                .unwrap();
            let name = item.unique_name().unwrap().to_string();
            let stop = Arc::new(AtomicBool::new(false));
            let available = Arc::new(AtomicBool::new(false));
            let task = tokio::spawn(run_connected(item, stop.clone(), available.clone(), sender));
            wait_for(|| {
                available.load(Ordering::Acquire) && registrations.load(Ordering::Acquire) == 1
            })
            .await;
            let client = zbus::connection::Builder::address(address.as_str())
                .build()
                .await
                .unwrap();
            let proxy = zbus::Proxy::new(
                &client,
                name.as_str(),
                ITEM_PATH,
                "org.kde.StatusNotifierItem",
            )
            .await
            .unwrap();
            let icon_name: String = proxy.get_property("IconName").await.unwrap();
            assert_eq!(icon_name, crate::paths::APP_ID);
            let (tooltip_icon, _, _, _): (String, Pixmaps, String, String) =
                proxy.get_property("ToolTip").await.unwrap();
            assert_eq!(tooltip_icon, crate::paths::APP_ID);
            let icons: Pixmaps = proxy.get_property("IconPixmap").await.unwrap();
            assert_eq!(icons.len(), 2);
            for (width, height, pixels) in &icons {
                assert!(matches!(*width, 32 | 64));
                assert_eq!(height, width);
                assert_eq!(pixels.len(), (*width * *height * 4) as usize);
                assert_eq!(&pixels[..4], &[0, 0, 0, 0]);
                let (pixels, _) = pixels.as_chunks::<4>();
                assert!(pixels.contains(&[255, 0, 195, 217]));
                assert!(pixels.contains(&[255, 163, 182, 198]));
            }
            proxy
                .call::<_, _, ()>("Activate", &(0i32, 0i32))
                .await
                .unwrap();
            wait_for(|| matches!(receiver.try_recv(), Ok(Action::Show))).await;
            let menu =
                zbus::Proxy::new(&client, name.as_str(), MENU_PATH, "com.canonical.dbusmenu")
                    .await
                    .unwrap();
            let (_, tree): (u32, Layout) = menu
                .call("GetLayout", &(0i32, -1i32, Vec::<String>::new()))
                .await
                .unwrap();
            let rows: Vec<Layout> = tree
                .2
                .into_iter()
                .map(|child| Structure::try_from(child).unwrap().try_into().unwrap())
                .collect();
            let labels: Vec<_> = rows
                .iter()
                .map(|(id, props, _)| (*id, <&str>::try_from(&props["label"]).unwrap()))
                .collect();
            assert_eq!(
                labels,
                [
                    (VERSION_ID, "Voidview 0.1.0-dev.test"),
                    (SHOW_ID, "Show Voidview"),
                    (QUIT_ID, "Quit"),
                ]
            );
            assert!(!bool::try_from(&rows[0].1["enabled"]).unwrap());
            assert!(bool::try_from(&rows[0].1["visible"]).unwrap());

            let header_group: Vec<(i32, Props)> = menu
                .call(
                    "GetGroupProperties",
                    &(vec![VERSION_ID], vec!["enabled", "visible"]),
                )
                .await
                .unwrap();
            assert_eq!(header_group.len(), 1);
            let (id, props) = &header_group[0];
            assert_eq!(*id, VERSION_ID);
            assert!(!bool::try_from(&props["enabled"]).unwrap());
            assert!(bool::try_from(&props["visible"]).unwrap());

            let enabled: OwnedVariant = menu
                .call("GetProperty", &(VERSION_ID, "enabled"))
                .await
                .unwrap();
            assert!(!bool::try_from(enabled).unwrap());

            let group: Vec<(i32, Props)> = menu
                .call("GetGroupProperties", &(vec![1i32; 128], vec!["label"]))
                .await
                .unwrap();
            assert_eq!(group.len(), 1);
            let oversized: zbus::Result<Vec<(i32, Props)>> = menu
                .call(
                    "GetGroupProperties",
                    &(vec![1i32; 129], Vec::<String>::new()),
                )
                .await;
            assert!(oversized.is_err());
            let oversized_names: zbus::Result<Vec<(i32, Props)>> = menu
                .call("GetGroupProperties", &(vec![1i32], vec!["label"; 129]))
                .await;
            assert!(oversized_names.is_err());
            let (updates, errors): (Vec<i32>, Vec<i32>) = menu
                .call("AboutToShowGroup", &(vec![ROOT_ID, 2i32],))
                .await
                .unwrap();
            assert!(updates.is_empty());
            assert_eq!(errors, [2]);

            menu.call::<_, _, ()>(
                "Event",
                &(VERSION_ID, "clicked", OwnedVariant::from(0i32), 0u32),
            )
            .await
            .unwrap();
            assert!(receiver.try_recv().is_err());

            let errors: Vec<i32> = menu
                .call(
                    "EventGroup",
                    &(vec![
                        (ROOT_ID, "opened", OwnedVariant::from(0i32), 0u32),
                        (VERSION_ID, "clicked", OwnedVariant::from(0i32), 0u32),
                        (2i32, "clicked", OwnedVariant::from(0i32), 0u32),
                        (QUIT_ID, "hovered", OwnedVariant::from(0i32), 0u32),
                        (SHOW_ID, "clicked", OwnedVariant::from(0i32), 0u32),
                        (QUIT_ID, "clicked", OwnedVariant::from(0i32), 0u32),
                    ],),
                )
                .await
                .unwrap();
            assert_eq!(errors, [2]);
            assert!(matches!(receiver.try_recv(), Ok(Action::Show)));
            assert!(matches!(receiver.try_recv(), Ok(Action::Quit)));
            assert!(receiver.try_recv().is_err());

            menu.call::<_, _, ()>(
                "Event",
                &(QUIT_ID, "clicked", OwnedVariant::from(0i32), 0u32),
            )
            .await
            .unwrap();
            assert!(matches!(receiver.try_recv(), Ok(Action::Quit)));
            host.store(false, Ordering::Release);
            wait_for(|| !available.load(Ordering::Acquire)).await;
            wait_for(|| matches!(receiver.try_recv(), Ok(Action::Show))).await;
            host.store(true, Ordering::Release);
            wait_for(|| {
                available.load(Ordering::Acquire) && registrations.load(Ordering::Acquire) >= 2
            })
            .await;
            watcher.close().await.unwrap();
            let _watcher2 = zbus::connection::Builder::address(address.as_str())
                .name(WATCHER)
                .serve_at(
                    WATCHER_PATH,
                    Watcher {
                        host,
                        registrations: registrations.clone(),
                    },
                )
                .build()
                .await
                .unwrap();
            wait_for(|| registrations.load(Ordering::Acquire) >= 3).await;
            stop.store(true, Ordering::Release);
            tokio::time::timeout(Duration::from_secs(3), task)
                .await
                .unwrap()
                .unwrap();
        });
    }
}
