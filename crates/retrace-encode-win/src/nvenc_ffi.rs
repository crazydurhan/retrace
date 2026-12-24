//! Clean, self-contained C-ABI bindings for NVIDIA Video Codec SDK (`nvEncodeAPI64.dll`,
//! NVENC API 12.1).
//!
//! No compile-time CUDA or NVENC SDK headers are required. On Windows (`#[cfg(windows)]`),
//! `NvencApi` loads `nvEncodeAPI64.dll` dynamically at runtime via `libloading` and
//! resolves `NvEncodeAPIGetMaxSupportedVersion` and `NvEncodeAPICreateInstance`.
//!
//! All pure version-macro helpers ([`nvencapi_version`], [`nvencapi_struct_version`]),
//! GUID constants, status descriptions, and `#[repr(C)]` layouts compile on all platforms
//! so automated unit/integration tests verify Win64 ABI sizes and field offsets on Linux.

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_void};
use std::fmt;

/// Runtime dynamic library name for NVIDIA's 64-bit NVENC user-mode driver DLL on Windows.
pub const NVENC_DLL_NAME: &str = "nvEncodeAPI64.dll";

/// Target NVENC API major version (`12`, introducing AV1 encode alongside H.264/HEVC).
pub const NVENCAPI_MAJOR_VERSION: u32 = 12;

/// Target NVENC API minor version (`1`, supported by NVIDIA R531+ and Blackwell R570+ drivers).
pub const NVENCAPI_MINOR_VERSION: u32 = 1;

/// Maximum byte capacity recommended by NVIDIA for `nvEncGetSequenceParams` header buffers.
pub const NV_MAX_SEQ_HDR_LEN: usize = 512;

/// Sentinel GOP length instructing NVENC to never insert periodic IDR frames automatically.
pub const NVENC_INFINITE_GOPLENGTH: u32 = 0xFFFF_FFFF;

/// Constructs the NVENC API version value matching C macro
/// `(major | (minor << 24))` from `nvEncodeAPI.h`.
#[inline]
pub const fn nvencapi_version(major: u32, minor: u32) -> u32 {
    major | (minor << 24)
}

/// Constructs a per-structure NVENC ABI version field matching C macro
/// `(nvencapi_version(major, minor) | (struct_ver << 16) | (0x7 << 28))`.
#[inline]
pub const fn nvencapi_struct_version(major: u32, minor: u32, struct_ver: u32) -> u32 {
    nvencapi_version(major, minor) | (struct_ver << 16) | (0x7 << 28)
}

/// Decodes the packed `(major << 4) | minor` version returned by
/// `NvEncodeAPIGetMaxSupportedVersion` into `(major, minor)`.
#[inline]
pub const fn decode_driver_max_version(packed: u32) -> (u32, u32) {
    (packed >> 4, packed & 0xF)
}

/// Packed NVENC API 12.1 version constant (`0x0100_000C`).
pub const NVENCAPI_VERSION: u32 = nvencapi_version(NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION);

const fn struct_ver(ver: u32) -> u32 {
    nvencapi_struct_version(NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION, ver)
}

/// Struct version for [`NV_ENCODE_API_FUNCTION_LIST`].
pub const NV_ENCODE_API_FUNCTION_LIST_VER: u32 = struct_ver(2);
/// Struct version for [`NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS`].
pub const NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER: u32 = struct_ver(1);
/// Struct version for [`NV_ENC_CAPS_PARAM`].
pub const NV_ENC_CAPS_PARAM_VER: u32 = struct_ver(1);
/// Struct version for [`NV_ENC_CREATE_BITSTREAM_BUFFER`].
pub const NV_ENC_CREATE_BITSTREAM_BUFFER_VER: u32 = struct_ver(1);
/// Struct version for [`NV_ENC_RC_PARAMS`].
pub const NV_ENC_RC_PARAMS_VER: u32 = struct_ver(1);
/// Struct version for [`NV_ENC_CONFIG`] (includes high-bit `1 << 31` per SDK 12.1).
pub const NV_ENC_CONFIG_VER: u32 = struct_ver(8) | (1u32 << 31);
/// Struct version for [`NV_ENC_INITIALIZE_PARAMS`] (includes high-bit `1 << 31` per SDK 12.1).
pub const NV_ENC_INITIALIZE_PARAMS_VER: u32 = struct_ver(6) | (1u32 << 31);
/// Struct version for [`NV_ENC_PRESET_CONFIG`] (includes high-bit `1 << 31` per SDK 12.1).
pub const NV_ENC_PRESET_CONFIG_VER: u32 = struct_ver(4) | (1u32 << 31);
/// Struct version for [`NV_ENC_PIC_PARAMS`] (includes high-bit `1 << 31` per SDK 12.1).
pub const NV_ENC_PIC_PARAMS_VER: u32 = struct_ver(6) | (1u32 << 31);
/// Struct version for [`NV_ENC_LOCK_BITSTREAM`] (includes high-bit `1 << 31` per SDK 12.1).
pub const NV_ENC_LOCK_BITSTREAM_VER: u32 = struct_ver(1) | (1u32 << 31);
/// Struct version for [`NV_ENC_MAP_INPUT_RESOURCE`].
pub const NV_ENC_MAP_INPUT_RESOURCE_VER: u32 = struct_ver(4);
/// Struct version for [`NV_ENC_REGISTER_RESOURCE`].
pub const NV_ENC_REGISTER_RESOURCE_VER: u32 = struct_ver(4);
/// Struct version for [`NV_ENC_SEQUENCE_PARAM_PAYLOAD`].
pub const NV_ENC_SEQUENCE_PARAM_PAYLOAD_VER: u32 = struct_ver(1);

/// Win32-layout-compatible 128-bit GUID used across NVENC C-ABI structures.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NvEncGuid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl NvEncGuid {
    /// Creates an [`NvEncGuid`] from canonical Win32 GUID components.
    #[inline]
    pub const fn new(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Self {
        Self {
            data1,
            data2,
            data3,
            data4,
        }
    }
}

// =============================================================================
// Codec GUIDs
// =============================================================================

/// H.264 / AVC encode codec GUID `{6BC82762-4E63-4CA4-AA85-1E50F321F6BF}`.
pub const NV_ENC_CODEC_H264_GUID: NvEncGuid = NvEncGuid::new(
    0x6bc8_2762,
    0x4e63,
    0x4ca4,
    [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf],
);

/// HEVC / H.265 encode codec GUID `{790CDC88-4522-4D7B-9425-BDA9975F7603}`.
pub const NV_ENC_CODEC_HEVC_GUID: NvEncGuid = NvEncGuid::new(
    0x790c_dc88,
    0x4522,
    0x4d7b,
    [0x94, 0x25, 0xbd, 0xa9, 0x97, 0x5f, 0x76, 0x03],
);

/// AV1 encode codec GUID `{0A352289-0AA7-4759-862D-5D15CD16D254}` (Ada / Blackwell+).
pub const NV_ENC_CODEC_AV1_GUID: NvEncGuid = NvEncGuid::new(
    0x0a35_2289,
    0x0aa7,
    0x4759,
    [0x86, 0x2d, 0x5d, 0x15, 0xcd, 0x16, 0xd2, 0x54],
);

