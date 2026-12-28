//! Platform-independent core types, clock primitives, packet structures, traits, and errors
//! shared across the Retrace workspace.

pub mod clock;
pub mod disk;
pub mod error;
pub mod file_name;
pub mod i18n;
pub mod logging;
pub mod packet;
pub mod traits;
pub mod update;

pub use clock::ClockUs;
pub use disk::free_bytes;
pub use error::{RetraceError, RetraceResult};
pub use file_name::{is_windows_reserved_name, sanitize_file_name, sanitize_filename_component};
pub use i18n::{Language, decimal, file_size, kills, language, percent, set_language, tr};
pub use logging::{LOG_DIR_NAME, init_logging};
pub use packet::{
    AudioCodec, AudioDeviceInfo, AudioTrackMetadata, CaptureTarget, CodecExtradata,
    ContainerFormat, EncodedAudioPacket, EncodedVideoPacket, EncoderBackendKind, EncoderCapability,
    GpuAdapterInfo, GpuVendor, MonitorInfo, RateControl, ReplayState, VideoCodec,
};
pub use traits::{
    AudioCapturePipeline, FrameSource, FrameSurface, NativeSurfaceHandle, NativeSurfaceKind,
    Notifier, SaveNotification, TracingNotifier, VideoEncoder, VideoFrame,
};

/// What the user has to add to Dota 2 in Steam, so that it tells what happens in a match.
pub const DOTA2_LAUNCH_OPTION: &str = "-gamestateintegration";
