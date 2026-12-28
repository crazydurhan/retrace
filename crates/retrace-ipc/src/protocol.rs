use std::path::PathBuf;

use retrace_config::{AudioMode, RetraceConfig};
use retrace_core::{
    AudioDeviceInfo, EncoderBackendKind, EncoderCapability, GpuAdapterInfo, MonitorInfo,
    ReplayState, VideoCodec,
};
use serde::{Deserialize, Serialize};

/// Base name of the Windows Named Pipe shared between `retrace-engine` and `retrace-ui`. The
/// actual endpoint adds the session ID, see [`crate::default_endpoint`].
pub const WINDOWS_PIPE_NAME: &str = r"\\.\pipe\retrace-ipc";

/// Top-level framed wire message exchanged over the Retrace IPC channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum IpcMessage {
    /// Client-to-engine request tagged with a caller-assigned correlation `id`.
    Request {
        /// Request identifier echoed in the corresponding [`IpcMessage::Response`].
        id: u64,
        /// Command payload.
        body: IpcRequest,
    },
    /// Engine-to-client reply correlated to a prior [`IpcMessage::Request`].
    Response {
        /// Request identifier echoed from the triggering [`IpcMessage::Request`].
        id: u64,
        /// Response payload.
        body: IpcResponse,
    },
    /// Unsolicited engine-to-client asynchronous event notification.
    Event(EngineEvent),
}

/// Requests sent from `retrace-ui` (or CLI/test clients) to `retrace-engine`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum IpcRequest {
    /// Query a point-in-time [`EngineTelemetry`] snapshot.
    GetStatus,
    /// Query the currently active [`RetraceConfig`].
    GetConfig,
    /// Validate, persist, and apply an updated [`RetraceConfig`].
    UpdateConfig(RetraceConfig),
    /// Flush the RAM replay ring buffer into a saved clip on disk.
    SaveReplay {
        /// Optional duration override in seconds (`None` uses the configured replay duration).
        duration_override_secs: Option<u32>,
    },
    /// Start background capture, encoding, and RAM ring buffering.
    StartBuffer,
    /// Stop background capture and buffering cleanly.
    StopBuffer,
    /// Enumerate discovered GPUs, hardware encoders, monitors, and audio endpoints.
    ListHardware,
    /// Open the configured clips output folder in the OS file manager.
    OpenClipsFolder,
    /// Mutes the microphone, or turns it on again.
    ToggleMicMute,
    /// Safely checks whether a global hotkey chord is available for `RegisterHotKey` without hooks or injection.
    CheckHotkeyAvailability {
        /// Hotkey chord string (e.g. `"Ctrl+Alt+R"`).
        hotkey: String,
    },
    /// Gracefully stop buffering and terminate the background `retrace-engine` daemon.
    ShutdownEngine,
}

/// Responses returned by `retrace-engine` for an [`IpcRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum IpcResponse {
    /// Generic acknowledgement for commands that do not return a payload.
    Ok,
    /// Current engine telemetry snapshot in response to [`IpcRequest::GetStatus`].
    Status(EngineTelemetry),
    /// Current active configuration in response to [`IpcRequest::GetConfig`].
    Config(RetraceConfig),
    /// Discovered local graphics, encoder, display, and audio hardware capabilities.
    Hardware {
        /// Enumerated GPU adapters.
        adapters: Vec<GpuAdapterInfo>,
        /// Enumerated hardware encoder capabilities across adapters and codecs.
        encoders: Vec<EncoderCapability>,
        /// Enumerated display monitors.
        monitors: Vec<MonitorInfo>,
        /// Enumerated audio input/output endpoints.
        audio_devices: Vec<AudioDeviceInfo>,
        /// Whether the host OS supports per-application WASAPI Process Loopback (Win10 Build 20348+).
        process_loopback_supported: bool,
    },
    /// Metadata for a newly flushed replay clip in response to [`IpcRequest::SaveReplay`].
    ReplaySaved {
        /// Final atomic output path on disk.
        path: PathBuf,
        /// Recorded clip duration in milliseconds.
        duration_ms: u64,
        /// Final clip file size in bytes.
        size_bytes: u64,
    },
    /// Availability result for [`IpcRequest::CheckHotkeyAvailability`].
    HotkeyAvailability {
        /// Checked hotkey chord string.
        hotkey: String,
        /// `true` if available (or already bound by Retrace itself).
        available: bool,
        /// Optional diagnostic message when unavailable or invalid.
        reason: Option<String>,
    },
    /// Structured application-level error returned when a request cannot be fulfilled.
    Error {
        /// Machine-readable error code (e.g. `"NO_KEYFRAME"`, `"INVALID_CONFIG"`).
        code: String,
        /// Human-readable diagnostic message.
        message: String,
    },
}

