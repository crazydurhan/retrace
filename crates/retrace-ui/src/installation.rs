//! What the setup window does without being on screen.
//!
//! The installer unpacks this program and opens its window in place of its own pages. The window
//! then runs the same installer again without any pages, and that one writes a line to a file for
//! each step. `installer/retrace.iss` is the other side of both.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use retrace_config::{ConfigStore, RetraceConfig};
use retrace_core::{Language, tr};

use crate::updates::is_newer;

/// Opens the setup window. The path of the installer and the installed version, which may be
/// empty, follow.
const SETUP_ARG: &str = "--setup";
/// Longest time between a step of the installer and its appearance in the window.
const LOOK_EVERY: Duration = Duration::from_millis(50);

/// What the installer asks this program to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupRequest {
    pub installer: PathBuf,
    /// Version that is on this computer already.
    pub installed: Option<String>,
}

/// Returns what to install if the installer started this program.
pub fn setup_request(args: impl IntoIterator<Item = OsString>) -> Option<SetupRequest> {
    let mut args = args.into_iter();
    args.find(|arg| arg == SETUP_ARG)?;
    let installer = PathBuf::from(args.next()?);
    let installed = args.next().and_then(|version| version.into_string().ok());
    Some(SetupRequest {
        installer,
        installed: installed.filter(|version| !version.is_empty()),
    })
}

/// How the version in the installer relates to the installed one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Occasion {
    First,
    Update,
    /// The same version again.
    Again,
    /// The installed version is newer.
    Back,
}

impl Occasion {
    pub fn of(installed: Option<&str>, offered: &str) -> Self {
        match installed {
            None => Self::First,
            Some(installed) if is_newer(offered, installed) => Self::Update,
            Some(installed) if is_newer(installed, offered) => Self::Back,
            Some(_) => Self::Again,
        }
    }
}

/// The folder for Retrace if the user picks `chosen`. Retrace gets a folder of its own, so that
/// removing it later touches nothing else.
pub fn folder_in(chosen: &Path) -> PathBuf {
    let is_own = |name: &std::ffi::OsStr| name.eq_ignore_ascii_case("Retrace");
    if chosen.file_name().is_some_and(is_own) {
        chosen.to_path_buf()
    } else {
        chosen.join("Retrace")
    }
}

/// Whether files can be written to an existing folder without administrator rights.
pub fn is_writable(folder: &Path) -> bool {
    let probe = folder.join(".retrace-test");
    std::fs::write(&probe, b"Retrace")
        .and_then(|()| std::fs::remove_file(&probe))
        .is_ok()
}

/// What the installer has written so far.
#[derive(Debug, Default, PartialEq, Eq)]
struct Report {
    percent: u32,
    /// Why nothing was installed, in the user's language.
    problem: Option<String>,
    /// Where Retrace is now.
    folder: Option<PathBuf>,
}

impl Report {
    fn parse(text: &str) -> Self {
        let mut report = Self::default();
        // Without its line break, a line may still be in the middle of being written.
        for line in text.split_inclusive('\n') {
            let Some(line) = line.strip_suffix('\n') else {
                continue;
            };
            let (step, detail) = line.trim_end().split_once(' ').unwrap_or_default();
            match step {
                "percent" => report.percent = detail.parse().unwrap_or(report.percent),
                "problem" => report.problem = Some(detail.to_string()),
                "done" => report.folder = Some(PathBuf::from(detail)),
                _ => {}
            }
        }
        report
    }
}

fn installer_args(folder: Option<&Path>, language: Language, report: &Path) -> Vec<OsString> {
    let language = match language {
        Language::English => "/LANG=english",
        Language::Turkish => "/LANG=turkish",
    };
    // The engine runs again afterwards, also if the installation failed and an old version is
    // still there.
    let mut args: Vec<OsString> = [
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        language,
        "/UPDATE=start",
    ]
    .map(OsString::from)
    .to_vec();
    let with_path = |name: &str, path: &Path| {
        let mut arg = OsString::from(name);
        arg.push(path);
        arg
    };
    args.push(with_path("/REPORT=", report));
    args.extend(folder.map(|folder| with_path("/DIR=", folder)));
    args
}

