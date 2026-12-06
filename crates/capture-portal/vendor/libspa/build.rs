fn main() {
    let libs = system_deps::Config::new()
        .probe()
        .expect("Cannot find libspa");
    let libspa = libs.get_by_name("libspa").unwrap();

    // Jammy's 0.3.48 SPA headers predate spa_video_info_raw.flags. Probe
    // the actual header used by bindgen instead of inferring from pkg-config's
    // fixed 0.2 API version.
    println!("cargo:rustc-check-cfg=cfg(spa_video_has_flags)");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let compiler = cc::Build::new().includes(&libspa.include_paths).get_compiler();
    let probe = |name: &str, expression: &str| {
        let source = out.join(format!("{name}.c"));
        std::fs::write(&source, format!("#include <spa/param/video/format.h>\nint probe(void) {{ struct spa_video_info_raw v = {{0}}; {expression} }}\n")).unwrap();
        compiler.to_command().arg("-fsyntax-only").arg(source).output().expect("could not run the SPA header probe").status.success()
    };
    assert!(probe("spa_video_baseline", "return (int)v.format;"), "could not inspect SPA video headers");
    if probe("spa_video_flags", "return (int)v.flags;") {
        println!("cargo:rustc-cfg=spa_video_has_flags");
    }

}
