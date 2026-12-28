//! Failure detection and retry policy for the capture/encode worker.
//!
//! Kept free of platform APIs so the rules that decide when recording has really stopped can be
//! tested everywhere.

use std::collections::VecDeque;
use std::time::Duration;

use retrace_core::ClockUs;

/// Detects an encoder that is still being fed frames but no longer produces video.
///
/// Counts frames and the time spent on them, not wall-clock time, so pauses in capture (UAC
/// prompts, protected content, display changes) never look like an encoder failure.
#[derive(Debug, Clone)]
pub struct EncodeWatchdog {
    fps: u32,
    failed_frames: u32,
    failing_for: Duration,
    silent_frames: u32,
}

impl EncodeWatchdog {
    /// Seconds of consecutive submission errors tolerated before the pipeline is rebuilt.
    const MAX_FAILING_SECS: u32 = 1;
    /// Seconds without output tolerated, well above any lookahead or B-frame delay.
    const MAX_SILENT_SECS: u32 = 5;

    /// Creates a watchdog for an encoder fed at `fps` frames per second.
    pub fn new(fps: u32) -> Self {
        Self {
            fps: fps.max(1),
            failed_frames: 0,
            failing_for: Duration::ZERO,
            silent_frames: 0,
        }
    }

    /// Records a submitted frame that produced at least one packet.
    pub fn on_output(&mut self) {
        self.failed_frames = 0;
        self.failing_for = Duration::ZERO;
        self.silent_frames = 0;
    }

    /// Records an accepted frame that produced no packet. Returns `true` once the encoder has
    /// been silent for too long.
    pub fn on_silence(&mut self) -> bool {
        self.failed_frames = 0;
        self.failing_for = Duration::ZERO;
        self.silent_frames = self.silent_frames.saturating_add(1);
        self.is_silent_too_long()
    }

    /// Records a frame the encoder rejected after `took`. Returns `true` once errors have
    /// persisted for too long.
    pub fn on_error(&mut self, took: Duration) -> bool {
        self.failed_frames = self.failed_frames.saturating_add(1);
        self.silent_frames = self.silent_frames.saturating_add(1);
        self.failing_for = self.failing_for.saturating_add(took);
        self.failed_frames >= self.fps.saturating_mul(Self::MAX_FAILING_SECS)
            || self.failing_for >= Duration::from_secs(u64::from(Self::MAX_FAILING_SECS))
            || self.is_silent_too_long()
    }

    /// Returns `true` when the latest error is the first of its streak, so callers log it once
    /// instead of once per frame.
    pub fn is_first_error(&self) -> bool {
        self.failed_frames == 1
    }

    fn is_silent_too_long(&self) -> bool {
        self.silent_frames >= self.fps.saturating_mul(Self::MAX_SILENT_SECS)
    }
}

/// What the worker should do after a pipeline session ended with an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RebuildStep {
    /// Delay before the next rebuild attempt.
    pub backoff: Duration,
    /// `true` when retries alone are not fixing it.
    pub keeps_failing: bool,
}

/// Backoff across consecutive pipeline rebuilds.
#[derive(Debug, Clone, Default)]
pub struct RebuildPolicy {
    consecutive_failures: u32,
}

impl RebuildPolicy {
    const INITIAL_BACKOFF_MS: u64 = 150;
    const MAX_BACKOFF_MS: u64 = 5_000;
    const MAX_QUIET_FAILURES: u32 = 3;

    /// Seconds of video a session must record before its failure counts as a new outage. A
    /// pipeline that keeps dying after a few frames is still the same one.
    const HEALTHY_SECS: u32 = 5;

    /// Registers a failed session that had recorded `packets` video packets at `fps`.
    pub fn on_failure(&mut self, packets: u32, fps: u32) -> RebuildStep {
        if packets >= fps.max(1).saturating_mul(Self::HEALTHY_SECS) {
            self.consecutive_failures = 0;
        }
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);

        let doublings = (self.consecutive_failures - 1).min(8);
        let backoff_ms = (Self::INITIAL_BACKOFF_MS << doublings).min(Self::MAX_BACKOFF_MS);
        RebuildStep {
            backoff: Duration::from_millis(backoff_ms),
            keeps_failing: self.consecutive_failures >= Self::MAX_QUIET_FAILURES,
        }
    }
}

/// Decides when the user hears that recording has stopped by itself, and that it is back.
///
/// Counts the waits between attempts and the recorded packets, not the clock, so the time the
/// computer slept does not count.
#[derive(Debug, Clone)]
pub struct OutageAlert {
    fps: u32,
    waited: Duration,
    packets: u32,
    told: bool,
}

