use platform::logging::{self, LogOptions};
use platform::paths::Paths;
use runtime::Runtime;
use std::process::ExitCode;

use crate::args::Args;
use crate::backends;
#[cfg(feature = "live-checks")]
use crate::livecheck::{self, LiveResult};
use crate::renderer;
#[cfg(feature = "live-checks")]
use crate::shell::LiveCheckOptions;
use crate::shell::{Shell, ShellOptions};
use crate::view::{About, Page};

/// The Wayland app id and X11 class: the reverse-DNS application identifier.
pub const APP_ID: &str = platform::paths::APP_ID;

/// Starts the updated app once an in-app update has installed.
#[cfg(any(windows, target_os = "linux"))]
type Restart = crate::update_ui::Restart;
#[cfg(not(any(windows, target_os = "linux")))]
struct Restart;
#[cfg(not(any(windows, target_os = "linux")))]
impl Restart {
    fn run(self) -> Result<(), String> {
        Ok(())
    }
}

enum Failure {
    Fatal(String),
    /// The renderer failed after it was selected; the software renderer may still work.
    Renderer {
        message: String,
        may_fall_back: bool,
    },
}

fn start_runtime(
    backends: runtime::Backends,
    overlay: Option<std::sync::Arc<dyn runtime::overlay::OverlayBackend>>,
) -> std::io::Result<Runtime> {
    Runtime::start_with_overlay(backends, overlay, true)
}

#[cfg(any(target_os = "linux", windows))]
fn start_app_runtime(
    backends: runtime::Backends,
    live: bool,
    observer: Option<std::sync::Arc<dyn ::backends::overlay_host::Observer>>,
    desktop: Option<(&Paths, &::backends::Options)>,
) -> std::io::Result<Runtime> {
    let overlay = live.then(|| {
        let host = ::backends::overlay_host::OverlayHost::new(observer);
        let host = match desktop {
            Some((paths, options)) => host
                .with_riven(paths, options)
                .with_relic_picker(paths, options),
            None => host,
        };
        std::sync::Arc::new(host) as std::sync::Arc<dyn runtime::overlay::OverlayBackend>
    });
    start_runtime(backends, overlay)
}

fn stop_runtime(runtime: &Runtime) {
    if !runtime.shutdown_within(std::time::Duration::from_millis(500)) {
        tracing::warn!("waiting for requests in flight to finish before exiting");
        eprintln!("voidview: waiting for requests in flight to finish before exiting");
        runtime.shutdown();
    }
}

fn shell_options(args: &Args, paths: &Paths, selection: renderer::Selection) -> ShellOptions {
    #[cfg(feature = "live-checks")]
    let result_path = args.result.clone().unwrap_or_else(|| {
        livecheck::default_result_path_for(
            args.live_check.unwrap_or_default(),
            paths,
            platform::unix_now().unwrap_or(0),
        )
    });
    let allow_storage_clear = !args.fake;
    #[cfg(feature = "live-checks")]
    let allow_storage_clear =
        allow_storage_clear && args.live_check.is_none() && args.app_overlay_result.is_none();
    ShellOptions {
        page: args.page.unwrap_or(Page::Collection),
        market_orders: false,
        about: About {
            version: build_info::BUILD_ID.to_owned(),
            renderer: String::new(),
            logs_dir: paths.logs_dir().display().to_string(),
            data_dir: paths.data.display().to_string(),
            session: if args.fake {
                "fake session".into()
            } else {
                String::new()
            },
        },
        paths: (!args.fake).then(|| paths.clone()),
        artwork: !args.fake,
        allow_storage_clear,
        selection: Some(selection),
        #[cfg(feature = "live-checks")]
        live_check: args.live_check.map(|kind| LiveCheckOptions {
            kind,
            result_path,
            fake_session: args.fake,
        }),
    }
}

