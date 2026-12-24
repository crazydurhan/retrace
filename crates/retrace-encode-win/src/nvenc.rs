//! Native zero-copy Direct3D 11 NVIDIA NVENC hardware encoder (`nvEncodeAPI64.dll`).
//!
//! Strictly operates in DirectX mode (`NV_ENC_DEVICE_TYPE_DIRECTX`) with zero CUDA context
//! initialization so gaming workloads experience zero CUDA driver overhead or stutter.
//! Supports **H.264**, **HEVC**, and **AV1** (RTX 40 Ada / RTX 50 Blackwell) with full
//! OBS-grade controls: Presets P1–P7, Tuning, Multipass, Lookahead, Spatial/Temporal AQ,
//! B-frames, CQP/VBR/CBR rate control, forced IDR keyframes, and `CodecExtradata` header
//! extraction via `nvEncGetSequenceParams`.
//!
//! Pure configuration planning ([`NvencConfigPlan`]) compiles and runs natively on Linux
//! and Windows; `NvencNativeEncoder` is gated behind `#[cfg(windows)]`.

use retrace_config::{EncoderConfig, NvencMultipass, NvencPreset, NvencTuning};
use retrace_core::{RateControl, VideoCodec};

use crate::factory::EncoderInitParams;
use crate::hmft::compute_gop_frames;
use crate::nvenc_ffi::{
    AV1_CHROMA_FORMAT_IDC_MASK, AV1_CHROMA_FORMAT_IDC_SHIFT, AV1_FLAG_OUTPUT_ANNEXB,
    AV1_FLAG_REPEAT_SEQ_HDR, AV1_INPUT_BIT_DEPTH_MINUS8_MASK, AV1_OUTPUT_BIT_DEPTH_MINUS8_MASK,
    H264_FLAG_REPEAT_SPSPPS, HEVC_CHROMA_FORMAT_IDC_MASK, HEVC_CHROMA_FORMAT_IDC_SHIFT,
    HEVC_FLAG_REPEAT_SPSPPS, HEVC_PIXEL_BIT_DEPTH_MINUS8_MASK, NV_ENC_AV1_PROFILE_MAIN_GUID,
    NV_ENC_CODEC_AV1_GUID, NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID, NV_ENC_CONFIG,
    NV_ENC_CONFIG_VER, NV_ENC_H264_PROFILE_HIGH_GUID, NV_ENC_HEVC_PROFILE_MAIN_GUID,
    NV_ENC_MULTI_PASS_DISABLED, NV_ENC_MULTI_PASS_FULL_RESOLUTION,
    NV_ENC_MULTI_PASS_QUARTER_RESOLUTION, NV_ENC_PARAMS_FRAME_FIELD_MODE_FRAME,
    NV_ENC_PARAMS_RC_CBR, NV_ENC_PARAMS_RC_CONSTQP, NV_ENC_PARAMS_RC_VBR, NV_ENC_PRESET_P1_GUID,
    NV_ENC_PRESET_P2_GUID, NV_ENC_PRESET_P3_GUID, NV_ENC_PRESET_P4_GUID, NV_ENC_PRESET_P5_GUID,
    NV_ENC_PRESET_P6_GUID, NV_ENC_PRESET_P7_GUID, NV_ENC_QP, NV_ENC_RC_PARAMS_VER,
    NV_ENC_TUNING_INFO_HIGH_QUALITY, NV_ENC_TUNING_INFO_LOW_LATENCY,
    NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY, NV_ENC_VUI_COLOR_PRIMARIES_BT709,
    NV_ENC_VUI_MATRIX_COEFFS_BT709, NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709,
    NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED, NvEncGuid, RC_AQ_STRENGTH_MASK, RC_AQ_STRENGTH_SHIFT,
    RC_FLAG_ENABLE_AQ, RC_FLAG_ENABLE_LOOKAHEAD, RC_FLAG_ENABLE_TEMPORAL_AQ,
    RC_FLAG_ZERO_REORDER_DELAY,
};

/// Default spatial AQ strength matching OBS Studio's balanced psycho-visual tuning (`1..=15`).
pub const DEFAULT_SPATIAL_AQ_STRENGTH: u32 = 8;

/// Default NVENC lookahead window depth in frames when enabled (clamped to `31 - b_frames`).
pub const DEFAULT_LOOKAHEAD_DEPTH: u16 = 16;

/// Maps [`VideoCodec`] to its NVENC codec GUID.
#[inline]
pub const fn codec_to_nvenc_guid(codec: VideoCodec) -> NvEncGuid {
    match codec {
        VideoCodec::H264 => NV_ENC_CODEC_H264_GUID,
        VideoCodec::Hevc => NV_ENC_CODEC_HEVC_GUID,
        VideoCodec::Av1 => NV_ENC_CODEC_AV1_GUID,
    }
}

/// Maps [`VideoCodec`] to its V1 8-bit 4:2:0 NVENC profile GUID.
#[inline]
pub const fn codec_to_profile_guid(codec: VideoCodec) -> NvEncGuid {
    match codec {
        VideoCodec::H264 => NV_ENC_H264_PROFILE_HIGH_GUID,
        VideoCodec::Hevc => NV_ENC_HEVC_PROFILE_MAIN_GUID,
        VideoCodec::Av1 => NV_ENC_AV1_PROFILE_MAIN_GUID,
    }
}

/// Maps [`NvencPreset`] (`P1`..`P7`) to its NVENC preset GUID.
#[inline]
pub const fn preset_to_nvenc_guid(preset: NvencPreset) -> NvEncGuid {
    match preset {
        NvencPreset::P1 => NV_ENC_PRESET_P1_GUID,
        NvencPreset::P2 => NV_ENC_PRESET_P2_GUID,
        NvencPreset::P3 => NV_ENC_PRESET_P3_GUID,
        NvencPreset::P4 => NV_ENC_PRESET_P4_GUID,
        NvencPreset::P5 => NV_ENC_PRESET_P5_GUID,
        NvencPreset::P6 => NV_ENC_PRESET_P6_GUID,
        NvencPreset::P7 => NV_ENC_PRESET_P7_GUID,
    }
}

/// Maps [`NvencTuning`] to its NVENC `NV_ENC_TUNING_INFO` enum constant.
#[inline]
pub const fn tuning_to_nvenc(tuning: NvencTuning) -> u32 {
    match tuning {
        NvencTuning::HighQuality => NV_ENC_TUNING_INFO_HIGH_QUALITY,
        NvencTuning::LowLatency => NV_ENC_TUNING_INFO_LOW_LATENCY,
        NvencTuning::UltraLowLatency => NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
    }
}

/// Maps [`NvencMultipass`] to its NVENC `NV_ENC_MULTI_PASS` enum constant.
#[inline]
pub const fn multipass_to_nvenc(multipass: NvencMultipass) -> u32 {
    match multipass {
        NvencMultipass::Disabled => NV_ENC_MULTI_PASS_DISABLED,
        NvencMultipass::QuarterResolution => NV_ENC_MULTI_PASS_QUARTER_RESOLUTION,
        NvencMultipass::FullResolution => NV_ENC_MULTI_PASS_FULL_RESOLUTION,
    }
}

/// Scales Retrace's `1..=51` CQP scale onto the target codec's native NVENC QP range.
///
/// H.264 and HEVC use `1..=51` directly; AV1 uses `0..=255` QIndex scaled `cqp * 4`.
#[inline]
pub const fn map_cqp_for_codec(codec: VideoCodec, cqp: u8) -> u32 {
    let clamped = if cqp < 1 {
        1u32
    } else if cqp > 51 {
        51u32
    } else {
        cqp as u32
    };
    match codec {
        VideoCodec::H264 | VideoCodec::Hevc => clamped,
        VideoCodec::Av1 => {
            let scaled = clamped.saturating_mul(4);
            if scaled > 255 { 255 } else { scaled }
        }
    }
}

