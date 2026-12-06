//! Recognize the shape of a user-selected Mutter cast for manual scans.

/// The portal must explicitly report a window. Mutter uses the same generic
/// media name for window and monitor streams, and supplies no application ID.
/// This check cannot identify the selected window or support overlay placement.
pub(crate) fn is_mutter_window(window: bool, media_name: Option<&str>) -> bool {
    window
        && matches!(
            media_name,
            Some("meta-screen-cast-src" | "meta-stream-source-source")
        )
}

#[cfg(test)]
mod tests {
    use super::is_mutter_window;

    #[test]
    fn accepts_explicit_window_with_mutter_stream_name() {
        assert!(is_mutter_window(true, Some("meta-screen-cast-src")));
        assert!(is_mutter_window(true, Some("meta-stream-source-source")));
    }

    #[test]
    fn rejects_unknown_source_type_or_non_mutter_stream() {
        assert!(!is_mutter_window(false, Some("meta-screen-cast-src")));
        assert!(!is_mutter_window(false, Some("meta-stream-source-source")));
        assert!(!is_mutter_window(true, None));
        assert!(!is_mutter_window(
            true,
            Some("kwin-screencast-warframe.x64.exe")
        ));
        assert!(!is_mutter_window(true, Some("meta-screen-cast-src-extra")));
    }
}
