//! Pure validation shared by window discovery and its fixtures.
use capture::LogicalRect;

pub(crate) fn contains(outer: LogicalRect, inner: LogicalRect) -> bool {
    i64::from(inner.x) >= i64::from(outer.x)
        && i64::from(inner.y) >= i64::from(outer.y)
        && inner.right() <= outer.right()
        && inner.bottom() <= outer.bottom()
}

pub(crate) fn game_image(path: &[u16]) -> bool {
    let name = path
        .rsplit(|c| *c == b'\\' as u16 || *c == b'/' as u16)
        .next()
        .unwrap_or(path);
    String::from_utf16(name).is_ok_and(|s| s.eq_ignore_ascii_case("Warframe.x64.exe"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_name_must_match_exactly() {
        for (path, expected) in [
            (r"C:\Games\Warframe.x64.exe", true),
            ("warframe.X64.EXE", true),
            ("Warframe.x64.exe.bak", false),
            ("NotWarframe.x64.exe", false),
            ("Warframe.x64", false),
        ] {
            assert_eq!(
                game_image(&path.encode_utf16().collect::<Vec<_>>()),
                expected,
                "{path}"
            );
        }
        assert!(!game_image(&[0xd800]));
    }

    #[test]
    fn containment_handles_negative_origins_and_rejects_spanning() {
        let monitor = LogicalRect::new(-1920, -100, 1920, 1080);
        assert!(contains(monitor, LogicalRect::new(-1900, -90, 1800, 1000)));
        assert!(!contains(monitor, LogicalRect::new(-1900, -90, 1920, 1000)));
        assert!(!contains(monitor, LogicalRect::new(-1921, -90, 100, 100)));
    }
}
