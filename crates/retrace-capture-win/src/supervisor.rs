//! Automatic capture recovery supervisor with bounded exponential backoff.
//!
//! Ensures desktop replay capture **never** transitions to [`ReplayState::Stopped`] on
//! DRM/HDCP transitions, UAC prompts, Alt+Tab fullscreen mode switches, HDR toggles, or
//! GPU device resets (`DXGI_ERROR_ACCESS_LOST` / `DXGI_ERROR_DEVICE_REMOVED`).

use std::time::Duration;

use retrace_core::{FrameSource, ReplayState, RetraceError, VideoFrame};
use thiserror::Error;

/// Recoverable capture backend error classified for [`CaptureSupervisor`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CaptureError {
    /// Desktop duplication session was invalidated (`DXGI_ERROR_ACCESS_LOST`, UAC, Alt+Tab, DRM).
    #[error("desktop capture access lost")]
    AccessLost,

    /// Display resolution, refresh rate, or Windows HDR color space changed.
    #[error("display mode or HDR state changed (now_hdr={now_hdr})")]
    ModeOrHdrChanged {
        /// Whether HDR is active after the display change.
        now_hdr: bool,
    },

    /// Graphics device was removed or reset (`DXGI_ERROR_DEVICE_REMOVED` / `DXGI_ERROR_DEVICE_RESET`).
    #[error("graphics device removed or reset")]
    DeviceRemoved,

    /// No desktop frame update arrived within the acquire timeout (normal on a static desktop).
    #[error("desktop frame acquire timed out")]
    Timeout,

    /// Any other transient capture error that should be recovered via reinitialization.
    #[error("transient capture error: {0}")]
    Transient(String),
}

/// High-level action emitted by [`CaptureSupervisor::poll_next`] for the orchestrator/encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    /// Steady-state operation; no recovery intervention is required.
    None,
    /// Backend is recovering; caller should sleep for `backoff_ms` before polling again.
    BackoffAndRetry {
        /// Bounded exponential backoff delay in milliseconds.
        backoff_ms: u64,
    },
    /// First frame delivered after recovery or mode/HDR change; encoder must emit an IDR keyframe.
    RequestIdrKeyframe,
}

/// Abstract single-monitor capture backend supervised by [`CaptureSupervisor`].
///
/// Implemented by `DxgiDda1Capture` and `WgcMonitorCapture` on Windows, and by scripted
/// mock backends in cross-platform unit tests.
pub trait CaptureBackend {
    /// Frame payload produced by this capture backend.
    type Frame;

    /// Attempts to acquire the next captured frame.
    fn acquire_next(&mut self) -> Result<Self::Frame, CaptureError>;

    /// Reinitializes the underlying capture session after loss, mode/HDR change, or device reset.
    ///
    /// When triggered by [`CaptureError::ModeOrHdrChanged`], `hdr_hint` conveys `Some(now_hdr)`
    /// so the backend can immediately enable or disable HDR-to-SDR tone-mapping.
    fn reinitialize(&mut self, hdr_hint: Option<bool>) -> Result<(), CaptureError>;

    /// Reports whether automatic HDR-to-SDR tone-mapping is currently active on the backend.
    fn is_hdr_active(&self) -> bool {
        false
    }

    /// Reports whether Windows shows a screen that no program may record, such as the lock
    /// screen or a UAC prompt. Asked only while capture is lost.
    fn is_screen_withheld(&self) -> bool {
        false
    }
}

/// Result of a single [`CaptureSupervisor::poll_next`] step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorStep<F> {
    /// Current replay buffering state (`Buffering` or `Recovering`; never `Stopped` on loss).
    pub state: ReplayState,
    /// Acquired frame if one was produced during this step.
    pub frame: Option<F>,
    /// Delay in milliseconds the caller should wait before the next retry (`0` when healthy).
    pub backoff_ms: u64,
    /// `true` if HDR pipeline reconfiguration completed during this step.
    pub reconfigured_hdr: bool,
    /// Current HDR state known to the supervisor after this step.
    pub is_hdr_active: bool,
    /// `true` on the first healthy frame following recovery, signaling an IDR keyframe request.
    pub request_idr_keyframe: bool,
    /// Structured recovery action for the downstream encoder / engine loop.
    pub action: RecoveryAction,
    /// `true` while capture waits for a screen that may be recorded again.
    pub screen_withheld: bool,
    /// Most recent [`CaptureError`] observed on this step, if any.
    pub last_error: Option<CaptureError>,
}

/// Longest wait for a withheld screen before capture is tried anyway.
const MAX_WITHHELD_WAIT_MS: u64 = 30_000;