impl IpcResponse {
    /// Constructs a structured [`IpcResponse::Error`] payload.
    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Error {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Asynchronous events broadcast from `retrace-engine` to connected UI clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EngineEvent {
    /// Periodic live telemetry tick driving the Control Center status strip.
    TelemetryTick(EngineTelemetry),
    /// Emitted when a replay clip finishes flushing atomically to disk.
    ClipSaved {
        /// Final clip path on disk.
        path: PathBuf,
        /// Foreground application name recorded in the clip metadata/filename.
        app_name: String,
        /// Clip duration in milliseconds.
        duration_ms: u64,
        /// Clip file size in bytes.
        size_bytes: u64,
    },
    /// Emitted when a global hotkey registration conflicts with another application.
    HotkeyConflict {
        /// Conflicting hotkey chord string (e.g. `"Alt+F10"`).
        hotkey: String,
        /// Diagnostic explanation of why registration failed.
        reason: String,
    },
    /// Emitted when the preferred hardware encoder falls back to an alternate backend.
    EncoderFallback {
        /// Requested encoder backend that could not be initialized.
        requested: EncoderBackendKind,
        /// Active fallback encoder backend (typically [`EncoderBackendKind::MediaFoundationHmft`]).
        active: EncoderBackendKind,
        /// Diagnostic reason for the fallback.
        reason: String,
    },
    /// Emitted whenever the engine capture/recovery supervisor changes [`ReplayState`].
    RecoveryStateChanged {
        /// New engine lifecycle state.
        state: ReplayState,
        /// Optional diagnostic context (e.g. `"DXGI_ERROR_ACCESS_LOST"`).
        detail: Option<String>,
    },
}

/// Live operational telemetry reported by `retrace-engine`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineTelemetry {
    /// Current replay buffering lifecycle state.
    pub state: ReplayState,
    /// Human-readable name of the active encoding GPU, if capture/encoding is active.
    pub active_gpu_name: Option<String>,
    /// Active hardware video encoder backend, if encoding is active.
    pub active_backend: Option<EncoderBackendKind>,
    /// Active video codec, if encoding is active.
    pub active_codec: Option<VideoCodec>,
    /// Whether the D3D11 HLSL HDR-to-SDR tone-mapping pass is currently active.
    pub hdr_tonemap_active: bool,
    /// Whether the Optimus/hybrid-GPU cross-adapter transfer bridge is active.
    pub optimus_bridge_active: bool,
    /// Active encoded video width in pixels (`0` when stopped).
    pub width: u32,
    /// Active encoded video height in pixels (`0` when stopped).
    pub height: u32,
    /// Active capture/encode target frame rate in frames per second (`0` when stopped).
    pub fps: u32,
    /// Frames a second that show something new, in the best second of the last minute (`0` while
    /// unknown). The rest of [`Self::fps`] repeats the frame before.
    #[serde(default)]
    pub new_frames_per_sec: u32,
    /// Current buffered replay duration in seconds.
    pub buffered_secs: f32,
    /// Configured target replay duration ceiling in seconds.
    pub target_secs: u32,
    /// Current compressed ring buffer memory footprint in MiB.
    pub buffer_ram_mb: f32,
    /// Whether the memory limit, not the target duration, decides how much replay is kept.
    #[serde(default)]
    pub memory_limited: bool,
    /// Total dropped video frames since the current buffering session started.
    pub dropped_frames: u64,
    /// Active audio track mode (`SingleMix` or `MultiTrack`).
    pub audio_mode: AudioMode,
    /// Active global hotkey conflict banner message, if any.
    pub hotkey_conflict: Option<String>,
    /// Whether the user muted the microphone with the shortcut or in the window.
    #[serde(default)]
    pub mic_muted: bool,
}

impl Default for EngineTelemetry {
    fn default() -> Self {
        Self {
            state: ReplayState::Stopped,
            active_gpu_name: None,
            active_backend: None,
            active_codec: None,
            hdr_tonemap_active: false,
            optimus_bridge_active: false,
            width: 0,
            height: 0,
            fps: 0,
            new_frames_per_sec: 0,
            buffered_secs: 0.0,
            target_secs: 0,
            buffer_ram_mb: 0.0,
            memory_limited: false,
            dropped_frames: 0,
            audio_mode: AudioMode::SingleMix,
            hotkey_conflict: None,
            mic_muted: false,
        }
    }
}
