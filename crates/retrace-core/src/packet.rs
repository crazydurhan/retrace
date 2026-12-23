use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::clock::ClockUs;

/// Supported hardware video codecs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
}

impl fmt::Display for VideoCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::H264 => write!(f, "H.264"),
            Self::Hevc => write!(f, "HEVC"),
            Self::Av1 => write!(f, "AV1"),
        }
    }
}

/// Supported audio codecs for replay recording tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AudioCodec {
    Aac,
    Opus,
}

impl fmt::Display for AudioCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Aac => write!(f, "AAC"),
            Self::Opus => write!(f, "Opus"),
        }
    }
}

/// Output media container format for saved clips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ContainerFormat {
    /// Crash-safe Fragmented MP4 (`frag_keyframe+empty_moov+default_base_moof`).
    Fmp4,
    /// Matroska container (`.mkv`).
    Mkv,
}

impl ContainerFormat {
    /// Canonical file extension (without leading dot) for this container format.
    #[inline]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Fmp4 => "mp4",
            Self::Mkv => "mkv",
        }
    }
}

impl fmt::Display for ContainerFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fmp4 => write!(f, "fMP4"),
            Self::Mkv => write!(f, "MKV"),
        }
    }
}

/// Video encoder rate control strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RateControl {
    Cbr,
    Vbr,
    Cqp,
}

impl fmt::Display for RateControl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cbr => write!(f, "CBR"),
            Self::Vbr => write!(f, "VBR"),
            Self::Cqp => write!(f, "CQP"),
        }
    }
}

/// Graphics hardware vendor identified via PCI vendor ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Unknown,
}

impl GpuVendor {
    /// Maps a standard PCI vendor ID (e.g. from DXGI `DXGI_ADAPTER_DESC1::VendorId`) to [`GpuVendor`].
    #[inline]
    pub const fn from_pci_vendor_id(vendor_id: u32) -> Self {
        match vendor_id {
            0x10DE => Self::Nvidia,
            0x1002 | 0x1022 => Self::Amd,
            0x8086 => Self::Intel,
            _ => Self::Unknown,
        }
    }
}

impl fmt::Display for GpuVendor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nvidia => write!(f, "NVIDIA"),
            Self::Amd => write!(f, "AMD"),
            Self::Intel => write!(f, "Intel"),
            Self::Unknown => write!(f, "Unknown"),
        }
    }
}

/// Hardware video encoder backend implementation kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EncoderBackendKind {
    /// Native NVIDIA NVENC via `nvEncodeAPI64.dll` (D3D11 zero-copy, V1).
    NvencNative,
    /// Native AMD AMF via `amfrt64.dll` (stubbed in V1, scheduled for V1.1).
    AmfNative,
    /// Native Intel oneVPL / QSV via `libvpl` (stubbed in V1, scheduled for V1.1).
    OneVplNative,
    /// Universal Windows Media Foundation Hardware MFT (NVIDIA/AMD/Intel baseline, V1).
    MediaFoundationHmft,
}

impl fmt::Display for EncoderBackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NvencNative => write!(f, "NVENC (Native)"),
            Self::AmfNative => write!(f, "AMD AMF (Native)"),
            Self::OneVplNative => write!(f, "Intel oneVPL (Native)"),
            Self::MediaFoundationHmft => write!(f, "Media Foundation HMFT"),
        }
    }
}

/// Lifecycle state of the background replay buffering engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReplayState {
    Stopped,
    Buffering,
    Recovering,
    Error,
}

impl fmt::Display for ReplayState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped => write!(f, "Stopped"),
            Self::Buffering => write!(f, "Buffering"),
            Self::Recovering => write!(f, "Recovering"),
            Self::Error => write!(f, "Error"),
        }
    }
}

/// Monitor capture target selection (V1 single-monitor capture model).
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CaptureTarget {
    /// Always follow the system primary monitor.
    #[default]
    PrimaryMonitor,
    /// Capture a specific monitor identified by its canonical [`MonitorInfo::id`].
    MonitorId(String),
}

