//! Select compiler calls whose inputs are registry dependencies for sccache.
use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, exit};

fn main() {
    let mut args = env::args_os().skip(1);
    let Some(rustc) = args.next() else {
        eprintln!("missing rustc executable");
        exit(2);
    };
    let args: Vec<_> = args.collect();
    let registry = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .map(|path| path.join("registry").join("src"));
    let manifest = env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
    let registry_source = registry
        .as_ref()
        .and_then(|path| path.canonicalize().ok())
        .zip(manifest.and_then(|path| path.canonicalize().ok()))
        .is_some_and(|(registry, manifest)| manifest.starts_with(registry));
    let crate_name = args
        .windows(2)
        .find(|pair| pair[0] == "--crate-name")
        .map(|pair| pair[1].as_os_str());
    let library = args.windows(2).any(|pair| {
        pair[0] == "--crate-type"
            && pair[1]
                .to_str()
                .is_some_and(|types| types.split(',').all(|kind| kind != "bin"))
    });
    let use_cache =
        registry_source && library && crate_name.is_some_and(|name| name != "build_script_build");
    if use_cache
        && let Some(path) = env::var_os("VOIDVIEW_SCCACHE")
        && Path::new(&path).is_file()
    {
        match Command::new(path).arg(&rustc).args(&args).status() {
            // Pinned sccache exits with 2 for an infrastructure error, including
            // failure to start or connect to its server. Preserve rustc errors.
            Ok(status) if status.code() != Some(2) => exit(status.code().unwrap_or(1)),
            _ => eprintln!("sccache is unavailable; invoking rustc directly"),
        }
    }
    match Command::new(rustc).args(args).status() {
        Ok(status) => exit(status.code().unwrap_or(1)),
        Err(error) => {
            eprintln!("compiler invocation failed: {error}");
            exit(1);
        }
    }
}
