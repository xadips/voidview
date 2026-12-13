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
    use super::*;
    use crate::update::windows::{AvailableUpdate, Installation};
    use crate::update::{CheckError, UpdateResult};
    use crate::update_ui::{Platform, Ready};

    struct Windows {
        install: Result<Installation, String>,
        version: semver::Version,
    }

    impl Platform for Windows {
        type Update = AvailableUpdate;

        fn check(&self, feed: &str) -> Result<Option<AvailableUpdate>, CheckError> {
            let feeds = feeds_with_fallback(feed).map_err(CheckError::from)?;
            AvailableUpdate::check_feeds(&feeds, &self.version, true, &embedded_keys())
        }

        fn version(update: &AvailableUpdate) -> String {
            update.version().to_owned()
        }

        fn install(&self, update: AvailableUpdate, ready: Ready) -> UpdateResult<()> {
            let install = self.install.as_ref().map_err(Clone::clone)?;
            update.install(install, ready)
        }

        fn restart(&self) -> UpdateResult<()> {
            self.install.as_ref().map_err(Clone::clone)?.restart(&[])
        }

        fn recovers(&self) -> bool {
            true
        }

        fn recover(&self, _error: &str) -> UpdateResult<()> {
            self.install
                .as_ref()
                .map_err(Clone::clone)?
                .restart_with_notice(&[], Some("The update could not be installed. Check the destination permissions and try again."))
        }
    }

    pub(crate) fn start(ui: &MainWindow, paths: &Paths) -> Option<UpdateWorker> {
        let feed = FEED.unwrap_or(DEFAULT_FEED);
        if feed.is_empty() {
            ui.set_update_status("Update checking is unavailable in this build.".into());
            return None;
        }
        let version = match semver::Version::parse(env!("CARGO_PKG_VERSION")) {
            Ok(version) => version,
            Err(_) => {
                ui.set_update_status("Update checking is unavailable.".into());
                return None;
            }
        };
        let install = std::env::current_exe()
            .map_err(|error| error.to_string())
            .and_then(|executable| {
                Installation::at(&executable, &paths.state, env!("CARGO_PKG_VERSION"))
            });
        let notice = std::env::var_os("VOIDVIEW_UPDATE_FAILURE")
            .map(|_| "The update could not be installed. Check the destination permissions and try again.".to_owned());
        update_ui::start(ui, Windows { install, version }, feed, notice, paths)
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

        fn recover(&self, _error: &str) -> UpdateResult<()> {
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