impl OutageAlert {
    /// A game that changes its screen mode or a driver that restarts takes less than this.
    const PATIENCE: Duration = Duration::from_secs(10);
    /// Seconds of video after which the recording counts as back.
    const STEADY_SECS: u32 = 5;

    /// Creates an alert for a recording of `fps` packets per second.
    pub fn new(fps: u32) -> Self {
        Self {
            fps: fps.max(1),
            waited: Duration::ZERO,
            packets: 0,
            told: false,
        }
    }

    /// Registers a pause of `wait` before the next attempt. Returns `true` when the user should
    /// hear that nothing is recorded.
    pub fn on_waiting(&mut self, wait: Duration) -> bool {
        self.packets = 0;
        self.waited = self.waited.saturating_add(wait);
        self.waited >= Self::PATIENCE && self.tell()
    }

    /// The same when waiting has already proved useless.
    pub fn on_hopeless(&mut self) -> bool {
        self.packets = 0;
        self.tell()
    }

    /// Registers that the screen is locked: nothing can be recorded, and nobody expects it.
    pub fn on_locked(&mut self) {
        self.packets = 0;
        self.waited = Duration::ZERO;
    }

    /// Registers a recorded packet. Returns `true` when the user, having heard of the outage,
    /// should hear that it is over.
    pub fn on_packet(&mut self) -> bool {
        self.packets = self.packets.saturating_add(1);
        if self.packets < self.fps.saturating_mul(Self::STEADY_SECS) {
            return false;
        }
        self.waited = Duration::ZERO;
        std::mem::take(&mut self.told)
    }

    fn tell(&mut self) -> bool {
        !std::mem::replace(&mut self.told, true)
    }
}

/// Counts the recorded frames that show something new. The others repeat the frame before, because
/// the game or the monitor gave less than the chosen frame rate.
#[derive(Debug, Clone, Default)]
pub struct NewFrameCounter {
    second: Option<(ClockUs, u32)>,
    /// New frames per second in each of the last seconds.
    seconds: VecDeque<u32>,
}

impl NewFrameCounter {
    /// Long enough to read the number after leaving the game.
    const KEPT_SECS: usize = 60;