// =============================================================================
// Profile GUIDs
// =============================================================================

/// Autoselect codec profile GUID `{BFD6F8E7-233C-4341-8B3E-4818523803F4}`.
pub const NV_ENC_CODEC_PROFILE_AUTOSELECT_GUID: NvEncGuid = NvEncGuid::new(
    0xbfd6_f8e7,
    0x233c,
    0x4341,
    [0x8b, 0x3e, 0x48, 0x18, 0x52, 0x38, 0x03, 0xf4],
);

/// H.264 High profile GUID `{E7CBC309-4F7A-4B89-AF2A-D537C92BE310}`.
pub const NV_ENC_H264_PROFILE_HIGH_GUID: NvEncGuid = NvEncGuid::new(
    0xe7cb_c309,
    0x4f7a,
    0x4b89,
    [0xaf, 0x2a, 0xd5, 0x37, 0xc9, 0x2b, 0xe3, 0x10],
);

/// HEVC Main (8-bit 4:2:0) profile GUID `{B514C39A-B55B-40FA-878F-F1253B4DFDEC}`.
pub const NV_ENC_HEVC_PROFILE_MAIN_GUID: NvEncGuid = NvEncGuid::new(
    0xb514_c39a,
    0xb55b,
    0x40fa,
    [0x87, 0x8f, 0xf1, 0x25, 0x3b, 0x4d, 0xfd, 0xec],
);

/// AV1 Main profile GUID `{5F2A39F5-F14E-4F95-9A9E-B76D568FCF97}`.
pub const NV_ENC_AV1_PROFILE_MAIN_GUID: NvEncGuid = NvEncGuid::new(
    0x5f2a_39f5,
    0xf14e,
    0x4f95,
    [0x9a, 0x9e, 0xb7, 0x6d, 0x56, 0x8f, 0xcf, 0x97],
);

// =============================================================================
// Preset GUIDs (P1 fastest .. P7 highest quality)
// =============================================================================

/// NVENC Preset P1 (fastest).
pub const NV_ENC_PRESET_P1_GUID: NvEncGuid = NvEncGuid::new(
    0xfc0a_8d3e,
    0x45f8,
    0x4cf8,
    [0x80, 0xc7, 0x29, 0x88, 0x71, 0x59, 0x0e, 0xbf],
);
/// NVENC Preset P2.
pub const NV_ENC_PRESET_P2_GUID: NvEncGuid = NvEncGuid::new(
    0xf581_cfb8,
    0x88d6,
    0x4381,
    [0x93, 0xf0, 0xdf, 0x13, 0xf9, 0xc2, 0x7d, 0xab],
);
/// NVENC Preset P3.
pub const NV_ENC_PRESET_P3_GUID: NvEncGuid = NvEncGuid::new(
    0x3685_0110,
    0x3a07,
    0x441f,
    [0x94, 0xd5, 0x36, 0x70, 0x63, 0x1f, 0x91, 0xf6],
);
/// NVENC Preset P4 (balanced).
pub const NV_ENC_PRESET_P4_GUID: NvEncGuid = NvEncGuid::new(
    0x90a7_b826,
    0xdf06,
    0x4862,
    [0xb9, 0xd2, 0xcd, 0x6d, 0x73, 0xa0, 0x86, 0x81],
);
/// NVENC Preset P5 (high quality, Retrace default).
pub const NV_ENC_PRESET_P5_GUID: NvEncGuid = NvEncGuid::new(
    0x21c6_e6b4,
    0x297a,
    0x4cba,
    [0x99, 0x8f, 0xb6, 0xcb, 0xde, 0x72, 0xad, 0xe3],
);
/// NVENC Preset P6.
pub const NV_ENC_PRESET_P6_GUID: NvEncGuid = NvEncGuid::new(
    0x8e75_c279,
    0x6299,
    0x4ab6,
    [0x83, 0x02, 0x0b, 0x21, 0x5a, 0x33, 0x5c, 0xf5],
);
/// NVENC Preset P7 (slowest / highest quality).
pub const NV_ENC_PRESET_P7_GUID: NvEncGuid = NvEncGuid::new(
    0x8484_8c12,
    0x6f71,
    0x4c13,
    [0x93, 0x1b, 0x53, 0xe2, 0x83, 0xf5, 0x79, 0x74],
);

// =============================================================================
// NVENC Status Codes & Enumerations (C `enum` = 32-bit `u32` on Win64/Linux64)
// =============================================================================

/// Status code returned by all NvEncodeAPI entry points.
pub type NVENCSTATUS = u32;

pub const NV_ENC_SUCCESS: NVENCSTATUS = 0;
pub const NV_ENC_ERR_NO_ENCODE_DEVICE: NVENCSTATUS = 1;
pub const NV_ENC_ERR_UNSUPPORTED_DEVICE: NVENCSTATUS = 2;
pub const NV_ENC_ERR_INVALID_ENCODERDEVICE: NVENCSTATUS = 3;
pub const NV_ENC_ERR_INVALID_DEVICE: NVENCSTATUS = 4;
pub const NV_ENC_ERR_DEVICE_NOT_EXIST: NVENCSTATUS = 5;
pub const NV_ENC_ERR_INVALID_PTR: NVENCSTATUS = 6;
pub const NV_ENC_ERR_INVALID_EVENT: NVENCSTATUS = 7;
pub const NV_ENC_ERR_INVALID_PARAM: NVENCSTATUS = 8;
pub const NV_ENC_ERR_INVALID_CALL: NVENCSTATUS = 9;
pub const NV_ENC_ERR_OUT_OF_MEMORY: NVENCSTATUS = 10;
pub const NV_ENC_ERR_ENCODER_NOT_INITIALIZED: NVENCSTATUS = 11;
pub const NV_ENC_ERR_UNSUPPORTED_PARAM: NVENCSTATUS = 12;
pub const NV_ENC_ERR_LOCK_BUSY: NVENCSTATUS = 13;
pub const NV_ENC_ERR_NOT_ENOUGH_BUFFER: NVENCSTATUS = 14;
pub const NV_ENC_ERR_INVALID_VERSION: NVENCSTATUS = 15;
pub const NV_ENC_ERR_MAP_FAILED: NVENCSTATUS = 16;
pub const NV_ENC_ERR_NEED_MORE_INPUT: NVENCSTATUS = 17;
pub const NV_ENC_ERR_ENCODER_BUSY: NVENCSTATUS = 18;
pub const NV_ENC_ERR_EVENT_NOT_REGISTERD: NVENCSTATUS = 19;
pub const NV_ENC_ERR_GENERIC: NVENCSTATUS = 20;
pub const NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY: NVENCSTATUS = 21;
pub const NV_ENC_ERR_UNIMPLEMENTED: NVENCSTATUS = 22;
pub const NV_ENC_ERR_RESOURCE_REGISTER_FAILED: NVENCSTATUS = 23;
pub const NV_ENC_ERR_RESOURCE_NOT_REGISTERED: NVENCSTATUS = 24;
pub const NV_ENC_ERR_RESOURCE_NOT_MAPPED: NVENCSTATUS = 25;
pub const NV_ENC_ERR_NEED_MORE_OUTPUT: NVENCSTATUS = 26;

