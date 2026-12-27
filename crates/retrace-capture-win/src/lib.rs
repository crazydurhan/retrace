//! Single-monitor Windows desktop capture, HDR-to-SDR HLSL tone-mapping, D3D11 NV12
//! scaling/conversion, Optimus cross-adapter bridging, constant-FPS pacing, and automatic
//! recovery supervision for Retrace.
//!
//! Platform-independent modules (`pacer`, `supervisor`, `optimus` topology, `hdr_tonemap`
//! math + embedded HLSL shader, and [`select_monitor`]) compile and run natively on both
//! Linux and Windows. Windows DXGI / D3D11 / WGC hardware modules (`monitor`, `processor`,
//! `dda`, `wgc`, `HdrToneMapper`, `OptimusBridge`) are gated behind `#[cfg(windows)]`.

use retrace_core::{CaptureTarget, ClockUs, MonitorInfo};

pub mod cursor;
pub mod geometry;
pub mod hdr_tonemap;
pub mod optimus;
pub mod pacer;
pub mod supervisor;

#[cfg(windows)]
pub mod dda;
#[cfg(windows)]
pub mod monitor;
#[cfg(windows)]
pub mod processor;
#[cfg(windows)]
pub mod wgc;

pub use geometry::{PictureArea, fit, output_size};
pub use hdr_tonemap::{
    HDR_TO_SDR_HLSL, SCRGB_REFERENCE_WHITE_NITS, compute_sdr_white_scale,
    sdr_white_level_nits_from_raw, tonemap_scrgb_pixel,
};
pub use optimus::{AdapterTopology, TransferMode};
pub use pacer::{FramePacer, TickAction};
pub use supervisor::{
    CaptureBackend, CaptureError, CaptureSupervisor, FrameSourceBackend, RecoveryAction,
    SupervisorStep,
};

#[cfg(windows)]
pub use dda::{DxgiDda1Capture, EncodeDeviceTarget, create_capture_d3d11_device};
#[cfg(windows)]
pub use hdr_tonemap::HdrToneMapper;
#[cfg(windows)]
pub use monitor::{
    ResolvedMonitorOutput, connected_screens, enumerate_adapters, enumerate_monitors,
    is_hdr_color_space, is_screen_withheld, luid_to_u64, qpc_now_us, query_monitor_is_hdr_fresh,
    query_monitor_is_hdr_with_factory, query_output_is_hdr, query_sdr_white_level_nits,
    resolve_dxgi_output,
};
#[cfg(windows)]
pub use optimus::{OptimusBridge, enable_d3d11_multithread, wrap_d3d11_texture};
#[cfg(windows)]
pub use processor::D3d11VideoProcessor;
#[cfg(windows)]
pub use wgc::WgcMonitorCapture;

/// Configuration for a single-monitor desktop capture session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureSessionConfig {
    /// Monitor capture target (primary monitor or explicit canonical `MonitorInfo::id`).
    pub target: CaptureTarget,
    /// Optional scaled NV12 output width (defaults to native monitor width when `None`).
    pub output_width: Option<u32>,
    /// Optional scaled NV12 output height (defaults to native monitor height when `None`).
    pub output_height: Option<u32>,
    /// Target constant frame rate in frames per second.
    pub target_fps: u32,
    /// Per-poll DXGI acquire timeout in milliseconds (e.g. `16` ms for 60 FPS).
    pub acquire_timeout_ms: u32,
    /// Whether the mouse cursor is drawn into captured frames.
    pub capture_cursor: bool,
}

impl Default for CaptureSessionConfig {
    fn default() -> Self {
        Self {
            target: CaptureTarget::PrimaryMonitor,
            output_width: None,
            output_height: None,
            target_fps: 60,
            acquire_timeout_ms: 16,
            capture_cursor: true,
        }
    }
}

impl CaptureSessionConfig {
    /// Returns the nominal single-frame duration in microseconds (`1_000_000 / target_fps.max(1)`).
    #[inline]
    pub const fn nominal_frame_duration_us(&self) -> u32 {
        let fps = if self.target_fps == 0 {
            1
        } else {
            self.target_fps
        };
        (ClockUs::MICROS_PER_SEC as u32) / fps
    }
}

/// Selects the monitor matching `target` from an enumerated slice of [`MonitorInfo`].
///
/// For [`CaptureTarget::PrimaryMonitor`], returns the monitor marked `is_primary` (falling
/// back to the first monitor if none carries the primary flag). For
/// [`CaptureTarget::MonitorId`], returns the monitor whose `id` matches exactly, or the primary
/// one while that monitor is not connected.
pub fn select_monitor<'a>(
    monitors: &'a [MonitorInfo],
    target: &CaptureTarget,
) -> Option<&'a MonitorInfo> {
    let chosen = match target {
        CaptureTarget::PrimaryMonitor => None,
        CaptureTarget::MonitorId(id) => monitors.iter().find(|m| m.id == *id),
    };
    chosen
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .or_else(|| monitors.first())
}
