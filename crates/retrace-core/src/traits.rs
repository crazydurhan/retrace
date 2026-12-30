use std::any::Any;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::clock::ClockUs;
use crate::error::RetraceError;
use crate::packet::{
    AudioTrackMetadata, CaptureTarget, CodecExtradata, EncodedAudioPacket, EncodedVideoPacket,
    EncoderBackendKind, MonitorInfo, VideoCodec,
};

/// Platform backend tag for a [`NativeSurfaceHandle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NativeSurfaceKind {
    /// Windows Direct3D 11 `ID3D11Texture2D` interface pointer.
    D3d11Texture2D,
    /// Linux DMA-BUF file descriptor.
    DmaBufFd,
}

/// Type-tagged, reference-counted wrapper around a platform-native GPU surface handle.
///
/// The internal `_owner` `Arc` keeps the underlying GPU resource (e.g. a COM-refcounted
/// `ID3D11Texture2D` wrapper or an owned DMA-BUF descriptor guard) alive until the final
/// clone is dropped. Construction requires `unsafe` via [`NativeSurfaceHandle::from_raw`]
/// so safe Rust code cannot forge arbitrary raw handles or mismatched surface kinds.
#[derive(Clone)]
pub struct NativeSurfaceHandle {
    kind: NativeSurfaceKind,
    raw: usize,
    _owner: Arc<dyn Any + Send + Sync>,
}

impl NativeSurfaceHandle {
    /// Wraps a raw platform GPU surface handle together with an RAII owner keeping it alive.
    ///
    /// # Safety
    ///
    /// - `raw` must be a valid handle corresponding to `kind` (for example, a non-null
    ///   `ID3D11Texture2D*` for [`NativeSurfaceKind::D3d11Texture2D`] or a valid open
    ///   file descriptor for [`NativeSurfaceKind::DmaBufFd`]).
    /// - `owner` must guarantee the underlying platform resource remains valid for at
    ///   least as long as `owner` is not dropped.
    #[inline]
    pub unsafe fn from_raw(
        kind: NativeSurfaceKind,
        raw: usize,
        owner: Arc<dyn Any + Send + Sync>,
    ) -> Self {
        Self {
            kind,
            raw,
            _owner: owner,
        }
    }

    /// Returns the platform handle kind tag.
    #[inline]
    pub const fn kind(&self) -> NativeSurfaceKind {
        self.kind
    }

    /// Returns the raw platform handle value.
    #[inline]
    pub const fn as_raw(&self) -> usize {
        self.raw
    }
}

impl fmt::Debug for NativeSurfaceHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeSurfaceHandle")
            .field("kind", &self.kind)
            .field("raw", &format_args!("0x{:x}", self.raw))
            .finish_non_exhaustive()
    }
}

/// Platform-agnostic backing surface for a captured video frame.
#[derive(Debug, Clone)]
pub enum FrameSurface {
    /// Type-tagged, RAII-owned platform GPU texture handle kept alive across clones.
    NativeHandle(NativeSurfaceHandle),
    /// Tightly packed CPU NV12 planes used by software fallbacks and cross-platform tests.
    CpuNv12(Arc<[u8]>),
    /// Synthetic marker frame for unit and mock orchestration tests.
    Synthetic,
}

/// A single video frame delivered from a [`FrameSource`] to a [`VideoEncoder`].
#[derive(Debug, Clone)]
pub struct VideoFrame {
    pub surface: FrameSurface,
    pub width: u32,
    pub height: u32,
    pub pts_us: ClockUs,
    pub duration_us: u32,
    pub is_hdr_tonemapped: bool,
}

/// Payload delivered to a [`Notifier`] after a replay clip is flushed to disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveNotification {
    pub path: PathBuf,
    pub app_name: String,
    pub duration_ms: u64,
    pub size_bytes: u64,
    /// Kills that the clip was saved for without a key press.
    #[serde(default)]
    pub auto_kills: Option<u32>,
}

/// Hardware or mock video encoder consuming [`VideoFrame`]s and emitting compressed packets.
pub trait VideoEncoder: Send {
    /// Identifies the active encoder backend implementation.
    fn backend(&self) -> EncoderBackendKind;

    /// Returns the output video codec.
    fn codec(&self) -> VideoCodec;

    /// Returns the out-of-band codec header bytes and stream geometry.
    fn extradata(&self) -> CodecExtradata;

    /// Requests that the next encoded frame be emitted as an IDR keyframe.
    fn request_keyframe(&mut self);

    /// Submits one video frame to the encoder and returns zero or more compressed packets.
    fn encode(
        &mut self,
        frame: &VideoFrame,
        force_keyframe: bool,
    ) -> Result<Vec<EncodedVideoPacket>, RetraceError>;

