//! Looks for a newer release on GitHub.
//!
//! The release page redirects to the newest version, so a single request that sends nothing about
//! the user is enough. [`package`] downloads its installer.

mod github;
pub mod package;

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use retrace_core::{Language, language, tr, update};

use crate::state::default_data_dir;

use self::package::{DownloadError, Package, PublicKey, Transfer};

/// Opens the newest release in a browser.
pub const RELEASE_PAGE: &str = "https://github.com/crazydurhan/retrace/releases/latest";

/// Version in the address of a release, such as `0.2.0` in `.../releases/tag/v0.2.0`.
fn version_in(address: &str) -> Option<&str> {
    let version = address.rsplit_once("/releases/tag/v")?.1;
    parse(version).map(|_| version)
}

fn parse(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|part| part.parse().ok());
    let parsed = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(parsed)
}

/// Whether `version` is newer than `current`.
pub(crate) fn is_newer(version: &str, current: &str) -> bool {
    match (parse(version), parse(current)) {
        (Some(version), Some(current)) => version > current,
        _ => false,
    }
}

/// What is known about newer versions.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum UpdateCheck {
    /// GitHub has not been asked since the window opened.
    #[default]
    NotYet,
    Running,
    UpToDate,
    Newer(String),
    Failed,
}

impl UpdateCheck {
    fn from_answer(address: io::Result<String>, current: &str) -> Self {
        let address = match address {
            Ok(address) => address,
            Err(err) => {
                tracing::debug!(error = %err, "could not look for a new version");
                return Self::Failed;
            }
        };
        match version_in(&address) {
            Some(version) if is_newer(version, current) => Self::Newer(version.to_string()),
            Some(_) => Self::UpToDate,
            None => {
                tracing::debug!(address, "the newest release has no usable version");
                Self::Failed
            }
        }
    }

    /// Says in the settings what the check found.
    pub fn describe(&self) -> String {
        match self {
            Self::NotYet => tr("Not checked yet.", "Henüz denetlenmedi.").to_string(),
            Self::Running => tr("Asking GitHub…", "GitHub'a soruluyor…").to_string(),
            Self::UpToDate => tr(
                "You have the newest version.",
                "En yeni sürümü kullanıyorsun.",
            )
            .to_string(),
            Self::Newer(version) => {
                tr!(
                    "Retrace {version} is available.",
                    "Retrace {version} çıktı."
                )
            }
            Self::Failed => tr(
                "Could not ask GitHub. Check your connection and try again.",
                "GitHub'a sorulamadı. Bağlantını denetleyip yeniden dene.",
            )
            .to_string(),
        }
    }
}

/// Address of the release notes of this version.
pub fn notes_of_this_version() -> String {
    format!(
        "https://github.com/crazydurhan/retrace/releases/tag/v{}",
        env!("CARGO_PKG_VERSION")
    )
}

/// Asks for the newest version. Blocks until GitHub answers.
pub fn look() -> UpdateCheck {
    let found =
        UpdateCheck::from_answer(github::newest_release_address(), env!("CARGO_PKG_VERSION"));
    if found == UpdateCheck::UpToDate {
        // The installer of this version has done its work.
        package::remove_others(&download_dir(), None);
    }
    found
}

fn download_dir() -> PathBuf {
    update::updates_dir(&default_data_dir())
}

/// Downloads the installer of `version` from GitHub. Blocks until it is there.
pub fn download(
    version: &str,
    key: &PublicKey,
    transfer: &Transfer,
) -> Result<Package, DownloadError> {
    package::download(&github::fetch, &download_dir(), version, key, transfer)
}

/// What happens once an update is installed. `installer/retrace.iss` does it, also when the
/// installation failed and the old version is still there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    /// The window opens again. The engine records again if it did, or stays off with `None`.
    Reopen { recording: Option<bool> },
    /// The engine starts as it does with Windows.
    Start,
    /// Retrace stays closed.
    Quit,
}

