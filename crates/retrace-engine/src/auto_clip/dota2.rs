//! Dota 2: kills soon after each other, as its announcer counts them.
//!
//! The game only talks if the user has added [`retrace_core::DOTA2_LAUNCH_OPTION`] to it in Steam.

use std::time::{Duration, Instant};

use super::integration::{GameState, Integration};
use super::moment::{Moment, Rules, Tracker};
use super::playing::CurrentMatch;

/// Name of the game's program, by which its clips are listed.
pub const APP_NAME: &str = "dota2";

pub const INTEGRATION: Integration = Integration {
    settings: "steamapps/common/dota 2 beta/game/dota/cfg",
    subfolder: "gamestate_integration",
    data: &["provider", "map", "player"],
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

/// Collects the user's kills that follow each other into one moment.
#[derive(Debug, Default)]
pub struct KillTracker {
    /// The user's kills in this match. `None` before the first message of a match, as kills from
    /// before that are not in the recording.
    seen: Option<u32>,
    /// The last kill, and how many there were in a row.
    series: Option<(Instant, u32)>,
    open: Option<Moment>,
    /// Of the series before, if it still has to be saved.
    closed: Option<Moment>,
}

impl Tracker for KillTracker {
    fn update(&mut self, now: Instant, state: &GameState) -> u32 {
        // Someone who watches gets the players of both teams, one level deeper.
        let kills = state.number("/player/kills");
        let before = std::mem::replace(&mut self.seen, kills);
        let (Some(kills), Some(before)) = (kills, before) else {
            return 0;
        };
        let new = kills.saturating_sub(before);
        if new == 0 {
            return 0;
        }
        let series = self.series.filter(|(last, _)| now < *last + SERIES_GAP);
        if series.is_none() {
            self.closed = self.open.take().or(self.closed);
        }
        let kills = series.map_or(0, |(_, kills)| kills) + new;
        self.series = Some((now, kills));
        let first = self.open.map_or(now, |open| open.first);
        self.open = Some(Moment {
            first,
            last: now,
            kills,
        });
        new
    }

    fn next_poll(&self, rules: &Rules) -> Option<Instant> {
        [&self.closed, &self.open]
            .into_iter()
            .flatten()
            .filter_map(|moment| due(moment, rules))
            .min()
    }

    fn poll(&mut self, now: Instant, rules: &Rules) -> Option<Moment> {
        [&mut self.closed, &mut self.open]
            .into_iter()
            .find_map(|slot| {
                slot.take_if(|moment| due(moment, rules).is_some_and(|due| due <= now))
            })
    }
}

fn due(moment: &Moment, rules: &Rules) -> Option<Instant> {
    let Moment { first, last, kills } = *moment;
    let ended = last + SERIES_GAP.max(rules.tail);
    // The start must not leave the memory.
    let latest = (last + rules.tail).max(first + rules.hold);
    (kills >= rules.min_kills).then(|| ended.min(latest))
}

#[cfg(test)]
#[path = "dota2_tests.rs"]
mod tests;
