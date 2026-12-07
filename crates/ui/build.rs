use std::collections::HashMap;
use std::path::PathBuf;

const KEYS: &str = "../../packaging/keys/update-signing.pub";
// A minisign public key is 42 bytes: 56 base64 characters.
const KEY_CHARS: usize = 56;
const MAX_KEYS: usize = 2;

// Embeds the update trust root. Verification parses the keys again, so an unusable key only
// disables updates; a malformed line fails the build instead of shipping a silent no-op.
fn embed_update_keys(manifest: &std::path::Path) {
    let path = manifest.join(KEYS);
    println!("cargo:rerun-if-changed={}", path.display());
    let text = std::fs::read_to_string(&path).expect("read packaging/keys/update-signing.pub");
    let keys: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty() && !line.starts_with('#') && !line.starts_with("untrusted comment:")
        })
        .collect();
    assert!(
        keys.len() <= MAX_KEYS,
        "at most {MAX_KEYS} update signing keys"
    );
    for key in &keys {
        assert!(
            key.len() == KEY_CHARS
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')),
            "malformed update signing key line in update-signing.pub"
        );
    }
    println!(
        "cargo:rustc-env=VOIDVIEW_UPDATE_SIGNING_KEYS={}",
        keys.join(",")
    );
}

fn main() {
    for name in [
        "VOIDVIEW_UPDATE_FEED",
        "VOIDVIEW_WINDOWS_UPDATE_FEED",
        "VOIDVIEW_UPDATE_CHANNEL",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    embed_update_keys(&PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("manifest directory"),
    ));
    let ui = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("manifest directory"))
        .join("ui");
    let live_checks = std::env::var_os("CARGO_FEATURE_LIVE_CHECKS").is_some();
    let libraries = HashMap::from([(
        "livecheck".to_owned(),
        ui.join(if live_checks {
            "livecheck.slint"
        } else {
            "livecheck-disabled.slint"
        }),
    )]);
    // The element tree's names and ids (what the headless tests search by) are compiled in only
    // outside release builds; the shipped binary does not carry them.
    let debug_info = std::env::var("PROFILE").is_ok_and(|profile| profile != "release");
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent-dark".into())
        .with_edition((1, 19))
        .with_library_paths(libraries)
        .with_debug_info(debug_info);
    slint_build::compile_with_config("ui/app.slint", config).expect("compile ui/app.slint");
}
