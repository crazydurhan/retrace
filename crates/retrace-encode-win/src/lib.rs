//! 2-tier Windows GPU hardware video encoders for Retrace.
//!
//! ## Architecture
//! - **Tier 1 (V1 Native NVIDIA NVENC — [`nvenc`], [`nvenc_ffi`]):** Dynamically loads
//!   `nvEncodeAPI64.dll` via `libloading` with strictly `NV_ENC_DEVICE_TYPE_DIRECTX` (D3D11,
//!   zero CUDA context). Supports H.264, HEVC, and AV1 (RTX 40 Ada / RTX 50 Blackwell) with
//!   advanced knobs (`P1..P7`, tuning, multipass, lookahead, spatial/temporal AQ, B-frames,
//!   CQP/VBR/CBR, forced IDR, and `nvEncGetSequenceParams` extradata extraction).
//! - **Tier 2 (V1 Universal Media Foundation HMFT — [`hmft`]):** Zero-copy
//!   `IMFDXGIDeviceManager` + hardware `IMFTransform` + `ICodecAPI` supporting NVIDIA, AMD,
//!   and Intel GPUs across H.264, HEVC, and AV1. Serves as AMD/Intel's V1 encoder and the
//!   automatic fallback layer whenever native NVENC initialization fails.
//! - **V1.1 Native Skeletons ([`amf`], [`onevpl`]):** Clean [`retrace_core::VideoEncoder`]
//!   stubs returning [`retrace_core::RetraceError::DeferredToV1_1`] referencing
//!   `docs/ROADMAP.md` until V1.1 hardware validation on AMD Radeon and Intel Arc/Core Ultra.
//! - **Selection & Fallback ([`factory`]) + Probing ([`probe`]):** Platform-independent
//!   backend selection ([`select_best_backend`]), automatic fallback factory
//!   ([`EncoderFactory`]), and Windows DXGI + NVENC + HMFT capability discovery.

pub mod amf;
pub mod factory;
pub mod hmft;
pub mod nvenc;
pub mod nvenc_ffi;
pub mod onevpl;
pub mod probe;
#[cfg(any(windows, test))]
mod wait;

pub use amf::{AMF_DEFERRED_FEATURE, AMF_RUNTIME_DLL, AmfStubEncoder};
pub use factory::{
    EncoderFactory, EncoderInitParams, EncoderProvider, EncoderSelectionReport,
    filter_capabilities_for_adapter, is_v1_implemented_backend, select_best_backend,
    select_best_backend_for_adapter,
};
pub use hmft::{
    MonotonicDtsTracker, clock_us_to_hns, compute_gop_frames, cqp_to_hmft_quality,
    duration_us_to_hns, expected_nv12_bytes, extract_codec_extradata_from_packet,
    hmft_input_pool_size, hns_to_clock_us, hns_to_duration_us, pack_hmft_video_encode_qp,
};
pub use nvenc::{
    NvencConfigPlan, codec_to_nvenc_guid, codec_to_profile_guid, map_cqp_for_codec,
    multipass_to_nvenc, nvenc_sync_drain_count, preset_to_nvenc_guid, tuning_to_nvenc,
};
pub use nvenc_ffi::{
    NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION, NVENCAPI_VERSION, NvEncGuid,
    decode_driver_max_version, is_nvenc_device_lost, nvenc_status_name, nvencapi_struct_version,
    nvencapi_version,
};
pub use onevpl::{ONEVPL_DEFERRED_FEATURE, ONEVPL_RUNTIME_DLL, OneVplStubEncoder};
pub use probe::{infer_vendor_from_mft_name, match_mft_to_adapters, parse_hmft_vendor_id};

#[cfg(windows)]
pub use factory::WindowsEncoderProvider;
#[cfg(windows)]
pub use hmft::MfHmftEncoder;
#[cfg(windows)]
pub use nvenc::NvencNativeEncoder;
#[cfg(windows)]
pub use nvenc_ffi::NvencApi;
#[cfg(windows)]
pub use probe::{probe_encoder_capabilities, probe_gpu_encoders, probe_gpu_encoders_with_adapters};
