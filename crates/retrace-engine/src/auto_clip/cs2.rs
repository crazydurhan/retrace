//! Counter-Strike 2: what it tells about a round, and the file that makes it tell.
//!
//! The game itself sends its state to an address given in a file in its `cfg` folder. Valve calls
//! this Game State Integration. Nothing is read from the game's memory.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;

/// Name of the game's program, by which its clips are listed.
pub const APP_NAME: &str = "cs2";

/// Modes that are one endless round, in which many kills are nothing special.
const MODES_WITHOUT_ROUNDS: [&str; 2] = ["deathmatch", "gungameprogressive"];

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

    fn text(&self, path: &str) -> Option<&str> {
        self.0.pointer(path)?.as_str()
    }

    fn number(&self, path: &str) -> Option<u32> {
        self.0.pointer(path)?.as_u64()?.try_into().ok()
    }

    fn is_match(&self) -> bool {
        let phase = self.text("/map/phase");
        let mode = self.text("/map/mode").unwrap_or_default();
        phase.is_some_and(|phase| phase != "warmup") && !MODES_WITHOUT_ROUNDS.contains(&mode)
    }

    /// Kills and health of the user. `None` while they watch somebody else.
    fn own_player(&self) -> Option<(u32, u32)> {
        let user = self.text("/provider/steamid")?;
        if self.text("/player/steamid") != Some(user) {
            return None;
        }
        let kills = self.number("/player/state/round_kills")?;
        Some((kills, self.number("/player/state/health").unwrap_or(100)))
    }
}

/// When a clip is worth it, and what is in it.
#[derive(Debug, Clone, Copy)]
pub struct Rules {
    /// Kills in one round.
    pub min_kills: u32,
    /// Kept before the first kill.
    pub lead: Duration,
    /// Kept after the last kill.
    pub tail: Duration,
    /// How long the first kill may wait for the end of the round without leaving the memory.
    pub hold: Duration,
}

/// Kills that belong together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub first: Instant,
    pub last: Instant,
    /// Kills of the whole round so far.
    pub kills: u32,
}

impl Moment {
    /// Length of the clip, and how long ago it ends.
    pub fn part(&self, now: Instant, rules: &Rules) -> (Duration, Duration) {
        let ago = |at| now.saturating_duration_since(at);
        let end = ago(self.last).saturating_sub(rules.tail);
        (ago(self.first) + rules.lead - end, end)
    }
}

#[derive(Debug, Clone, Copy)]
struct Open {
    moment: Moment,
    /// Since when no more kills are expected.
    settled: Option<Instant>,
}

impl Open {
    fn due(&self, rules: &Rules) -> Option<Instant> {
        let Moment { first, last, kills } = self.moment;
        (kills >= rules.min_kills).then(|| match self.settled {
            Some(settled) => settled.max(last) + rules.tail,
            None => (last + rules.tail).max(first + rules.hold),
        })
    }
}

/// Collects the user's kills of a round into one moment.
#[derive(Debug, Default)]
pub struct KillTracker {
    /// The user's kills in this round. `None` before the first message of a match, as kills from
    /// before that are not in the recording.
    seen: Option<u32>,
    open: Option<Open>,
    /// Of the round before, if it still has to be saved.
    closed: Option<Open>,
}

impl KillTracker {
    pub fn update(&mut self, now: Instant, state: &GameState) {
        if !state.is_match() {
            self.close_round();
            self.seen = None;
            return;
        }
        let round = state.text("/round/phase");
        if round == Some("freezetime") {
            self.close_round();
            self.seen = Some(state.own_player().map_or(0, |(kills, _)| kills));
            return;
        }
        let mut settled = round == Some("over");
        if let Some((kills, health)) = state.own_player() {
            if self.seen.is_some_and(|seen| kills < seen) {
                self.close_round();
                self.seen = Some(0);
            }
            if self.seen.replace(kills).is_some_and(|seen| kills > seen) {
                let open = self.open.get_or_insert(Open {
                    moment: Moment {
                        first: now,
                        last: now,
                        kills,
                    },
                    settled: None,
                });
                open.moment.last = now;
                open.moment.kills = kills;
            }
            settled |= health == 0;
        } else {
            settled = true;
        }
        if let Some(open) = &mut self.open
            && settled
        {
            open.settled.get_or_insert(now);
        }
    }

    fn close_round(&mut self) {
        if let Some(mut open) = self.open.take() {
            open.settled = Some(open.moment.last);
            self.closed = Some(open);
        }
    }

    /// When to call [`Self::poll`] if the game says nothing until then.
    pub fn next_poll(&self, rules: &Rules) -> Option<Instant> {
        [&self.closed, &self.open]
            .into_iter()
            .flatten()
            .filter_map(|open| open.due(rules))
            .min()
    }

    /// The moment that has to be saved now.
    pub fn poll(&mut self, now: Instant, rules: &Rules) -> Option<Moment> {
        for slot in [&mut self.closed, &mut self.open] {
            let is_due = |open: &mut Open| open.due(rules).is_some_and(|due| due <= now);
            if let Some(open) = slot.take_if(is_due) {
                return Some(open.moment);
            }
        }
        None
    }
}

/// The game reads every file whose name begins like this.
pub const FILE_NAME: &str = "gamestate_integration_retrace.cfg";

const GAME_FOLDER: &str = "steamapps/common/Counter-Strike Global Offensive/game/csgo/cfg";

/// The game's folders for such files, in all libraries of this Steam.
pub fn config_folders(steam: &Path) -> Vec<PathBuf> {
    let list = std::fs::read_to_string(steam.join("steamapps/libraryfolders.vdf"));
    let mut folders: Vec<PathBuf> = Vec::new();
    for library in std::iter::once(steam.to_path_buf()).chain(libraries(&list.unwrap_or_default()))
    {
        let folder = library.join(GAME_FOLDER);
        if folder.is_dir() && !folders.contains(&folder) {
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
pub fn write_files(folders: &[PathBuf], port: u16, token: &str) -> io::Result<bool> {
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
        "provider" "1"
        "map" "1"
        "round" "1"
        "player_id" "1"
        "player_state" "1"
    }}
}}
"#
    );
    let mut changed = false;
    for folder in folders {
        let path = folder.join(FILE_NAME);
        if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
            continue;
        }
        std::fs::write(&path, &text)?;
        changed = true;
    }
    Ok(changed)
}

pub fn remove_files(folders: &[PathBuf]) {
    for folder in folders {
        let path = folder.join(FILE_NAME);
        match std::fs::remove_file(&path) {
            Ok(()) => tracing::info!(path = %path.display(), "removed the file for CS2"),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "the file for CS2 stays");
            }
        }
    }
}

#[cfg(test)]
#[path = "cs2_tests.rs"]
mod tests;