    /// Registers a frame recorded at `at`. Once a second it returns the best second of the last
    /// minute.
    pub fn on_frame(&mut self, at: ClockUs, is_new: bool) -> Option<u32> {
        let (start, count) = self.second.get_or_insert((at, 0));
        let passed = at.0.saturating_sub(start.0);
        if passed < ClockUs::MICROS_PER_SEC {
            *count += u32::from(is_new);
            return None;
        }
        let per_second = i64::from(*count) * ClockUs::MICROS_PER_SEC / passed;
        self.second = Some((at, u32::from(is_new)));
        if self.seconds.len() == Self::KEPT_SECS {
            self.seconds.pop_front();
        }
        self.seconds.push_back(per_second as u32);
        self.seconds.iter().max().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records `secs` at 240 fps, where every `every`th frame is new. Returns the last count.
    fn record(counter: &mut NewFrameCounter, from: i64, secs: i64, every: i64) -> Option<u32> {
        (from * 240..(from + secs) * 240)
            .filter_map(|n| counter.on_frame(ClockUs(n * 1_000_000 / 240), n % every == 0))
            .last()
    }

    #[test]
    fn repeated_frames_do_not_count_as_new() {
        assert_eq!(record(&mut NewFrameCounter::default(), 0, 3, 2), Some(120));
        assert_eq!(record(&mut NewFrameCounter::default(), 0, 3, 1), Some(240));
        assert_eq!(record(&mut NewFrameCounter::default(), 0, 1, 1), None);
    }

    #[test]
    fn the_best_second_is_kept_for_a_minute() {
        let mut counter = NewFrameCounter::default();
        record(&mut counter, 0, 5, 2);
        assert_eq!(record(&mut counter, 5, 50, 240), Some(120));
        assert_eq!(record(&mut counter, 55, 20, 240), Some(1));
    }

    #[test]
    fn a_pause_in_the_recording_does_not_raise_the_count() {
        let mut counter = NewFrameCounter::default();
        for n in 0..120 {
            counter.on_frame(ClockUs(n * 1_000_000 / 240), true);
        }
        assert_eq!(counter.on_frame(ClockUs(10_000_000), true), Some(12));
    }

    #[test]
    fn persistent_encoder_errors_trip_after_one_second_of_frames() {
        let mut dog = EncodeWatchdog::new(60);
        for frame in 1..60 {
            assert!(
                !dog.on_error(Duration::ZERO),
                "tripped early at frame {frame}"
            );
        }
        assert!(dog.on_error(Duration::ZERO));
    }

    /// Each of these errors comes after a wait of two seconds, so counting frames would take
    /// minutes.
    #[test]
    fn a_driver_that_does_not_answer_trips_at_once() {
        let mut dog = EncodeWatchdog::new(60);
        assert!(dog.on_error(Duration::from_secs(2)));
        let mut dog = EncodeWatchdog::new(60);
        assert!(!dog.on_error(Duration::from_millis(600)));
        assert!(dog.on_error(Duration::from_millis(600)));
    }

    #[test]
    fn only_the_first_error_of_a_streak_is_reported() {
        let mut dog = EncodeWatchdog::new(60);
        dog.on_error(Duration::ZERO);
        assert!(dog.is_first_error());
        dog.on_error(Duration::ZERO);
        assert!(!dog.is_first_error());
        dog.on_output();
        dog.on_error(Duration::ZERO);
        assert!(dog.is_first_error());
    }

    #[test]
    fn occasional_errors_between_good_frames_never_trip() {
        let mut dog = EncodeWatchdog::new(60);
        for _ in 0..1_000 {
            assert!(!dog.on_error(Duration::ZERO));
            dog.on_output();
        }
    }

    #[test]
    fn lookahead_delay_is_tolerated_but_lasting_silence_trips() {
        let mut dog = EncodeWatchdog::new(15);
        for _ in 0..40 {
            assert!(!dog.on_silence());
        }
        dog.on_output();
        for _ in 0..74 {
            assert!(!dog.on_silence());
        }
        assert!(dog.on_silence());
    }

    #[test]
    fn errors_mixed_with_silence_still_trip() {
        let mut dog = EncodeWatchdog::new(60);
        let tripped = (0..300).any(|n| {
            if n % 2 == 0 {
                dog.on_error(Duration::ZERO)
            } else {
                dog.on_silence()
            }
        });
        assert!(tripped);
    }

    #[test]
    fn rebuilds_back_off_until_recording_lasts() {
        let mut policy = RebuildPolicy::default();
        let steps: Vec<RebuildStep> = (0..7).map(|n| policy.on_failure(n * 10, 60)).collect();
        let backoffs: Vec<u128> = steps.iter().map(|s| s.backoff.as_millis()).collect();
        assert_eq!(backoffs, [150, 300, 600, 1_200, 2_400, 4_800, 5_000]);
        let failing: Vec<bool> = steps.iter().map(|s| s.keeps_failing).collect();
        assert_eq!(failing, [false, false, true, true, true, true, true]);

        // A session that recorded for a while ends the outage, and retries are quick again.
        let first = policy.on_failure(300, 60);
        assert_eq!(first.backoff, Duration::from_millis(150));
        assert!(!first.keeps_failing);
    }

    fn told_after(alert: &mut OutageAlert, waits: usize) -> usize {
        (0..waits)
            .filter(|_| alert.on_waiting(Duration::from_millis(500)))
            .count()
    }

    #[test]
    fn a_short_interruption_is_not_reported() {
        let mut alert = OutageAlert::new(60);
        for _ in 0..50 {
            assert_eq!(told_after(&mut alert, 19), 0);
            assert!((0..300).all(|_| !alert.on_packet()));
        }
    }

    #[test]
    fn a_lasting_outage_and_its_end_are_each_reported_once() {
        let mut alert = OutageAlert::new(60);
        for _ in 0..2 {
            assert_eq!(told_after(&mut alert, 19), 0);
            assert_eq!(told_after(&mut alert, 1), 1);
            assert_eq!(told_after(&mut alert, 100), 0);
            assert_eq!((0..1_000).filter(|_| alert.on_packet()).count(), 1);
        }
    }

    #[test]
    fn a_recording_that_breaks_again_at_once_is_not_reported_as_back() {
        let mut alert = OutageAlert::new(60);
        assert!(alert.on_hopeless());
        for _ in 0..10 {
            assert!((0..299).all(|_| !alert.on_packet()));
            assert!(!alert.on_hopeless(), "told twice about one outage");
        }
        assert!((0..300).any(|_| alert.on_packet()));
    }

    #[test]
    fn nothing_is_reported_while_the_screen_is_locked() {
        let mut alert = OutageAlert::new(60);
        for _ in 0..1_000 {
            assert_eq!(told_after(&mut alert, 1), 0);
            alert.on_locked();
        }
    }
}
