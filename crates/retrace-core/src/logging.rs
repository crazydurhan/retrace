//! Log output shared by the Retrace executables.
//!
//! Release builds on Windows have no console, so everything is also written to daily files that
//! users can attach to a bug report. Files stay on this computer.

use std::path::Path;

use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

/// Name of the folder inside the application data directory that holds log files.
pub const LOG_DIR_NAME: &str = "logs";

/// Number of daily log files kept per executable.
const MAX_LOG_FILES: usize = 7;

/// Opens the daily log file `<log_dir>/<app_name>.<YYYY-MM-DD>.log`, removing the oldest files.
fn open_log_file(
    log_dir: &Path,
    app_name: &str,
) -> Result<RollingFileAppender, tracing_appender::rolling::InitError> {
    RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(app_name)
        .filename_suffix("log")
        .max_log_files(MAX_LOG_FILES)
        .build(log_dir)
}

/// Sends `tracing` output to the console and to daily files in `log_dir`, and logs panics.
///
/// Without a writable `log_dir` logging continues on the console only. `RUST_LOG` overrides the
/// default `info` level.
pub fn init_logging(app_name: &str, log_dir: &Path) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let (file_layer, file_err) = match open_log_file(log_dir, app_name) {
        Ok(file) => (
            Some(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(file)
                    .boxed(),
            ),
            None,
        ),
        Err(err) => (None, Some(err)),
    };

    let _ = tracing_subscriber::registry()
        .with(file_layer)
        .with(tracing_subscriber::fmt::layer())
        .with(filter)
        .try_init();

    if let Some(err) = file_err {
        tracing::warn!(dir = %log_dir.display(), error = %err, "log files are unavailable");
    }

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("{info}");
        default_hook(info);
    }));

    tracing::info!(version = env!("CARGO_PKG_VERSION"), "{app_name} starting");
}
