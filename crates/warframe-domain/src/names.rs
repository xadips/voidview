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

/// A validated official texture path, encoded as a filename-safe catalogue identifier.
pub fn official_image_name(path: &str) -> Option<String> {
    if !valid_official_texture(path) {
        return None;
    }
    let mut name = String::from("deimg-");
    for byte in path.bytes() {
        use std::fmt::Write;
        write!(name, "{byte:02x}").ok()?;
    }
    Some(name)
}

/// Expand a catalogue image identifier to its fixed artwork host.
pub fn artwork_url(name: &str) -> String {
    if let Some(hex) = name.strip_prefix("deimg-")
        && hex.is_ascii()
        && hex.len() % 2 == 0
        && hex.len() <= 1024
        && let Ok(bytes) = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()
        && let Ok(path) = String::from_utf8(bytes)
        && valid_official_texture(&path)
    {
        return format!("https://content.warframe.com/PublicExport{path}");
    }
    format!("https://raw.githubusercontent.com/WFCD/warframe-items/master/data/img/{name}")
}

fn valid_official_texture(path: &str) -> bool {
    if path.len() > 512 || !path.starts_with("/Lotus/") {
        return false;
    }
    let Some((file, revision)) = path
        .rsplit_once(".png!")
        .or_else(|| path.rsplit_once(".jpg!"))
    else {
        return false;
    };
    !revision.is_empty()
        && revision.len() <= 128
        && revision
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+' | b'='))
        && file.split('/').skip(1).all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        })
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
    fn official_image_identifier_round_trips_only_safe_texture_paths() {
        let path =
            "/Lotus/Interface/Icons/StoreIcons/Primes/KullervoPrime.png!00_Cyj+3EgSYtiSFiJbWv+Q4w";
        let name = official_image_name(path).unwrap();
        assert_eq!(
            artwork_url(&name),
            format!("https://content.warframe.com/PublicExport{path}")
        );
        assert!(official_image_name("/Lotus/../escape.png!00_a").is_none());
        assert!(official_image_name("/Lotus/a.png!00_a?x").is_none());
        assert!(artwork_url("deimg-Ü").contains("raw.githubusercontent.com"));
    }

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
