//! Kills that belong together and become one clip.

use std::time::{Duration, Instant};

use super::integration::GameState;

/// When a clip is worth it, and what is in it.
#[derive(Debug, Clone, Copy)]
pub struct Rules {
    /// Kills that have to belong together.
    pub min_kills: u32,
    /// Kept before the first kill.
    pub lead: Duration,
    /// Kept after the last kill.
    pub tail: Duration,
    /// How long the first kill may wait for more without leaving the memory.
    pub hold: Duration,
}

/// Kills that belong together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub first: Instant,
    pub last: Instant,
    /// Kills of the whole round or series so far.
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

/// Finds the moments in what a game says.
pub trait Tracker: Send {
    /// Takes over what the game said, and returns how many kills are new.
    fn update(&mut self, now: Instant, state: &GameState) -> u32;

    /// When to call [`Self::poll`] if the game says nothing until then.
    fn next_poll(&self, rules: &Rules) -> Option<Instant>;

    /// The moment that has to be saved now.
    fn poll(&mut self, now: Instant, rules: &Rules) -> Option<Moment>;
}
