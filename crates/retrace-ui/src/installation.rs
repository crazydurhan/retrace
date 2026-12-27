//! What the setup window does without being on screen.
//!
//! The installer unpacks this program and opens its window in place of its own pages. The window
//! then runs the same installer again without any pages, and that one writes a line to a file for
//! each step. `installer/retrace.iss` is the other side of both.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use retrace_config::{
    AudioConfig, AudioSourceConfig, ConfigError, ConfigStore, RetraceConfig, validate_config,
};
use retrace_core::{Language, tr};

use crate::updates::is_newer;

/// Opens the setup window. The path of the installer and the installed version, which may be
/// empty, follow.
const SETUP_ARG: &str = "--setup";
/// Opens the window that asks whether to remove Retrace. The path of a report file follows.
const UNINSTALL_ARG: &str = "--uninstall";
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

/// What to install, and how.
#[derive(Debug, Clone)]
pub struct Installation {
    pub installer: PathBuf,
    /// Folder in place of the usual one.
    pub folder: Option<PathBuf>,
    /// Only for the first installation.
    pub answers: Option<Answers>,
    pub language: Language,
    /// Where the installer keeps its own notes, for problems that nobody expected.
    pub log: PathBuf,
}

/// Why Retrace was not installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The user did not want it any more, and everything is as it was.
    Cancelled,
    /// A message for the user.
    Problem(String),
}

impl Installation {
    fn args(&self, report: &Path) -> Vec<OsString> {
        let language = match self.language {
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
        let with = |name: &str, value: &OsStr| {
            let mut arg = OsString::from(name);
            arg.push(value);
            arg
        };
        args.push(with("/REPORT=", report.as_os_str()));
        args.push(with("/LOG=", self.log.as_os_str()));
        let folder = self.folder.as_deref();
        args.extend(folder.map(|folder| with("/DIR=", folder.as_os_str())));
        let answers = self.answers.as_ref();
        args.extend(answers.map(|answers| with("/TASKS=", &answers.tasks())));
        args
    }

    /// Installs Retrace and returns the folder it is in. Blocks until the installer has finished,
    /// and meanwhile calls `on_percent`. Setting `cancel` takes a first installation back.
    pub fn run(&self, cancel: &AtomicBool, on_percent: impl Fn(u32)) -> Result<PathBuf, Failure> {
        let report = std::env::temp_dir().join(format!(
            "retrace-setup-{}-{:?}.txt",
            std::process::id(),
            std::thread::current().id()
        ));
        let cancelled = beside(&report, ".cancel");
        let clean_up = || {
            let _ = std::fs::remove_file(&report);
            let _ = std::fs::remove_file(&cancelled);
        };
        clean_up();
        let result = self.watch(
            &report,
            || cancel.load(Ordering::Relaxed) && std::fs::write(&cancelled, "").is_ok(),
            on_percent,
        );
        clean_up();
        result
    }

    /// `cancel` is asked again and again until it has told the installer to stop.
    fn watch(
        &self,
        report: &Path,
        cancel: impl Fn() -> bool,
        on_percent: impl Fn(u32),
    ) -> Result<PathBuf, Failure> {
        let could_not_start = |err: io::Error| {
            tracing::warn!(error = %err, "the installer did not run");
            Failure::Problem(tr!(
                "The installation could not be started. Download Retrace again. ({err})",
                "Kurulum başlatılamadı. Retrace'i yeniden indir. ({err})"
            ))
        };
        let mut process = Command::new(&self.installer)
            .args(self.args(report))
            .spawn()
            .map_err(could_not_start)?;
        let mut percent = 0;
        let mut cancelled = false;
        loop {
            // Asked for first, so that the report is complete once the installer has ended.
            let ended = process.try_wait().map_err(could_not_start)?;
            let text = std::fs::read_to_string(report).unwrap_or_default();
            let said = Report::parse(&text);
            if said.percent > percent {
                percent = said.percent;
                on_percent(percent);
            }
            cancelled = cancelled || cancel();
            let Some(status) = ended else {
                std::thread::sleep(LOOK_EVERY);
                continue;
            };
            tracing::info!(%status, report = text.trim_end().lines().last(), "the installer ended");
            return match said {
                Report {
                    folder: Some(folder),
                    ..
                } if status.success() => Ok(folder),
                Report {
                    problem: Some(problem),
                    ..
                } => Err(Failure::Problem(problem)),
                _ if cancelled && status.success() => Err(Failure::Cancelled),
                _ => Err(Failure::Problem(unexplained(status.code()))),
            };
        }
    }
}

/// A message for an installer that ended with `code` and gave no reason.
fn unexplained(code: Option<i32>) -> String {
    match code {
        // An error while it copied the files, such as a disk that is full now.
        Some(4) => tr(
            "Windows did not let the installer write all files. Make some room on the disk, close other programs, and try again.",
            "Windows bütün dosyaların yazılmasına izin vermedi. Diskte biraz yer aç, diğer programları kapat ve yeniden dene.",
        )
        .to_string(),
        code => {
            let code = code.unwrap_or(-1);
            tr!(
                "The installation stopped before it was done. Try again. (Code {code})",
                "Kurulum bitmeden durdu. Yeniden dene. (Kod {code})"
            )
        }
    }
}

/// The path of `report` with `ending` after its name.
fn beside(report: &Path, ending: &str) -> PathBuf {
    let mut path = report.as_os_str().to_owned();
    path.push(ending);
    path.into()
}

/// Returns the report file of the uninstaller if that started this program.
pub fn uninstall_request(args: impl IntoIterator<Item = OsString>) -> Option<PathBuf> {
    let mut args = args.into_iter();
    args.find(|arg| arg == UNINSTALL_ARG)?;
    args.next().map(PathBuf::from)
}

/// What the user wants the uninstaller to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// Nothing.
    Keep,
    Remove,
    /// The settings and the data of the gallery too. Clips are never deleted.
    RemoveWithSettings,
}