/// Installs Retrace and returns the folder it is in, or a message for the user. Blocks until the
/// installer has finished, and meanwhile calls `on_percent`.
pub fn install(
    installer: &Path,
    folder: Option<&Path>,
    language: Language,
    on_percent: impl Fn(u32),
) -> Result<PathBuf, String> {
    let report = std::env::temp_dir().join(format!(
        "retrace-setup-{}-{:?}.txt",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_file(&report);
    let result = run(installer, folder, language, &report, on_percent);
    let _ = std::fs::remove_file(&report);
    result
}

fn run(
    installer: &Path,
    folder: Option<&Path>,
    language: Language,
    report: &Path,
    on_percent: impl Fn(u32),
) -> Result<PathBuf, String> {
    let could_not_start = |err: io::Error| {
        tracing::warn!(error = %err, "the installer did not run");
        tr!(
            "The installation could not be started. Download Retrace again. ({err})",
            "Kurulum başlatılamadı. Retrace'i yeniden indir. ({err})"
        )
    };
    let mut process = Command::new(installer)
        .args(installer_args(folder, language, report))
        .spawn()
        .map_err(could_not_start)?;
    let mut percent = 0;
    loop {
        // Asked for first, so that the report is complete once the installer has ended.
        let ended = process.try_wait().map_err(could_not_start)?;
        let text = std::fs::read_to_string(report).unwrap_or_default();
        let said = Report::parse(&text);
        if said.percent > percent {
            percent = said.percent;
            on_percent(percent);
        }
        let Some(status) = ended else {
            std::thread::sleep(LOOK_EVERY);
            continue;
        };
        tracing::info!(%status, report = text.trim_end().lines().last(), "the installer ended");
        if let (true, Some(folder)) = (status.success(), said.folder) {
            return Ok(folder);
        }
        return Err(said.problem.unwrap_or_else(|| {
            let code = status.code().unwrap_or(-1);
            tr!(
                "The installation stopped before it was done. Try again. (Code {code})",
                "Kurulum bitmeden durdu. Yeniden dene. (Kod {code})"
            )
        }));
    }
}

/// Writes the language picked during the installation to the settings at `path`.
pub fn remember_language(path: &Path, code: &str) {
    let settings = if path.exists() {
        ConfigStore::read(path)
    } else {
        Some(RetraceConfig::default())
    };
    // Settings that cannot be read are left to the app, which keeps a copy of them.
    let Some(mut settings) = settings else {
        return;
    };
    settings.general.language = code.to_string();
    if let Err(err) = ConfigStore::save_atomic(path, &settings) {
        tracing::warn!(error = %err, "could not save the language");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(args: &[&str]) -> Option<SetupRequest> {
        setup_request(args.iter().map(OsString::from))
    }

    #[test]
    fn the_installer_opens_the_setup_window() {
        let request_for = |installed: Option<&str>| {
            Some(SetupRequest {
                installer: PathBuf::from("Retrace-Setup.exe"),
                installed: installed.map(str::to_string),
            })
        };
        assert_eq!(
            request(&["ui", "--setup", "Retrace-Setup.exe", ""]),
            request_for(None)
        );
        assert_eq!(
            request(&["ui", "--setup", "Retrace-Setup.exe", "0.3.0"]),
            request_for(Some("0.3.0"))
        );
        assert_eq!(request(&["ui", "--setup"]), None);
        assert_eq!(request(&["ui"]), None);
    }

    #[test]
    fn an_installed_version_changes_what_is_offered() {
        let occasion = |installed| Occasion::of(installed, "0.10.0");
        assert_eq!(occasion(None), Occasion::First);
        assert_eq!(occasion(Some("0.9.0")), Occasion::Update);
        assert_eq!(occasion(Some("0.10.0")), Occasion::Again);
        assert_eq!(occasion(Some("0.11.0")), Occasion::Back);
    }

    #[test]
    fn retrace_gets_a_folder_of_its_own() {
        assert_eq!(folder_in(Path::new("games")), Path::new("games/Retrace"));
        assert_eq!(
            folder_in(Path::new("games/retrace")),
            Path::new("games/retrace")
        );
    }

    #[test]
    fn a_folder_is_tried_without_leaving_anything() {
        let folder = tempfile::tempdir().unwrap();
        assert!(is_writable(folder.path()));
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
        assert!(!is_writable(&folder.path().join("missing")));
    }

    #[test]
    fn the_newest_line_of_the_report_counts() {
        assert_eq!(Report::parse(""), Report::default());
        assert_eq!(Report::parse("percent 3\r\npercent 41\r\n").percent, 41);
        // The last line is not complete yet.
        assert_eq!(Report::parse("percent 41\r\npercent 4").percent, 41);

        let done = Report::parse("percent 100\r\ndone C:\\Users\\Şule\\Retrace\r\n");
        assert_eq!(done.percent, 100);
        assert_eq!(done.folder, Some(PathBuf::from("C:\\Users\\Şule\\Retrace")));
        let full = Report::parse("problem Diskte yer yok.\r\n");
        assert_eq!(full.problem.as_deref(), Some("Diskte yer yok."));
    }

    #[test]
    fn the_installer_shows_nothing_itself() {
        let args = |folder: Option<&str>| {
            installer_args(
                folder.map(Path::new),
                Language::Turkish,
                Path::new("report.txt"),
            )
            .join(&OsString::from(" "))
        };
        let always = "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LANG=turkish /UPDATE=start /REPORT=report.txt";
        assert_eq!(args(None), always);
        assert_eq!(
            args(Some("D:\\Retrace")),
            OsString::from(format!("{always} /DIR=D:\\Retrace"))
        );
    }

    #[test]
    fn the_chosen_language_reaches_the_app() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        remember_language(&path, "tr");
        assert_eq!(ConfigStore::read(&path).unwrap().general.language, "tr");

        // Settings of an earlier installation stay.
        std::fs::write(&path, "[video]\nfps = 48").unwrap();
        remember_language(&path, "en");
        let settings = ConfigStore::read(&path).unwrap();
        assert_eq!(settings.general.language, "en");
        assert_eq!(settings.video.fps, 48);

        std::fs::write(&path, "nonsense").unwrap();
        remember_language(&path, "tr");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "nonsense");
    }

    /// Runs `script` in place of the installer.
    #[cfg(unix)]
    fn install_with(script: &str) -> (Result<PathBuf, String>, Vec<u32>) {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let installer = folder.path().join("setup.sh");
        let find_report = "for a in \"$@\"; do case $a in /REPORT=*) r=${a#/REPORT=};; esac; done";
        std::fs::write(&installer, format!("#!/bin/sh\n{find_report}\n{script}\n")).unwrap();
        std::fs::set_permissions(&installer, std::fs::Permissions::from_mode(0o755)).unwrap();
        let seen = std::cell::RefCell::new(Vec::new());
        let result = install(&installer, None, Language::English, |percent| {
            seen.borrow_mut().push(percent);
        });
        (result, seen.into_inner())
    }

    #[cfg(unix)]
    #[test]
    fn an_installation_tells_its_progress_and_its_folder() {
        let (result, seen) = install_with(
            "echo percent 20 >> $r; sleep 0.3; echo percent 100 >> $r; echo done /apps/Retrace >> $r",
        );
        assert_eq!(result, Ok(PathBuf::from("/apps/Retrace")));
        assert_eq!(seen, [20, 100]);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_installation_says_why() {
        let (result, _) = install_with("echo problem No room. >> $r; exit 7");
        assert_eq!(result, Err("No room.".to_string()));
        // The installer may end without a word, or before it was done.
        assert!(install_with("exit 4").0.unwrap_err().contains('4'));
        assert!(install_with("echo done /apps >> $r; exit 1").0.is_err());
        assert!(install(Path::new("/missing"), None, Language::English, |_| ()).is_err());
    }
}
