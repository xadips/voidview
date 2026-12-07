//! Build, package, verify and assemble native desktop releases.

mod archive;
mod assembly;
mod build;
pub(crate) mod checksum;
mod layout;
mod licenses;
pub(crate) mod linux_update;
mod smoke;
mod update_feed;
pub(crate) mod windows_update;

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::process;
use crate::release::check_tag;

pub(super) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum Target {
    #[value(name = "x86_64-unknown-linux-gnu")]
    Linux,
    #[value(name = "x86_64-pc-windows-msvc")]
    Windows,
}

impl Target {
    fn triple(self) -> &'static str {
        match self {
            Self::Linux => "x86_64-unknown-linux-gnu",
            Self::Windows => "x86_64-pc-windows-msvc",
        }
    }

    fn suffix(self) -> &'static str {
        match self {
            Self::Linux => ".tar.gz",
            Self::Windows => ".zip",
        }
    }

    fn executable(self, name: &str) -> String {
        match self {
            Self::Linux => name.to_owned(),
            Self::Windows => format!("{name}.exe"),
        }
    }

    fn app_dir(self, root: &Path) -> PathBuf {
        match self {
            Self::Linux => root.join("bin"),
            Self::Windows => root.to_path_buf(),
        }
    }
}

#[derive(Parser)]
#[command(
    name = "cargo xtask package",
    about = "Manage native desktop release packages"
)]
struct Cli {
    #[command(subcommand)]
    command: PackageCommand,
}

#[derive(Subcommand)]
enum PackageCommand {
    /// Build the locked native desktop release binary.
    Build(BuildArgs),
    /// Build the native release model test harness.
    BuildSmoke(BuildArgs),
    /// Stage verified models and write a release archive.
    Archive(PackageArgs),
    /// Generate the third-party licence bundle with cargo-about.
    Licenses(LicensesArgs),
    /// Assemble validated release assets and matching source.
    Assemble(assembly::AssembleArgs),
    /// Verify the tag and workspace version.
    CheckTag {
        #[arg(long)]
        tag: String,
        #[arg(long)]
        commit: String,
    },
    /// Test extracted build identity, model discovery and inference.
    Smoke(smoke::SmokeArgs),
    /// Check the packaged GUI's startup identity.
    SmokeLog(smoke::LogArgs),
}

#[derive(Args)]
struct TargetArgs {
    #[arg(long, value_enum)]
    target: Target,
    /// Additional build prefix to remap or reject (repeatable).
    #[arg(long = "forbid-path")]
    forbid_paths: Vec<PathBuf>,
}

#[derive(Args)]
struct BuildArgs {
    #[command(flatten)]
    native: TargetArgs,
    #[arg(long)]
    target_dir: PathBuf,
}

#[derive(Args)]
struct PackageArgs {
    #[command(flatten)]
    native: TargetArgs,
    #[arg(long)]
    bin_dir: PathBuf,
    #[arg(long)]
    output_dir: PathBuf,
    /// Use a bundle made by `licenses` instead of running cargo-about here.
    #[arg(long)]
    licenses: Option<PathBuf>,
}

#[derive(Args)]
struct LicensesArgs {
    #[arg(long, value_enum)]
    target: Target,
    #[arg(long)]
    output: PathBuf,
}

pub(super) fn run(root: &Path, args: &[String]) -> ExitCode {
    let cli = match Cli::try_parse_from(
        std::iter::once("package").chain(args.iter().map(String::as_str)),
    ) {
        Ok(cli) => cli,
        Err(err) => {
            let code = u8::try_from(err.exit_code()).unwrap_or(1);
            let _ = err.print();
            return ExitCode::from(code);
        }
    };
    if let Err(err) = execute(root, cli) {
        eprintln!("package: {err}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn execute(root: &Path, cli: Cli) -> Result<()> {
    match cli.command {
        PackageCommand::Build(args) => build::build(root, &args),
        PackageCommand::BuildSmoke(args) => build::build_smoke(root, &args),
        PackageCommand::Archive(args) => build::package(root, &args),
        PackageCommand::Licenses(args) => {
            let output = std::path::absolute(&args.output)?;
            licenses::generate(root, args.target, &output)
        }
        PackageCommand::Assemble(args) => assembly::assemble(root, &args),
        PackageCommand::CheckTag { tag, commit } => {
            println!("{}", check_tag(root, &tag, &commit)?);
            Ok(())
        }
        PackageCommand::Smoke(args) => smoke::smoke(&args),
        PackageCommand::SmokeLog(args) => smoke::smoke_log(&args),
    }
}

fn command(root: &Path, executable: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(executable);
    command.current_dir(root);
    command
}

fn run_command(command: &mut Command) -> Result<()> {
    let status = command
        .status()
        .map_err(|err| command_error(command, err))?;
    if !status.success() {
        return Err(command_error(command, status).into());
    }
    Ok(())
}

fn capture(command: &mut Command) -> Result<String> {
    let result = process::stdout(command.stderr(Stdio::inherit()))
        .map_err(|err| command_error(command, err))?;
    match result {
        Ok(stdout) => Ok(String::from_utf8(stdout)?),
        Err(output) => Err(command_error(command, output.status).into()),
    }
}

fn command_error(command: &Command, err: impl std::fmt::Display) -> String {
    format!(
        "{:?} {:?}: {err}",
        command.get_program(),
        command.get_args()
    )
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}