fn session(
    args: &Args,
    paths: &Paths,
    #[cfg(target_os = "linux")] desktop: Option<(
        platform::desktop::ActionSender,
        platform::desktop::ActionReceiver,
    )>,
) -> Result<Option<Restart>, Failure> {
    let requested = if args.software_retry {
        Some(renderer::Renderer::Software)
    } else {
        args.renderer
    };
    let selection = renderer::select(requested).map_err(Failure::Fatal)?;
    tracing::info!(
        renderer = %selection.selected,
        fallback = selection.fallback.as_deref().unwrap_or(""),
        "renderer selected"
    );
    slint::set_xdg_app_id(APP_ID).map_err(|error| Failure::Fatal(error.to_string()))?;

    let options = ::backends::Options::from_env(::backends::Monitor::Log, false)
        .with_worldstate(::backends::WorldstateSource::LiveCached)
        .with_desktop_capture();
    let backends = if args.fake {
        backends::fake()
    } else {
        backends::live(paths, &options).map_err(Failure::Fatal)?
    };
    #[cfg(all(target_os = "linux", feature = "live-checks"))]
    let app_observer = args
        .app_overlay_result
        .as_ref()
        .map(|_| std::sync::Arc::new(::backends::overlay_host::AppObserver::default()));
    #[cfg(all(target_os = "linux", feature = "live-checks"))]
    let observer = app_observer
        .clone()
        .map(|observer| observer as std::sync::Arc<dyn ::backends::overlay_host::Observer>);
    #[cfg(any(windows, all(target_os = "linux", not(feature = "live-checks"))))]
    let observer = None;
    #[cfg(any(target_os = "linux", windows))]
    let runtime = start_app_runtime(backends, !args.fake, observer, Some((paths, &options)))
        .map_err(|error| Failure::Fatal(format!("runtime: {error}")))?;
    #[cfg(not(any(target_os = "linux", windows)))]
    let runtime = start_runtime(backends, None)
        .map_err(|error| Failure::Fatal(format!("runtime: {error}")))?;
    if args.fake {
        backends::load_fake_session(&runtime);
    }

    let may_fall_back = selection.may_fall_back_later();
    let renderer_failed = |error: slint::PlatformError| Failure::Renderer {
        message: error.to_string(),
        may_fall_back,
    };
    let shell = match Shell::new(runtime.clone(), shell_options(args, paths, selection)) {
        Ok(shell) => std::rc::Rc::new(shell),
        Err(error) => {
            stop_runtime(&runtime);
            return Err(renderer_failed(error));
        }
    };
    #[cfg(windows)]
    if !args.fake && !cfg!(feature = "live-checks") {
        let notifications = platform::notifications::start();
        shell.window().on_reminder_notification(move |message| {
            notifications.send(message.as_str());
        });
    }
    let _startup = crate::startup::start(&shell);
    #[cfg(any(windows, target_os = "linux"))]
    let update = (!args.fake && !cfg!(feature = "live-checks"))
        .then(|| crate::update_platform::start(shell.window(), paths))
        .flatten();
    #[cfg(target_os = "linux")]
    let result = match desktop {
        Some((sender, receiver)) => crate::desktop::run(&shell, sender, receiver),
        None => shell.run(),
    };
    #[cfg(not(target_os = "linux"))]
    let result = shell.run();
    if let Err(error) = result {
        drop(shell);
        stop_runtime(&runtime);
        return Err(renderer_failed(error));
    }

    #[cfg(feature = "live-checks")]
    let result_failure = shell.save_live_result().and_then(|saved| match saved {
        Ok(path) => {
            println!("voidview: live check result written to {}", path.display());
            if let Some(result) = shell.live_result() {
                print_summary(&result);
            }
            None
        }
        Err(error) => Some(Failure::Fatal(format!("cannot write the result: {error}"))),
    });
    let clear_storage = shell.clear_storage();
    drop(shell);
    stop_runtime(&runtime);
    drop(runtime);
    if let Some(selection) = clear_storage {
        crate::storage::clear(paths, selection)
            .map_err(|error| Failure::Fatal(format!("could not clear local storage: {error}")))?;
    }
    #[cfg(any(windows, target_os = "linux"))]
    let restart = match update.map(|worker| worker.finish()) {
        Some(Ok(restart)) => restart,
        Some(Err(error)) => {
            return Err(Failure::Fatal(format!(
                "could not restart for an update: {error}"
            )));
        }
        None => None,
    };
    #[cfg(not(any(windows, target_os = "linux")))]
    let restart: Option<Restart> = None;
    #[cfg(feature = "live-checks")]
    if let Some(error) = result_failure {
        return Err(error);
    }
    #[cfg(all(target_os = "linux", feature = "live-checks"))]
    if let (Some(path), Some(observer)) = (&args.app_overlay_result, &app_observer) {
        let text = serde_json::to_vec(&observer.evidence())
            .map_err(|error| Failure::Fatal(error.to_string()))?;
        std::fs::write(path, text)
            .map_err(|error| Failure::Fatal(format!("cannot write overlay check: {error}")))?;
    }
    Ok(restart)
}