/// Returns a canonical symbol name for an [`NVENCSTATUS`] code.
pub const fn nvenc_status_name(status: NVENCSTATUS) -> &'static str {
    match status {
        NV_ENC_SUCCESS => "NV_ENC_SUCCESS",
        NV_ENC_ERR_NO_ENCODE_DEVICE => "NV_ENC_ERR_NO_ENCODE_DEVICE",
        NV_ENC_ERR_UNSUPPORTED_DEVICE => "NV_ENC_ERR_UNSUPPORTED_DEVICE",
        NV_ENC_ERR_INVALID_ENCODERDEVICE => "NV_ENC_ERR_INVALID_ENCODERDEVICE",
        NV_ENC_ERR_INVALID_DEVICE => "NV_ENC_ERR_INVALID_DEVICE",
        NV_ENC_ERR_DEVICE_NOT_EXIST => "NV_ENC_ERR_DEVICE_NOT_EXIST",
        NV_ENC_ERR_INVALID_PTR => "NV_ENC_ERR_INVALID_PTR",
        NV_ENC_ERR_INVALID_EVENT => "NV_ENC_ERR_INVALID_EVENT",
        NV_ENC_ERR_INVALID_PARAM => "NV_ENC_ERR_INVALID_PARAM",
        NV_ENC_ERR_INVALID_CALL => "NV_ENC_ERR_INVALID_CALL",
        NV_ENC_ERR_OUT_OF_MEMORY => "NV_ENC_ERR_OUT_OF_MEMORY",
        NV_ENC_ERR_ENCODER_NOT_INITIALIZED => "NV_ENC_ERR_ENCODER_NOT_INITIALIZED",
        NV_ENC_ERR_UNSUPPORTED_PARAM => "NV_ENC_ERR_UNSUPPORTED_PARAM",
        NV_ENC_ERR_LOCK_BUSY => "NV_ENC_ERR_LOCK_BUSY",
        NV_ENC_ERR_NOT_ENOUGH_BUFFER => "NV_ENC_ERR_NOT_ENOUGH_BUFFER",
        NV_ENC_ERR_INVALID_VERSION => "NV_ENC_ERR_INVALID_VERSION",
        NV_ENC_ERR_MAP_FAILED => "NV_ENC_ERR_MAP_FAILED",
        NV_ENC_ERR_NEED_MORE_INPUT => "NV_ENC_ERR_NEED_MORE_INPUT",
        NV_ENC_ERR_ENCODER_BUSY => "NV_ENC_ERR_ENCODER_BUSY",
        NV_ENC_ERR_EVENT_NOT_REGISTERD => "NV_ENC_ERR_EVENT_NOT_REGISTERD",
        NV_ENC_ERR_GENERIC => "NV_ENC_ERR_GENERIC",
        NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY => "NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY",
        NV_ENC_ERR_UNIMPLEMENTED => "NV_ENC_ERR_UNIMPLEMENTED",
        NV_ENC_ERR_RESOURCE_REGISTER_FAILED => "NV_ENC_ERR_RESOURCE_REGISTER_FAILED",
        NV_ENC_ERR_RESOURCE_NOT_REGISTERED => "NV_ENC_ERR_RESOURCE_NOT_REGISTERED",
        NV_ENC_ERR_RESOURCE_NOT_MAPPED => "NV_ENC_ERR_RESOURCE_NOT_MAPPED",
        NV_ENC_ERR_NEED_MORE_OUTPUT => "NV_ENC_ERR_NEED_MORE_OUTPUT",
        _ => "NV_ENC_ERR_UNKNOWN",
    }
}

/// Returns `true` when `status` indicates the underlying Direct3D 11 device was lost or reset.
#[inline]
pub const fn is_nvenc_device_lost(status: NVENCSTATUS) -> bool {
    status == NV_ENC_ERR_DEVICE_NOT_EXIST || status == NV_ENC_ERR_INVALID_DEVICE
}

// Device & resource types
pub const NV_ENC_DEVICE_TYPE_DIRECTX: u32 = 0x0;
pub const NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX: u32 = 0x0;
pub const NV_ENC_INPUT_IMAGE: u32 = 0x0;

// Input buffer formats
pub const NV_ENC_BUFFER_FORMAT_NV12: u32 = 0x0000_0001;

// Frame / picture structures & types
pub const NV_ENC_PARAMS_FRAME_FIELD_MODE_FRAME: u32 = 0x01;
pub const NV_ENC_PIC_STRUCT_FRAME: u32 = 0x01;
pub const NV_ENC_PIC_TYPE_P: u32 = 0x0;
pub const NV_ENC_PIC_TYPE_B: u32 = 0x1;
pub const NV_ENC_PIC_TYPE_I: u32 = 0x2;
pub const NV_ENC_PIC_TYPE_IDR: u32 = 0x3;
pub const NV_ENC_PIC_TYPE_UNKNOWN: u32 = 0xFF;

// Per-picture encode flags
pub const NV_ENC_PIC_FLAG_FORCEINTRA: u32 = 0x1;
pub const NV_ENC_PIC_FLAG_FORCEIDR: u32 = 0x2;
pub const NV_ENC_PIC_FLAG_OUTPUT_SPSPPS: u32 = 0x4;
pub const NV_ENC_PIC_FLAG_EOS: u32 = 0x8;

// Rate control modes
pub const NV_ENC_PARAMS_RC_CONSTQP: u32 = 0x0;
pub const NV_ENC_PARAMS_RC_VBR: u32 = 0x1;
pub const NV_ENC_PARAMS_RC_CBR: u32 = 0x2;

// Multipass modes
pub const NV_ENC_MULTI_PASS_DISABLED: u32 = 0x0;
pub const NV_ENC_MULTI_PASS_QUARTER_RESOLUTION: u32 = 0x1;
pub const NV_ENC_MULTI_PASS_FULL_RESOLUTION: u32 = 0x2;

// Tuning info modes
pub const NV_ENC_TUNING_INFO_HIGH_QUALITY: u32 = 1;
pub const NV_ENC_TUNING_INFO_LOW_LATENCY: u32 = 2;
pub const NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY: u32 = 3;

// Capability query enums (`NV_ENC_CAPS`)
pub const NV_ENC_CAPS_NUM_MAX_BFRAMES: u32 = 0;
pub const NV_ENC_CAPS_WIDTH_MAX: u32 = 16;
pub const NV_ENC_CAPS_HEIGHT_MAX: u32 = 17;
pub const NV_ENC_CAPS_SUPPORT_LOOKAHEAD: u32 = 37;
pub const NV_ENC_CAPS_SUPPORT_TEMPORAL_AQ: u32 = 38;

// VUI / Colorimetry constants (BT.709 studio range)
pub const NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED: u32 = 5;
pub const NV_ENC_VUI_COLOR_PRIMARIES_BT709: u32 = 1;
pub const NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709: u32 = 1;
pub const NV_ENC_VUI_MATRIX_COEFFS_BT709: u32 = 1;