/// Pure, hardware-cap-validated NVENC encoder configuration plan derived from
/// [`EncoderConfig`], [`EncoderInitParams`], and queried GPU capabilities.
///
/// Enforces NVENC SDK 12.1 invariants (such as disabling multipass/lookahead/AQ in
/// `CONSTQP` mode, disabling B-frames in `UltraLowLatency` mode, and clamping
/// `lookaheadDepth <= 31 - b_frames`) so real drivers do not reject valid Retrace configs
/// with `NV_ENC_ERR_UNSUPPORTED_PARAM`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvencConfigPlan {
    pub codec_guid: NvEncGuid,
    pub profile_guid: NvEncGuid,
    pub preset_guid: NvEncGuid,
    pub tuning_info: u32,
    pub rc_mode: u32,
    pub multi_pass: u32,
    pub average_bit_rate: u32,
    pub max_bit_rate: u32,
    pub vbv_buffer_size: u32,
    pub const_qp: NV_ENC_QP,
    pub gop_length: u32,
    pub effective_b_frames: u8,
    pub frame_interval_p: i32,
    pub lookahead_depth: u16,
    pub enable_spatial_aq: bool,
    pub enable_temporal_aq: bool,
    pub aq_strength: u32,
    pub zero_reorder_delay: bool,
}

impl NvencConfigPlan {
    /// Builds a driver-safe [`NvencConfigPlan`] clamped against queried hardware caps.
    pub fn build(
        cfg: &EncoderConfig,
        params: &EncoderInitParams,
        hw_max_b_frames: u8,
        hw_supports_lookahead: bool,
        hw_supports_temporal_aq: bool,
    ) -> Self {
        let gop_length =
            compute_gop_frames(params.fps_num, params.fps_den, cfg.keyframe_interval_secs);

        let is_ull = cfg.nvenc.tuning == NvencTuning::UltraLowLatency;
        let effective_b_frames = if is_ull {
            0
        } else {
            cfg.nvenc.b_frames.min(hw_max_b_frames)
        };
        let frame_interval_p = i32::from(effective_b_frames) + 1;

        let (rc_mode, multi_pass, average_bit_rate, max_bit_rate, vbv_buffer_size, const_qp) =
            match cfg.rate_control {
                RateControl::Cqp => {
                    let qp = map_cqp_for_codec(cfg.codec, cfg.cqp);
                    (
                        NV_ENC_PARAMS_RC_CONSTQP,
                        NV_ENC_MULTI_PASS_DISABLED,
                        0,
                        0,
                        0,
                        NV_ENC_QP {
                            qp_inter_p: qp,
                            qp_inter_b: qp,
                            qp_intra: qp,
                        },
                    )
                }
                RateControl::Cbr => {
                    let bps = cfg.bitrate_kbps.saturating_mul(1_000);
                    let vbv = if is_ull {
                        (bps / params.nominal_fps().max(1)).max(bps / 60)
                    } else {
                        bps
                    };
                    (
                        NV_ENC_PARAMS_RC_CBR,
                        multipass_to_nvenc(cfg.nvenc.multipass),
                        bps,
                        bps,
                        vbv,
                        NV_ENC_QP::default(),
                    )
                }
                RateControl::Vbr => {
                    let avg_bps = cfg.bitrate_kbps.saturating_mul(1_000);
                    let max_kbps = cfg
                        .max_bitrate_kbps
                        .unwrap_or_else(|| cfg.bitrate_kbps.saturating_mul(3) / 2)
                        .max(cfg.bitrate_kbps);
                    let max_bps = max_kbps.saturating_mul(1_000);
                    (
                        NV_ENC_PARAMS_RC_VBR,
                        multipass_to_nvenc(cfg.nvenc.multipass),
                        avg_bps,
                        max_bps,
                        0,
                        NV_ENC_QP::default(),
                    )
                }
            };

        let is_cqp = cfg.rate_control == RateControl::Cqp;
        let lookahead_depth = if !is_cqp && !is_ull && cfg.nvenc.lookahead && hw_supports_lookahead
        {
            DEFAULT_LOOKAHEAD_DEPTH.min(31u16.saturating_sub(u16::from(effective_b_frames)))
        } else {
            0
        };

        let enable_spatial_aq = !is_cqp && cfg.nvenc.psycho_visual_aq;
        let enable_temporal_aq = enable_spatial_aq && hw_supports_temporal_aq;
        let aq_strength = if enable_spatial_aq {
            DEFAULT_SPATIAL_AQ_STRENGTH
        } else {
            0
        };

        Self {
            codec_guid: codec_to_nvenc_guid(cfg.codec),
            profile_guid: codec_to_profile_guid(cfg.codec),
            preset_guid: preset_to_nvenc_guid(cfg.nvenc.preset),
            tuning_info: tuning_to_nvenc(cfg.nvenc.tuning),
            rc_mode,
            multi_pass,
            average_bit_rate,
            max_bit_rate,
            vbv_buffer_size,
            const_qp,
            gop_length,
            effective_b_frames,
            frame_interval_p,
            lookahead_depth,
            enable_spatial_aq,
            enable_temporal_aq,
            aq_strength,
            zero_reorder_delay: effective_b_frames == 0,
        }
    }

    /// Applies this validated plan onto an [`NV_ENC_CONFIG`] structure (typically seeded from
    /// `nvEncGetEncodePresetConfigEx`).
    pub fn apply_to_config(&self, codec: VideoCodec, enc_cfg: &mut NV_ENC_CONFIG) {
        enc_cfg.version = NV_ENC_CONFIG_VER;
        enc_cfg.profile_guid = self.profile_guid;
        enc_cfg.gop_length = self.gop_length;
        enc_cfg.frame_interval_p = self.frame_interval_p;
        enc_cfg.frame_field_mode = NV_ENC_PARAMS_FRAME_FIELD_MODE_FRAME;

        // Rate control parameters
        let rc = &mut enc_cfg.rc_params;
        rc.version = NV_ENC_RC_PARAMS_VER;
        rc.rate_control_mode = self.rc_mode;
        rc.const_qp = self.const_qp;
        rc.average_bit_rate = self.average_bit_rate;
        rc.max_bit_rate = self.max_bit_rate;
        rc.vbv_buffer_size = self.vbv_buffer_size;
        rc.vbv_initial_delay = self.vbv_buffer_size;
        rc.multi_pass = self.multi_pass;
        rc.lookahead_depth = self.lookahead_depth;

        // Clear managed bitfield flags before setting exact plan values.
        rc.bitfields &= !(RC_FLAG_ENABLE_AQ
            | RC_FLAG_ENABLE_LOOKAHEAD
            | RC_FLAG_ENABLE_TEMPORAL_AQ
            | RC_FLAG_ZERO_REORDER_DELAY
            | RC_AQ_STRENGTH_MASK);
        if self.enable_spatial_aq {
            rc.bitfields |= RC_FLAG_ENABLE_AQ;
            rc.bitfields |= (self.aq_strength & 0xF) << RC_AQ_STRENGTH_SHIFT;
        }
        if self.enable_temporal_aq {
            rc.bitfields |= RC_FLAG_ENABLE_TEMPORAL_AQ;
        }
        if self.lookahead_depth > 0 {
            rc.bitfields |= RC_FLAG_ENABLE_LOOKAHEAD;
        }
        if self.zero_reorder_delay {
            rc.bitfields |= RC_FLAG_ZERO_REORDER_DELAY;
        }

        // Codec-specific headers, repeat parameter sets on every IDR, and BT.709 colorimetry.
        match codec {
            VideoCodec::H264 => {
                // SAFETY: `encode_codec_config` active variant matches `codec == H264`.
                let h264 = unsafe { &mut enc_cfg.encode_codec_config.h264_config };
                h264.idr_period = self.gop_length;
                h264.chroma_format_idc = 1;
                h264.bitfields |= H264_FLAG_REPEAT_SPSPPS;
                let vui = &mut h264.h264_vui_parameters;
                vui.video_signal_type_present_flag = 1;
                vui.video_format = NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED;
                vui.video_full_range_flag = 0;
                vui.colour_description_present_flag = 1;
                vui.colour_primaries = NV_ENC_VUI_COLOR_PRIMARIES_BT709;
                vui.transfer_characteristics = NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;
                vui.colour_matrix = NV_ENC_VUI_MATRIX_COEFFS_BT709;
            }
            VideoCodec::Hevc => {
                // SAFETY: `encode_codec_config` active variant matches `codec == Hevc`.
                let hevc = unsafe { &mut enc_cfg.encode_codec_config.hevc_config };
                hevc.idr_period = self.gop_length;
                hevc.bitfields &= !(HEVC_CHROMA_FORMAT_IDC_MASK | HEVC_PIXEL_BIT_DEPTH_MINUS8_MASK);
                hevc.bitfields |= HEVC_FLAG_REPEAT_SPSPPS | (1u32 << HEVC_CHROMA_FORMAT_IDC_SHIFT);
                let vui = &mut hevc.hevc_vui_parameters;
                vui.video_signal_type_present_flag = 1;
                vui.video_format = NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED;
                vui.video_full_range_flag = 0;
                vui.colour_description_present_flag = 1;
                vui.colour_primaries = NV_ENC_VUI_COLOR_PRIMARIES_BT709;
                vui.transfer_characteristics = NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;
                vui.colour_matrix = NV_ENC_VUI_MATRIX_COEFFS_BT709;
            }
            VideoCodec::Av1 => {
                // SAFETY: `encode_codec_config` active variant matches `codec == Av1`.
                let av1 = unsafe { &mut enc_cfg.encode_codec_config.av1_config };
                av1.idr_period = self.gop_length;
                av1.bitfields &= !(AV1_FLAG_OUTPUT_ANNEXB
                    | AV1_CHROMA_FORMAT_IDC_MASK
                    | AV1_INPUT_BIT_DEPTH_MINUS8_MASK
                    | AV1_OUTPUT_BIT_DEPTH_MINUS8_MASK);
                av1.bitfields |= AV1_FLAG_REPEAT_SEQ_HDR | (1u32 << AV1_CHROMA_FORMAT_IDC_SHIFT);
                av1.color_primaries = NV_ENC_VUI_COLOR_PRIMARIES_BT709;
                av1.transfer_characteristics = NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;
                av1.matrix_coefficients = NV_ENC_VUI_MATRIX_COEFFS_BT709;
                av1.color_range = 0; // Studio range (matching D3D11 VideoProcessor BT.709 NV12)
            }
        }
    }