/// Resilient recovery state machine wrapping any [`CaptureBackend`].
///
/// On `AccessLost`, `ModeOrHdrChanged`, `DeviceRemoved`, or `Transient` failures:
/// 1. Transitions to [`ReplayState::Recovering`] — **never** [`ReplayState::Stopped`].
/// 2. Attempts backend reinitialization (retrying on subsequent polls if reinit fails).
/// 3. Escalates backoff exponentially from `initial_backoff_ms` up to `max_backoff_ms`
///    (e.g. `100 -> 200 -> 400 -> 500 -> 500ms`).
/// 4. Does not touch the backend while Windows withholds the screen (lock screen, UAC prompt).
/// 5. On the first frame acquired after recovery, resets backoff to zero, transitions back to
///    [`ReplayState::Buffering`], and sets `request_idr_keyframe = true` alongside
///    [`RecoveryAction::RequestIdrKeyframe`].
#[derive(Debug, Clone)]
pub struct CaptureSupervisor {
    initial_backoff_ms: u64,
    max_backoff_ms: u64,
    current_backoff_ms: u64,
    consecutive_failures: u32,
    state: ReplayState,
    is_hdr_active: bool,
    hdr_initialized: bool,
    pending_idr: bool,
    needs_reinit: bool,
    pending_hdr_hint: Option<bool>,
    withheld_for_ms: u64,
    total_recoveries: u64,
}

impl CaptureSupervisor {
    /// Creates a new supervisor with bounded exponential backoff `[initial_backoff_ms, max_backoff_ms]`.
    pub fn new(initial_backoff_ms: u64, max_backoff_ms: u64) -> Self {
        let max_backoff_ms = max_backoff_ms.max(initial_backoff_ms);
        Self {
            initial_backoff_ms,
            max_backoff_ms,
            current_backoff_ms: 0,
            consecutive_failures: 0,
            state: ReplayState::Buffering,
            is_hdr_active: false,
            hdr_initialized: false,
            pending_idr: false,
            needs_reinit: false,
            pending_hdr_hint: None,
            withheld_for_ms: 0,
            total_recoveries: 0,
        }
    }

    /// Returns the supervisor's current [`ReplayState`].
    #[inline]
    pub const fn state(&self) -> ReplayState {
        self.state
    }

    /// Returns the number of recovery cycles entered since creation.
    #[inline]
    pub const fn total_recoveries(&self) -> u64 {
        self.total_recoveries
    }

