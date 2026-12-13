//! Connects each platform's installer to the Settings update flow.

use crate::MainWindow;
use crate::update::feed::{DEFAULT_FEED, feeds_with_fallback};
use crate::update::signature::embedded_keys;
use crate::update_ui::{self, UpdateWorker};
use ::platform::paths::Paths;

/// `VOIDVIEW_UPDATE_FEED` names the release directory; the Windows-only name still works.
const FEED: Option<&str> = match option_env!("VOIDVIEW_UPDATE_FEED") {
    Some(feed) => Some(feed),
    None => option_env!("VOIDVIEW_WINDOWS_UPDATE_FEED"),
};

#[cfg(windows)]
mod platform {
    use std::path::PathBuf;

    use super::*;
    use crate::update::windows::{AvailableUpdate, Installation};
    use crate::update::{CheckError, UpdateResult};
    use crate::update_ui::{Platform, Ready};

    struct Managed(Installation);

    impl Platform for Managed {
        type Update = AvailableUpdate;

        fn check(&self, feed: &str) -> Result<Option<AvailableUpdate>, CheckError> {
            let feeds = feeds_with_fallback(feed).map_err(CheckError::from)?;
            AvailableUpdate::check_feeds(&feeds, &self.0, true, &embedded_keys())
        }

        fn version(update: &AvailableUpdate) -> String {
            update.version().to_owned()
        }

        fn install(&self, update: AvailableUpdate, ready: Ready) -> UpdateResult<()> {
            update.install(&self.0, ready)
        }

        fn restart(&self) -> UpdateResult<()> {
            self.0.restart(&[])
        }
    }

    pub(crate) fn start(ui: &MainWindow, paths: &Paths) -> Option<UpdateWorker> {
        let off = |notice: &str| -> Option<UpdateWorker> {
            ui.set_update_status(notice.into());
            None
        };
        // An empty feed is how a release build that must not update (a manual run) says so.
        let feed = FEED.unwrap_or(DEFAULT_FEED);
        if feed.is_empty() {
            return off("Update checking is unavailable in this build.");
        }
        let Ok(executable) = std::env::current_exe() else {
            return off("Update checking is unavailable.");
        };
        let Some(local_app_data) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else {
            return off("Update checking is unavailable.");
        };
        let Ok(install) = Installation::at(&executable, &local_app_data, env!("CARGO_PKG_VERSION"))
        else {
            return off(
                "Automatic updates require the entire release ZIP extracted to %LOCALAPPDATA%\\Programs\\Voidview\\app, with voidview.exe directly in that folder. Reopen Voidview from there.",
            );
        };
        update_ui::start(ui, Managed(install), feed, None, paths)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use crate::update::channel::{Channel, DEVELOPMENT_NOTICE, UNMANAGED_NOTICE};
    use crate::update::linux::{self, AvailableUpdate, Installation, InstallerEnv};
    use crate::update::{CheckError, UpdateResult};
    use crate::update_ui::{Platform, Ready};

    struct Managed(Installation);

    impl Platform for Managed {
        type Update = AvailableUpdate;

        fn check(&self, feed: &str) -> Result<Option<AvailableUpdate>, CheckError> {
            let feeds = feeds_with_fallback(feed).map_err(CheckError::from)?;
            AvailableUpdate::check_feeds(&feeds, &self.0, true, &embedded_keys())
        }

        fn version(update: &AvailableUpdate) -> String {
            update.version().to_owned()
        }

        fn install(&self, update: AvailableUpdate, ready: Ready) -> UpdateResult<()> {
            update.install(&self.0, ready)
        }

        fn restart(&self) -> UpdateResult<()> {
            self.0.restart()
        }

        fn recovers(&self) -> bool {
            true
        }

        fn recover(&self) -> UpdateResult<()> {
            self.0.restart_after_failure()
        }
    }

    pub(crate) fn start(ui: &MainWindow, paths: &Paths) -> Option<UpdateWorker> {
        let channel = Channel::built();
        let off = |notice: &str| -> Option<UpdateWorker> {
            ui.set_update_status(notice.into());
            None
        };
        if let Some(notice) = channel.notice() {
            return off(notice);
        }
        // An empty feed is how a release build that must not update (a manual workflow run) says so.
        let feed = FEED.unwrap_or(DEFAULT_FEED);
        if feed.is_empty() {
            return off(DEVELOPMENT_NOTICE);
        }
        let managed = std::env::current_exe()
            .ok()
            .zip(linux::process_uid())
            .zip(InstallerEnv::from_process())
            .ok_or(UNMANAGED_NOTICE)
            .and_then(|((exe, uid), env)| {
                linux::resolve(channel, &exe, env!("CARGO_PKG_VERSION"), uid, env)
            });
        match managed {
            Ok(install) => {
                let notice = linux::previous_failure()
                    .then(|| linux::failure_notice(env!("CARGO_PKG_VERSION")));
                update_ui::start(ui, Managed(install), feed, notice, paths)
            }
            Err(notice) => off(notice),
        }
    }
}

pub(crate) use platform::start;