    /// Computes the registered D3D11 NV12 / output bitstream ring count satisfying NVIDIA
    /// Video Codec SDK, FFmpeg, and OBS Studio pipelining invariants.
    pub fn ring_pool_size(&self) -> usize {
        let base = (self.frame_interval_p.max(1) as usize * 4).max(4);
        let with_lookahead = if self.lookahead_depth > 0 {
            // OBS/FFmpeg invariant: `output_delay = pool_size - 1` and
            // `lookahead_depth <= output_delay - frame_interval_p - 4`, so
            // `pool_size >= frame_interval_p + lookahead_depth + 5`.
            self.frame_interval_p.max(1) as usize + usize::from(self.lookahead_depth) + 5
        } else {
            0
        };
        base.max(with_lookahead).clamp(4, 64)
    }

    /// Steady-state queue depth threshold before draining in synchronous mode.
    ///
    /// Returns `0` when lookahead is disabled so zero-B-frame frames emit immediately and
    /// B-frame mini-GOPs drain completely on `NV_ENC_SUCCESS`. When lookahead is enabled,
    /// matches OBS Studio's `pool_size - 1` delay so `nvEncLockBitstream` never touches an
    /// in-progress lookahead frame.
    pub fn steady_state_output_delay(&self) -> usize {
        if self.lookahead_depth > 0 {
            self.ring_pool_size().saturating_sub(1)
        } else {
            0
        }
    }
}

/// Computes how many queued FIFO output bitstreams are ready to lock after a synchronous
/// `nvEncEncodePicture` call (`enable_encode_async == 0`).
///
/// - With lookahead disabled (`output_delay == 0`), matches FFmpeg's synchronous rule:
///   `NV_ENC_ERR_NEED_MORE_INPUT` drains `0`; `NV_ENC_SUCCESS` drains all `queued_len`
///   buffered frames in FIFO order (supporting both 0-B-frame immediate emission and
///   multi-B-frame mini-GOP bursts).
/// - With lookahead enabled (`output_delay > 0`), matches OBS Studio's steady-state
///   delay: drains only once `queued_len >= output_delay`, keeping `output_delay - 1`
///   frames queued until `flush()` (`NV_ENC_PIC_FLAG_EOS`).
#[inline]
pub const fn nvenc_sync_drain_count(
    queued_len: usize,
    output_delay: usize,
    need_more_input: bool,
) -> usize {
    if output_delay == 0 {
        if need_more_input { 0 } else { queued_len }
    } else if queued_len >= output_delay {
        queued_len - output_delay + 1
    } else {
        0
    }
}

#[cfg(windows)]
mod win_impl {
    use std::collections::VecDeque;
    use std::ffi::{c_int, c_void};
    use std::mem::zeroed;
    use std::ptr;
    use std::slice;
    use std::sync::Arc;

    use retrace_config::EncoderConfig;
    use retrace_core::{
        ClockUs, CodecExtradata, EncodedVideoPacket, EncoderBackendKind, FrameSurface,
        NativeSurfaceKind, RetraceError, VideoCodec, VideoEncoder, VideoFrame,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_WRITE, D3D11_MAP_WRITE,
        D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
        ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET};
    use windows::core::{Error as WinError, Interface};

    use crate::factory::EncoderInitParams;
    use crate::hmft::{
        MonotonicDtsTracker, expected_nv12_bytes, extract_codec_extradata_from_packet,
    };
    use crate::nvenc::{NvencConfigPlan, nvenc_sync_drain_count};
    use crate::nvenc_ffi::{
        NV_ENC_BUFFER_FORMAT_NV12, NV_ENC_CAPS_HEIGHT_MAX, NV_ENC_CAPS_NUM_MAX_BFRAMES,
        NV_ENC_CAPS_PARAM, NV_ENC_CAPS_PARAM_VER, NV_ENC_CAPS_SUPPORT_LOOKAHEAD,
        NV_ENC_CAPS_SUPPORT_TEMPORAL_AQ, NV_ENC_CAPS_WIDTH_MAX, NV_ENC_CONFIG_VER,
        NV_ENC_CREATE_BITSTREAM_BUFFER, NV_ENC_CREATE_BITSTREAM_BUFFER_VER,
        NV_ENC_DEVICE_TYPE_DIRECTX, NV_ENC_ERR_NEED_MORE_INPUT, NV_ENC_INITIALIZE_PARAMS,
        NV_ENC_INITIALIZE_PARAMS_VER, NV_ENC_INPUT_IMAGE, NV_ENC_INPUT_PTR,
        NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX, NV_ENC_LOCK_BITSTREAM, NV_ENC_LOCK_BITSTREAM_VER,
        NV_ENC_MAP_INPUT_RESOURCE, NV_ENC_MAP_INPUT_RESOURCE_VER,
        NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER,
        NV_ENC_OUTPUT_PTR, NV_ENC_PIC_FLAG_EOS, NV_ENC_PIC_FLAG_FORCEIDR,
        NV_ENC_PIC_FLAG_OUTPUT_SPSPPS, NV_ENC_PIC_PARAMS, NV_ENC_PIC_PARAMS_VER,
        NV_ENC_PIC_STRUCT_FRAME, NV_ENC_PIC_TYPE_IDR, NV_ENC_PRESET_CONFIG,
        NV_ENC_PRESET_CONFIG_VER, NV_ENC_REGISTER_RESOURCE, NV_ENC_REGISTER_RESOURCE_VER,
        NV_ENC_REGISTERED_PTR, NV_ENC_SEQUENCE_PARAM_PAYLOAD, NV_ENC_SEQUENCE_PARAM_PAYLOAD_VER,
        NV_ENC_SUCCESS, NV_MAX_SEQ_HDR_LEN, NVENCAPI_VERSION, NvEncGuid, NvencApi,
    };

