//! What the engine and the window both know about updates that were downloaded.

use std::path::{Path, PathBuf};

/// Makes `retrace-ui` install a downloaded update without opening a window. Followed by
/// [`WHEN_STARTED`] or [`WHEN_QUIT`].
pub const INSTALL_ARG: &str = "--install-update";
/// The engine has just started, and starts again after the update.
pub const WHEN_STARTED: &str = "start";
/// The user has quit Retrace, so it stays closed after the update.
pub const WHEN_QUIT: &str = "quit";

const DESCRIPTION_END: &str = "-update.txt";

/// Name of the signed description that belongs to the installer of `version`.
pub fn description_name(version: &str) -> String {
    format!("Retrace-{version}{DESCRIPTION_END}")
}

/// Version in the name of a description.
pub fn described_version(file_name: &str) -> Option<&str> {
    file_name
        .strip_prefix("Retrace-")?
        .strip_suffix(DESCRIPTION_END)
}

/// Where updates are downloaded to. They are large, so on Windows they stay out of the profile
/// that it may copy between computers.
pub fn updates_dir(data_dir: &Path) -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .filter(|dir| !dir.is_empty())
        .map_or_else(
            || data_dir.to_path_buf(),
            |dir| PathBuf::from(dir).join("Retrace"),
        )
        .join("updates")
}

/// Whether an update may wait in `dir`. Only the window can tell if it is a good one.
pub fn has_update(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| described_version(&entry.file_name().to_string_lossy()).is_some())
}
