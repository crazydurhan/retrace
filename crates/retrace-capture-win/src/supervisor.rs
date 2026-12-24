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
    /// Most recent [`CaptureError`] observed on this step, if any.
    pub last_error: Option<CaptureError>,
}

/// Resilient recovery state machine wrapping any [`CaptureBackend`].
///
/// On `AccessLost`, `ModeOrHdrChanged`, `DeviceRemoved`, or `Transient` failures:
/// 1. Transitions to [`ReplayState::Recovering`] — **never** [`ReplayState::Stopped`].
/// 2. Attempts backend reinitialization (retrying on subsequent polls if reinit fails).
/// 3. Escalates backoff exponentially from `initial_backoff_ms` up to `max_backoff_ms`
///    (e.g. `100 -> 200 -> 400 -> 500 -> 500ms`).
/// 4. On the first frame acquired after recovery, resets backoff to zero, transitions back to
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

        // If a previous reinitialization attempt failed, complete reinitialization first
        // before attempting to acquire frames from an uninitialized backend.
        if self.needs_reinit {
            let hdr_hint = self.pending_hdr_hint;
            let prev_hdr = self.is_hdr_active;
            match backend.reinitialize(hdr_hint) {
                Ok(()) => {
                    self.needs_reinit = false;
                    self.pending_hdr_hint = None;
                    if let Some(now_hdr) = hdr_hint {
                        self.is_hdr_active = now_hdr;
                        reconfigured_hdr = true;
                    } else {
                        let new_hdr = backend.is_hdr_active();
                        self.is_hdr_active = new_hdr;
                        if new_hdr != prev_hdr {
                            reconfigured_hdr = true;
                        }
                    }
                }
                Err(reinit_err) => {
                    let backoff_ms = self.advance_backoff();
                    self.state = ReplayState::Recovering;
                    self.pending_idr = true;
                    tracing::warn!(
                        error = %reinit_err,
                        backoff_ms,
                        consecutive_failures = self.consecutive_failures,
                        "capture backend reinitialization retry failed; remaining in Recovering"
                    );
                    return SupervisorStep {
                        state: ReplayState::Recovering,
                        frame: None,
                        backoff_ms,
                        reconfigured_hdr: false,
                        is_hdr_active: self.is_hdr_active,
                        request_idr_keyframe: false,
                        action: RecoveryAction::BackoffAndRetry { backoff_ms },
                        last_error: Some(reinit_err),
                    };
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
                last_error: Some(CaptureError::Timeout),
            },
            Err(err) => {
                let backoff_ms = self.advance_backoff();
                self.state = ReplayState::Recovering;
                self.pending_idr = true;
                self.total_recoveries = self.total_recoveries.saturating_add(1);

                let hdr_hint = match &err {
                    CaptureError::ModeOrHdrChanged { now_hdr } => Some(*now_hdr),
                    _ => None,
                };
                let prev_hdr = self.is_hdr_active;

                tracing::warn!(
                    error = %err,
                    backoff_ms,
                    consecutive_failures = self.consecutive_failures,
                    "capture interrupted; reinitializing backend without stopping replay"
                );

                match backend.reinitialize(hdr_hint) {
                    Ok(()) => {
                        self.needs_reinit = false;
                        self.pending_hdr_hint = None;
                        if let Some(now_hdr) = hdr_hint {
                            self.is_hdr_active = now_hdr;
                            reconfigured_hdr = true;
                        } else {
                            let new_hdr = backend.is_hdr_active();
                            self.is_hdr_active = new_hdr;
                            if new_hdr != prev_hdr {
                                reconfigured_hdr = true;
                            }
                        }
                    }
                    Err(reinit_err) => {
                        self.needs_reinit = true;
                        self.pending_hdr_hint = hdr_hint;
                        reconfigured_hdr = false;
                        tracing::warn!(
                            error = %reinit_err,
                            backoff_ms,
                            "capture reinitialization deferred to next retry slot"
                        );
                    }
                }

                SupervisorStep {
                    state: ReplayState::Recovering,
                    frame: None,
                    backoff_ms,
                    reconfigured_hdr,
                    is_hdr_active: self.is_hdr_active,
                    request_idr_keyframe: false,
                    action: RecoveryAction::BackoffAndRetry { backoff_ms },
                    last_error: Some(err),
                }
            }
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