// Bitfield masks for `NV_ENC_RC_PARAMS::bitfields`
pub const RC_FLAG_ENABLE_AQ: u32 = 1 << 3;
pub const RC_FLAG_ENABLE_LOOKAHEAD: u32 = 1 << 5;
pub const RC_FLAG_ENABLE_TEMPORAL_AQ: u32 = 1 << 8;
pub const RC_FLAG_ZERO_REORDER_DELAY: u32 = 1 << 9;
pub const RC_AQ_STRENGTH_SHIFT: u32 = 12;
pub const RC_AQ_STRENGTH_MASK: u32 = 0xF << RC_AQ_STRENGTH_SHIFT;

// Bitfield masks for `NV_ENC_CONFIG_H264::bitfields`
pub const H264_FLAG_REPEAT_SPSPPS: u32 = 1 << 12;

// Bitfield masks for `NV_ENC_CONFIG_HEVC::bitfields`
pub const HEVC_FLAG_REPEAT_SPSPPS: u32 = 1 << 7;
pub const HEVC_CHROMA_FORMAT_IDC_SHIFT: u32 = 9;
pub const HEVC_CHROMA_FORMAT_IDC_MASK: u32 = 0x3 << HEVC_CHROMA_FORMAT_IDC_SHIFT;
pub const HEVC_PIXEL_BIT_DEPTH_MINUS8_SHIFT: u32 = 11;
pub const HEVC_PIXEL_BIT_DEPTH_MINUS8_MASK: u32 = 0x7 << HEVC_PIXEL_BIT_DEPTH_MINUS8_SHIFT;

// Bitfield masks for `NV_ENC_CONFIG_AV1::bitfields`
pub const AV1_FLAG_OUTPUT_ANNEXB: u32 = 1 << 0;
pub const AV1_FLAG_REPEAT_SEQ_HDR: u32 = 1 << 5;
pub const AV1_CHROMA_FORMAT_IDC_SHIFT: u32 = 7;
pub const AV1_CHROMA_FORMAT_IDC_MASK: u32 = 0x3 << AV1_CHROMA_FORMAT_IDC_SHIFT;
pub const AV1_INPUT_BIT_DEPTH_MINUS8_SHIFT: u32 = 12;
pub const AV1_INPUT_BIT_DEPTH_MINUS8_MASK: u32 = 0x7 << AV1_INPUT_BIT_DEPTH_MINUS8_SHIFT;
pub const AV1_OUTPUT_BIT_DEPTH_MINUS8_SHIFT: u32 = 15;
pub const AV1_OUTPUT_BIT_DEPTH_MINUS8_MASK: u32 = 0x7 << AV1_OUTPUT_BIT_DEPTH_MINUS8_SHIFT;

// Opaque handle typedefs
pub type NV_ENC_INPUT_PTR = *mut c_void;
pub type NV_ENC_OUTPUT_PTR = *mut c_void;
pub type NV_ENC_REGISTERED_PTR = *mut c_void;

// =============================================================================
// C-ABI Structures (verified against nvEncodeAPI.h 12.1 Win64 x86_64)
// =============================================================================

/// Capability query input parameter (`sizeof == 256`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CAPS_PARAM {
    pub version: u32,
    pub caps_to_query: u32,
    pub reserved: [u32; 62],
}

/// Bitstream buffer creation descriptor (`sizeof == 776`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CREATE_BITSTREAM_BUFFER {
    pub version: u32,
    pub size: u32,
    pub memory_heap: u32,
    pub reserved: u32,
    pub bitstream_buffer: NV_ENC_OUTPUT_PTR,
    pub bitstream_buffer_ptr: *mut c_void,
    pub reserved1: [u32; 58],
    pub reserved2: [*mut c_void; 64],
}

/// Quantization parameter triplet for P, B, and I frames (`sizeof == 12`).
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct NV_ENC_QP {
    pub qp_inter_p: u32,
    pub qp_inter_b: u32,
    pub qp_intra: u32,
}

/// Rate control configuration (`sizeof == 128`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_RC_PARAMS {
    pub version: u32,
    pub rate_control_mode: u32,
    pub const_qp: NV_ENC_QP,
    pub average_bit_rate: u32,
    pub max_bit_rate: u32,
    pub vbv_buffer_size: u32,
    pub vbv_initial_delay: u32,
    pub bitfields: u32,
    pub min_qp: NV_ENC_QP,
    pub max_qp: NV_ENC_QP,
    pub initial_rc_qp: NV_ENC_QP,
    pub temporal_layer_idx_mask: u32,
    pub temporal_layer_qp: [u8; 8],
    pub target_quality: u8,
    pub target_quality_lsb: u8,
    pub lookahead_depth: u16,
    pub low_delay_key_frame_scale: u8,
    pub y_dc_qp_index_offset: i8,
    pub u_dc_qp_index_offset: i8,
    pub v_dc_qp_index_offset: i8,
    pub qp_map_mode: u32,
    pub multi_pass: u32,
    pub alpha_layer_bitrate_ratio: u32,
    pub cb_qp_index_offset: i8,
    pub cr_qp_index_offset: i8,
    pub reserved2: u16,
    pub reserved: [u32; 4],
}

/// H.264 / HEVC Video Usability Info parameters (`sizeof == 112`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CONFIG_H264_VUI_PARAMETERS {
    pub overscan_info_present_flag: u32,
    pub overscan_info: u32,
    pub video_signal_type_present_flag: u32,
    pub video_format: u32,
    pub video_full_range_flag: u32,
    pub colour_description_present_flag: u32,
    pub colour_primaries: u32,
    pub transfer_characteristics: u32,
    pub colour_matrix: u32,
    pub chroma_sample_location_flag: u32,
    pub chroma_sample_location_top: u32,
    pub chroma_sample_location_bot: u32,
    pub bitstream_restriction_flag: u32,
    pub timing_info_present_flag: u32,
    pub num_unit_in_ticks: u32,
    pub time_scale: u32,
    pub reserved: [u32; 12],
}

/// External motion estimation hint block counts (`sizeof == 16`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NVENC_EXTERNAL_ME_HINT_COUNTS_PER_BLOCKTYPE {
    pub bitfields: u32,
    pub reserved1: [u32; 3],
}

/// H.264 encoder configuration (`sizeof == 1792`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CONFIG_H264 {
    pub bitfields: u32,
    pub level: u32,
    pub idr_period: u32,
    pub separate_colour_plane_flag: u32,
    pub disable_deblocking_filter_idc: u32,
    pub num_temporal_layers: u32,
    pub sps_id: u32,
    pub pps_id: u32,
    pub adaptive_transform_mode: u32,
    pub fmo_mode: u32,
    pub bdirect_mode: u32,
    pub entropy_coding_mode: u32,
    pub stereo_mode: u32,
    pub intra_refresh_period: u32,
    pub intra_refresh_cnt: u32,
    pub max_num_ref_frames: u32,
    pub slice_mode: u32,
    pub slice_mode_data: u32,
    pub h264_vui_parameters: NV_ENC_CONFIG_H264_VUI_PARAMETERS,
    pub ltr_num_frames: u32,
    pub ltr_trust_mode: u32,
    pub chroma_format_idc: u32,
    pub max_temporal_layers: u32,
    pub use_b_frames_as_ref: u32,
    pub num_ref_l0: u32,
    pub num_ref_l1: u32,
    pub reserved1: [u32; 267],
    pub reserved2: [*mut c_void; 64],
}