impl Removal {
    /// Tells the uninstaller, which is waiting for it.
    pub fn answer(self, report: &Path) -> io::Result<()> {
        let answer = match self {
            Self::Keep => "keep",
            Self::Remove => "remove",
            Self::RemoveWithSettings => "clean",
        };
        // The uninstaller reads the file as soon as it is there, so it has to be complete then.
        let draft = beside(report, ".draft");
        std::fs::write(&draft, answer)?;
        std::fs::rename(draft, beside(report, ".answer"))
    }
}

/// Blocks until the uninstaller is done. Returns whether that was within `patience`.
pub fn wait_until_removed(report: &Path, patience: Duration) -> bool {
    let started = Instant::now();
    loop {
        let text = std::fs::read_to_string(report).unwrap_or_default();
        if Report::parse(&text).folder.is_some() {
            return true;
        }
        if started.elapsed() > patience {
            return false;
        }
        std::thread::sleep(LOOK_EVERY);
    }
}

/// What the user wants, asked before the first installation.
#[derive(Debug, Clone, PartialEq)]
pub struct Answers {
    pub settings: RetraceConfig,
    /// Windows keeps this one, not the settings file.
    pub start_with_windows: bool,
    pub desktop_icon: bool,
}

impl Answers {
    /// The recommended answers, or those from the settings of an earlier installation.
    pub fn suggested(earlier: Option<RetraceConfig>) -> Self {
        let is_new = earlier.is_none();
        let mut answers = Self {
            settings: earlier.unwrap_or_default(),
            start_with_windows: true,
            desktop_icon: false,
        };
        if is_new {
            // A voice is recorded only if someone asks for it.
            answers.set_records_microphone(false);
        }
        answers
    }

    pub fn records_microphone(&self) -> bool {
        let mut sources = self.settings.audio.sources.iter();
        sources
            .any(|source| matches!(source, AudioSourceConfig::Microphone { .. }) && !source.muted())
    }

    pub fn set_records_microphone(&mut self, on: bool) {
        let sources = &mut self.settings.audio.sources;
        let mut found = false;
        for source in sources.iter_mut() {
            if let AudioSourceConfig::Microphone { muted, .. } = source {
                *muted = !on;
                found = true;
            }
        }
        if on && !found {
            let usual = AudioConfig::default().sources.into_iter();
            sources.extend(
                usual.filter(|source| matches!(source, AudioSourceConfig::Microphone { .. })),
            );
        }
    }

    /// Uses `chord` for saving clips. Returns whether that works together with the other settings.
    pub fn use_shortcut(&mut self, chord: String) -> bool {
        let before = std::mem::replace(&mut self.settings.hotkeys.save_replay, chord);
        let fits = validate_config(&self.settings).is_ok();
        if !fits {
            self.settings.hotkeys.save_replay = before;
        }
        fits
    }

    /// Memory that the recording takes, in MB and rounded.
    pub fn memory_mb(&self) -> u32 {
        const STEP: u32 = 25;
        let kbps = self.settings.encoder.bitrate_kbps + self.settings.audio.bitrate_kbps;
        let mb = u64::from(kbps) * u64::from(self.settings.replay.duration_secs) / 8_000;
        let steps = (mb as f32 / STEP as f32).round() as u32;
        steps.max(1) * STEP
    }

