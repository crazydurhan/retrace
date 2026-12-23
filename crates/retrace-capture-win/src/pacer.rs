//! Drift-free constant frame rate (CFR) pacer for static and variable-rate desktops.

use std::time::Duration;

use retrace_core::{ClockUs, RetraceError};

/// Decision returned by [`FramePacer::next_tick_due`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TickAction {
    /// Wait for the specified duration before the next frame slot becomes due.
    Wait(Duration),
    /// Emit a frame stamped with the returned presentation timestamp.
    EmitFrame(ClockUs),
}

/// Drift-free constant-FPS frame pacer.
///
/// Desktop capture APIs such as DXGI Desktop Duplication only deliver new textures when
/// pixels change on screen. `FramePacer` schedules exact rational frame slots so the
/// capture loop can re-emit the last GPU texture at constant FPS on static desktops
/// without cumulative microsecond drift, while resynchronizing cleanly after long stalls
/// (such as UAC prompts, sleep/wake, or GPU recovery backoff) without emitting burst
/// storms.
#[derive(Debug, Clone)]
pub struct FramePacer {
    target_fps: u32,
    origin_us: Option<ClockUs>,
    next_slot_index: u64,
    last_emitted_pts: Option<ClockUs>,
    emitted_frames: u64,
    resync_count: u64,
}

impl FramePacer {
    /// Creates a new pacer targeting `target_fps`.
    ///
    /// A zero value is safely clamped to `1` FPS to prevent division by zero. Use
    /// [`Self::try_new`] when callers need explicit validation errors.
    pub fn new(target_fps: u32) -> Self {
        Self {
            target_fps: target_fps.max(1),
            origin_us: None,
            next_slot_index: 0,
            last_emitted_pts: None,
            emitted_frames: 0,
            resync_count: 0,
        }
    }

    /// Creates a new pacer after validating that `target_fps` is strictly positive.
    pub fn try_new(target_fps: u32) -> Result<Self, RetraceError> {
        if target_fps == 0 {
            return Err(RetraceError::InvalidArgument(
                "target_fps must be greater than zero".into(),
            ));
        }
        Ok(Self::new(target_fps))
    }

    /// Returns the configured constant frame rate in frames per second.
    #[inline]
    pub const fn target_fps(&self) -> u32 {
        self.target_fps
    }

    /// Returns the nominal single-frame duration in microseconds (`1_000_000 / target_fps`).
    #[inline]
    pub const fn nominal_frame_duration_us(&self) -> u32 {
        (ClockUs::MICROS_PER_SEC as u32) / self.target_fps
    }

    /// Returns the total number of frames emitted since construction or last [`Self::reset`].
    #[inline]
    pub const fn emitted_frames(&self) -> u64 {
        self.emitted_frames
    }

    /// Returns the number of stall resynchronizations performed.
    #[inline]
    pub const fn resync_count(&self) -> u64 {
        self.resync_count
    }

    /// Resets pacing state (for example after capture backend reinitialization).
    pub fn reset(&mut self) {
        self.origin_us = None;
        self.next_slot_index = 0;
        self.last_emitted_pts = None;
        self.emitted_frames = 0;
        self.resync_count = 0;
    }

    /// Evaluates the next pacing decision for monotonic timestamp `now_us`.
    ///
    /// Uses exact rational slot arithmetic (`origin + (slot * 1_000_000) / fps`) so
    /// 60/120/144 FPS streams accumulate zero drift over arbitrarily long sessions.
    /// If `now_us` lags more than two frame intervals behind the next due slot (for
    /// example after a system stall or supervisor recovery), the pacer resynchronizes
    /// its origin to `now_us` and emits a single frame rather than a catch-up burst.
    pub fn next_tick_due(&mut self, now_us: ClockUs) -> TickAction {
        let Some(origin) = self.origin_us else {
            self.origin_us = Some(now_us);
            self.next_slot_index = 1;
            self.last_emitted_pts = Some(now_us);
            self.emitted_frames = self.emitted_frames.saturating_add(1);
            return TickAction::EmitFrame(now_us);
        };

        let due_us = self.slot_pts(origin, self.next_slot_index);
        if now_us < due_us {
            let wait_us = (due_us.0.saturating_sub(now_us.0)).max(0) as u64;
            return TickAction::Wait(Duration::from_micros(wait_us));
        }

        let frame_period_us = (ClockUs::MICROS_PER_SEC / i64::from(self.target_fps)).max(1);
        let lag_us = now_us.0.saturating_sub(due_us.0);
        let max_catchup_lag_us = frame_period_us.saturating_mul(2);

        let emit_pts = if lag_us > max_catchup_lag_us {
            // Resynchronize after a prolonged stall so we don't emit a burst of stale slots.
            let resynced = match self.last_emitted_pts {
                Some(prev) if now_us <= prev => ClockUs(prev.0.saturating_add(1)),
                _ => now_us,
            };
            self.origin_us = Some(resynced);
            self.next_slot_index = 1;
            self.resync_count = self.resync_count.saturating_add(1);
            resynced
        } else {
            let pts = match self.last_emitted_pts {
                Some(prev) if due_us <= prev => ClockUs(prev.0.saturating_add(1)),
                _ => due_us,
            };
            self.next_slot_index = self.next_slot_index.saturating_add(1);
            pts
        };

        self.last_emitted_pts = Some(emit_pts);
        self.emitted_frames = self.emitted_frames.saturating_add(1);
        TickAction::EmitFrame(emit_pts)
    }

    #[inline]
    fn slot_pts(&self, origin: ClockUs, slot_index: u64) -> ClockUs {
        let offset = (i128::from(slot_index) * i128::from(ClockUs::MICROS_PER_SEC))
            / i128::from(self.target_fps);
        let clamped = offset.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
        origin.saturating_add(ClockUs(clamped))
    }
}