/// HEVC encoder configuration (`sizeof == 1560`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CONFIG_HEVC {
    pub level: u32,
    pub tier: u32,
    pub min_cu_size: u32,
    pub max_cu_size: u32,
    pub bitfields: u32,
    pub idr_period: u32,
    pub intra_refresh_period: u32,
    pub intra_refresh_cnt: u32,
    pub max_num_ref_frames_in_dpb: u32,
    pub ltr_num_frames: u32,
    pub vps_id: u32,
    pub sps_id: u32,
    pub pps_id: u32,
    pub slice_mode: u32,
    pub slice_mode_data: u32,
    pub max_temporal_layers_minus1: u32,
    pub hevc_vui_parameters: NV_ENC_CONFIG_H264_VUI_PARAMETERS,
    pub ltr_trust_mode: u32,
    pub use_b_frames_as_ref: u32,
    pub num_ref_l0: u32,
    pub num_ref_l1: u32,
    pub reserved1: [u32; 214],
    pub reserved2: [*mut c_void; 64],
}

/// AV1 encoder configuration (`sizeof == 1552`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CONFIG_AV1 {
    pub level: u32,
    pub tier: u32,
    pub min_part_size: u32,
    pub max_part_size: u32,
    pub bitfields: u32,
    pub idr_period: u32,
    pub intra_refresh_period: u32,
    pub intra_refresh_cnt: u32,
    pub max_num_ref_frames_in_dpb: u32,
    pub num_tile_columns: u32,
    pub num_tile_rows: u32,
    pub tile_widths: *mut u32,
    pub tile_heights: *mut u32,
    pub max_temporal_layers_minus1: u32,
    pub color_primaries: u32,
    pub transfer_characteristics: u32,
    pub matrix_coefficients: u32,
    pub color_range: u32,
    pub chroma_sample_position: u32,
    pub use_b_frames_as_ref: u32,
    pub film_grain_params: *mut c_void,
    pub num_fwd_refs: u32,
    pub num_bwd_refs: u32,
    pub reserved1: [u32; 235],
    pub reserved2: [*mut c_void; 62],
}

/// Codec-specific configuration union (`sizeof == 1792`).
#[repr(C)]
#[derive(Clone, Copy)]
pub union NV_ENC_CODEC_CONFIG {
    pub h264_config: NV_ENC_CONFIG_H264,
    pub hevc_config: NV_ENC_CONFIG_HEVC,
    pub av1_config: NV_ENC_CONFIG_AV1,
    pub reserved: [u32; 320],
}

/// Top-level encoder configuration (`sizeof == 3584`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CONFIG {
    pub version: u32,
    pub profile_guid: NvEncGuid,
    pub gop_length: u32,
    pub frame_interval_p: i32,
    pub mono_chrome_encoding: u32,
    pub frame_field_mode: u32,
    pub mv_precision: u32,
    pub rc_params: NV_ENC_RC_PARAMS,
    pub encode_codec_config: NV_ENC_CODEC_CONFIG,
    pub reserved: [u32; 278],
    pub reserved2: [*mut c_void; 64],
}

/// Encoder session initialization parameters (`sizeof == 1808`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_INITIALIZE_PARAMS {
    pub version: u32,
    pub encode_guid: NvEncGuid,
    pub preset_guid: NvEncGuid,
    pub encode_width: u32,
    pub encode_height: u32,
    pub dar_width: u32,
    pub dar_height: u32,
    pub frame_rate_num: u32,
    pub frame_rate_den: u32,
    pub enable_encode_async: u32,
    pub enable_ptd: u32,
    pub bitfields: u32,
    pub priv_data_size: u32,
    pub priv_data: *mut c_void,
    pub encode_config: *mut NV_ENC_CONFIG,
    pub max_encode_width: u32,
    pub max_encode_height: u32,
    pub max_me_hint_counts_per_block: [NVENC_EXTERNAL_ME_HINT_COUNTS_PER_BLOCKTYPE; 2],
    pub tuning_info: u32,
    pub buffer_format: u32,
    pub num_state_buffers: u32,
    pub output_stats_level: u32,
    pub reserved: [u32; 285],
    pub reserved2: [*mut c_void; 64],
}

/// Preset configuration query wrapper (`sizeof == 5128`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_PRESET_CONFIG {
    pub version: u32,
    pub preset_cfg: NV_ENC_CONFIG,
    pub reserved1: [u32; 255],
    pub reserved2: [*mut c_void; 64],
}

/// Clock timestamp set embedded in [`NV_ENC_TIME_CODE`] (`sizeof == 8`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_CLOCK_TIMESTAMP_SET {
    pub bitfields: u32,
    pub time_offset: u32,
}

/// SEI time-code payload (`sizeof == 28`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_TIME_CODE {
    pub display_pic_struct: u32,
    pub clock_timestamp: [NV_ENC_CLOCK_TIMESTAMP_SET; 3],
}

/// MVC picture parameters (`sizeof == 128`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_PIC_PARAMS_MVC {
    pub version: u32,
    pub view_id: u32,
    pub temporal_id: u32,
    pub priority_id: u32,
    pub reserved1: [u32; 12],
    pub reserved2: [*mut c_void; 8],
}

/// H.264 extension picture parameters (`sizeof == 128`).
#[repr(C)]
#[derive(Clone, Copy)]
pub union NV_ENC_PIC_PARAMS_H264_EXT {
    pub mvc_pic_params: NV_ENC_PIC_PARAMS_MVC,
    pub reserved1: [u32; 32],
}

/// H.264 per-picture parameters (`sizeof == 1536`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_PIC_PARAMS_H264 {
    pub display_poc_syntax: u32,
    pub reserved3: u32,
    pub ref_pic_flag: u32,
    pub colour_plane_id: u32,
    pub force_intra_refresh_with_frame_cnt: u32,
    pub bitfields: u32,
    pub slice_type_data: *mut u8,
    pub slice_type_array_cnt: u32,
    pub sei_payload_array_cnt: u32,
    pub sei_payload_array: *mut c_void,
    pub slice_mode: u32,
    pub slice_mode_data: u32,
    pub ltr_mark_frame_idx: u32,
    pub ltr_use_frame_bitmap: u32,
    pub ltr_usage_mode: u32,
    pub force_intra_slice_count: u32,
    pub force_intra_slice_idx: *mut u32,
    pub h264_ext_pic_params: NV_ENC_PIC_PARAMS_H264_EXT,
    pub time_code: NV_ENC_TIME_CODE,
    pub reserved: [u32; 203],
    pub reserved2: [*mut c_void; 61],
}

/// HEVC per-picture parameters (`sizeof == 1536`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_PIC_PARAMS_HEVC {
    pub display_poc_syntax: u32,
    pub ref_pic_flag: u32,
    pub temporal_id: u32,
    pub force_intra_refresh_with_frame_cnt: u32,
    pub bitfields: u32,
    pub slice_type_data: *mut u8,
    pub slice_type_array_cnt: u32,
    pub slice_mode: u32,
    pub slice_mode_data: u32,
    pub ltr_mark_frame_idx: u32,
    pub ltr_use_frame_bitmap: u32,
    pub ltr_usage_mode: u32,
    pub sei_payload_array_cnt: u32,
    pub reserved: u32,
    pub sei_payload_array: *mut c_void,
    pub time_code: NV_ENC_TIME_CODE,
    pub reserved2: [u32; 237],
    pub reserved3: [*mut c_void; 61],
}