/// Compressed video bitstream packet stored in the RAM ring buffer.
///
/// Cloning shares the underlying [`Arc<[u8]>`] payload with zero byte copying so
/// `Alt+F10` snapshots complete in `O(1)` per packet without stalling capture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncodedVideoPacket {
    pub data: Arc<[u8]>,
    pub pts_us: ClockUs,
    pub dts_us: ClockUs,
    pub duration_us: u32,
    pub is_keyframe: bool,
}

impl EncodedVideoPacket {
    /// Constructs a new encoded video packet from any byte container convertible into `Arc<[u8]>`.
    pub fn new(
        data: impl Into<Arc<[u8]>>,
        pts_us: ClockUs,
        dts_us: ClockUs,
        duration_us: u32,
        is_keyframe: bool,
    ) -> Self {
        Self {
            data: data.into(),
            pts_us,
            dts_us,
            duration_us,
            is_keyframe,
        }
    }

    /// Returns the compressed payload size in bytes.
    #[inline]
    pub fn byte_len(&self) -> usize {
        self.data.len()
    }
}

/// Compressed audio packet tagged with its track index (`0..6`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncodedAudioPacket {
    pub track_index: u8,
    pub data: Arc<[u8]>,
    pub pts_us: ClockUs,
    pub duration_us: u32,
}

impl EncodedAudioPacket {
    /// Constructs a new encoded audio packet from any byte container convertible into `Arc<[u8]>`.
    pub fn new(
        track_index: u8,
        data: impl Into<Arc<[u8]>>,
        pts_us: ClockUs,
        duration_us: u32,
    ) -> Self {
        Self {
            track_index,
            data: data.into(),
            pts_us,
            duration_us,
        }
    }

    /// Returns the compressed payload size in bytes.
    #[inline]
    pub fn byte_len(&self) -> usize {
        self.data.len()
    }
}

/// Out-of-band video stream parameters and codec header bytes (SPS/PPS/VPS or AV1 sequence header).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodecExtradata {
    pub video_codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub header_bytes: Arc<[u8]>,
}

impl CodecExtradata {
    /// Constructs video codec extradata from any byte container convertible into `Arc<[u8]>`.
    pub fn new(
        video_codec: VideoCodec,
        width: u32,
        height: u32,
        fps_num: u32,
        fps_den: u32,
        header_bytes: impl Into<Arc<[u8]>>,
    ) -> Self {
        Self {
            video_codec,
            width,
            height,
            fps_num,
            fps_den,
            header_bytes: header_bytes.into(),
        }
    }
}

/// Metadata describing one encoded audio track stored in the replay buffer and output container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioTrackMetadata {
    pub track_index: u8,
    pub name: String,
    pub codec: AudioCodec,
    pub sample_rate: u32,
    pub channels: u16,
    pub bitrate_kbps: u32,
    pub extradata: Arc<[u8]>,
}

/// Discovered graphics adapter descriptor (shared across capture, encoder probing, and UI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuAdapterInfo {
    pub luid: u64,
    pub name: String,
    pub vendor: GpuVendor,
    pub dedicated_vram_mb: u64,
}

/// Hardware encoder capability entry discovered for a specific GPU adapter and codec.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderCapability {
    pub adapter_luid: u64,
    pub backend: EncoderBackendKind,
    pub codec: VideoCodec,
    pub max_width: u32,
    pub max_height: u32,
    pub supports_b_frames: bool,
    pub supports_lookahead: bool,
}

/// Canonical display monitor descriptor shared across capture, IPC, engine, and UI crates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub id: String,
    pub name: String,
    pub adapter_luid: u64,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub is_primary: bool,
    pub is_hdr: bool,
}

/// Canonical audio endpoint descriptor shared across audio capture, IPC, engine, and UI crates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_input: bool,
    pub is_default: bool,
}