    /// RAII guard for an open NVENC encoder session during initialization or probing.
    pub(crate) struct RawNvencSession<'a> {
        api: &'a NvencApi,
        handle: *mut c_void,
    }

    impl<'a> RawNvencSession<'a> {
        pub(crate) fn open_directx(
            api: &'a NvencApi,
            device: &ID3D11Device,
        ) -> Result<Self, RetraceError> {
            let open_fn = api.fns.nv_enc_open_encode_session_ex.ok_or_else(|| {
                RetraceError::Encoder("nvEncOpenEncodeSessionEx pointer is null".into())
            })?;
            let mut params: NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS = unsafe { zeroed() };
            params.version = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;
            params.device_type = NV_ENC_DEVICE_TYPE_DIRECTX;
            params.device = device.as_raw();
            params.api_version = NVENCAPI_VERSION;

            let mut handle: *mut c_void = ptr::null_mut();
            let status = unsafe { open_fn(&mut params, &mut handle) };
            if status != NV_ENC_SUCCESS || handle.is_null() {
                return Err(map_nvenc_err_with_device(
                    device,
                    api,
                    "nvEncOpenEncodeSessionEx",
                    status,
                    None,
                ));
            }
            Ok(Self { api, handle })
        }

        pub(crate) fn as_ptr(&self) -> *mut c_void {
            self.handle
        }

        pub(crate) fn query_supported_guids(&self) -> Result<Vec<NvEncGuid>, RetraceError> {
            let get_count = self.api.fns.nv_enc_get_encode_guid_count.ok_or_else(|| {
                RetraceError::Encoder("nvEncGetEncodeGUIDCount pointer is null".into())
            })?;
            let get_guids = self.api.fns.nv_enc_get_encode_guids.ok_or_else(|| {
                RetraceError::Encoder("nvEncGetEncodeGUIDs pointer is null".into())
            })?;

            let mut count = 0u32;
            let st = unsafe { get_count(self.handle, &mut count) };
            if st != NV_ENC_SUCCESS {
                return Err(self
                    .api
                    .status_err("nvEncGetEncodeGUIDCount", st, Some(self.handle)));
            }
            if count == 0 {
                return Ok(Vec::new());
            }

            let mut guids = vec![NvEncGuid::default(); count as usize];
            let mut written = 0u32;
            let st = unsafe { get_guids(self.handle, guids.as_mut_ptr(), count, &mut written) };
            if st != NV_ENC_SUCCESS {
                return Err(self
                    .api
                    .status_err("nvEncGetEncodeGUIDs", st, Some(self.handle)));
            }
            guids.truncate(written as usize);
            Ok(guids)
        }

        pub(crate) fn query_cap(&self, codec_guid: NvEncGuid, cap_id: u32) -> Option<i32> {
            let get_caps = self.api.fns.nv_enc_get_encode_caps?;
            let mut param: NV_ENC_CAPS_PARAM = unsafe { zeroed() };
            param.version = NV_ENC_CAPS_PARAM_VER;
            param.caps_to_query = cap_id;
            let mut val: c_int = 0;
            let st = unsafe { get_caps(self.handle, codec_guid, &mut param, &mut val) };
            if st == NV_ENC_SUCCESS {
                Some(val)
            } else {
                None
            }
        }

        pub(crate) fn into_raw(mut self) -> *mut c_void {
            let h = self.handle;
            self.handle = ptr::null_mut();
            h
        }
    }

    impl Drop for RawNvencSession<'_> {
        fn drop(&mut self) {
            if !self.handle.is_null()
                && let Some(destroy_fn) = self.api.fns.nv_enc_destroy_encoder
            {
                unsafe {
                    let _ = destroy_fn(self.handle);
                }
            }
        }
    }

    struct RingSlot {
        texture: ID3D11Texture2D,
        registered: NV_ENC_REGISTERED_PTR,
        bitstream: NV_ENC_OUTPUT_PTR,
    }

    struct PendingEncode {
        slot_index: usize,
        mapped_input: NV_ENC_INPUT_PTR,
    }

    /// Native NVIDIA NVENC (`nvEncodeAPI64.dll`) zero-copy Direct3D 11 [`VideoEncoder`].
    ///
    /// Uses `NV_ENC_DEVICE_TYPE_DIRECTX` exclusively (no CUDA context) with an internal
    /// registered NV12 `ID3D11Texture2D` ring pool so B-frame reordering and lookahead stay
    /// race-free with respect to capture texture rings.
    pub struct NvencNativeEncoder {
        codec: VideoCodec,
        width: u32,
        height: u32,
        nominal_duration_us: u32,
        output_delay: usize,
        frame_counter: u32,
        pending_keyframe: bool,
        extradata: CodecExtradata,
        dts_tracker: MonotonicDtsTracker,
        // Teardown order matters: session resources -> session -> D3D11 objects -> DLL handle.
        ring: Vec<RingSlot>,
        free_slots: VecDeque<usize>,
        pending_queue: VecDeque<PendingEncode>,
        cpu_staging: Option<ID3D11Texture2D>,
        session: *mut c_void,
        context: ID3D11DeviceContext,
        device: ID3D11Device,
        api: NvencApi,
    }

    // SAFETY: D3D11 multithread protection is enabled on `device`, `VideoEncoder` methods
    // take `&mut self` ensuring serialized NVENC session access, and `NvencApi` is `Send`.
    unsafe impl Send for NvencNativeEncoder {}

    impl NvencNativeEncoder {
        /// Initializes a native Direct3D 11 NVENC encoding session on `device`.
        pub fn new(
            device: ID3D11Device,
            cfg: &EncoderConfig,
            params: &EncoderInitParams,
        ) -> Result<Self, RetraceError> {
            params.validate()?;

            if unsafe { device.GetDeviceRemovedReason() }.is_err() {
                return Err(RetraceError::DeviceLost);
            }

            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                unsafe {
                    let _ = mt.SetMultithreadProtected(true);
                }
            }
            let context = unsafe {
                device
                    .GetImmediateContext()
                    .map_err(|e| map_d3d_err(&device, "ID3D11Device::GetImmediateContext", e))?
            };

            let api = NvencApi::load()?;
            let raw_session = RawNvencSession::open_directx(&api, &device)?;

            // Verify requested codec GUID is exposed by this NVIDIA GPU.
            let codec_guid = crate::nvenc::codec_to_nvenc_guid(cfg.codec);
            let supported_guids = raw_session.query_supported_guids().map_err(|err| {
                if unsafe { device.GetDeviceRemovedReason() }.is_err() {
                    RetraceError::DeviceLost
                } else {
                    err
                }
            })?;
            if !supported_guids.contains(&codec_guid) {
                return Err(RetraceError::Unsupported(format!(
                    "NVIDIA NVENC hardware on this GPU does not support {}",
                    cfg.codec
                )));
            }

            // Query hardware capabilities to clamp B-frames, lookahead, AQ, and resolution.
            let max_w = raw_session
                .query_cap(codec_guid, NV_ENC_CAPS_WIDTH_MAX)
                .unwrap_or(8192)
                .max(1) as u32;
            let max_h = raw_session
                .query_cap(codec_guid, NV_ENC_CAPS_HEIGHT_MAX)
                .unwrap_or(8192)
                .max(1) as u32;
            if params.width > max_w || params.height > max_h {
                return Err(RetraceError::InvalidArgument(format!(
                    "NVENC {} max resolution is {max_w}x{max_h}, requested {}x{}",
                    cfg.codec, params.width, params.height
                )));
            }
            let hw_max_b = raw_session
                .query_cap(codec_guid, NV_ENC_CAPS_NUM_MAX_BFRAMES)
                .unwrap_or(0)
                .clamp(0, 16) as u8;
            let hw_lookahead = raw_session
                .query_cap(codec_guid, NV_ENC_CAPS_SUPPORT_LOOKAHEAD)
                .unwrap_or(0)
                > 0;
            let hw_temporal_aq = raw_session
                .query_cap(codec_guid, NV_ENC_CAPS_SUPPORT_TEMPORAL_AQ)
                .unwrap_or(0)
                > 0;

            let plan = NvencConfigPlan::build(cfg, params, hw_max_b, hw_lookahead, hw_temporal_aq);

            // Seed NV_ENC_CONFIG from driver preset via nvEncGetEncodePresetConfigEx.
            let preset_ex_fn = api.fns.nv_enc_get_encode_preset_config_ex.ok_or_else(|| {
                RetraceError::Encoder("nvEncGetEncodePresetConfigEx pointer is null".into())
            })?;
            let mut preset_cfg: NV_ENC_PRESET_CONFIG = unsafe { zeroed() };
            preset_cfg.version = NV_ENC_PRESET_CONFIG_VER;
            preset_cfg.preset_cfg.version = NV_ENC_CONFIG_VER;

            let st = unsafe {
                preset_ex_fn(
                    raw_session.as_ptr(),
                    plan.codec_guid,
                    plan.preset_guid,
                    plan.tuning_info,
                    &mut preset_cfg,
                )
            };
            if st != NV_ENC_SUCCESS {
                return Err(map_nvenc_err_with_device(
                    &device,
                    &api,
                    "nvEncGetEncodePresetConfigEx",
                    st,
                    Some(raw_session.as_ptr()),
                ));
            }

            let mut enc_cfg = preset_cfg.preset_cfg;
            plan.apply_to_config(cfg.codec, &mut enc_cfg);

            let mut init_params: NV_ENC_INITIALIZE_PARAMS = unsafe { zeroed() };
            init_params.version = NV_ENC_INITIALIZE_PARAMS_VER;
            init_params.encode_guid = plan.codec_guid;
            init_params.preset_guid = plan.preset_guid;
            init_params.encode_width = params.width;
            init_params.encode_height = params.height;
            init_params.dar_width = params.width;
            init_params.dar_height = params.height;
            init_params.frame_rate_num = params.fps_num;
            init_params.frame_rate_den = params.fps_den;
            init_params.enable_encode_async = 0;
            init_params.enable_ptd = 1;
            init_params.encode_config = &mut enc_cfg;
            init_params.max_encode_width = params.width;
            init_params.max_encode_height = params.height;
            init_params.tuning_info = plan.tuning_info;

            let init_fn = api.fns.nv_enc_initialize_encoder.ok_or_else(|| {
                RetraceError::Encoder("nvEncInitializeEncoder pointer is null".into())
            })?;
            let st = unsafe { init_fn(raw_session.as_ptr(), &mut init_params) };
            if st != NV_ENC_SUCCESS {
                return Err(map_nvenc_err_with_device(
                    &device,
                    &api,
                    "nvEncInitializeEncoder",
                    st,
                    Some(raw_session.as_ptr()),
                ));
            }

            let header_bytes =
                query_sequence_params(&api, raw_session.as_ptr()).unwrap_or_default();
            let extradata = CodecExtradata::new(
                cfg.codec,
                params.width,
                params.height,
                params.fps_num,
                params.fps_den,
                header_bytes,
            );

            // Allocate registered D3D11 NV12 ring + output bitstream buffers.
            let pool_size = plan.ring_pool_size();
            let output_delay = plan.steady_state_output_delay();
            let mut ring = Vec::with_capacity(pool_size);
            let mut free_slots = VecDeque::with_capacity(pool_size);

            for idx in 0..pool_size {
                match allocate_ring_slot(
                    &api,
                    raw_session.as_ptr(),
                    &device,
                    params.width,
                    params.height,
                ) {
                    Ok(slot) => {
                        ring.push(slot);
                        free_slots.push_back(idx);
                    }
                    Err(err) => {
                        // Clean up already-allocated slots before `raw_session` drops.
                        destroy_ring_slots(&api, raw_session.as_ptr(), &mut ring);
                        return Err(err);
                    }
                }
            }

            let session = raw_session.into_raw();
            let nominal_duration_us = params.nominal_frame_duration_us();
            Ok(Self {
                codec: cfg.codec,
                width: params.width,
                height: params.height,
                nominal_duration_us,
                output_delay,
                frame_counter: 0,
                pending_keyframe: false,
                extradata,
                dts_tracker: MonotonicDtsTracker::new(plan.effective_b_frames, nominal_duration_us),
                ring,
                free_slots,
                pending_queue: VecDeque::with_capacity(pool_size),
                cpu_staging: None,
                session,
                context,
                device,
                api,
            })
        }

        fn map_nvenc_err(&self, op: &str, status: u32) -> RetraceError {
            map_nvenc_err_with_device(&self.device, &self.api, op, status, Some(self.session))
        }

        fn upload_surface_into_slot(
            &mut self,
            slot_idx: usize,
            frame: &VideoFrame,
        ) -> Result<(), RetraceError> {
            match &frame.surface {
                FrameSurface::NativeHandle(handle) => {
                    if handle.kind() != NativeSurfaceKind::D3d11Texture2D {
                        return Err(RetraceError::InvalidArgument(format!(
                            "NvencNativeEncoder requires D3d11Texture2D surface, got {:?}",
                            handle.kind()
                        )));
                    }
                    let raw_ptr = handle.as_raw() as *mut c_void;
                    if raw_ptr.is_null() {
                        return Err(RetraceError::InvalidArgument(
                            "NvencNativeEncoder received null D3D11 texture pointer".into(),
                        ));
                    }
                    // SAFETY: `NativeSurfaceHandle` keeps the COM `ID3D11Texture2D` alive for
                    // the duration of `frame`; we only borrow it for a GPU-side CopyResource.
                    let src_tex = unsafe {
                        ID3D11Texture2D::from_raw_borrowed(&raw_ptr).ok_or_else(|| {
                            RetraceError::InvalidArgument(
                                "failed to borrow ID3D11Texture2D from NativeSurfaceHandle".into(),
                            )
                        })?
                    };
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    unsafe {
                        src_tex.GetDesc(&mut desc);
                    }
                    if desc.Format != DXGI_FORMAT_NV12 {
                        return Err(RetraceError::InvalidArgument(format!(
                            "NvencNativeEncoder expects DXGI_FORMAT_NV12 input texture, got format {}",
                            desc.Format.0
                        )));
                    }
                    if desc.Width != self.width || desc.Height != self.height {
                        return Err(RetraceError::InvalidArgument(format!(
                            "NvencNativeEncoder input texture {}x{} does not match encoder {}x{}",
                            desc.Width, desc.Height, self.width, self.height
                        )));
                    }
                    unsafe {
                        self.context
                            .CopyResource(&self.ring[slot_idx].texture, src_tex);
                    }
                    Ok(())
                }
                FrameSurface::CpuNv12(bytes) => {
                    let expected = expected_nv12_bytes(self.width, self.height);
                    if bytes.len() < expected {
                        return Err(RetraceError::InvalidArgument(format!(
                            "CpuNv12 frame too small: got {} bytes, expected at least {expected}",
                            bytes.len()
                        )));
                    }
                    if self.cpu_staging.is_none() {
                        self.cpu_staging = Some(create_nv12_staging_texture(
                            &self.device,
                            self.width,
                            self.height,
                        )?);
                    }
                    let staging = self
                        .cpu_staging
                        .as_ref()
                        .expect("staging texture initialized");
                    unsafe {
                        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                        self.context
                            .Map(staging, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
                            .map_err(|e| {
                                map_d3d_err(&self.device, "ID3D11DeviceContext::Map(staging)", e)
                            })?;
                        let dst_base = mapped.pData.cast::<u8>();
                        let pitch = mapped.RowPitch as usize;
                        let width_usize = self.width as usize;
                        let total_rows = (self.height as usize) + (self.height as usize / 2);
                        if dst_base.is_null() || pitch < width_usize {
                            self.context.Unmap(staging, 0);
                            return Err(RetraceError::Encoder(
                                "NV12 staging map returned invalid pointer or pitch".into(),
                            ));
                        }
                        for row in 0..total_rows {
                            ptr::copy_nonoverlapping(
                                bytes.as_ptr().add(row * width_usize),
                                dst_base.add(row * pitch),
                                width_usize,
                            );
                        }
                        self.context.Unmap(staging, 0);
                        self.context
                            .CopyResource(&self.ring[slot_idx].texture, staging);
                    }
                    Ok(())
                }
                FrameSurface::Synthetic => Err(RetraceError::InvalidArgument(
                    "NvencNativeEncoder cannot encode FrameSurface::Synthetic".into(),
                )),
            }
        }

        fn lock_and_recycle_pending(
            &mut self,
            pending: PendingEncode,
        ) -> Result<EncodedVideoPacket, RetraceError> {
            let lock_fn = self.api.fns.nv_enc_lock_bitstream.ok_or_else(|| {
                RetraceError::Encoder("nvEncLockBitstream pointer is null".into())
            })?;
            let unlock_fn = self.api.fns.nv_enc_unlock_bitstream.ok_or_else(|| {
                RetraceError::Encoder("nvEncUnlockBitstream pointer is null".into())
            })?;

            let bitstream = self.ring[pending.slot_index].bitstream;
            let mut lock_params: NV_ENC_LOCK_BITSTREAM = unsafe { zeroed() };
            lock_params.version = NV_ENC_LOCK_BITSTREAM_VER;
            lock_params.output_bitstream = bitstream;

            let lock_status = unsafe { lock_fn(self.session, &mut lock_params) };
            let packet_result = if lock_status == NV_ENC_SUCCESS {
                let bytes: Arc<[u8]> = if lock_params.bitstream_size_in_bytes == 0
                    || lock_params.bitstream_buffer_ptr.is_null()
                {
                    Arc::from(&[][..])
                } else {
                    let slice_bytes = unsafe {
                        slice::from_raw_parts(
                            lock_params.bitstream_buffer_ptr.cast::<u8>(),
                            lock_params.bitstream_size_in_bytes as usize,
                        )
                    };
                    Arc::from(slice_bytes)
                };

                let unlock_status = unsafe { unlock_fn(self.session, bitstream) };
                if unlock_status != NV_ENC_SUCCESS {
                    Err(self.map_nvenc_err("nvEncUnlockBitstream", unlock_status))
                } else {
                    // Strictly mark IDR pictures as random-access keyframes (never non-IDR I
                    // frames, which may reference pre-I frames in open GOPs), matching FFmpeg/OBS.
                    let is_keyframe = lock_params.picture_type == NV_ENC_PIC_TYPE_IDR;
                    let pts_us = ClockUs(lock_params.output_time_stamp as i64);
                    let duration_us = if lock_params.output_duration == 0 {
                        self.nominal_duration_us
                    } else {
                        lock_params.output_duration.min(u64::from(u32::MAX)) as u32
                    };
                    let dts_us = self.dts_tracker.next_dts(pts_us, None);

                    if self.extradata.header_bytes.is_empty() {
                        if let Some(seq) = query_sequence_params(&self.api, self.session)
                            && !seq.is_empty()
                        {
                            self.extradata.header_bytes = Arc::from(seq);
                        } else if is_keyframe
                            && let Some(extracted) =
                                extract_codec_extradata_from_packet(self.codec, &bytes)
                        {
                            self.extradata.header_bytes = Arc::from(extracted);
                        }
                    }

                    Ok(EncodedVideoPacket::new(
                        bytes,
                        pts_us,
                        dts_us,
                        duration_us,
                        is_keyframe,
                    ))
                }
            } else {
                Err(self.map_nvenc_err("nvEncLockBitstream", lock_status))
            };

            // Always unmap input resource and return the ring slot even if lock/unlock failed.
            if let Some(unmap_fn) = self.api.fns.nv_enc_unmap_input_resource {
                unsafe {
                    let _ = unmap_fn(self.session, pending.mapped_input);
                }
            }
            self.free_slots.push_back(pending.slot_index);

            packet_result
        }
    }

    impl VideoEncoder for NvencNativeEncoder {
        fn backend(&self) -> EncoderBackendKind {
            EncoderBackendKind::NvencNative
        }

        fn codec(&self) -> VideoCodec {
            self.codec
        }

        fn extradata(&self) -> CodecExtradata {
            self.extradata.clone()
        }

        fn request_keyframe(&mut self) {
            self.pending_keyframe = true;
        }

        fn encode(
            &mut self,
            frame: &VideoFrame,
            force_keyframe: bool,
        ) -> Result<Vec<EncodedVideoPacket>, RetraceError> {
            let mut packets = Vec::new();

            // Defensive drain if ring ever fills before a free slot is available.
            if self.free_slots.is_empty()
                && let Some(oldest) = self.pending_queue.pop_front()
            {
                packets.push(self.lock_and_recycle_pending(oldest)?);
            }

            let slot_idx = self
                .free_slots
                .pop_front()
                .ok_or_else(|| RetraceError::Encoder("NVENC input/output ring exhausted".into()))?;

            if let Err(err) = self.upload_surface_into_slot(slot_idx, frame) {
                self.free_slots.push_back(slot_idx);
                return Err(err);
            }

            let map_fn = self.api.fns.nv_enc_map_input_resource.ok_or_else(|| {
                self.free_slots.push_back(slot_idx);
                RetraceError::Encoder("nvEncMapInputResource pointer is null".into())
            })?;
            let mut map_params: NV_ENC_MAP_INPUT_RESOURCE = unsafe { zeroed() };
            map_params.version = NV_ENC_MAP_INPUT_RESOURCE_VER;
            map_params.registered_resource = self.ring[slot_idx].registered;

            let map_status = unsafe { map_fn(self.session, &mut map_params) };
            if map_status != NV_ENC_SUCCESS || map_params.mapped_resource.is_null() {
                self.free_slots.push_back(slot_idx);
                return Err(self.map_nvenc_err("nvEncMapInputResource", map_status));
            }
            let mapped_input = map_params.mapped_resource;

            let want_idr = force_keyframe || self.pending_keyframe;

            let mut pic_params: NV_ENC_PIC_PARAMS = unsafe { zeroed() };
            pic_params.version = NV_ENC_PIC_PARAMS_VER;
            pic_params.input_width = self.width;
            pic_params.input_height = self.height;
            pic_params.input_pitch = self.width;
            pic_params.input_buffer = mapped_input;
            pic_params.output_bitstream = self.ring[slot_idx].bitstream;
            pic_params.buffer_fmt = NV_ENC_BUFFER_FORMAT_NV12;
            pic_params.picture_struct = NV_ENC_PIC_STRUCT_FRAME;
            pic_params.frame_idx = self.frame_counter;
            pic_params.input_time_stamp = frame.pts_us.0 as u64;
            pic_params.input_duration = if frame.duration_us == 0 {
                u64::from(self.nominal_duration_us)
            } else {
                u64::from(frame.duration_us)
            };
            if want_idr {
                pic_params.encode_pic_flags =
                    NV_ENC_PIC_FLAG_FORCEIDR | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS;
            }

            let encode_fn = self.api.fns.nv_enc_encode_picture.ok_or_else(|| {
                if let Some(unmap_fn) = self.api.fns.nv_enc_unmap_input_resource {
                    unsafe {
                        let _ = unmap_fn(self.session, mapped_input);
                    }
                }
                self.free_slots.push_back(slot_idx);
                RetraceError::Encoder("nvEncEncodePicture pointer is null".into())
            })?;

            let status = unsafe { encode_fn(self.session, &mut pic_params) };
            match status {
                NV_ENC_SUCCESS | NV_ENC_ERR_NEED_MORE_INPUT => {
                    self.pending_keyframe = false;
                    self.frame_counter = self.frame_counter.wrapping_add(1);
                    self.dts_tracker.record_input_pts(frame.pts_us);
                    self.pending_queue.push_back(PendingEncode {
                        slot_index: slot_idx,
                        mapped_input,
                    });
                    let drain_n = nvenc_sync_drain_count(
                        self.pending_queue.len(),
                        self.output_delay,
                        status == NV_ENC_ERR_NEED_MORE_INPUT,
                    );
                    for _ in 0..drain_n {
                        if let Some(ready) = self.pending_queue.pop_front() {
                            packets.push(self.lock_and_recycle_pending(ready)?);
                        }
                    }
                    Ok(packets)
                }
                err_status => {
                    if let Some(unmap_fn) = self.api.fns.nv_enc_unmap_input_resource {
                        unsafe {
                            let _ = unmap_fn(self.session, mapped_input);
                        }
                    }
                    self.free_slots.push_back(slot_idx);
                    Err(self.map_nvenc_err("nvEncEncodePicture", err_status))
                }
            }
        }

        fn flush(&mut self) -> Result<Vec<EncodedVideoPacket>, RetraceError> {
            if self.pending_queue.is_empty() {
                self.dts_tracker.reset();
                return Ok(Vec::new());
            }

            let encode_fn = self.api.fns.nv_enc_encode_picture.ok_or_else(|| {
                RetraceError::Encoder("nvEncEncodePicture pointer is null".into())
            })?;
            let mut eos: NV_ENC_PIC_PARAMS = unsafe { zeroed() };
            eos.version = NV_ENC_PIC_PARAMS_VER;
            eos.encode_pic_flags = NV_ENC_PIC_FLAG_EOS;

            let st = unsafe { encode_fn(self.session, &mut eos) };
            if st != NV_ENC_SUCCESS && st != NV_ENC_ERR_NEED_MORE_INPUT {
                return Err(self.map_nvenc_err("nvEncEncodePicture(EOS)", st));
            }

            let mut packets = Vec::with_capacity(self.pending_queue.len());
            while let Some(pending) = self.pending_queue.pop_front() {
                packets.push(self.lock_and_recycle_pending(pending)?);
            }
            self.dts_tracker.reset();
            Ok(packets)
        }
    }

    impl Drop for NvencNativeEncoder {
        fn drop(&mut self) {
            // 1. Best-effort EOS flush before unmapping/destroying resources when frames are
            // still buffered inside NVENC (B-frames / lookahead), matching OBS/NVIDIA guidance.
            if !self.session.is_null()
                && !self.pending_queue.is_empty()
                && let Some(encode_fn) = self.api.fns.nv_enc_encode_picture
            {
                let mut eos: NV_ENC_PIC_PARAMS = unsafe { zeroed() };
                eos.version = NV_ENC_PIC_PARAMS_VER;
                eos.encode_pic_flags = NV_ENC_PIC_FLAG_EOS;
                unsafe {
                    let _ = encode_fn(self.session, &mut eos);
                }
            }
            // 2. Unmap any in-flight mapped input resources.
            if let Some(unmap_fn) = self.api.fns.nv_enc_unmap_input_resource {
                while let Some(pending) = self.pending_queue.pop_front() {
                    unsafe {
                        let _ = unmap_fn(self.session, pending.mapped_input);
                    }
                }
            }
            // 3. Destroy bitstream buffers and unregister D3D11 textures.
            destroy_ring_slots(&self.api, self.session, &mut self.ring);
            // 4. Destroy the NVENC session BEFORE dropping D3D11 device & nvEncodeAPI64.dll.
            if !self.session.is_null()
                && let Some(destroy_fn) = self.api.fns.nv_enc_destroy_encoder
            {
                unsafe {
                    let _ = destroy_fn(self.session);
                }
                self.session = ptr::null_mut();
            }
        }
    }

    fn query_sequence_params(api: &NvencApi, session: *mut c_void) -> Option<Vec<u8>> {
        let get_seq = api.fns.nv_enc_get_sequence_params?;
        let mut buf = vec![0u8; NV_MAX_SEQ_HDR_LEN];
        let mut out_size = 0u32;
        let mut payload: NV_ENC_SEQUENCE_PARAM_PAYLOAD = unsafe { zeroed() };
        payload.version = NV_ENC_SEQUENCE_PARAM_PAYLOAD_VER;
        payload.in_buffer_size = buf.len() as u32;
        payload.spspps_buffer = buf.as_mut_ptr().cast();
        payload.out_spspps_payload_size = &mut out_size;

        let st = unsafe { get_seq(session, &mut payload) };
        if st == NV_ENC_SUCCESS && out_size > 0 {
            buf.truncate((out_size as usize).min(buf.len()));
            Some(buf)
        } else {
            None
        }
    }

    fn allocate_ring_slot(
        api: &NvencApi,
        session: *mut c_void,
        device: &ID3D11Device,
        width: u32,
        height: u32,
    ) -> Result<RingSlot, RetraceError> {
        let texture = create_nv12_default_texture(device, width, height)?;

        let reg_fn = api
            .fns
            .nv_enc_register_resource
            .ok_or_else(|| RetraceError::Encoder("nvEncRegisterResource pointer is null".into()))?;
        let mut reg_params: NV_ENC_REGISTER_RESOURCE = unsafe { zeroed() };
        reg_params.version = NV_ENC_REGISTER_RESOURCE_VER;
        reg_params.resource_type = NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX;
        reg_params.width = width;
        reg_params.height = height;
        reg_params.pitch = 0; // Must be 0 for DirectX resources per nvEncodeAPI.h
        reg_params.sub_resource_index = 0;
        reg_params.resource_to_register = texture.as_raw();
        reg_params.buffer_format = NV_ENC_BUFFER_FORMAT_NV12;
        reg_params.buffer_usage = NV_ENC_INPUT_IMAGE;

        let st = unsafe { reg_fn(session, &mut reg_params) };
        if st != NV_ENC_SUCCESS || reg_params.registered_resource.is_null() {
            return Err(map_nvenc_err_with_device(
                device,
                api,
                "nvEncRegisterResource",
                st,
                Some(session),
            ));
        }
        let registered = reg_params.registered_resource;

        let create_bs_fn = api.fns.nv_enc_create_bitstream_buffer.ok_or_else(|| {
            if let Some(unreg) = api.fns.nv_enc_unregister_resource {
                unsafe {
                    let _ = unreg(session, registered);
                }
            }
            RetraceError::Encoder("nvEncCreateBitstreamBuffer pointer is null".into())
        })?;
        let mut bs_params: NV_ENC_CREATE_BITSTREAM_BUFFER = unsafe { zeroed() };
        bs_params.version = NV_ENC_CREATE_BITSTREAM_BUFFER_VER;

        let st = unsafe { create_bs_fn(session, &mut bs_params) };
        if st != NV_ENC_SUCCESS || bs_params.bitstream_buffer.is_null() {
            if let Some(unreg) = api.fns.nv_enc_unregister_resource {
                unsafe {
                    let _ = unreg(session, registered);
                }
            }
            return Err(map_nvenc_err_with_device(
                device,
                api,
                "nvEncCreateBitstreamBuffer",
                st,
                Some(session),
            ));
        }

        Ok(RingSlot {
            texture,
            registered,
            bitstream: bs_params.bitstream_buffer,
        })
    }

    fn destroy_ring_slots(api: &NvencApi, session: *mut c_void, ring: &mut Vec<RingSlot>) {
        for slot in ring.drain(..) {
            if !slot.bitstream.is_null()
                && let Some(destroy_bs) = api.fns.nv_enc_destroy_bitstream_buffer
            {
                unsafe {
                    let _ = destroy_bs(session, slot.bitstream);
                }
            }
            if !slot.registered.is_null()
                && let Some(unreg) = api.fns.nv_enc_unregister_resource
            {
                unsafe {
                    let _ = unreg(session, slot.registered);
                }
            }
        }
    }

    fn create_nv12_default_texture(
        device: &ID3D11Device,
        width: u32,
        height: u32,
    ) -> Result<ID3D11Texture2D, RetraceError> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        unsafe {
            device
                .CreateTexture2D(&desc, None, Some(&mut tex))
                .map_err(|e| map_d3d_err(device, "CreateTexture2D(NV12 ring slot)", e))?;
        }
        tex.ok_or_else(|| RetraceError::Encoder("CreateTexture2D(NV12) returned null".into()))
    }

    fn create_nv12_staging_texture(
        device: &ID3D11Device,
        width: u32,
        height: u32,
    ) -> Result<ID3D11Texture2D, RetraceError> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        unsafe {
            device
                .CreateTexture2D(&desc, None, Some(&mut tex))
                .map_err(|e| map_d3d_err(device, "CreateTexture2D(NV12 staging)", e))?;
        }
        tex.ok_or_else(|| {
            RetraceError::Encoder("CreateTexture2D(NV12 staging) returned null".into())
        })
    }

    fn map_nvenc_err_with_device(
        device: &ID3D11Device,
        api: &NvencApi,
        op: &str,
        status: u32,
        session: Option<*mut c_void>,
    ) -> RetraceError {
        if unsafe { device.GetDeviceRemovedReason() }.is_err() {
            return RetraceError::DeviceLost;
        }
        api.status_err(op, status, session)
    }

    fn map_d3d_err(device: &ID3D11Device, op: &str, err: WinError) -> RetraceError {
        if unsafe { device.GetDeviceRemovedReason() }.is_err() {
            return RetraceError::DeviceLost;
        }
        let code = err.code();
        if code == DXGI_ERROR_DEVICE_REMOVED || code == DXGI_ERROR_DEVICE_RESET {
            return RetraceError::DeviceLost;
        }
        RetraceError::Encoder(format!("{op} failed: {err}"))
    }
}

