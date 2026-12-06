use std::collections::HashMap;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=VOIDVIEW_WINDOWS_UPDATE_FEED");
    let ui = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("manifest directory"))
        .join("ui");
    let live_checks = std::env::var_os("CARGO_FEATURE_LIVE_CHECKS").is_some();
    let libraries = HashMap::from([
        (
            "livecheck".to_owned(),
            ui.join(if live_checks {
                "livecheck.slint"
            } else {
                "livecheck-disabled.slint"
            }),
        ),
        (
            "probes".to_owned(),
            ui.join(if live_checks {
                "probes.slint"
            } else {
                "probes-disabled.slint"
            }),
        ),
    ]);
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
