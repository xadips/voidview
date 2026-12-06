//! Live check binary for Hyprland placement and monitor following.

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    placement::check::main_entry()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("placement-check is Linux/Wayland/Hyprland only");
    std::process::ExitCode::FAILURE
}