    /// Returns the number of consecutive failure steps in the current recovery cycle.
    #[inline]
    pub const fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }

    /// Polls `backend` once and advances the recovery state machine.
    pub fn poll_next<B: CaptureBackend>(&mut self, backend: &mut B) -> SupervisorStep<B::Frame> {
        if !self.hdr_initialized {
            self.is_hdr_active = backend.is_hdr_active();
            self.hdr_initialized = true;
        }

        let mut reconfigured_hdr = false;

        // If a previous reinitialization attempt failed or had to wait, complete it first
        // before attempting to acquire frames from an uninitialized backend.
        if self.needs_reinit {
            if self.has_to_wait_for_screen(backend) {
                return self.waiting_step(None);
            }
            match self.reinitialize(backend) {
                Ok(reconfigured) => reconfigured_hdr = reconfigured,
                Err(reinit_err) => {
                    let backoff_ms = self.advance_backoff();
                    return self.recovering_step(backoff_ms, false, reinit_err);
                }
            }
        }

        match backend.acquire_next() {
            Ok(frame) => {
                let request_idr = self.pending_idr;
                self.pending_idr = false;
                self.consecutive_failures = 0;
                self.current_backoff_ms = 0;
                self.state = ReplayState::Buffering;
                self.is_hdr_active = backend.is_hdr_active();

                if request_idr {
                    tracing::info!(
                        is_hdr_active = self.is_hdr_active,
                        reconfigured_hdr,
                        "capture recovered; resuming Buffering and requesting IDR keyframe"
                    );
                }

                SupervisorStep {
                    state: ReplayState::Buffering,
                    frame: Some(frame),
                    backoff_ms: 0,
                    reconfigured_hdr,
                    is_hdr_active: self.is_hdr_active,
                    request_idr_keyframe: request_idr,
                    action: if request_idr {
                        RecoveryAction::RequestIdrKeyframe
                    } else {
                        RecoveryAction::None
                    },
                    screen_withheld: false,
                    last_error: None,
                }
            }
            Err(CaptureError::Timeout) => SupervisorStep {
                state: self.state,
                frame: None,
                backoff_ms: 0,
                reconfigured_hdr,
                is_hdr_active: self.is_hdr_active,
                request_idr_keyframe: false,
                action: RecoveryAction::None,
                screen_withheld: false,
                last_error: Some(CaptureError::Timeout),
            },
            Err(err) => {
                self.state = ReplayState::Recovering;
                self.pending_idr = true;
                self.needs_reinit = true;
                self.total_recoveries = self.total_recoveries.saturating_add(1);
                self.pending_hdr_hint = match &err {
                    CaptureError::ModeOrHdrChanged { now_hdr } => Some(*now_hdr),
                    _ => None,
                };
                if self.has_to_wait_for_screen(backend) {
                    return self.waiting_step(Some(err));
                }
                let backoff_ms = self.advance_backoff();
                self.log_failure(&err, "capture interrupted; reopening it");
                let reconfigured_hdr = self.reinitialize(backend).unwrap_or(false);
                self.recovering_step(backoff_ms, reconfigured_hdr, err)
            }
        }
    }

    /// Reopens the capture session. Returns whether the HDR state changed with it.
    fn reinitialize<B: CaptureBackend>(&mut self, backend: &mut B) -> Result<bool, CaptureError> {
        let hdr_hint = self.pending_hdr_hint;
        if let Err(err) = backend.reinitialize(hdr_hint) {
            self.log_failure(&err, "capture could not be reopened; trying again");
            return Err(err);
        }
        self.needs_reinit = false;
        self.pending_hdr_hint = None;
        let previous = self.is_hdr_active;
        self.is_hdr_active = hdr_hint.unwrap_or_else(|| backend.is_hdr_active());
        Ok(hdr_hint.is_some() || self.is_hdr_active != previous)
    }

    /// Opening a withheld screen fails for certain and costs far more than asking for it. In
    /// case the answer is wrong, one attempt is let through every [`MAX_WITHHELD_WAIT_MS`].
    fn has_to_wait_for_screen<B: CaptureBackend>(&mut self, backend: &B) -> bool {
        if self.withheld_for_ms >= MAX_WITHHELD_WAIT_MS || !backend.is_screen_withheld() {
            self.withheld_for_ms = 0;
            return false;
        }
        if self.withheld_for_ms == 0 {
            tracing::info!("the screen is locked or off; capture waits for it");
        }
        self.withheld_for_ms += self.max_backoff_ms.max(1);
        true
    }

    fn waiting_step<F>(&self, last_error: Option<CaptureError>) -> SupervisorStep<F> {
        SupervisorStep {
            state: ReplayState::Recovering,
            frame: None,
            backoff_ms: self.max_backoff_ms,
            reconfigured_hdr: false,
            is_hdr_active: self.is_hdr_active,
            request_idr_keyframe: false,
            action: RecoveryAction::BackoffAndRetry {
                backoff_ms: self.max_backoff_ms,
            },
            screen_withheld: true,
            last_error,
        }
    }

    fn recovering_step<F>(
        &self,
        backoff_ms: u64,
        reconfigured_hdr: bool,
        err: CaptureError,
    ) -> SupervisorStep<F> {
        SupervisorStep {
            state: ReplayState::Recovering,
            frame: None,
            backoff_ms,
            reconfigured_hdr,
            is_hdr_active: self.is_hdr_active,
            request_idr_keyframe: false,
            action: RecoveryAction::BackoffAndRetry { backoff_ms },
            screen_withheld: false,
            last_error: Some(err),
        }
    }

    /// Logs the 1st, 2nd, 4th, 8th... failure in a row, since an outage can last for hours.
    fn log_failure(&self, err: &CaptureError, what: &str) {
        if self.consecutive_failures.max(1).is_power_of_two() {
            tracing::warn!(
                error = %err,
                consecutive_failures = self.consecutive_failures,
                "{what}"
            );
        }
    }

    fn advance_backoff(&mut self) -> u64 {
        let next = if self.consecutive_failures == 0 {
            self.initial_backoff_ms
        } else {
            self.current_backoff_ms
                .saturating_mul(2)
                .min(self.max_backoff_ms)
        };
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        self.current_backoff_ms = next;
        next
    }
}

/// Adapter allowing any [`retrace_core::FrameSource`] to be driven by [`CaptureSupervisor`].
pub struct FrameSourceBackend<S> {
    source: S,
    acquire_timeout: Duration,
}

impl<S: FrameSource> FrameSourceBackend<S> {
    /// Wraps a [`FrameSource`] with a fixed per-poll acquire timeout.
    pub fn new(source: S, acquire_timeout: Duration) -> Self {
        Self {
            source,
            acquire_timeout,
        }
    }

    /// Returns a shared reference to the wrapped [`FrameSource`].
    pub fn source(&self) -> &S {
        &self.source
    }

    /// Returns a mutable reference to the wrapped [`FrameSource`].
    pub fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }

    /// Consumes the adapter and returns the inner [`FrameSource`].
    pub fn into_inner(self) -> S {
        self.source
    }
}

impl<S: FrameSource> CaptureBackend for FrameSourceBackend<S> {
    type Frame = VideoFrame;

    fn acquire_next(&mut self) -> Result<Self::Frame, CaptureError> {
        match self.source.acquire_frame(self.acquire_timeout) {
            Ok(Some(frame)) => Ok(frame),
            Ok(None) => Err(CaptureError::Timeout),
            Err(RetraceError::DeviceLost) => Err(CaptureError::DeviceRemoved),
            Err(other) => Err(CaptureError::Transient(other.to_string())),
        }
    }

    fn reinitialize(&mut self, _hdr_hint: Option<bool>) -> Result<(), CaptureError> {
        self.source.reconfigure().map_err(|err| match err {
            RetraceError::DeviceLost => CaptureError::DeviceRemoved,
            other => CaptureError::Transient(other.to_string()),
        })
    }

    fn is_hdr_active(&self) -> bool {
        self.source.is_hdr_active()
    }
}
