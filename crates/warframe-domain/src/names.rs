//! Shape checks shared by every reader of catalogue names.

/// Whether `name` is a plain image file name: non-empty, at most `max_len` bytes, and made only of
/// ASCII letters, digits, `.`, `_`, `-` and spaces. That excludes path separators. Callers that
/// also refuse `.` and `..`, or trim first, do so themselves.
pub fn is_image_file_name(name: &str, max_len: usize) -> bool {
    !name.is_empty()
        && name.len() <= max_len
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b' '))
}

/// Whether `path` is under the game's `/Lotus/` root and at most `max_len` bytes. Character sets
/// and trailing-slash rules differ per reader and stay with them.
pub fn is_catalog_path(path: &str, max_len: usize) -> bool {
    path.starts_with("/Lotus/") && path.len() <= max_len
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_file_names_are_plain_bounded_and_not_empty() {
        assert!(is_image_file_name("Ash Prime-1_a.png", 256));
        assert!(is_image_file_name(".", 256));
        assert!(!is_image_file_name("", 256));
        assert!(!is_image_file_name("a/b.png", 256));
        assert!(!is_image_file_name("a\\b.png", 256));
        assert!(!is_image_file_name("Ünïcode.png", 256));
        assert!(is_image_file_name(&"a".repeat(256), 256));
        assert!(!is_image_file_name(&"a".repeat(257), 256));
    }

    #[test]
    fn catalog_paths_are_rooted_and_bounded() {
        assert!(is_catalog_path("/Lotus/Powersuits/Ash/Ash", 512));
        assert!(!is_catalog_path("/Lotus", 512));
        assert!(!is_catalog_path("Lotus/Powersuits", 512));
        assert!(is_catalog_path(&format!("/Lotus/{}", "a".repeat(5)), 12));
        assert!(!is_catalog_path(&format!("/Lotus/{}", "a".repeat(6)), 12));
    }
}