/// AV1 per-picture parameters (`sizeof == 1552`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_PIC_PARAMS_AV1 {
    pub display_poc_syntax: u32,
    pub ref_pic_flag: u32,
    pub temporal_id: u32,
    pub force_intra_refresh_with_frame_cnt: u32,
    pub bitfields: u32,
    pub num_tile_columns: u32,
    pub num_tile_rows: u32,
    pub tile_widths: *mut u32,
    pub tile_heights: *mut u32,
    pub obu_payload_array_cnt: u32,
    pub reserved: u32,
    pub obu_payload_array: *mut c_void,
    pub film_grain_params: *mut c_void,
    pub reserved2: [u32; 247],
    pub reserved3: [*mut c_void; 61],
}

/// Codec-specific per-picture union (`sizeof == 1552`).
#[repr(C)]
#[derive(Clone, Copy)]
pub union NV_ENC_CODEC_PIC_PARAMS {
    pub h264_pic_params: NV_ENC_PIC_PARAMS_H264,
    pub hevc_pic_params: NV_ENC_PIC_PARAMS_HEVC,
    pub av1_pic_params: NV_ENC_PIC_PARAMS_AV1,
    pub reserved: [u32; 256],
}

/// Per-frame encode submission parameters (`sizeof == 3360`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_PIC_PARAMS {
    pub version: u32,
    pub input_width: u32,
    pub input_height: u32,
    pub input_pitch: u32,
    pub encode_pic_flags: u32,
    pub frame_idx: u32,
    pub input_time_stamp: u64,
    pub input_duration: u64,
    pub input_buffer: NV_ENC_INPUT_PTR,
    pub output_bitstream: NV_ENC_OUTPUT_PTR,
    pub completion_event: *mut c_void,
    pub buffer_fmt: u32,
    pub picture_struct: u32,
    pub picture_type: u32,
    pub codec_pic_params: NV_ENC_CODEC_PIC_PARAMS,
    pub me_hint_counts_per_block: [NVENC_EXTERNAL_ME_HINT_COUNTS_PER_BLOCKTYPE; 2],
    pub me_external_hints: *mut c_void,
    pub reserved1: [u32; 6],
    pub reserved2: [*mut c_void; 2],
    pub qp_delta_map: *mut i8,
    pub qp_delta_map_size: u32,
    pub reserved_bit_fields: u32,
    pub me_hint_ref_pic_dist: [u16; 2],
    pub alpha_buffer: NV_ENC_INPUT_PTR,
    pub me_external_sb_hints: *mut c_void,
    pub me_sb_hints_count: u32,
    pub state_buffer_idx: u32,
    pub output_recon_buffer: NV_ENC_OUTPUT_PTR,
    pub reserved3: [u32; 284],
    pub reserved4: [*mut c_void; 57],
}

/// Bitstream lock parameters (`sizeof == 1552`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_LOCK_BITSTREAM {
    pub version: u32,
    pub bitfields: u32,
    pub output_bitstream: NV_ENC_OUTPUT_PTR,
    pub slice_offsets: *mut u32,
    pub frame_idx: u32,
    pub hw_encode_status: u32,
    pub num_slices: u32,
    pub bitstream_size_in_bytes: u32,
    pub output_time_stamp: u64,
    pub output_duration: u64,
    pub bitstream_buffer_ptr: *mut c_void,
    pub picture_type: u32,
    pub picture_struct: u32,
    pub frame_avg_qp: u32,
    pub frame_satd: u32,
    pub ltr_frame_idx: u32,
    pub ltr_frame_bitmap: u32,
    pub temporal_id: u32,
    pub intra_mb_count: u32,
    pub inter_mb_count: u32,
    pub average_mvx: i32,
    pub average_mvy: i32,
    pub alpha_layer_size_in_bytes: u32,
    pub output_stats_ptr_size: u32,
    pub output_stats_ptr: *mut c_void,
    pub frame_idx_display: u32,
    pub reserved1: [u32; 220],
    pub reserved2: [*mut c_void; 63],
    pub reserved_internal: [u32; 8],
}

/// Input resource map parameters (`sizeof == 1544`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_MAP_INPUT_RESOURCE {
    pub version: u32,
    pub sub_resource_index: u32,
    pub input_resource: *mut c_void,
    pub registered_resource: NV_ENC_REGISTERED_PTR,
    pub mapped_resource: NV_ENC_INPUT_PTR,
    pub mapped_buffer_fmt: u32,
    pub reserved1: [u32; 251],
    pub reserved2: [*mut c_void; 63],
}

/// DirectX / external resource registration parameters (`sizeof == 1536`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_REGISTER_RESOURCE {
    pub version: u32,
    pub resource_type: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub sub_resource_index: u32,
    pub resource_to_register: *mut c_void,
    pub registered_resource: NV_ENC_REGISTERED_PTR,
    pub buffer_format: u32,
    pub buffer_usage: u32,
    pub p_input_fence_point: *mut c_void,
    pub chroma_offset: [u32; 2],
    pub reserved1: [u32; 245],
    pub reserved2: [*mut c_void; 61],
}

/// Sequence / picture parameter header query payload (`sizeof == 1544`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_SEQUENCE_PARAM_PAYLOAD {
    pub version: u32,
    pub in_buffer_size: u32,
    pub sps_id: u32,
    pub pps_id: u32,
    pub spspps_buffer: *mut c_void,
    pub out_spspps_payload_size: *mut u32,
    pub reserved: [u32; 250],
    pub reserved2: [*mut c_void; 64],
}

/// Extended encode session creation parameters (`sizeof == 1552`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS {
    pub version: u32,
    pub device_type: u32,
    pub device: *mut c_void,
    pub reserved: *mut c_void,
    pub api_version: u32,
    pub reserved1: [u32; 253],
    pub reserved2: [*mut c_void; 64],
}

// =============================================================================
// Function Pointer Table (`NV_ENCODE_API_FUNCTION_LIST`, `sizeof == 2552`)
// =============================================================================

pub type PNVENCOPENENCODESESSION = unsafe extern "system" fn(
    device: *mut c_void,
    device_type: u32,
    encoder: *mut *mut c_void,
) -> NVENCSTATUS;
pub type PNVENCGETENCODEGUIDCOUNT =
    unsafe extern "system" fn(encoder: *mut c_void, count: *mut u32) -> NVENCSTATUS;