#[cfg(windows)]
pub use win_impl::NvencNativeEncoder;
#[cfg(windows)]
pub(crate) use win_impl::RawNvencSession;

#[cfg(test)]
mod tests {
    use std::mem::zeroed;

    use super::*;

    #[test]
    fn nvenc_apply_to_config_sets_repeat_headers_and_bt709_across_all_codecs() {
        let params = EncoderInitParams::default();
        for codec in [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1] {
            let cfg = EncoderConfig {
                codec,
                rate_control: RateControl::Cbr,
                bitrate_kbps: 15_000,
                ..EncoderConfig::default()
            };
            let plan = NvencConfigPlan::build(&cfg, &params, 2, true, true);
            let mut raw: NV_ENC_CONFIG = unsafe { zeroed() };
            plan.apply_to_config(codec, &mut raw);

            assert_eq!(raw.version, NV_ENC_CONFIG_VER);
            assert_eq!(raw.gop_length, 120);
            assert_eq!(raw.rc_params.average_bit_rate, 15_000_000);
            assert_eq!(raw.rc_params.rate_control_mode, NV_ENC_PARAMS_RC_CBR);

            unsafe {
                match codec {
                    VideoCodec::H264 => {
                        let c = raw.encode_codec_config.h264_config;
                        assert_ne!(c.bitfields & H264_FLAG_REPEAT_SPSPPS, 0);
                        assert_eq!(c.chroma_format_idc, 1);
                        assert_eq!(
                            c.h264_vui_parameters.colour_primaries,
                            NV_ENC_VUI_COLOR_PRIMARIES_BT709
                        );
                    }
                    VideoCodec::Hevc => {
                        let c = raw.encode_codec_config.hevc_config;
                        assert_ne!(c.bitfields & HEVC_FLAG_REPEAT_SPSPPS, 0);
                        assert_eq!(
                            (c.bitfields & HEVC_CHROMA_FORMAT_IDC_MASK)
                                >> HEVC_CHROMA_FORMAT_IDC_SHIFT,
                            1
                        );
                        assert_eq!(
                            c.hevc_vui_parameters.colour_primaries,
                            NV_ENC_VUI_COLOR_PRIMARIES_BT709
                        );
                    }
                    VideoCodec::Av1 => {
                        let c = raw.encode_codec_config.av1_config;
                        assert_ne!(c.bitfields & AV1_FLAG_REPEAT_SEQ_HDR, 0);
                        assert_eq!(c.bitfields & AV1_FLAG_OUTPUT_ANNEXB, 0);
                        assert_eq!(
                            (c.bitfields & AV1_CHROMA_FORMAT_IDC_MASK)
                                >> AV1_CHROMA_FORMAT_IDC_SHIFT,
                            1
                        );
                        assert_eq!(c.color_primaries, NV_ENC_VUI_COLOR_PRIMARIES_BT709);
                    }
                }
            }
        }
    }

