//! Loads the settings when the engine starts, and says so when they cannot be used.

use std::path::Path;
use std::time::Duration;

use retrace_config::{ConfigError, ConfigLoadStatus, ConfigStore, RetraceConfig};
use retrace_core::tr;

/// Another program, such as a virus scanner, may hold the file for a moment.
const READ_ATTEMPTS: usize = 5;
const READ_PAUSE: Duration = Duration::from_millis(100);

/// Why the engine runs with the default settings although the user has a settings file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsProblem {
    /// It is no settings file any more. A copy was kept and a new one written.
    Damaged,
    /// A value in it is not allowed. A copy was kept, because the next change replaces the file.
    Invalid,
    /// Windows does not let Retrace read it.
    Unreadable,
}

impl SettingsProblem {
    /// Title and text for the user.
    pub fn describe(self) -> (&'static str, &'static str) {
        let title = tr("Default settings in use", "Varsayılan ayarlar kullanılıyor");
        let text = match self {
            Self::Damaged => tr(
                "The settings file was damaged. The old one is kept as config.toml.bak.",
                "Ayar dosyası bozulmuştu. Eskisi config.toml.bak adıyla duruyor.",
            ),
            Self::Invalid => tr(
                "A value in the settings file is not valid. The old one is kept as config.toml.bak.",
                "Ayar dosyasında geçersiz bir değer var. Eskisi config.toml.bak adıyla duruyor.",
            ),
            Self::Unreadable => tr(
                "The settings file cannot be read. Check your shortcuts and folder.",
                "Ayar dosyası okunamıyor. Kısayollarını ve klasörünü kontrol et.",
            ),
        };
        (title, text)
    }
}

/// Reads the settings, or takes the defaults and returns why.
pub fn load(path: &Path) -> (RetraceConfig, Option<SettingsProblem>) {
    let shown = path.display();
    let mut attempt = 1;
    let result = loop {
        match ConfigStore::load_or_default(path) {
            Err(ConfigError::Io { .. }) if attempt < READ_ATTEMPTS => {
                attempt += 1;
                std::thread::sleep(READ_PAUSE);
            }
            result => break result,
        }
    };
    let err = match result {
        Ok((config, ConfigLoadStatus::RecoveredFromCorrupt)) => {
            return (config, Some(SettingsProblem::Damaged));
        }
        Ok((config, status)) => {
            tracing::info!(path = %shown, ?status, "settings loaded");
            return (config, None);
        }
        Err(err) => err,
    };
    tracing::error!(path = %shown, error = %err, "settings not usable, taking the defaults");
    let problem = if matches!(err, ConfigError::Validation(_)) {
        if let Err(err) = std::fs::copy(path, ConfigStore::backup_path_for(path)) {
            tracing::warn!(error = %err, "no copy of the settings file");
        }
        SettingsProblem::Invalid
    } else {
        SettingsProblem::Unreadable
    };
    (RetraceConfig::default(), Some(problem))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_learns_why_the_settings_are_gone_and_keeps_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let backup = || std::fs::read_to_string(ConfigStore::backup_path_for(&path)).ok();
        let defaults = RetraceConfig::default();

        assert_eq!(load(&path), (defaults.clone(), None));

        let mut mine = defaults.clone();
        mine.replay.duration_secs = 90;
        ConfigStore::save_atomic(&path, &mine).unwrap();
        assert_eq!(load(&path), (mine, None));
        assert_eq!(backup(), None);

        let invalid = "[replay]\nduration_secs = 0\n";
        std::fs::write(&path, invalid).unwrap();
        let problem = Some(SettingsProblem::Invalid);
        assert_eq!(load(&path), (defaults.clone(), problem));
        assert_eq!(backup().as_deref(), Some(invalid));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);

        std::fs::write(&path, "nonsense").unwrap();
        let problem = Some(SettingsProblem::Damaged);
        assert_eq!(load(&path), (defaults.clone(), problem));
        assert_eq!(backup().as_deref(), Some("nonsense"));

        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let problem = Some(SettingsProblem::Unreadable);
        assert_eq!(load(&path), (defaults, problem));
    }
}
