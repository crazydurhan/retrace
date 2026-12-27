use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use retrace_core::RetraceError;
use thiserror::Error;

use crate::schema::RetraceConfig;
use crate::validate::{ConfigValidationError, validate_config};

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Outcome returned alongside the loaded [`RetraceConfig`] by [`ConfigStore::load_or_default`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConfigLoadStatus {
    /// Existing `config.toml` was parsed and validated cleanly.
    Loaded,
    /// Configuration file did not exist; default settings were returned without modifying disk.
    Defaulted,
    /// Existing configuration file was corrupt/unparseable; its original bytes were preserved
    /// at `<path>.bak` and default settings were atomically restored.
    RecoveredFromCorrupt,
}

/// Errors that may occur while loading, validating, or saving [`RetraceConfig`].
#[derive(Debug, Error)]
pub enum ConfigError {
    /// Underlying filesystem error accessing or persisting the configuration file.
    #[error("configuration I/O error at '{path}': {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// Failed to serialize [`RetraceConfig`] to TOML.
    #[error("failed to serialize configuration to TOML: {0}")]
    Serialize(#[from] toml::ser::Error),
    /// One or more configuration fields failed validation constraints.
    #[error("configuration validation failed: {}", format_validation_errors(.0))]
    Validation(Vec<ConfigValidationError>),
}

impl From<ConfigError> for RetraceError {
    fn from(err: ConfigError) -> Self {
        match err {
            ConfigError::Io { path, source } => Self::Io(io::Error::new(
                source.kind(),
                format!("{}: {source}", path.display()),
            )),
            err => Self::Config(err.to_string()),
        }
    }
}

fn format_validation_errors(errors: &[ConfigValidationError]) -> String {
    errors
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

/// Atomic TOML persistence and corrupt-config recovery manager.
pub struct ConfigStore;

impl ConfigStore {
    /// Computes the backup file path for `path` by appending `.bak` to the full filename
    /// (e.g. `config.toml` -> `config.toml.bak`).
    pub fn backup_path_for(path: &Path) -> PathBuf {
        let mut os: OsString = path.as_os_str().to_os_string();
        os.push(".bak");
        PathBuf::from(os)
    }

    /// Loads and validates a [`RetraceConfig`] from `path`.
    ///
    /// - Missing file: returns `(RetraceConfig::default(), ConfigLoadStatus::Defaulted)`.
    /// - Valid TOML passing [`validate_config`]: returns `(cfg, ConfigLoadStatus::Loaded)`.
    /// - Corrupt UTF-8 or malformed TOML: preserves the exact original file bytes at
    ///   `<path>.bak`, atomically writes default settings to `path`, and returns
    ///   `(RetraceConfig::default(), ConfigLoadStatus::RecoveredFromCorrupt)`.
    /// - Syntactically valid TOML that violates [`validate_config`]: returns
    ///   `Err(ConfigError::Validation(errors))` while leaving the user's file untouched.
    pub fn load_or_default(path: &Path) -> Result<(RetraceConfig, ConfigLoadStatus), ConfigError> {
        let raw_bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Ok((RetraceConfig::default(), ConfigLoadStatus::Defaulted));
            }
            Err(source) => {
                return Err(ConfigError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };

        let parse_result: Result<RetraceConfig, String> = match std::str::from_utf8(&raw_bytes) {
            Ok(text) => toml::from_str::<RetraceConfig>(text).map_err(|err| err.to_string()),
            Err(err) => Err(format!("invalid UTF-8: {err}")),
        };

        match parse_result {
            Ok(cfg) => {
                validate_config(&cfg).map_err(ConfigError::Validation)?;
                Ok((cfg, ConfigLoadStatus::Loaded))
            }
            Err(parse_err) => {
                let backup_path = Self::backup_path_for(path);
                write_bytes_atomic(&backup_path, &raw_bytes)?;

                let default_cfg = RetraceConfig::default();
                Self::save_atomic(path, &default_cfg)?;

                tracing::warn!(
                    path = %path.display(),
                    backup = %backup_path.display(),
                    error = %parse_err,
                    "corrupt config.toml backed up and reset to defaults"
                );
                Ok((default_cfg, ConfigLoadStatus::RecoveredFromCorrupt))
            }
        }
    }

    /// Reads the settings at `path` without changing anything there, unless they are missing or
    /// not valid.
    pub fn read(path: &Path) -> Option<RetraceConfig> {
        let cfg = toml::from_str(&fs::read_to_string(path).ok()?).ok()?;
        validate_config(&cfg).is_ok().then_some(cfg)
    }

    /// Validates `cfg` and atomically writes it to `path` via a synced same-directory
    /// temporary file and atomic rename.
    ///
    /// Existing files at `path` are never modified if validation or serialization fails.
    pub fn save_atomic(path: &Path, cfg: &RetraceConfig) -> Result<(), ConfigError> {
        validate_config(cfg).map_err(ConfigError::Validation)?;
        let serialized = toml::to_string_pretty(cfg)?;
        write_bytes_atomic(path, serialized.as_bytes())?;
        tracing::debug!(path = %path.display(), "saved Retrace configuration atomically");
        Ok(())
    }
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), ConfigError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    fs::create_dir_all(parent).map_err(|source| ConfigError::Io {
        path: parent.to_path_buf(),
        source,
    })?;

    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.toml".to_string());

    let pid = std::process::id();
    let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.{pid}.{seq}.retrace.tmp"));

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
        .map_err(|source| ConfigError::Io {
            path: tmp_path.clone(),
            source,
        })?;

    if let Err(source) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(ConfigError::Io {
            path: tmp_path,
            source,
        });
    }

    // Explicitly close handle before rename (required on Windows NTFS).
    drop(file);

    if let Err(source) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(ConfigError::Io {
            path: path.to_path_buf(),
            source,
        });
    }

    // Best-effort parent directory fsync on Unix to make the rename durable across power loss.
    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }

    Ok(())
}
