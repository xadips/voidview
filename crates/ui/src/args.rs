//! Command line of `voidview`.

use std::ffi::OsString;
#[cfg(feature = "live-checks")]
use std::path::PathBuf;

use clap::{Parser, error::ErrorKind};

#[cfg(feature = "live-checks")]
use crate::livecheck::CheckKind;
use crate::renderer::Renderer;
use crate::view::Page;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Args {
    /// `--renderer`: absent means wgpu with a software fallback.
    pub renderer: Option<Renderer>,
    /// Internal retry after the automatic GPU renderer fails.
    pub software_retry: bool,
    /// `--fake`: the runtime's in-memory fake backends and its fake session; no disk, network,
    /// keyring or game access.
    pub fake: bool,
    /// `--page`: the page to open first.
    pub page: Option<Page>,
    /// `--live-check shell` or `--live-check nav-rail`.
    #[cfg(feature = "live-checks")]
    pub live_check: Option<CheckKind>,
    /// `--result`: where the live check writes its result file.
    #[cfg(feature = "live-checks")]
    pub result: Option<PathBuf>,
    /// Private handoff for the app overlay live check.
    #[cfg(feature = "live-checks")]
    pub app_overlay_result: Option<PathBuf>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    Run(Args),
    Help,
    Version,
}

#[cfg(feature = "live-checks")]
fn nonempty_path() -> impl clap::builder::TypedValueParser<Value = std::path::PathBuf> {
    use clap::builder::TypedValueParser;
    clap::builder::PathBufValueParser::new().try_map(|path: std::path::PathBuf| {
        if path.as_os_str().is_empty() {
            Err("path must not be empty")
        } else {
            Ok(path)
        }
    })
}

#[derive(Parser)]
#[command(args_override_self = true, name = "voidview", version, disable_help_subcommand = true, after_long_help = crate::help::supplemental())]
struct Cli {
    /// Select femtovg-wgpu or software.
    #[arg(long, value_parser = parse_renderer)]
    renderer: Option<Renderer>,
    #[arg(long, hide = true)]
    software_retry: bool,
    /// Use the in-memory fake session.
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "true", value_parser = parse_bool)]
    fake: Option<bool>,
    /// Open the named page.
    #[arg(long, value_parser = parse_page)]
    page: Option<Page>,
    /// Run a named live check.
    #[cfg(feature = "live-checks")]
    #[arg(long, value_parser = parse_check)]
    live_check: Option<CheckKind>,
    /// Result file for a live check.
    #[cfg(feature = "live-checks")]
    #[arg(long, requires = "live_check", value_parser = nonempty_path())]
    result: Option<PathBuf>,
    #[cfg(feature = "live-checks")]
    #[arg(long, hide = true, conflicts_with = "live_check")]
    app_overlay_result: Option<PathBuf>,
}

/// The help generated from the same declarations that parse the command line.
pub fn help_text() -> String {
    use clap::CommandFactory;
    Cli::command().render_long_help().to_string()
}

fn parse_bool(value: &str) -> Result<bool, String> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" => Ok(true),
        "false" | "no" | "0" => Ok(false),
        _ => Err("expected true, false, yes, no, 1 or 0".into()),
    }
}

fn parse_renderer(value: &str) -> Result<Renderer, String> {
    Renderer::from_cli(value)
        .ok_or_else(|| format!("unknown renderer {value:?} (femtovg-wgpu or software)"))
}

fn parse_page(value: &str) -> Result<Page, String> {
    Page::from_slug(value).ok_or_else(|| {
        let names: Vec<_> = Page::ALL.iter().map(|page| page.slug()).collect();
        format!("unknown page {value:?} ({})", names.join(", "))
    })
}

#[cfg(feature = "live-checks")]
fn parse_check(value: &str) -> Result<CheckKind, String> {
    CheckKind::from_name(value).ok_or_else(|| {
        format!(
            "unknown live check {value:?} ({})",
            CheckKind::ALL
                .iter()
                .map(|kind| kind.name())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

/// Parses the arguments after the program name.
pub fn parse<T>(arguments: impl IntoIterator<Item = T>) -> Result<Command, String>
where
    T: Into<OsString>,
{
    let arguments: Vec<OsString> = arguments.into_iter().map(Into::into).collect();
    let controls = arguments
        .iter()
        .any(|arg| arg.to_string_lossy().chars().any(char::is_control));
    parse_inner(arguments).map_err(|error| {
        if controls {
            "invalid arguments (control characters omitted)".into()
        } else {
            error
        }
    })
}

fn parse_inner(arguments: Vec<OsString>) -> Result<Command, String> {
    let arguments = std::iter::once(OsString::from("voidview")).chain(arguments);
    let cli = match Cli::try_parse_from(arguments) {
        Ok(cli) => cli,
        Err(error) if error.kind() == ErrorKind::DisplayHelp => return Ok(Command::Help),
        Err(error) if error.kind() == ErrorKind::DisplayVersion => return Ok(Command::Version),
        Err(error) => return Err(error.to_string()),
    };
    #[cfg(feature = "live-checks")]
    if cli.app_overlay_result.is_some() && cli.fake.unwrap_or(false) {
        return Err("app overlay check needs the ordinary live session".into());
    }
    Ok(Command::Run(Args {
        renderer: cli.renderer,
        software_retry: cli.software_retry,
        fake: cli.fake.unwrap_or(false),
        page: cli.page,
        #[cfg(feature = "live-checks")]
        live_check: cli.live_check,
        #[cfg(feature = "live-checks")]
        result: cli.result,
        #[cfg(feature = "live-checks")]
        app_overlay_result: cli.app_overlay_result,
    }))
}

#[cfg(test)]
mod tests {
    #[cfg(any(feature = "live-checks", unix))]
    use super::*;

    #[cfg(feature = "live-checks")]
    fn parse_strs(values: &[&str]) -> Result<Command, String> {
        parse(values.iter().map(|v| (*v).to_owned()))
    }

    #[cfg(feature = "live-checks")]
    #[test]
    fn valid_control_character_path_is_kept() {
        let parsed = parse_strs(&["--live-check", "shell", "--result", "out\u{1b}file"]).unwrap();
        let Command::Run(args) = parsed else {
            panic!("expected run")
        };
        assert_eq!(args.result, Some(PathBuf::from("out\u{1b}file")));
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_values_report_an_error() {
        use std::os::unix::ffi::OsStringExt;
        assert!(parse([OsString::from("--page"), OsString::from_vec(vec![0xff])]).is_err());
    }
}
