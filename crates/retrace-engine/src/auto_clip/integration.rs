//! How games of Valve tell about themselves.
//!
//! The game itself sends its state to an address given in a file in its folder for settings. Valve
//! calls this Game State Integration. Nothing is read from the game's memory.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// What the game said last.
#[derive(Debug)]
pub struct GameState(Value);

impl GameState {
    pub fn parse(body: &[u8]) -> Option<Self> {
        serde_json::from_slice(body)
            .ok()
            .filter(Value::is_object)
            .map(Self)
    }

    /// Whether the message comes from the game that has our file, and not from another program or
    /// a web page.
    pub fn has_token(&self, token: &str) -> bool {
        self.text("/auth/token") == Some(token)
    }

    pub(super) fn text(&self, path: &str) -> Option<&str> {
        self.0.pointer(path)?.as_str()
    }

    pub(super) fn number(&self, path: &str) -> Option<u32> {
        self.0.pointer(path)?.as_u64()?.try_into().ok()
    }
}

/// The game reads every file whose name begins like this.
pub const FILE_NAME: &str = "gamestate_integration_retrace.cfg";

/// Where a game looks for such files, and what it is asked for.
#[derive(Debug, Clone, Copy)]
pub struct Integration {
    /// The game's folder for settings below that of a Steam library.
    pub settings: &'static str,
    /// Below `settings`. The game reads it, but it may not be there yet.
    pub subfolder: &'static str,
    /// Parts of the game's state.
    pub data: &'static [&'static str],
    /// Retrace listens here, or on one of the next nine ports. The game learns it from its file,
    /// but only when it starts, so each game has its own.
    pub first_port: u16,
}

/// The game's folders for such files, in all libraries of this Steam. They may not exist, but the
/// game does.
pub fn config_folders(steam: &Path, integration: &Integration) -> Vec<PathBuf> {
    let list = std::fs::read_to_string(steam.join("steamapps/libraryfolders.vdf"));
    let mut folders: Vec<PathBuf> = Vec::new();
    for library in std::iter::once(steam.to_path_buf()).chain(libraries(&list.unwrap_or_default()))
    {
        let settings = library.join(integration.settings);
        let folder = settings.join(integration.subfolder);
        if settings.is_dir() && !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

/// The `"path"  "D:\\Games"` lines of Steam's list.
fn libraries(list: &str) -> impl Iterator<Item = PathBuf> {
    list.lines().filter_map(|line| {
        let value = line.trim().strip_prefix("\"path\"")?.trim();
        let path = value.strip_prefix('"')?.strip_suffix('"')?;
        Some(PathBuf::from(path.replace("\\\\", "\\")))
    })
}

/// The token of an earlier file. Keeping it spares the user from starting the game again.
pub fn read_token(folders: &[PathBuf]) -> Option<String> {
    folders.iter().find_map(|folder| {
        let text = std::fs::read_to_string(folder.join(FILE_NAME)).ok()?;
        let value = text.split("\"token\" \"").nth(1)?;
        let token = &value[..value.find('"')?];
        (!token.is_empty()).then(|| token.to_string())
    })
}

pub fn new_token() -> String {
    // Each `RandomState` has keys that nobody else knows.
    let part = || RandomState::new().build_hasher().finish();
    format!("{:016x}{:016x}", part(), part())
}

/// Makes the game send its state to `port`. Returns whether it has to be started again for that.
pub fn write_files(
    folders: &[PathBuf],
    integration: &Integration,
    port: u16,
    token: &str,
) -> io::Result<bool> {
    let data = integration.data.iter();
    let data: String = data
        .map(|part| format!("        \"{part}\" \"1\"\n"))
        .collect();
    let text = format!(
        r#""Retrace"
{{
    "uri" "http://127.0.0.1:{port}/"
    "timeout" "5.0"
    "buffer" "0.1"
    "throttle" "0.5"
    "heartbeat" "30.0"
    "auth"
    {{
        "token" "{token}"
    }}
    "data"
    {{
{data}    }}
}}
"#
    );
    let mut changed = false;
    for folder in folders {
        let path = folder.join(FILE_NAME);
        if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
            continue;
        }
        std::fs::create_dir_all(folder)?;
        std::fs::write(&path, &text)?;
        changed = true;
    }
    Ok(changed)
}

pub fn remove_files(folders: &[PathBuf], integration: &Integration) {
    for folder in folders {
        let path = folder.join(FILE_NAME);
        match std::fs::remove_file(&path) {
            Ok(()) => {
                tracing::info!(path = %path.display(), "removed the file for a game");
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "the file for a game stays");
            }
        }
        if !integration.subfolder.is_empty() {
            // It stays if other programs have files there.
            let _ = std::fs::remove_dir(folder);
        }
    }
}

#[cfg(test)]
#[path = "integration_tests.rs"]
mod tests;
