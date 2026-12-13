//! Content-free private chat tab cues.
use super::*;

/// The channel identifier is retained only as a bounded hash for echo suppression.
pub(super) fn tab_hash(line: &str) -> Option<u64> {
    let (category, content) = canonical(line).split_once(" [Info]: ")?;
    if category.is_empty()
        || category.len() > 24
        || !category
            .chars()
            .all(|c| c.is_ascii_alphabetic() || c == '_')
    {
        return None;
    }
    let channel = content.strip_prefix("ChatRedux::AddTab: Adding tab with channel name: F")?;
    let (name, index) = channel.split_once(" to index ")?;
    if name.is_empty()
        || name.len() > 96
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '\u{e000}'..='\u{f8ff}'))
        || index.trim().is_empty()
        || !index.trim().chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let name = name.trim_end_matches(|c| matches!(c, '\u{e000}'..='\u{f8ff}'));
    if name.is_empty() {
        return None;
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    Some(hasher.finish())
}

pub(super) fn observe(
    session: &mut Session,
    hash: u64,
    at: LogStamp,
    now: Time,
    out: &mut Vec<Observation>,
) {
    if at.stale_ms > 60_000 {
        return;
    }
    session
        .whisper_echoes
        .retain(|(seen, _)| now.mono_ms.saturating_sub(*seen) <= 30_000);
    if session
        .whisper_echoes
        .iter()
        .any(|(_, previous)| *previous == hash)
    {
        return;
    }
    if session.whisper_echoes.len() >= 64 {
        session.whisper_echoes.pop_front();
    }
    session.whisper_echoes.push_back((now.mono_ms, hash));
    out.push(Observation::WhisperTab { at });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_private_tabs_only() {
        assert_eq!(
            tab_hash(
                "Sys [Info]: ChatRedux::AddTab: Adding tab with channel name: FSyntheticPlayer\u{e000} to index 4"
            ),
            tab_hash(
                "Sys [Info]: ChatRedux::AddTab: Adding tab with channel name: FSyntheticPlayer to index 4"
            )
        );
        assert!(tab_hash("1.234 Sys [Info]: unrelated message ChatRedux::AddTab: Adding tab with channel name: FSyntheticPlayer to index 4").is_none());
        assert!(tab_hash("1.234 Script [Info]: ChatRedux::AddTab: Adding tab with channel name: FSyntheticPlayer to index 4").is_some());
        assert!(
            tab_hash(
                "Sys [Info]: ChatRedux::AddTab: Adding tab with channel name: Squad to index 4"
            )
            .is_none()
        );
        assert!(
            tab_hash("Sys [Info]: ChatRedux::AddTab: Adding tab with channel name: F to index 4")
                .is_none()
        );
        assert!(
            tab_hash(
                "ChatRedux::AddTab: Adding tab with channel name: FName to index 4 and content"
            )
            .is_none()
        );
    }
}
