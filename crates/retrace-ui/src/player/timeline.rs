//! The part of a video that the timeline shows.

/// How much of a match the timeline shows at once. Over a whole match, a pixel would be several
/// seconds.
const PART_MS: u64 = 120_000;

/// What the timeline shows: a whole clip, or a part of a match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimelineView {
    /// Where the visible part starts.
    pub start_ms: u64,
    /// Length of the visible part.
    pub span_ms: u64,
    /// Length of the whole video.
    pub duration_ms: u64,
}

impl TimelineView {
    /// The timeline of a video. In a long match, the visible part starts at `start_ms` or as close
    /// to it as it can.
    pub fn new(duration_ms: u64, full_match: bool, start_ms: u64) -> Self {
        let span_ms = if full_match && duration_ms > 2 * PART_MS {
            PART_MS
        } else {
            duration_ms
        };
        Self {
            start_ms: start_ms.min(duration_ms - span_ms),
            span_ms,
            duration_ms,
        }
    }

    /// Whether more than the visible part is there.
    pub fn is_part(&self) -> bool {
        self.span_ms < self.duration_ms
    }

    /// Place of a moment, from `0.0` at the left edge to `1.0` at the right. Moments that are not
    /// visible lie beyond.
    pub fn ratio(&self, ms: u64) -> f32 {
        if self.span_ms == 0 {
            return 0.0;
        }
        ((ms as f64 - self.start_ms as f64) / self.span_ms as f64) as f32
    }

    /// The moment at a place between the edges.
    pub fn at(&self, ratio: f32) -> u64 {
        let within = f64::from(ratio.clamp(0.0, 1.0)) * self.span_ms as f64;
        self.start_ms + within.round() as u64
    }

    /// The same timeline with `ms` visible. It stays where it is as long as it can, so that nothing
    /// moves under the pointer.
    pub fn following(self, ms: u64) -> Self {
        let end_ms = self.start_ms + self.span_ms;
        let start_ms = if (self.start_ms..=end_ms).contains(&ms) {
            return self;
        } else if (end_ms..=end_ms + self.span_ms).contains(&ms) {
            ms - self.span_ms / 10
        } else {
            ms.saturating_sub(self.span_ms / 2)
        };
        let latest = self.duration_ms - self.span_ms;
        Self {
            start_ms: start_ms.min(latest),
            ..self
        }
    }
}

/// A jump to a kill goes this far before it, to show how it came about.
const KILL_LEAD_MS: u64 = 5_000;

/// The same for the user's own marks. They press the key only after something happened.
const OWN_LEAD_MS: u64 = 15_000;

/// Marks of a kind that are this close to the one before belong to it.
const SAME_MOMENT_MS: u64 = 5_000;

/// The video can only start at certain places, so a jump may land this much earlier.
const MAX_LANDING_GAP_MS: u64 = 10_000;

/// A marked moment of a match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark {
    pub at_ms: u64,
    /// Whether the user marked it. Otherwise it is a kill.
    pub own: bool,
}

impl Mark {
    /// Both kinds together, in the order in which they come.
    pub fn in_order(kills: &[u64], own: &[u64]) -> Vec<Self> {
        let kind = |places: &[u64], own| {
            let marks = places.iter().map(move |&at_ms| Self { at_ms, own });
            marks.collect::<Vec<_>>()
        };
        let mut marks = [kind(kills, false), kind(own, true)].concat();
        marks.sort_by_key(|mark| mark.at_ms);
        marks
    }

    /// Where a jump to it goes.
    pub fn run_up_ms(self) -> u64 {
        let lead = if self.own { OWN_LEAD_MS } else { KILL_LEAD_MS };
        self.at_ms.saturating_sub(lead)
    }
}

/// The mark to jump to from `position`, which is the next one or, if not `forward`, the one before.
/// `last` is the one of the last jump. Of kills soon after each other only the first is offered.
/// `marks` have to be in order.
pub fn next_mark(marks: &[Mark], position: u64, last: Option<Mark>, forward: bool) -> Option<Mark> {
    let mut before = [None; 2];
    let mut stops = marks.iter().copied().filter(|mark| {
        let before = before[usize::from(mark.own)].replace(mark.at_ms);
        before.is_none_or(|before| mark.at_ms > before + SAME_MOMENT_MS)
    });
    // While the jump's run-up plays, its mark counts as reached.
    let from = last
        .filter(|mark| {
            let earliest = mark.run_up_ms().saturating_sub(MAX_LANDING_GAP_MS);
            (earliest..=mark.at_ms).contains(&position)
        })
        .map_or(position, |mark| mark.at_ms);
    if forward {
        stops.find(|mark| mark.at_ms > from)
    } else {
        stops.take_while(|mark| mark.at_ms < from).last()
    }
}