#[cfg(feature = "live-checks")]
fn print_summary(result: &LiveResult) {
    println!(
        "voidview: renderer {}{}",
        result.renderer.selected,
        result
            .renderer
            .graphics_api
            .as_deref()
            .map(|api| format!(" [{api}]"))
            .unwrap_or_default()
    );
    println!(
        "voidview: scale factors seen {:?}, {} reflow toggles, {} page switches",
        result.display.scale_factors_seen,
        result.reflow_toggles,
        result.pages_visited.len()
    );
    for check in &result.checklist {
        println!("voidview: {:<18} {:?}", check.id, check.status);
    }
}

#[cfg(target_os = "linux")]
fn desktop_isolated(args: &Args) -> bool {
    #[cfg(feature = "live-checks")]
    {
        args.live_check != Some(livecheck::CheckKind::Desktop)
            && (args.fake
                || args.live_check.is_some()
                || args.app_overlay_result.is_some()
                || args.renderer.is_some())
    }
    #[cfg(not(feature = "live-checks"))]
    {
        args.fake || args.renderer.is_some()
    }
}

pub fn run(args: Args, original: &[std::ffi::OsString]) -> ExitCode {
    #[cfg(all(target_os = "linux", feature = "live-checks"))]
    if args.live_check == Some(livecheck::CheckKind::Desktop)
        && std::env::var_os(platform::paths::HOME_ENV).is_none_or(|home| home.is_empty())
    {
        eprintln!("voidview: desktop live check requires an explicit temporary VOIDVIEW_HOME");
        return ExitCode::FAILURE;
    }
    let paths = match Paths::resolve() {
        Ok(paths) => paths,
        Err(error) => {
            eprintln!("voidview: cannot resolve paths: {error}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = paths.ensure() {
        eprintln!("voidview: cannot create directories: {error}");
        return ExitCode::FAILURE;
    }
    let log_guard = match logging::init(
        &paths,
        LogOptions {
            stderr: true,
            default_filter: "info",
        },
    ) {
        Ok(guard) => guard,
        Err(error) => {
            eprintln!("voidview: cannot start logging: {error}");
            return ExitCode::FAILURE;
        }
    };
    #[cfg(not(target_os = "linux"))]
    let _ = &log_guard;
    platform::crash::install_panic_hook(&paths);
    tracing::info!(
        version = build_info::BUILD_ID,
        log_dir = %paths.logs_dir().display(),
        "voidview starting"
    );

    #[cfg(target_os = "linux")]
    let (instance, desktop) = {
        use platform::desktop::instance::{self, Action, Start};
        if desktop_isolated(&args) {
            (None, None)
        } else {
            let (sender, receiver) = platform::desktop::action_channel(32);
            let action = args
                .page
                .map_or(Action::Show, |page| Action::Page(page.slug().to_owned()));
            match instance::start(&paths.state, action, sender.clone()) {
                Ok(Start::Forwarded) => return ExitCode::SUCCESS,
                Ok(Start::Primary(instance)) => (Some(instance), Some((sender, receiver))),
                Ok(Start::Occupied(error)) => {
                    eprintln!(
                        "voidview: the running instance could not accept the launch: {error}"
                    );
                    return ExitCode::FAILURE;
                }
                Err(error) => {
                    eprintln!("voidview: desktop integration unavailable: {error}");
                    return ExitCode::FAILURE;
                }
            }
        }
    };
    #[cfg(target_os = "linux")]
    let result = session(&args, &paths, desktop);
    #[cfg(not(target_os = "linux"))]
    let result = session(&args, &paths);
    #[cfg(target_os = "linux")]
    drop(instance);
    match result {
        Ok(None) => ExitCode::SUCCESS,
        // The single-instance lock is released above, so the new process is the primary.
        Ok(Some(restart)) => match restart.run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                tracing::error!(%error, "could not restart after an update");
                eprintln!("voidview: could not restart for an update: {error}");
                ExitCode::FAILURE
            }
        },
        Err(Failure::Fatal(message)) => {
            tracing::error!(%message, "voidview failed");
            eprintln!("voidview: {message}");
            ExitCode::FAILURE
        }
        Err(Failure::Renderer {
            message,
            may_fall_back: true,
        }) => {
            tracing::warn!(%message, "the wgpu renderer failed; restarting with the software renderer");
            eprintln!("voidview: {message}; restarting with the software renderer");
            #[cfg(target_os = "linux")]
            drop(log_guard);
            restart_with_software(original)
        }
        Err(Failure::Renderer { message, .. }) => {
            tracing::error!(%message, "the renderer failed");
            eprintln!("voidview: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Restarts with the software renderer after the first process has dropped its window and runtime.
fn restart_with_software(original: &[std::ffi::OsString]) -> ExitCode {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            eprintln!("voidview: cannot find itself to restart: {error}");
            return ExitCode::FAILURE;
        }
    };
    #[cfg(target_os = "linux")]
    {
        let error = exec_software(&exe, original);
        eprintln!("voidview: cannot restart: {error}");
        ExitCode::FAILURE
    }
    #[cfg(not(target_os = "linux"))]
    {
        match std::process::Command::new(exe)
            .args(renderer::reexec_arguments(original))
            .status()
        {
            Ok(status) if status.success() => ExitCode::SUCCESS,
            Ok(_) => ExitCode::FAILURE,
            Err(error) => {
                eprintln!("voidview: cannot restart: {error}");
                ExitCode::FAILURE
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn exec_software(exe: &std::path::Path, original: &[std::ffi::OsString]) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    std::process::Command::new(exe)
        .args(renderer::reexec_arguments(original))
        .exec()
}

#[cfg(test)]
mod overlay_entry_tests {
    use super::*;
    use runtime::access::{AccessMode, PersistedSetup, Preferences};
    use runtime::fake::FakeBackend;
    use runtime::overlay::{OverlayBackend, OverlayFeed};
    use runtime::{BackendError, CancelToken};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    #[cfg(target_os = "linux")]
    #[test]
    fn software_retry_preserves_signal() {
        use std::os::unix::process::ExitStatusExt;
        const MARKER: &str = "VOIDVIEW_TEST_SOFTWARE_RETRY";
        if std::env::var_os(MARKER).is_some() {
            let error = exec_software(
                std::path::Path::new("/bin/sh"),
                &["-c".into(), "kill -TERM $$".into()],
            );
            panic!("retry exec failed: {error}");
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "app::overlay_entry_tests::software_retry_preserves_signal",
            ])
            .env_clear()
            .env(MARKER, "1")
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(15));
    }

    #[cfg(all(target_os = "linux", feature = "live-checks"))]
    #[test]
    fn desktop_forwarding_is_limited_to_ordinary_launches_and_the_desktop_check() {
        assert!(!desktop_isolated(&Args::default()));
        let retry = renderer::reexec_arguments(&["--page".into(), "relics".into()]);
        let crate::args::Command::Run(retried) = crate::args::parse(retry).unwrap() else {
            panic!("retry was not parsed as a launch")
        };
        assert!(retried.software_retry);
        assert_eq!(retried.page, Some(Page::Relics));
        assert!(!desktop_isolated(&retried));
        assert!(desktop_isolated(&Args {
            fake: true,
            ..Args::default()
        }));
        assert!(desktop_isolated(&Args {
            renderer: Some(crate::renderer::Renderer::Software),
            ..Args::default()
        }));
        assert!(desktop_isolated(&Args {
            live_check: Some(livecheck::CheckKind::Shell),
            ..Args::default()
        }));
        assert!(desktop_isolated(&Args {
            app_overlay_result: Some("private".into()),
            ..Args::default()
        }));
        assert!(!desktop_isolated(&Args {
            fake: true,
            live_check: Some(livecheck::CheckKind::Desktop),
            ..Args::default()
        }));
    }

    struct Host(mpsc::Sender<()>);
    impl OverlayBackend for Host {
        fn run(
            &self,
            _: OverlayFeed,
            cancel: &CancelToken,
            ready: Box<dyn FnOnce(Result<(), BackendError>) + Send>,
        ) -> Result<(), BackendError> {
            self.0.send(()).unwrap();
            ready(Ok(()));
            cancel.sleep(Duration::from_secs(30));
            Ok(())
        }
    }
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "starts private headless sway; run with VOIDVIEW_SWAY_SMOKE=1"]
    fn app_entry_starts_real_host_on_private_sway() {
        use wayland_test_support::{
            ipc::FakeHyprland,
            sway::{self, Sway},
        };
        if std::env::var(sway::ENTRY_CHILD).as_deref() == Ok("r4-overlay-host") {
            let hypr =
                FakeHyprland::start([("j/clients", "[]".into()), ("j/monitors", "[]".into())]);
            sway::link_fake_hyprland(&hypr);
            let fake = Arc::new(FakeBackend::new().with_setup(PersistedSetup {
                mode: AccessMode::Overlay,
                preferences: Preferences::default(),
            }));
            let runtime = start_app_runtime(fake.backends(), true, None, None).unwrap();
            sway::wait_for_hyprland(&hypr);
            assert!(runtime.shutdown_within(Duration::from_secs(5)));
            sway::finish_entry_child();
        } else if std::env::var("VOIDVIEW_SWAY_SMOKE").as_deref() == Ok("1") {
            Sway::start().run_entry_child(
                "app::overlay_entry_tests::app_entry_starts_real_host_on_private_sway",
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "starts private headless sway; run with VOIDVIEW_SWAY_SMOKE=1"]
    fn app_entry_uses_native_sway_capture_and_overlay() {
        use std::{os::unix::net::UnixStream, time::Instant};

        use wayland_test_support::{
            sway::{self, Sway},
            xdg_client::SmokeClient,
        };

        if std::env::var(sway::ENTRY_CHILD).as_deref() == Ok("sway-native") {
            let wayland = std::env::var_os("WAYLAND_DISPLAY").unwrap();
            let client = SmokeClient::start(
                UnixStream::connect(&wayland).unwrap(),
                "warframe.x64.exe",
                "Warframe",
            );
            assert!(client.wait_mapped(Duration::from_secs(3)));
            let screen = ::backends::screen::Screen::production();
            assert!(screen.grab(Duration::from_millis(300)).is_err());

            // The isolated test child supplies the peer PID for this synthetic client.
            std::fs::write("/proc/self/comm", b"Warframe.x64.exe").unwrap();
            let fake = Arc::new(FakeBackend::new().with_setup(PersistedSetup {
                mode: AccessMode::Overlay,
                preferences: Preferences::default(),
            }));
            struct Started(mpsc::Sender<()>);
            impl ::backends::overlay_host::Observer for Started {
                fn started(&self) {
                    self.0.send(()).unwrap();
                }
            }
            let (tx, rx) = mpsc::channel();
            let runtime =
                start_app_runtime(fake.backends(), true, Some(Arc::new(Started(tx))), None)
                    .unwrap();
            rx.recv_timeout(Duration::from_secs(30)).unwrap();
            let deadline = Instant::now() + Duration::from_secs(30);
            let frame = loop {
                match screen.grab(Duration::from_millis(300)) {
                    Ok(frame) => break frame,
                    Err(error) => {
                        assert!(Instant::now() < deadline, "Sway capture: {error}");
                    }
                }
            };
            assert!(frame.geometry().foreign_toplevel().is_some());
            assert!(frame.geometry().has_placement());
            drop(client);
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                if screen.grab(Duration::from_millis(200)).is_err() {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "closed window kept yielding frames"
                );
            }
            assert!(runtime.shutdown_within(Duration::from_secs(3)));
            sway::finish_entry_child();
        } else if std::env::var("VOIDVIEW_SWAY_SMOKE").as_deref() == Ok("1") {
            Sway::start().run_native_entry_child(
                "app::overlay_entry_tests::app_entry_uses_native_sway_capture_and_overlay",
            );
        }
    }

    #[test]
    fn normal_app_start_automatically_starts_the_allowed_overlay() {
        let fake = Arc::new(FakeBackend::new().with_setup(PersistedSetup {
            mode: AccessMode::Overlay,
            preferences: Preferences::default(),
        }));
        let (tx, rx) = mpsc::channel();
        let runtime = start_runtime(fake.backends(), Some(Arc::new(Host(tx)))).unwrap();
        rx.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(runtime.shutdown_within(Duration::from_secs(3)));
    }
}
