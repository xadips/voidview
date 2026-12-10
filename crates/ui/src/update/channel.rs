//! How this build was distributed, which decides whether it may update itself. The channel is
//! fixed at build time through `VOIDVIEW_UPDATE_CHANNEL`; the runtime install checks of a
//! platform module only run for the `archive` channel.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Channel {
    /// An official release archive: updates itself when installed by the installer.
    Archive,
    /// A distribution or AUR package: the package manager owns updates.
    Package,
    /// A Flatpak: Flatpak owns updates.
    Flatpak,
    /// Anything else, including local builds.
    Development,
}

impl Channel {
    pub(crate) fn parse(value: Option<&str>) -> Self {
        match value {
            Some("archive") => Self::Archive,
            Some("package") => Self::Package,
            Some("flatpak") => Self::Flatpak,
            _ => Self::Development,
        }
    }

    /// The channel baked into this build.
    pub(crate) fn built() -> Self {
        Self::parse(option_env!("VOIDVIEW_UPDATE_CHANNEL"))
    }

    /// The Settings notice when the channel forbids self-updates; `None` for the archive channel.
    pub(crate) fn notice(self) -> Option<&'static str> {
        match self {
            Self::Archive => None,
            Self::Package => Some("Updates come from your package manager."),
            Self::Flatpak => Some("Updates come from Flatpak."),
            Self::Development => Some(DEVELOPMENT_NOTICE),
        }
    }
}

pub(crate) const DEVELOPMENT_NOTICE: &str = "Updates are off in development builds.";
pub(crate) const UNMANAGED_NOTICE: &str =
    "Updates need the Voidview installer (install-release.sh).";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_known_channel_names_select_a_channel() {
        assert_eq!(Channel::parse(Some("archive")), Channel::Archive);
        assert_eq!(Channel::parse(Some("package")), Channel::Package);
        assert_eq!(Channel::parse(Some("flatpak")), Channel::Flatpak);
        for other in [
            None,
            Some(""),
            Some("Archive"),
            Some("archive "),
            Some("aur"),
        ] {
            assert_eq!(Channel::parse(other), Channel::Development, "{other:?}");
        }
    }

    #[test]
    fn channels_that_do_not_self_update_explain_why() {
        assert_eq!(Channel::Archive.notice(), None);
        assert_eq!(
            Channel::Package.notice(),
            Some("Updates come from your package manager.")
        );
        assert_eq!(
            Channel::Flatpak.notice(),
            Some("Updates come from Flatpak.")
        );
        assert_eq!(
            Channel::Development.notice(),
            Some("Updates are off in development builds.")
        );
        assert!(UNMANAGED_NOTICE.contains("install-release.sh"));
    }
}
