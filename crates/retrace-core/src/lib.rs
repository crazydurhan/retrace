//! Platform-independent core types, clock primitives, packet structures, traits, and errors
//! shared across the Retrace workspace.

pub mod clock;
pub mod disk;
pub mod error;
pub mod i18n;
pub mod logging;
pub mod packet;
pub mod traits;
pub mod update;

pub use clock::ClockUs;
pub use disk::free_bytes;
pub use error::{RetraceError, RetraceResult};
pub use i18n::{Language, decimal, file_size, language, percent, set_language, tr};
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
