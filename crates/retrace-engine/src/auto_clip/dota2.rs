//! Dota 2: kills soon after each other, as its announcer counts them.
//!
//! The game only talks if the user has added [`retrace_core::DOTA2_LAUNCH_OPTION`] to it in Steam.

use std::time::Duration;

use super::integration::{GameState, Integration};
use super::playing::CurrentMatch;

/// Name of the game's program, by which its clips are listed.
pub const APP_NAME: &str = "dota2";

pub const INTEGRATION: Integration = Integration {
    settings: "steamapps/common/dota 2 beta/game/dota/cfg",
    subfolder: "gamestate_integration",
    data: &["provider", "map", "player"],
    first_port: 41_740,
};

/// The game itself counts kills up to 18 seconds apart together. Its messages can be a little late.
const SERIES_GAP: Duration = Duration::from_secs(20);

/// The match from choosing the heroes to leaving it.
pub fn current_match(state: &GameState) -> Option<CurrentMatch> {
    let phase = state.text("/map/game_state")?;
    Some(CurrentMatch {
        name: state.text("/map/matchid").unwrap_or_default().to_string(),
        ended: phase == "DOTA_GAMERULES_STATE_POST_GAME",
    })
}

/// How long the next kill may take to belong to the ones before.
pub fn series_gap(_kills: u32) -> Duration {
    SERIES_GAP
}

#[cfg(test)]
#[path = "dota2_tests.rs"]
mod tests;
