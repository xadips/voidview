//! Daily-rotated tracing logs, optionally mirrored to stderr.

use tracing::field::{Field, Visit};
use tracing::{Event, Metadata, Subscriber};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{InitError, RollingFileAppender, Rotation};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

use crate::paths::Paths;

/// Environment variable holding an `EnvFilter` directive string.
pub const FILTER_ENV: &str = "VOIDVIEW_LOG";
const LOG_FILE_PREFIX: &str = "voidview";
const LOG_FILE_SUFFIX: &str = "log";
const MAX_LOG_FILES: usize = 7;

fn sensitive_target(target: &str) -> bool {
    target == "tungstenite" || target.starts_with("tungstenite::")
}

/// Tungstenite can log complete frames and handshakes. This global layer runs before either
/// output sink and cannot be overridden by the user's EnvFilter directives.
struct SensitiveTrafficFilter;

impl<S: Subscriber> Layer<S> for SensitiveTrafficFilter {
    fn enabled(&self, metadata: &Metadata<'_>, _ctx: Context<'_, S>) -> bool {
        !sensitive_target(metadata.target())
    }

    fn event_enabled(&self, event: &Event<'_>, _ctx: Context<'_, S>) -> bool {
        // tracing-log emits bridged events under the static "log" target and carries their
        // original target in this string field. Inspect it before either formatter sees them.
        #[derive(Default)]
        struct TargetVisitor(bool);
        impl Visit for TargetVisitor {
            fn record_debug(&mut self, _field: &Field, _value: &dyn std::fmt::Debug) {}

            fn record_str(&mut self, field: &Field, value: &str) {
                if field.name() == "log.target" && sensitive_target(value) {
                    self.0 = true;
                }
            }
        }

        let mut target = TargetVisitor::default();
        event.record(&mut target);
        !target.0
    }
}

#[derive(Debug, Clone, Copy)]
pub struct LogOptions<'a> {
    pub stderr: bool,
    /// Used when `VOIDVIEW_LOG` is unset or does not parse.
    pub default_filter: &'a str,
}

#[derive(Debug, thiserror::Error)]
pub enum LoggingError {
    #[error("cannot open the log file: {0}")]
    Appender(#[from] InitError),
    #[error("invalid log filter {filter:?}: {source}")]
    Filter {
        filter: String,
        source: tracing_subscriber::filter::ParseError,
    },
    #[error("a global logger is already installed")]
    AlreadyInitialized,
}

/// Keeps the background log writer alive; dropping it flushes pending lines.
#[must_use = "dropping the guard stops file logging"]
pub struct LogGuard {
    _file: WorkerGuard,
}

/// Installs the global `tracing` subscriber and bridges the `log` crate into it.
///
/// Files are `voidview.<date>.log` in `Paths::logs_dir()`, rotated daily with the newest 7 kept.
/// Callers must not log tokens, account identifiers or other secrets: nothing scrubs log lines.
/// A second call, or any other global logger, yields `LoggingError::AlreadyInitialized`.
pub fn init(paths: &Paths, options: LogOptions<'_>) -> Result<LogGuard, LoggingError> {
    let (filter, env_error) = match EnvFilter::try_from_env(FILTER_ENV) {
        Ok(filter) => (filter, None),
        Err(error) => {
            let fallback = parse_filter(options.default_filter)?;
            let env_error = std::env::var_os(FILTER_ENV).map(|_| error.to_string());
            (fallback, env_error)
        }
    };

    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(LOG_FILE_PREFIX)
        .filename_suffix(LOG_FILE_SUFFIX)
        .max_log_files(MAX_LOG_FILES)
        .build(paths.logs_dir())?;
    let (writer, guard) = tracing_appender::non_blocking(appender);

    let file_layer = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(writer);
    let stderr_layer = options.stderr.then(|| {
        tracing_subscriber::fmt::layer()
            .with_writer(std::io::stderr)
            .boxed()
    });

    tracing_subscriber::registry()
        .with(SensitiveTrafficFilter)
        .with(filter)
        .with(file_layer)
        .with(stderr_layer)
        .try_init()
        .map_err(|_| LoggingError::AlreadyInitialized)?;

    if let Some(error) = env_error {
        tracing::warn!("ignoring {FILTER_ENV}: {error}");
    }
    Ok(LogGuard { _file: guard })
}

fn parse_filter(filter: &str) -> Result<EnvFilter, LoggingError> {
    EnvFilter::try_new(filter).map_err(|source| LoggingError::Filter {
        filter: filter.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    fn read_logs(dir: &Path) -> String {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
            .collect()
    }

    #[test]
    fn writes_tracing_and_log_records_to_the_log_dir() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        paths.ensure().unwrap();
        let guard = init(
            &paths,
            LogOptions {
                stderr: false,
                default_filter: "info",
            },
        )
        .unwrap();

        tracing::info!("from tracing");
        tracing::debug!("filtered out");
        log::info!("from the log crate");

        let again = init(
            &paths,
            LogOptions {
                stderr: false,
                default_filter: "info",
            },
        );
        assert!(matches!(again, Err(LoggingError::AlreadyInitialized)));

        drop(guard);
        let logs = read_logs(&paths.logs_dir());
        assert!(logs.contains("from tracing"), "{logs}");
        assert!(logs.contains("from the log crate"), "{logs}");
        assert!(!logs.contains("filtered out"), "{logs}");

        let name = fs::read_dir(paths.logs_dir())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .file_name()
            .into_string()
            .unwrap();
        assert!(
            name.starts_with("voidview.") && name.ends_with(".log"),
            "{name}"
        );
    }

    #[test]
    fn invalid_default_filter_is_an_error() {
        assert!(matches!(
            parse_filter("info,=bad[["),
            Err(LoggingError::Filter { .. })
        ));
        assert!(parse_filter("warn,platform=debug").is_ok());
    }

    #[test]
    fn sensitive_socket_targets_never_reach_file_or_stderr_at_trace() {
        const CHILD_ROOT: &str = "VOIDVIEW_LOG_TEST_ROOT";
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            let paths = Paths::under(Path::new(&root));
            paths.ensure().unwrap();
            let guard = init(
                &paths,
                LogOptions {
                    stderr: true,
                    default_filter: "trace",
                },
            )
            .unwrap();
            tracing::trace!(target: "tungstenite", "blocked-tracing-sentinel");
            tracing::debug!(target: "tungstenite::handshake", "blocked-debug-sentinel");
            log::trace!(target: "tungstenite::protocol::frame", "blocked-log-sentinel");
            // Exercise the bridged event's static target and its normalized target field too.
            tracing::trace!(target: "log", { "log.target" = "tungstenite::protocol" }, "blocked-field-sentinel");
            tracing::trace!(target: "tungstenite_extra", "allowed-tracing-sentinel");
            log::trace!(target: "tungstenite_extra::protocol", "allowed-log-sentinel");
            drop(guard);
            return;
        }

        let root = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "logging::tests::sensitive_socket_targets_never_reach_file_or_stderr_at_trace",
                "--nocapture",
            ])
            .env(CHILD_ROOT, root.path())
            .env(
                FILTER_ENV,
                "trace,tungstenite=trace,tungstenite::protocol=trace",
            )
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        let file = read_logs(&Paths::under(root.path()).logs_dir());
        for sink in [&stderr, &file] {
            assert!(!sink.contains("blocked-"), "{sink}");
            assert!(sink.contains("allowed-tracing-sentinel"), "{sink}");
            assert!(sink.contains("allowed-log-sentinel"), "{sink}");
        }
    }
}
