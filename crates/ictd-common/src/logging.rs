//! Tracing initialization: console output + daily rolling log file.

use crate::error::CommonError;
use std::fs;
use std::path::Path;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::fmt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

/// Initializes structured tracing to stdout and `<logs_dir>/ictd-server.<date>.log`.
/// Keep the returned `WorkerGuard` alive for the lifetime of the process.
pub fn init_logging(logs_dir: &Path, level: &str) -> Result<WorkerGuard, CommonError> {
    fs::create_dir_all(logs_dir).map_err(|source| CommonError::Io {
        path: logs_dir.to_path_buf(),
        source,
    })?;

    let file_appender = tracing_appender::rolling::daily(logs_dir, "ictd-server.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);

    let filter = EnvFilter::try_from_default_env()
        .or_else(|_| EnvFilter::try_new(level))
        .map_err(|e| CommonError::LoggingInit(e.to_string()))?;

    let stdout_layer = fmt::layer().with_target(true).with_thread_ids(false);
    let file_layer = fmt::layer()
        .with_writer(non_blocking)
        .with_ansi(false)
        .with_target(true);

    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(stdout_layer)
        .with(file_layer)
        .try_init();

    Ok(guard)
}