    /// Drains any buffered packets (e.g. reordered B-frames or lookahead frames).
    fn flush(&mut self) -> Result<Vec<EncodedVideoPacket>, RetraceError>;
}

/// Platform-agnostic screen capture source producing paced video frames.
pub trait FrameSource: Send {
    /// Returns the configured monitor capture target.
    fn target(&self) -> &CaptureTarget;

    /// Returns metadata for the currently attached monitor, if initialized.
    fn monitor_info(&self) -> Option<MonitorInfo>;

    /// Acquires the next video frame up to `timeout`.
    ///
    /// Returns `Ok(None)` when no new desktop update arrived within `timeout`, or
    /// `Err(RetraceError::DeviceLost)` when capture requires supervisor recovery.
    fn acquire_frame(&mut self, timeout: Duration) -> Result<Option<VideoFrame>, RetraceError>;

    /// Re-initializes the underlying capture session after mode, HDR, or device loss events.
    fn reconfigure(&mut self) -> Result<(), RetraceError>;

    /// Reports whether automatic HDR-to-SDR tone-mapping is currently active.
    fn is_hdr_active(&self) -> bool {
        false
    }
}

/// Multi-track audio capture and encoding pipeline feeding the replay ring buffer.
pub trait AudioCapturePipeline: Send {
    /// Returns metadata for all active encoded audio tracks.
    fn tracks(&self) -> Vec<AudioTrackMetadata>;

    /// Starts capturing and encoding audio.
    fn start(&mut self) -> Result<(), RetraceError>;

    /// Stops capturing audio cleanly.
    fn stop(&mut self) -> Result<(), RetraceError>;

    /// Drains encoded audio packets available since the previous call without blocking. An error
    /// means that the pipeline has stopped working and has to be opened again.
    fn drain_packets(&mut self) -> Result<Vec<EncodedAudioPacket>, RetraceError>;

    /// Toggles microphone mute state for the global mute hotkey and UI controls.
    fn set_mic_muted(&mut self, muted: bool) -> Result<(), RetraceError>;
}

/// Platform-agnostic notification sink (Win32 click-through toast pill + chime, or test spy).
pub trait Notifier: Send + Sync {
    /// Notifies the user that a replay clip was saved successfully.
    fn notify_clip_saved(&self, notification: &SaveNotification);

    /// Notifies the user of a non-fatal warning or error.
    fn notify_error(&self, title: &str, message: &str);

    /// Tells the user something that is not a problem, such as that recording is back.
    fn notify_info(&self, title: &str, message: &str) {
        tracing::info!(title, message, "retrace notification");
    }

    /// Confirms that the user marked a moment of the match that is being recorded.
    fn notify_marked(&self) {
        tracing::info!("moment marked");
    }

    /// Notifies the user that a global hotkey is already owned by another application.
    fn notify_hotkey_conflict(&self, hotkey: &str, reason: &str) {
        self.notify_error(
            "Hotkey Conflict",
            &format!("Could not register {hotkey}: {reason}"),
        );
    }

    /// Notifies the user that the requested hardware encoder fell back to another backend.
    fn notify_encoder_fallback(
        &self,
        requested: EncoderBackendKind,
        active: EncoderBackendKind,
        reason: &str,
    ) {
        self.notify_error(
            "Encoder Fallback",
            &format!("Fell back from {requested} to {active}: {reason}"),
        );
    }
}

/// Headless [`Notifier`] implementation that emits structured [`tracing`] events.
///
/// Useful for CLI runs, Linux development builds, and fallback notification paths.
#[derive(Debug, Default, Clone, Copy)]
pub struct TracingNotifier;

impl Notifier for TracingNotifier {
    fn notify_clip_saved(&self, notification: &SaveNotification) {
        tracing::info!(
            path = %notification.path.display(),
            app = %notification.app_name,
            duration_ms = notification.duration_ms,
            size_bytes = notification.size_bytes,
            auto_kills = notification.auto_kills,
            "replay clip saved"
        );
    }

    fn notify_error(&self, title: &str, message: &str) {
        tracing::error!(title, message, "retrace notification error");
    }

    fn notify_hotkey_conflict(&self, hotkey: &str, reason: &str) {
        tracing::warn!(hotkey, reason, "global hotkey conflict");
    }

    fn notify_encoder_fallback(
        &self,
        requested: EncoderBackendKind,
        active: EncoderBackendKind,
        reason: &str,
    ) {
        tracing::warn!(
            %requested,
            %active,
            reason,
            "hardware encoder fallback activated"
        );
    }
}