pub type PNVENCGETENCODEGUIDS = unsafe extern "system" fn(
    encoder: *mut c_void,
    guids: *mut NvEncGuid,
    array_size: u32,
    count: *mut u32,
) -> NVENCSTATUS;
pub type PNVENCGETENCODECAPS = unsafe extern "system" fn(
    encoder: *mut c_void,
    encode_guid: NvEncGuid,
    caps_param: *mut NV_ENC_CAPS_PARAM,
    caps_val: *mut c_int,
) -> NVENCSTATUS;
pub type PNVENCGETENCODEPRESETCONFIGEX = unsafe extern "system" fn(
    encoder: *mut c_void,
    encode_guid: NvEncGuid,
    preset_guid: NvEncGuid,
    tuning_info: u32,
    preset_config: *mut NV_ENC_PRESET_CONFIG,
) -> NVENCSTATUS;
pub type PNVENCINITIALIZEENCODER = unsafe extern "system" fn(
    encoder: *mut c_void,
    init_params: *mut NV_ENC_INITIALIZE_PARAMS,
) -> NVENCSTATUS;
pub type PNVENCCREATEBITSTREAMBUFFER = unsafe extern "system" fn(
    encoder: *mut c_void,
    create_params: *mut NV_ENC_CREATE_BITSTREAM_BUFFER,
) -> NVENCSTATUS;
pub type PNVENCDESTROYBITSTREAMBUFFER = unsafe extern "system" fn(
    encoder: *mut c_void,
    bitstream_buffer: NV_ENC_OUTPUT_PTR,
) -> NVENCSTATUS;
pub type PNVENCENCODEPICTURE = unsafe extern "system" fn(
    encoder: *mut c_void,
    pic_params: *mut NV_ENC_PIC_PARAMS,
) -> NVENCSTATUS;
pub type PNVENCLOCKBITSTREAM = unsafe extern "system" fn(
    encoder: *mut c_void,
    lock_params: *mut NV_ENC_LOCK_BITSTREAM,
) -> NVENCSTATUS;
pub type PNVENCUNLOCKBITSTREAM = unsafe extern "system" fn(
    encoder: *mut c_void,
    bitstream_buffer: NV_ENC_OUTPUT_PTR,
) -> NVENCSTATUS;
pub type PNVENCGETSEQUENCEPARAMS = unsafe extern "system" fn(
    encoder: *mut c_void,
    payload: *mut NV_ENC_SEQUENCE_PARAM_PAYLOAD,
) -> NVENCSTATUS;
pub type PNVENCMAPINPUTRESOURCE = unsafe extern "system" fn(
    encoder: *mut c_void,
    map_params: *mut NV_ENC_MAP_INPUT_RESOURCE,
) -> NVENCSTATUS;
pub type PNVENCUNMAPINPUTRESOURCE =
    unsafe extern "system" fn(encoder: *mut c_void, mapped_buffer: NV_ENC_INPUT_PTR) -> NVENCSTATUS;
pub type PNVENCDESTROYENCODER = unsafe extern "system" fn(encoder: *mut c_void) -> NVENCSTATUS;
pub type PNVENCOPENENCODESESSIONEX = unsafe extern "system" fn(
    params: *mut NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS,
    encoder: *mut *mut c_void,
) -> NVENCSTATUS;
pub type PNVENCREGISTERRESOURCE = unsafe extern "system" fn(
    encoder: *mut c_void,
    register_params: *mut NV_ENC_REGISTER_RESOURCE,
) -> NVENCSTATUS;
pub type PNVENCUNREGISTERRESOURCE = unsafe extern "system" fn(
    encoder: *mut c_void,
    registered: NV_ENC_REGISTERED_PTR,
) -> NVENCSTATUS;
pub type PNVENCGETLASTERROR = unsafe extern "system" fn(encoder: *mut c_void) -> *const c_char;

/// Function dispatch table populated by `NvEncodeAPICreateInstance` (`sizeof == 2552`).
///
/// Unused slots are typed as `*mut c_void` while preserving exact Win64 ABI slot offsets.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NV_ENCODE_API_FUNCTION_LIST {
    pub version: u32,
    pub reserved: u32,
    pub nv_enc_open_encode_session: Option<PNVENCOPENENCODESESSION>,
    pub nv_enc_get_encode_guid_count: Option<PNVENCGETENCODEGUIDCOUNT>,
    pub nv_enc_get_encode_profile_guid_count: *mut c_void,
    pub nv_enc_get_encode_profile_guids: *mut c_void,
    pub nv_enc_get_encode_guids: Option<PNVENCGETENCODEGUIDS>,
    pub nv_enc_get_input_format_count: *mut c_void,
    pub nv_enc_get_input_formats: *mut c_void,
    pub nv_enc_get_encode_caps: Option<PNVENCGETENCODECAPS>,
    pub nv_enc_get_encode_preset_count: *mut c_void,
    pub nv_enc_get_encode_preset_guids: *mut c_void,
    pub nv_enc_get_encode_preset_config: *mut c_void,
    pub nv_enc_initialize_encoder: Option<PNVENCINITIALIZEENCODER>,
    pub nv_enc_create_input_buffer: *mut c_void,
    pub nv_enc_destroy_input_buffer: *mut c_void,
    pub nv_enc_create_bitstream_buffer: Option<PNVENCCREATEBITSTREAMBUFFER>,
    pub nv_enc_destroy_bitstream_buffer: Option<PNVENCDESTROYBITSTREAMBUFFER>,
    pub nv_enc_encode_picture: Option<PNVENCENCODEPICTURE>,
    pub nv_enc_lock_bitstream: Option<PNVENCLOCKBITSTREAM>,
    pub nv_enc_unlock_bitstream: Option<PNVENCUNLOCKBITSTREAM>,
    pub nv_enc_lock_input_buffer: *mut c_void,
    pub nv_enc_unlock_input_buffer: *mut c_void,
    pub nv_enc_get_encode_stats: *mut c_void,
    pub nv_enc_get_sequence_params: Option<PNVENCGETSEQUENCEPARAMS>,
    pub nv_enc_register_async_event: *mut c_void,
    pub nv_enc_unregister_async_event: *mut c_void,
    pub nv_enc_map_input_resource: Option<PNVENCMAPINPUTRESOURCE>,
    pub nv_enc_unmap_input_resource: Option<PNVENCUNMAPINPUTRESOURCE>,
    pub nv_enc_destroy_encoder: Option<PNVENCDESTROYENCODER>,
    pub nv_enc_invalidate_ref_frames: *mut c_void,
    pub nv_enc_open_encode_session_ex: Option<PNVENCOPENENCODESESSIONEX>,
    pub nv_enc_register_resource: Option<PNVENCREGISTERRESOURCE>,
    pub nv_enc_unregister_resource: Option<PNVENCUNREGISTERRESOURCE>,
    pub nv_enc_reconfigure_encoder: *mut c_void,
    pub reserved1: *mut c_void,
    pub nv_enc_create_mv_buffer: *mut c_void,
    pub nv_enc_destroy_mv_buffer: *mut c_void,
    pub nv_enc_run_motion_estimation_only: *mut c_void,
    pub nv_enc_get_last_error_string: Option<PNVENCGETLASTERROR>,
    pub nv_enc_set_io_cuda_streams: *mut c_void,
    pub nv_enc_get_encode_preset_config_ex: Option<PNVENCGETENCODEPRESETCONFIGEX>,
    pub nv_enc_get_sequence_param_ex: *mut c_void,
    pub nv_enc_restore_encoder_state: *mut c_void,
    pub nv_enc_lookahead_picture: *mut c_void,
    pub reserved2: [*mut c_void; 275],
}

impl fmt::Debug for NV_ENCODE_API_FUNCTION_LIST {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NV_ENCODE_API_FUNCTION_LIST")
            .field("version", &format_args!("0x{:08x}", self.version))
            .finish_non_exhaustive()
    }
}