fn installer_args(after: After, language: Language) -> Vec<&'static str> {
    // Someone who waits for the window sees the progress.
    let mut args = vec![match after {
        After::Reopen { .. } => "/SILENT",
        After::Start | After::Quit => "/VERYSILENT",
    }];
    args.extend(["/SUPPRESSMSGBOXES", "/NORESTART"]);
    args.push(match language {
        Language::English => "/LANG=english",
        Language::Turkish => "/LANG=turkish",
    });
    args.push(match after {
        After::Reopen {
            recording: Some(true),
        } => "/UPDATE=recording",
        After::Reopen {
            recording: Some(false),
        } => "/UPDATE=idle",
        After::Reopen { recording: None } => "/UPDATE=off",
        After::Start => "/UPDATE=start",
        After::Quit => "/UPDATE=quit",
    });
    if matches!(after, After::Reopen { .. }) {
        args.push("/WINDOW=1");
    }
    args
}

/// Starts the installer of an update. It closes Retrace, once a clip that is being saved is
/// complete. Returns `None` if the file is not the signed one any more.
pub fn install(package: &Package, after: After) -> io::Result<Option<Child>> {
    // Days may have passed since the download.
    if !package.is_intact() {
        return Ok(None);
    }
    let dir = package.path.parent().unwrap_or(Path::new(""));
    if let Err(err) = note_attempt(dir, &package.version) {
        tracing::warn!(error = %err, "the window will not tell how the update went");
    }
    let installer = Command::new(&package.path)
        .args(installer_args(after, language()))
        .spawn()
        .inspect_err(|_| forget_attempt(dir))?;
    tracing::info!(version = package.version, ?after, "installing an update");
    Ok(Some(installer))
}

/// Names the version that is being installed, until the window has told how that went.
const ATTEMPT: &str = "installing.txt";

fn note_attempt(dir: &Path, version: &str) -> io::Result<()> {
    std::fs::write(dir.join(ATTEMPT), version)
}

fn forget_attempt(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(ATTEMPT));
}

/// How the last update went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LastUpdate {
    /// This version was installed.
    Installed,
    /// The old version still runs instead of this one.
    Failed(String),
}

/// Tells how the last update went: once if it worked, and otherwise until
/// [`forget_failed_update`].
pub fn last_update() -> Option<LastUpdate> {
    last_update_in(&download_dir(), env!("CARGO_PKG_VERSION"))
}

fn last_update_in(dir: &Path, current: &str) -> Option<LastUpdate> {
    let version = std::fs::read_to_string(dir.join(ATTEMPT)).ok()?;
    if is_newer(&version, current) {
        return Some(LastUpdate::Failed(version));
    }
    forget_attempt(dir);
    parse(&version).map(|_| LastUpdate::Installed)
}

pub fn forget_failed_update() {
    forget_attempt(&download_dir());
}

/// Returns what to do after the update if the engine asks to install one.
pub fn install_request<S: AsRef<str>>(args: impl IntoIterator<Item = S>) -> Option<After> {
    let mut args = args.into_iter();
    args.find(|arg| arg.as_ref() == update::INSTALL_ARG)?;
    match args.next()?.as_ref() {
        update::WHEN_STARTED => Some(After::Start),
        update::WHEN_QUIT => Some(After::Quit),
        _ => None,
    }
}

