//! WASAPI multi-source audio capture, Windows 10 Build 20348+ Process Loopback gate,
//! 6-track stereo audio mixer with bounded QPC drift compensation, and
//! Windows Media Foundation AAC-LC encoder for Retrace.
//!
//! ## Architecture
//! - **OS Build Gate ([`os_gate`]):** Enforces Windows 10 Build 20348+ (21H2 / Win11) for
//!   per-application WASAPI Process Loopback while preserving standard Desktop Loopback and
//!   Microphone capture on older Windows 10 builds.
//! - **6-Track Mixer & QPC Drift Compensator ([`mixer`]):** Platform-independent 48 kHz stereo
//!   `f32` mixer (`AudioTrackMixer`) supporting `SingleMix` and 6-track `MultiTrack` routing,
//!   per-source gain/mute/noise-gate, C1 soft-clipping, silence-filling for disconnected sources,
//!   and bounded `±0.5%` QPC drift compensation (`DriftCompensator`).
//! - **Process Loopback ([`process_loopback`]):** Case-insensitive `.exe` root-tree PID
//!   resolution and `ActivateAudioInterfaceAsync` (`VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK`)
//!   supporting both include-tree and exclude-tree modes on Windows.
//! - **WASAPI Capture Manager ([`wasapi_capture`]):** Endpoint enumeration, arbitrary PCM format
//!   conversion, `IMMNotificationClient` default-device hot-swap, `AUDCLNT_E_DEVICE_INVALIDATED`
//!   reconnect with zero-stall silence fallback, and `AudioCapturePipeline` implementation.
//! - **AAC-LC Track Encoder ([`aac_encoder`]):** Windows Media Foundation AAC Encoder MFT
//!   (`MFT_CATEGORY_AUDIO_ENCODER` / `CLSID_AACMFTEncoder`) with RAII `IMFShutdown` cleanup
//!   and ISO 14496-3 `AudioSpecificConfig` extradata extraction.

pub mod aac_encoder;
pub mod mixer;
pub mod os_gate;
pub mod process_loopback;
pub mod wasapi_capture;

pub use aac_encoder::{
    aac_frame_duration_us, build_aac_lc_audio_specific_config, clock_us_to_hns,
    extract_aac_audio_specific_config, f32_stereo_to_pcm16_le, hns_to_clock_us,
    nearest_mf_aac_avg_bytes_per_sec,
};
pub use mixer::{
    AAC_BLOCK_LEN, AAC_FRAME_SAMPLES, AudioTrackMixer, BlockClock, BlockTick,
    DRIFT_GAP_MIN_REANCHOR_US, DRIFT_RATIO_MAX, DRIFT_RATIO_MIN, DRIFT_WINDOW_MAX_US,
    DriftCompensator, JITTER_HIGH_WATER_MS, JITTER_TARGET_MS, MIXER_CHANNELS, MIXER_SAMPLE_RATE,
    MixedTrackPcm, SourceJitterBuffer, SourcePcmBlock, db_to_linear, soft_clip,
};
pub use os_gate::{
    PROCESS_LOOPBACK_MIN_BUILD, is_process_loopback_build, require_process_loopback_support,
    supports_process_loopback,
};
pub use process_loopback::{
    ProcessLoopbackMode, normalize_process_name, process_name_matches, select_root_process_id,
};
pub use wasapi_capture::{
    PcmSampleFormat, convert_pcm_bytes_to_stereo_f32, reconnect_wait, validate_audio_capture_config,
};

#[cfg(windows)]
pub use aac_encoder::AacTrackEncoder;
#[cfg(windows)]
pub use process_loopback::{
    activate_process_loopback_client, activate_process_loopback_iaudioclient,
    find_process_id_by_name,
};
#[cfg(windows)]
pub use wasapi_capture::{
    WasapiAudioPipeline, WasapiCaptureManager, enumerate_audio_devices, qpc_now_us,
};