#[cfg(windows)]
mod win_loader {
    use std::ffi::{CStr, c_void};
    use std::mem::zeroed;

    use libloading::Library;
    use retrace_core::RetraceError;

    use super::{
        NV_ENC_SUCCESS, NV_ENCODE_API_FUNCTION_LIST, NV_ENCODE_API_FUNCTION_LIST_VER,
        NVENC_DLL_NAME, NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION, NVENCSTATUS,
        decode_driver_max_version, is_nvenc_device_lost, nvenc_status_name,
    };

    type FnGetMaxSupportedVersion = unsafe extern "system" fn(version: *mut u32) -> NVENCSTATUS;
    type FnCreateInstance =
        unsafe extern "system" fn(function_list: *mut NV_ENCODE_API_FUNCTION_LIST) -> NVENCSTATUS;

    /// Dynamically loaded handle to `nvEncodeAPI64.dll` and its populated
    /// [`NV_ENCODE_API_FUNCTION_LIST`].
    ///
    /// Keeps the underlying [`Library`] alive for the entire lifetime of any NVENC session
    /// created from this API table.
    pub struct NvencApi {
        _library: Library,
        pub fns: NV_ENCODE_API_FUNCTION_LIST,
        pub driver_max_major: u32,
        pub driver_max_minor: u32,
    }

    // SAFETY: `Library` and immutable function pointers inside `NV_ENCODE_API_FUNCTION_LIST`
    // are safe to move between threads; individual NVENC sessions serialize access via `&mut self`.
    unsafe impl Send for NvencApi {}

    impl NvencApi {
        /// Dynamically loads `nvEncodeAPI64.dll`, verifies the installed NVIDIA driver
        /// supports NVENC API 12.1+, and populates the function table via
        /// `NvEncodeAPICreateInstance`.
        pub fn load() -> Result<Self, RetraceError> {
            // SAFETY: Loading NVIDIA's user-mode system DLL `nvEncodeAPI64.dll` by name.
            let library = unsafe { Library::new(NVENC_DLL_NAME) }.map_err(|e| {
                RetraceError::Encoder(format!(
                    "failed to load {NVENC_DLL_NAME} (NVIDIA driver with NVENC not installed): {e}"
                ))
            })?;

            // Check maximum driver-supported API version before populating 12.1 function list.
            let (driver_max_major, driver_max_minor) = unsafe {
                let get_max: libloading::Symbol<'_, FnGetMaxSupportedVersion> = library
                    .get(b"NvEncodeAPIGetMaxSupportedVersion\0")
                    .map_err(|e| {
                        RetraceError::Encoder(format!(
                            "symbol NvEncodeAPIGetMaxSupportedVersion missing in {NVENC_DLL_NAME}: {e}"
                        ))
                    })?;
                let mut packed = 0u32;
                let st = get_max(&mut packed);
                if st != NV_ENC_SUCCESS {
                    return Err(map_nvenc_status(
                        "NvEncodeAPIGetMaxSupportedVersion",
                        st,
                        None,
                        None,
                    ));
                }
                decode_driver_max_version(packed)
            };

            if (driver_max_major, driver_max_minor)
                < (NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION)
            {
                return Err(RetraceError::Encoder(format!(
                    "NVIDIA driver NVENC API {driver_max_major}.{driver_max_minor} is older than required {NVENCAPI_MAJOR_VERSION}.{NVENCAPI_MINOR_VERSION}"
                )));
            }

            let mut fns: NV_ENCODE_API_FUNCTION_LIST = unsafe { zeroed() };
            fns.version = NV_ENCODE_API_FUNCTION_LIST_VER;

            unsafe {
                let create_instance: libloading::Symbol<'_, FnCreateInstance> =
                    library.get(b"NvEncodeAPICreateInstance\0").map_err(|e| {
                        RetraceError::Encoder(format!(
                            "symbol NvEncodeAPICreateInstance missing in {NVENC_DLL_NAME}: {e}"
                        ))
                    })?;
                let st = create_instance(&mut fns);
                if st != NV_ENC_SUCCESS {
                    return Err(map_nvenc_status(
                        "NvEncodeAPICreateInstance",
                        st,
                        None,
                        None,
                    ));
                }
            }

            // Verify critical function pointers were populated by the driver.
            if fns.nv_enc_open_encode_session_ex.is_none()
                || fns.nv_enc_destroy_encoder.is_none()
                || fns.nv_enc_initialize_encoder.is_none()
                || fns.nv_enc_encode_picture.is_none()
                || fns.nv_enc_lock_bitstream.is_none()
                || fns.nv_enc_unlock_bitstream.is_none()
            {
                return Err(RetraceError::Encoder(
                    "NvEncodeAPICreateInstance returned incomplete function table".into(),
                ));
            }

            Ok(Self {
                _library: library,
                fns,
                driver_max_major,
                driver_max_minor,
            })
        }

        /// Formats a failed NVENC call into [`RetraceError`], enriching with
        /// `nvEncGetLastErrorString` when an encoder session handle is available.
        pub fn status_err(
            &self,
            op: &str,
            status: NVENCSTATUS,
            encoder: Option<*mut c_void>,
        ) -> RetraceError {
            let detail = encoder.and_then(|enc| {
                let get_err = self.fns.nv_enc_get_last_error_string?;
                let ptr = unsafe { get_err(enc) };
                if ptr.is_null() {
                    return None;
                }
                let text = unsafe { CStr::from_ptr(ptr) }
                    .to_string_lossy()
                    .trim()
                    .to_string();
                if text.is_empty() { None } else { Some(text) }
            });
            map_nvenc_status(op, status, detail.as_deref(), None)
        }
    }

    /// Maps a non-success [`NVENCSTATUS`] into [`RetraceError::DeviceLost`] or
    /// [`RetraceError::Encoder`].
    pub fn map_nvenc_status(
        op: &str,
        status: NVENCSTATUS,
        driver_detail: Option<&str>,
        extra: Option<&str>,
    ) -> RetraceError {
        if is_nvenc_device_lost(status) {
            return RetraceError::DeviceLost;
        }
        let name = nvenc_status_name(status);
        let mut msg = format!("{op} failed with {name} ({status})");
        if let Some(detail) = driver_detail {
            msg.push_str(": ");
            msg.push_str(detail);
        }
        if let Some(ctx) = extra {
            msg.push_str(" [");
            msg.push_str(ctx);
            msg.push(']');
        }
        RetraceError::Encoder(msg)
    }
}

#[cfg(windows)]
pub use win_loader::{NvencApi, map_nvenc_status};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_max_version_decoding_and_status_helpers_work() {
        assert_eq!(decode_driver_max_version(0xC1), (12, 1));
        assert_eq!(decode_driver_max_version(0xD0), (13, 0));
        assert!(is_nvenc_device_lost(NV_ENC_ERR_DEVICE_NOT_EXIST));
        assert!(is_nvenc_device_lost(NV_ENC_ERR_INVALID_DEVICE));
        assert!(!is_nvenc_device_lost(NV_ENC_ERR_OUT_OF_MEMORY));
        assert_eq!(
            nvenc_status_name(NV_ENC_ERR_OUT_OF_MEMORY),
            "NV_ENC_ERR_OUT_OF_MEMORY"
        );
    }
}