/// Installs the update that was downloaded, for the engine. There is one attempt: if it fails, the
/// engine that starts again must not try the same forever.
pub fn install_downloaded(after: After) {
    let dir = download_dir();
    let current = env!("CARGO_PKG_VERSION");
    let package = package::built_in_key().and_then(|key| package::downloaded(&dir, key, current));
    let Some(package) = package else {
        // Probably the version that runs now.
        package::remove_others(&dir, None);
        return;
    };
    package.forget();
    if last_update_in(&dir, current).is_some() {
        // It failed before. The user hears of that in the window and can try again there.
        return;
    }
    if let Err(err) = install(&package, after) {
        tracing::warn!(error = %err, "the installer did not start");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_from_release_addresses() {
        let tag = "https://github.com/crazydurhan/retrace/releases/tag/";
        assert_eq!(version_in(&format!("{tag}v0.2.0")), Some("0.2.0"));
        assert_eq!(version_in(&format!("{tag}v0.2.0-beta")), None);
        assert_eq!(version_in(&format!("{tag}nightly")), None);
        // Where GitHub redirects when there are no releases.
        assert_eq!(
            version_in("https://github.com/crazydurhan/retrace/releases"),
            None
        );
    }

    #[test]
    fn the_installer_learns_what_to_start_again() {
        let args = |after| installer_args(after, Language::Turkish).join(" ");
        let quiet = "/SUPPRESSMSGBOXES /NORESTART /LANG=turkish";
        let reopen = |recording| args(After::Reopen { recording });
        assert_eq!(
            reopen(Some(true)),
            format!("/SILENT {quiet} /UPDATE=recording /WINDOW=1")
        );
        assert_eq!(
            reopen(Some(false)),
            format!("/SILENT {quiet} /UPDATE=idle /WINDOW=1")
        );
        // The window starts the engine as usual.
        assert_eq!(
            reopen(None),
            format!("/SILENT {quiet} /UPDATE=off /WINDOW=1")
        );
        assert_eq!(
            args(After::Start),
            format!("/VERYSILENT {quiet} /UPDATE=start")
        );
        assert_eq!(
            args(After::Quit),
            format!("/VERYSILENT {quiet} /UPDATE=quit")
        );
    }

    #[test]
    fn the_window_learns_how_the_last_update_went() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        assert_eq!(last_update_in(dir, "0.2.0"), None);

        note_attempt(dir, "0.3.0").unwrap();
        // The old version still runs. This is said until the user has seen it.
        let failed = Some(LastUpdate::Failed("0.3.0".to_string()));
        assert_eq!(last_update_in(dir, "0.2.0"), failed);
        assert_eq!(last_update_in(dir, "0.2.0"), failed);
        // Meanwhile a second attempt or the user's own installation worked. This is said once.
        assert_eq!(last_update_in(dir, "0.3.0"), Some(LastUpdate::Installed));
        assert_eq!(last_update_in(dir, "0.3.0"), None);

        std::fs::write(dir.join(ATTEMPT), "nonsense").unwrap();
        assert_eq!(last_update_in(dir, "0.2.0"), None);
    }

    #[test]
    fn the_engine_asks_for_an_update_when_it_starts_or_quits() {
        assert_eq!(
            install_request(["ui", "--install-update", "start"]),
            Some(After::Start)
        );
        assert_eq!(
            install_request(["ui", "--install-update", "quit"]),
            Some(After::Quit)
        );
        assert_eq!(install_request(["ui", "--install-update"]), None);
        assert_eq!(install_request(["ui"]), None);
    }

    #[test]
    fn a_check_tells_what_it_found() {
        let found = |version: &str| {
            let address = format!("https://github.com/crazydurhan/retrace/releases/tag/v{version}");
            UpdateCheck::from_answer(Ok(address), "0.2.0")
        };
        assert_eq!(found("0.3.0"), UpdateCheck::Newer("0.3.0".to_string()));
        assert_eq!(found("0.2.0"), UpdateCheck::UpToDate);
        assert_eq!(found("0.1.1"), UpdateCheck::UpToDate);
        // Neither an error nor an address without a version means that this one is the newest.
        assert_eq!(found("next"), UpdateCheck::Failed);
        let offline = Err(std::io::ErrorKind::NotConnected.into());
        assert_eq!(
            UpdateCheck::from_answer(offline, "0.2.0"),
            UpdateCheck::Failed
        );
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.10.0"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        assert!(!is_newer("0.2", "0.1.0"));
        assert!(!is_newer("0.2.0.1", "0.1.0"));
    }
}
