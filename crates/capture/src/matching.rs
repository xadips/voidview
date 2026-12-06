//! Picking the Warframe toplevel out of the `ext-foreign-toplevel-list` handles.
//!
//! Proton's winewayland driver sets the app id to the lowercased exe name (`warframe.x64.exe`)
//! on Proton 11 and to `steam_app_230410` on newer GE-Proton; the title is `Warframe`.

pub const KNOWN_APP_IDS: [&str; 2] = ["warframe.x64.exe", "steam_app_230410"];
pub const KNOWN_TITLE: &str = "Warframe";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppIdMatch {
    Override,
    Known,
    ContainsWarframe,
    None,
}

impl AppIdMatch {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Override => "override",
            Self::Known => "known",
            Self::ContainsWarframe => "contains-warframe",
            Self::None => "none",
        }
    }

    fn weight(self) -> u32 {
        match self {
            Self::Override | Self::Known => 2,
            Self::ContainsWarframe => 1,
            Self::None => 0,
        }
    }
}

/// User overrides; each replaces the corresponding default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Criteria {
    pub app_id: Option<String>,
    pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub index: usize,
    pub app_id_match: AppIdMatch,
    pub title_matches: bool,
    /// How many toplevels matched on either app id or title.
    pub candidates: usize,
}

pub fn app_id_match(app_id: &str, criteria: &Criteria) -> AppIdMatch {
    let id = app_id.trim().to_ascii_lowercase();
    if let Some(want) = &criteria.app_id {
        return if id == want.trim().to_ascii_lowercase() {
            AppIdMatch::Override
        } else {
            AppIdMatch::None
        };
    }
    if KNOWN_APP_IDS.contains(&id.as_str()) {
        AppIdMatch::Known
    } else if id.contains("warframe") {
        AppIdMatch::ContainsWarframe
    } else {
        AppIdMatch::None
    }
}

pub fn title_matches(title: &str, criteria: &Criteria) -> bool {
    let want = criteria.title.as_deref().unwrap_or(KNOWN_TITLE);
    title.trim() == want
}

/// The best candidate among `(app_id, title)` pairs: app id outweighs title, ties go to the
/// first handle. `None` when nothing matches either.
pub fn find(toplevels: &[(&str, &str)], criteria: &Criteria) -> Option<Found> {
    let mut best: Option<(u32, Found)> = None;
    let mut candidates = 0;
    for (index, (app_id, title)) in toplevels.iter().enumerate() {
        let app = app_id_match(app_id, criteria);
        let title = title_matches(title, criteria);
        let score = app.weight() * 2 + u32::from(title);
        if score == 0 {
            continue;
        }
        candidates += 1;
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((
                score,
                Found {
                    index,
                    app_id_match: app,
                    title_matches: title,
                    candidates: 0,
                },
            ));
        }
    }
    best.map(|(_, mut found)| {
        found.candidates = candidates;
        found
    })
}

/// Whether `/proc/<pid>/comm` names the game. Wine shows the exe name cut to 15 bytes.
pub fn comm_is_warframe(comm: &str) -> bool {
    comm.trim().to_ascii_lowercase().starts_with("warframe")
}

/// Corroborates Wine's process name with a Warframe executable argument in procfs.
pub fn cmdline_is_warframe(cmdline: &[u8]) -> bool {
    cmdline.split(|&byte| byte == 0).any(|arg| {
        arg.rsplit(|&byte| matches!(byte, b'/' | b'\\'))
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case(b"Warframe.x64.exe"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmdline_requires_the_executable_basename() {
        assert!(cmdline_is_warframe(b"Z:\\path\\Warframe.x64.exe\0-login\0"));
        assert!(!cmdline_is_warframe(b"echo\0Warframe.x64.exe.txt\0"));
    }

    #[test]
    fn known_ids_and_title() {
        let c = Criteria::default();
        let list = [
            ("kitty", "~"),
            ("firefox", "Warframe — Mozilla Firefox"),
            ("warframe.x64.exe", "Warframe"),
        ];
        let found = find(&list, &c).unwrap();
        assert_eq!(found.index, 2);
        assert_eq!(found.app_id_match, AppIdMatch::Known);
        assert!(found.title_matches);
        assert_eq!(found.candidates, 1);
    }

    #[test]
    fn ge_proton_app_id() {
        let found = find(&[("steam_app_230410", "Warframe")], &Criteria::default()).unwrap();
        assert_eq!(found.app_id_match, AppIdMatch::Known);
    }

    #[test]
    fn app_id_beats_title_only() {
        let list = [("org.example.viewer", "Warframe"), ("Warframe.x64.exe", "")];
        let found = find(&list, &Criteria::default()).unwrap();
        assert_eq!(found.index, 1);
        assert!(!found.title_matches);
        assert_eq!(found.candidates, 2);
    }

    #[test]
    fn title_only_still_found_and_flagged() {
        let found = find(&[("wine", "Warframe")], &Criteria::default()).unwrap();
        assert_eq!(found.app_id_match, AppIdMatch::None);
        assert!(found.title_matches);
    }

    #[test]
    fn contains_warframe_is_weaker_than_known() {
        let list = [("warframe-launcher", "Launcher"), ("warframe.x64.exe", "x")];
        let found = find(&list, &Criteria::default()).unwrap();
        assert_eq!(found.index, 1);
        let found = find(&list[..1], &Criteria::default()).unwrap();
        assert_eq!(found.app_id_match, AppIdMatch::ContainsWarframe);
    }

    #[test]
    fn overrides_replace_defaults() {
        let c = Criteria {
            app_id: Some("my.game".into()),
            title: Some("My Game".into()),
        };
        assert!(find(&[("warframe.x64.exe", "Warframe")], &c).is_none());
        let found = find(&[("My.Game", "My Game")], &c).unwrap();
        assert_eq!(found.app_id_match, AppIdMatch::Override);
        assert!(found.title_matches);
    }

    #[test]
    fn nothing_matches() {
        assert!(find(&[("kitty", "~")], &Criteria::default()).is_none());
        assert!(find(&[], &Criteria::default()).is_none());
    }

    #[test]
    fn comm_check() {
        assert!(comm_is_warframe("Warframe.x64.e\n"));
        assert!(!comm_is_warframe("wineserver"));
    }
}