    #[test]
    fn ultra_low_latency_forces_zero_b_frames_and_zero_reorder_delay() {
        let mut cfg = EncoderConfig {
            rate_control: RateControl::Cbr,
            ..EncoderConfig::default()
        };
        cfg.nvenc.tuning = NvencTuning::UltraLowLatency;
        cfg.nvenc.b_frames = 3;
        cfg.nvenc.lookahead = true;
        let plan = NvencConfigPlan::build(&cfg, &EncoderInitParams::default(), 4, true, true);
        assert_eq!(plan.effective_b_frames, 0);
        assert_eq!(plan.frame_interval_p, 1);
        assert_eq!(plan.lookahead_depth, 0);
        assert!(plan.zero_reorder_delay);
        assert_eq!(plan.ring_pool_size(), 4);
        assert_eq!(plan.steady_state_output_delay(), 0);
    }

    #[test]
    fn ring_pool_and_sync_drain_satisfy_bframe_and_lookahead_invariants() {
        // Case 1: B-frames without lookahead -> immediate mini-GOP drain on NV_ENC_SUCCESS.
        let mut cfg = EncoderConfig {
            rate_control: RateControl::Cbr,
            ..EncoderConfig::default()
        };
        cfg.nvenc.b_frames = 2;
        cfg.nvenc.lookahead = false;
        let b_plan = NvencConfigPlan::build(&cfg, &EncoderInitParams::default(), 4, true, true);
        assert_eq!(b_plan.frame_interval_p, 3);
        assert_eq!(b_plan.ring_pool_size(), 12);
        assert_eq!(b_plan.steady_state_output_delay(), 0);
        assert_eq!(nvenc_sync_drain_count(1, 0, true), 0);
        assert_eq!(nvenc_sync_drain_count(2, 0, true), 0);
        assert_eq!(nvenc_sync_drain_count(3, 0, false), 3);

        // Case 2: B-frames + lookahead -> OBS/FFmpeg invariant:
        // lookahead_depth <= output_delay - frame_interval_p - 4.
        cfg.nvenc.lookahead = true;
        let la_plan = NvencConfigPlan::build(&cfg, &EncoderInitParams::default(), 4, true, true);
        let pool = la_plan.ring_pool_size();
        let delay = la_plan.steady_state_output_delay();
        assert_eq!(delay, pool - 1);
        let lkd_bound = delay
            .saturating_sub(la_plan.frame_interval_p as usize)
            .saturating_sub(4);
        assert!(usize::from(la_plan.lookahead_depth) <= lkd_bound);

        // Steady-state draining holds frames until `queued_len >= output_delay`, then emits 1.
        assert_eq!(nvenc_sync_drain_count(delay - 1, delay, false), 0);
        assert_eq!(nvenc_sync_drain_count(delay, delay, false), 1);
        assert_eq!(nvenc_sync_drain_count(delay, delay, true), 1);
    }
}