    /// Writes the settings to `path`. The engine reads them when the installation ends.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if path.exists() && ConfigStore::read(path).is_none() {
            let _ = std::fs::rename(path, ConfigStore::backup_path_for(path));
        }
        ConfigStore::save_atomic(path, &self.settings)
    }

    fn tasks(&self) -> OsString {
        let tasks = [
            (self.start_with_windows, "autostart"),
            (self.desktop_icon, "desktopicon"),
        ];
        let wanted = tasks
            .into_iter()
            .filter_map(|(on, task)| on.then_some(task));
        wanted.collect::<Vec<_>>().join(",").into()
    }
}

/// Free space on the drive of `folder`, which need not exist yet.
pub fn free_bytes(folder: &Path) -> Option<u64> {
    let folder = folder.ancestors().find(|folder| folder.is_dir())?;
    free_bytes_at(folder)
}

#[cfg(windows)]
fn free_bytes_at(folder: &Path) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::HSTRING;

    let mut free = 0;
    // SAFETY: the pointer is to a value that outlives the call.
    unsafe {
        GetDiskFreeSpaceExW(
            &HSTRING::from(folder.as_os_str()),
            Some(&raw mut free),
            None,
            None,
        )
    }
    .ok()?;
    Some(free)
}

#[cfg(not(windows))]
fn free_bytes_at(_folder: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installation(installer: &Path) -> Installation {
        Installation {
            installer: installer.to_path_buf(),
            folder: None,
            answers: None,
            language: Language::Turkish,
            log: PathBuf::from("log.txt"),
        }
    }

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
            let installation = Installation {
                folder: folder.map(PathBuf::from),
                ..installation(Path::new("setup.exe"))
            };
            let args = installation.args(Path::new("report.txt"));
            args.join(&OsString::from(" "))
        };
        let always = "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LANG=turkish /UPDATE=start /REPORT=report.txt /LOG=log.txt";
        assert_eq!(args(None), always);
        assert_eq!(
            args(Some("D:\\Retrace")),
            OsString::from(format!("{always} /DIR=D:\\Retrace"))
        );
    }

    #[test]
    fn recommended_answers_do_not_record_the_microphone() {
        let mut answers = Answers::suggested(None);
        assert!(answers.start_with_windows);
        assert!(!answers.desktop_icon);
        assert!(!answers.records_microphone());
        assert!(!answers.settings.general.setup_done);
        // The sound of the game stays on either way.
        let muted = |answers: &Answers| {
            let sources = answers.settings.audio.sources.iter();
            sources.map(|source| source.muted()).collect::<Vec<_>>()
        };
        assert_eq!(muted(&answers), [false, true]);
        answers.set_records_microphone(true);
        assert!(answers.records_microphone());
        assert_eq!(muted(&answers), [false, false]);
    }

    #[test]
    fn earlier_settings_are_the_suggestion() {
        let mut earlier = RetraceConfig::default();
        earlier.replay.duration_secs = 120;
        assert_eq!(Answers::suggested(Some(earlier.clone())).settings, earlier);
    }

    #[test]
    fn a_microphone_that_was_removed_comes_back() {
        let mut earlier = RetraceConfig::default();
        earlier.audio.sources.truncate(1);
        let mut answers = Answers::suggested(Some(earlier));
        assert!(!answers.records_microphone());
        answers.set_records_microphone(true);
        assert!(answers.records_microphone());
    }

    #[test]
    fn a_shortcut_has_to_fit_the_other_settings() {
        let mut answers = Answers::suggested(None);
        assert!(answers.use_shortcut("Alt+F10".to_string()));
        assert!(!answers.use_shortcut("nonsense".to_string()));
        assert_eq!(answers.settings.hotkeys.save_replay, "Alt+F10");
    }

    #[test]
    fn a_longer_replay_takes_more_memory() {
        let mut answers = Answers::suggested(None);
        let mut memory = |secs| {
            answers.settings.replay.duration_secs = secs;
            answers.memory_mb()
        };
        assert_eq!([30, 60, 120, 300].map(&mut memory), [75, 150, 300, 750]);
    }

    #[test]
    fn answers_reach_the_app() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        let mut answers = Answers::suggested(None);
        answers.settings.general.language = "tr".to_string();
        answers.save(&path).unwrap();
        assert_eq!(ConfigStore::read(&path), Some(answers.settings.clone()));

        // A file that cannot be read is kept next to the new one.
        std::fs::write(&path, "nonsense").unwrap();
        answers.save(&path).unwrap();
        assert_eq!(ConfigStore::read(&path), Some(answers.settings));
        let backup = std::fs::read_to_string(ConfigStore::backup_path_for(&path));
        assert_eq!(backup.unwrap(), "nonsense");
    }

    #[cfg(windows)]
    #[test]
    fn free_space_is_known_for_a_folder_that_does_not_exist_yet() {
        let folder = tempfile::tempdir().unwrap();
        assert!(free_bytes(&folder.path().join("new/clips")).unwrap() > 0);
    }

    #[test]
    fn the_installer_learns_what_belongs_to_windows() {
        let tasks = |start_with_windows, desktop_icon| {
            let answers = Answers {
                start_with_windows,
                desktop_icon,
                ..Answers::suggested(None)
            };
            let installation = Installation {
                answers: Some(answers),
                ..installation(Path::new("setup.exe"))
            };
            installation.args(Path::new("r")).pop().unwrap()
        };
        // Without this argument the installer would take its own suggestion.
        assert_eq!(tasks(false, false), "/TASKS=");
        assert_eq!(tasks(true, false), "/TASKS=autostart");
        assert_eq!(tasks(true, true), "/TASKS=autostart,desktopicon");
    }

    /// Runs `script` in place of the installer. Cancels when it is at `cancel_at`.
    #[cfg(unix)]
    fn install_with(script: &str, cancel_at: Option<u32>) -> (Result<PathBuf, Failure>, Vec<u32>) {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let installer = folder.path().join("setup.sh");
        let find_report = "for a in \"$@\"; do case $a in /REPORT=*) r=${a#/REPORT=};; esac; done";
        std::fs::write(&installer, format!("#!/bin/sh\n{find_report}\n{script}\n")).unwrap();
        std::fs::set_permissions(&installer, std::fs::Permissions::from_mode(0o755)).unwrap();
        let seen = std::cell::RefCell::new(Vec::new());
        let cancel = AtomicBool::new(false);
        let result = installation(&installer).run(&cancel, |percent| {
            seen.borrow_mut().push(percent);
            cancel.store(cancel_at == Some(percent), Ordering::Relaxed);
        });
        (result, seen.into_inner())
    }

    #[cfg(unix)]
    #[test]
    fn an_installation_tells_its_progress_and_its_folder() {
        let (result, seen) = install_with(
            "echo percent 20 >> $r; sleep 0.3; echo percent 100 >> $r; echo done /apps/Retrace >> $r",
            None,
        );
        assert_eq!(result, Ok(PathBuf::from("/apps/Retrace")));
        assert_eq!(seen, [20, 100]);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_installation_says_why() {
        let problem = |script| match install_with(script, None).0 {
            Err(Failure::Problem(problem)) => problem,
            other => panic!("{other:?}"),
        };
        assert_eq!(problem("echo problem No room. >> $r; exit 7"), "No room.");
        // The installer may end without a word, or before it was done.
        assert!(problem("exit 9").contains('9'));
        problem("echo done /apps >> $r; exit 1");
        problem("exit 0");
        let missing = installation(Path::new("/missing"));
        assert!(missing.run(&AtomicBool::new(false), |_| ()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn an_installation_can_be_cancelled() {
        let wait = "echo percent 20 >> $r; i=0; while [ ! -e $r.cancel ] && [ $i -lt 100 ]; do sleep 0.05; i=$((i+1)); done";
        let (result, _) = install_with(&format!("{wait}; [ $i -lt 100 ]"), Some(20));
        assert_eq!(result, Err(Failure::Cancelled));
        // Too late: it is installed.
        let (result, _) = install_with(&format!("{wait}; echo done /apps >> $r"), Some(20));
        assert_eq!(result, Ok(PathBuf::from("/apps")));
    }

    #[test]
    fn the_uninstaller_opens_a_window_and_hears_its_answer() {
        let args = |args: &[&str]| uninstall_request(args.iter().map(OsString::from));
        assert_eq!(
            args(&["ui", "--uninstall", "r.txt"]),
            Some(PathBuf::from("r.txt"))
        );
        assert_eq!(args(&["ui", "--uninstall"]), None);
        assert_eq!(args(&["ui", "--setup", "r.txt"]), None);

        let folder = tempfile::tempdir().unwrap();
        let report = folder.path().join("report.txt");
        let answer = |removal: Removal| {
            removal.answer(&report).unwrap();
            std::fs::read_to_string(folder.path().join("report.txt.answer")).unwrap()
        };
        assert_eq!(answer(Removal::Keep), "keep");
        assert_eq!(answer(Removal::Remove), "remove");
        assert_eq!(answer(Removal::RemoveWithSettings), "clean");
        // The uninstaller waits for exactly one file.
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[test]
    fn the_window_learns_when_retrace_is_gone() {
        let folder = tempfile::tempdir().unwrap();
        let report = folder.path().join("report.txt");
        assert!(!wait_until_removed(&report, Duration::from_millis(80)));
        std::fs::write(&report, "done C:\\Retrace\r\n").unwrap();
        assert!(wait_until_removed(&report, Duration::from_millis(80)));
    }
}
