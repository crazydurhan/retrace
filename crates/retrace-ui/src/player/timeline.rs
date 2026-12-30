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
