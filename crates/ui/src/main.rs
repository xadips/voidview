#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::process::ExitCode;

use ui::app;
use ui::args::{self, Command};

fn main() -> ExitCode {
    let original: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(target_os = "linux")]
    if original
        .first()
        .is_some_and(|arg| arg == "--installer-autostart")
    {
        return installer_autostart(&original);
    }
    match args::parse(original.iter().cloned()) {
        Err(message) => {
            eprintln!("voidview: {message}");
            ExitCode::from(2)
        }
        Ok(Command::Help) => {
            print!("{}", args::help_text());
            ExitCode::SUCCESS
        }
        Ok(Command::Version) => {
            println!("voidview {}", build_info::BUILD_ID);
            ExitCode::SUCCESS
        }
        Ok(Command::Run(args)) => app::run(args, &original),
    }
}

#[cfg(target_os = "linux")]
fn installer_autostart(args: &[std::ffi::OsString]) -> ExitCode {
    let result = (|| -> Result<(), String> {
        if args.len() != 4 || args[2] != "--installed-executable" {
            return Err(
                "usage: --installer-autostart enable|disable --installed-executable ABSOLUTE_PATH"
                    .into(),
            );
        }
        let enable = if args[1] == "enable" {
            true
        } else if args[1] == "disable" {
            false
        } else {
            return Err("expected enable or disable".into());
        };
        let executable = std::path::Path::new(&args[3]);
        if !executable.is_absolute() || (enable && !executable.is_file()) {
            return Err(
                "installed executable must be an absolute path to a file when enabling".into(),
            );
        }
        let home = std::env::var_os(platform::paths::HOME_ENV)
            .filter(|value| !value.is_empty())
            .map(std::path::absolute)
            .transpose()
            .map_err(|error| error.to_string())?;
        platform::desktop::autostart::configure_installer(enable, executable, home.as_deref())
            .map_err(|error| error.to_string())
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("voidview: {message}");
            ExitCode::FAILURE
        }
    }
}
