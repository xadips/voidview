//! Error-only terminal safety for the developer command-line tools.

/// Parses the process arguments. A usage error that would echo a control character exits with a
/// fixed message instead, so a hostile argument cannot drive the terminal.
pub fn parse<T: clap::Parser>() -> T {
    let args: Vec<_> = std::env::args_os().collect();
    match T::try_parse_from(&args) {
        Ok(parsed) => parsed,
        Err(error) => {
            if error.use_stderr()
                && args
                    .iter()
                    .skip(1)
                    .any(|arg| arg.to_string_lossy().chars().any(char::is_control))
            {
                eprintln!("error: invalid arguments (control characters omitted)");
                std::process::exit(2);
            }
            error.exit()
        }
    }
}
