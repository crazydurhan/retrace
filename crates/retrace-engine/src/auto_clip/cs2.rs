//! Counter-Strike 2: what it tells about a round.

use std::time::Instant;

use super::integration::{GameState, Integration};
use super::moment::{Moment, Rules, Tracker};
use super::playing::CurrentMatch;

/// Name of the game's program, by which its clips are listed.
pub const APP_NAME: &str = "cs2";

pub const INTEGRATION: Integration = Integration {
    settings: "steamapps/common/Counter-Strike Global Offensive/game/csgo/cfg",
    subfolder: "",
    data: &["provider", "map", "round", "player_id", "player_state"],
    first_port: 41_730,
};

/// Modes that are one endless round, in which many kills are nothing special.
const MODES_WITHOUT_ROUNDS: [&str; 2] = ["deathmatch", "gungameprogressive"];

/// The match from loading the map to leaving it.
pub fn current_match(state: &GameState) -> Option<CurrentMatch> {
    let phase = state.text("/map/phase")?;
    Some(CurrentMatch {
        name: state.text("/map/name").unwrap_or_default().to_string(),
        ended: phase == "gameover",
    })
}

impl GameState {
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
    fn close_round(&mut self) {
        if let Some(mut open) = self.open.take() {
            open.settled = Some(open.moment.last);
            self.closed = Some(open);
        }
    }
}

impl Tracker for KillTracker {
    fn update(&mut self, now: Instant, state: &GameState) -> u32 {
        if !state.is_match() {
            self.close_round();
            self.seen = None;
            return 0;
        }
        let round = state.text("/round/phase");
        if round == Some("freezetime") {
            self.close_round();
            self.seen = Some(state.own_player().map_or(0, |(kills, _)| kills));
            return 0;
        }
        let mut new = 0;
        let mut settled = round == Some("over");
        if let Some((kills, health)) = state.own_player() {
            if self.seen.is_some_and(|seen| kills < seen) {
                self.close_round();
                self.seen = Some(0);
            }
            let seen = self.seen.replace(kills);
            new = seen.map_or(0, |seen| kills.saturating_sub(seen));
            if new > 0 {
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
        new
    }

    fn next_poll(&self, rules: &Rules) -> Option<Instant> {
        [&self.closed, &self.open]
            .into_iter()
            .flatten()
            .filter_map(|open| open.due(rules))
            .min()
    }

    fn poll(&mut self, now: Instant, rules: &Rules) -> Option<Moment> {
        for slot in [&mut self.closed, &mut self.open] {
            let is_due = |open: &mut Open| open.due(rules).is_some_and(|due| due <= now);
            if let Some(open) = slot.take_if(is_due) {
                return Some(open.moment);
            }
        }
        None
    }
}

#[cfg(test)]
#[path = "cs2_tests.rs"]
mod tests;
