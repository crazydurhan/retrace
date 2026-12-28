//! Language of the texts that people see, in the window, the corner notification, and the tray.
//!
//! Every text stands in the code in both languages, side by side: [`tr`] picks a fixed text and
//! [`tr!`](crate::tr!) formats one. A text cannot lack its translation that way. Logs stay English.

use std::sync::atomic::{AtomicBool, Ordering};

/// Whether the texts are Turkish. They are English otherwise.
static TURKISH: AtomicBool = AtomicBool::new(false);

/// Languages of the interface.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    /// Used for every system language that has no translation.
    #[default]
    English,
    Turkish,
}

impl Language {
    /// The language of a code such as `"tr"` or `"tr-TR"`, if the interface has it.
    pub fn from_code(code: &str) -> Option<Self> {
        match code.split(['-', '_']).next()?.to_ascii_lowercase().as_str() {
            "tr" => Some(Self::Turkish),
            "en" => Some(Self::English),
            _ => None,
        }
    }

    /// The language for a setting. `"auto"` and unknown codes follow the operating system.
    pub fn from_setting(setting: &str) -> Self {
        Self::from_code(setting)
            .or_else(|| Self::from_code(&sys_locale::get_locale()?))
            .unwrap_or_default()
    }
}

/// Changes the language of every text from now on.
pub fn set_language(language: Language) {
    TURKISH.store(language == Language::Turkish, Ordering::Relaxed);
}

/// Current language.
pub fn language() -> Language {
    if TURKISH.load(Ordering::Relaxed) {
        Language::Turkish
    } else {
        Language::English
    }
}

/// Picks a text in the current language.
pub fn tr(english: &'static str, turkish: &'static str) -> &'static str {
    match language() {
        Language::English => english,
        Language::Turkish => turkish,
    }
}

/// Formats a text in the current language, like [`format!`]: `tr!("{n} clips", "{n} klip")`.
#[macro_export]
macro_rules! tr {
    ($english:literal, $turkish:literal $(,)?) => {
        match $crate::i18n::language() {
            $crate::i18n::Language::English => ::std::format!($english),
            $crate::i18n::Language::Turkish => ::std::format!($turkish),
        }
    };
}

/// Writes a number with the decimal separator of the current language.
pub fn decimal(value: f64, digits: usize) -> String {
    let text = format!("{value:.digits$}");
    match language() {
        Language::English => text,
        Language::Turkish => text.replace('.', ","),
    }
}

/// Writes a whole percentage the way the current language does.
pub fn percent(value: u32) -> String {
    tr!("{value}%", "%{value}")
}

/// Writes a number of kills in a game.
pub fn kills(count: u32) -> String {
    match count {
        1 => tr("1 kill", "1 leş").to_string(),
        _ => tr!("{count} kills", "{count} leş"),
    }
}

/// Writes a file size, in GB from 1 GB on.
pub fn file_size(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        format!("{} GB", decimal(mb / 1024.0, 1))
    } else {
        format!("{} MB", decimal(mb, 1))
    }
}
