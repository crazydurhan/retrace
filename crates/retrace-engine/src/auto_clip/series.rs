//! Kills soon after each other, as the announcer of a game counts them.

use std::time::{Duration, Instant};

use super::integration::GameState;
use super::moment::{Moment, Rules, Tracker};

/// Collects the user's kills that follow each other into one moment.
#[derive(Debug)]
pub struct SeriesTracker {
    /// How long after this many kills in a row the next one still belongs to them.
    gap: fn(u32) -> Duration,
    /// The user's kills in this match. `None` before the first message of a match, as kills from
    /// before that are not in the recording.
    seen: Option<u32>,
    /// The last kill, and how many there were in a row.
    series: Option<(Instant, u32)>,
    open: Option<Moment>,
    /// Of the series before, if it still has to be saved.
    closed: Option<Moment>,
}

impl SeriesTracker {
    pub fn new(gap: fn(u32) -> Duration) -> Self {
        Self {
            gap,
            seen: None,
            series: None,
            open: None,
            closed: None,
        }
    }

    fn due(&self, moment: &Moment, rules: &Rules) -> Option<Instant> {
        let Moment { first, last, kills } = *moment;
        let ended = last + (self.gap)(kills).max(rules.tail);
        // The start must not leave the memory.
        let latest = (last + rules.tail).max(first + rules.hold);
        (kills >= rules.min_kills).then(|| ended.min(latest))
    }
}

impl Tracker for SeriesTracker {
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
        let gap = self.gap;
        let series = self.series.filter(|&(last, kills)| now < last + gap(kills));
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
            .filter_map(|moment| self.due(moment, rules))
            .min()
    }

    fn poll(&mut self, now: Instant, rules: &Rules) -> Option<Moment> {
        let is_due = |moment: &Moment| self.due(moment, rules).is_some_and(|due| due <= now);
        if self.closed.as_ref().is_some_and(is_due) {
            return self.closed.take();
        }
        if self.open.as_ref().is_some_and(is_due) {
            return self.open.take();
        }
        None
    }
}
