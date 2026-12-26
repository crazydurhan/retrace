//! Universal Windows Media Foundation Hardware MFT (HMFT) video encoder.
//!
//! Provides zero-copy Direct3D 11 (`ID3D11Texture2D` NV12 -> `IMFDXGIDeviceManager` ->
//! hardware `IMFTransform`) encoding across **NVIDIA, AMD, and Intel** GPUs for H.264,
//! HEVC, and AV1. Serves both as the universal V1 baseline for AMD/Intel GPUs and as the
//! automatic fallback tier when native NVENC fails.
//!
//! Pure timestamp, GOP, rate-control, DTS-reordering, and parameter-set extraction helpers
//! compile on all platforms for native Linux unit testing; `MfHmftEncoder` is gated
//! behind `#[cfg(windows)]`.

use std::collections::VecDeque;

use retrace_core::{ClockUs, VideoCodec};

/// Converts a microsecond [`ClockUs`] timestamp into Windows Media Foundation 100-nanosecond
/// (`HNS`) units.
#[inline]
pub const fn clock_us_to_hns(ts: ClockUs) -> i64 {
    ts.0.saturating_mul(10)
}

/// Converts a Windows Media Foundation 100-nanosecond (`HNS`) timestamp into [`ClockUs`].
#[inline]
pub const fn hns_to_clock_us(hns: i64) -> ClockUs {
    ClockUs(hns / 10)
}

/// Converts a microsecond frame duration into 100-nanosecond (`HNS`) units.
#[inline]
pub const fn duration_us_to_hns(duration_us: u32) -> i64 {
    (duration_us as i64).saturating_mul(10)
}

/// Converts an `HNS` sample duration back into microseconds, falling back to `fallback_us`
/// if the MFT reported a zero or negative duration.
#[inline]
pub const fn hns_to_duration_us(hns: i64, fallback_us: u32) -> u32 {
    if hns <= 0 {
        return fallback_us;
    }
    let us = hns / 10;
    if us <= 0 {
        fallback_us
    } else if us > u32::MAX as i64 {
        u32::MAX
    } else {
        us as u32
    }
}

/// Computes the number of frames in one GOP from frame rate `(fps_num / fps_den)` and
/// `keyframe_interval_secs`, clamped to `>= 1`.
#[inline]
pub const fn compute_gop_frames(fps_num: u32, fps_den: u32, keyframe_interval_secs: u32) -> u32 {
    let fps = if fps_den == 0 {
        60u64
    } else {
        let rounded = (fps_num as u64 + (fps_den as u64 / 2)) / fps_den as u64;
        if rounded == 0 { 1 } else { rounded }
    };
    let secs = if keyframe_interval_secs == 0 {
        1u64
    } else {
        keyframe_interval_secs as u64
    };
    let gop = fps.saturating_mul(secs);
    if gop == 0 {
        1
    } else if gop > u32::MAX as u64 {
        u32::MAX
    } else {
        gop as u32
    }
}

/// Maps Retrace's CQP value (`1..=51`, where lower is higher quality) onto Media Foundation's
/// `CODECAPI_AVEncCommonQuality` scale (`0..=100`, where higher is higher quality).
#[inline]
pub const fn cqp_to_hmft_quality(cqp: u8) -> u32 {
    let clamped = if cqp < 1 {
        1u32
    } else if cqp > 51 {
        51u32
    } else {
        cqp as u32
    };
    100 - ((clamped - 1) * 100) / 50
}

/// Packs a uniform quantization parameter (`1..=51`) into the 64-bit layout expected by
/// `CODECAPI_AVEncVideoEncodeQP` (bits `0..16` = I-frame QP, `16..32` = P-frame QP,
/// `32..48` = B-frame QP).
#[inline]
pub const fn pack_hmft_video_encode_qp(cqp: u8) -> u64 {
    let clamped = if cqp < 1 {
        1u64
    } else if cqp > 51 {
        51u64
    } else {
        cqp as u64
    };
    (clamped << 32) | (clamped << 16) | clamped
}

/// Returns the expected tightly packed byte count for a `width x height` 8-bit NV12 image.
#[inline]
pub const fn expected_nv12_bytes(width: u32, height: u32) -> usize {
    let y_bytes = (width as usize).saturating_mul(height as usize);
    y_bytes.saturating_add(y_bytes / 2)
}

/// Computes the HMFT-owned D3D11 NV12 input texture ring count (`>= b_frames + 4`),
/// isolating the asynchronous hardware MFT pipeline from capture's smaller texture pool.
#[inline]
pub const fn hmft_input_pool_size(effective_b_frames: u8) -> usize {
    (effective_b_frames as usize) + 6
}

/// Packs a `(high, low)` pair of `u32` values into a `u64` attribute matching Media
/// Foundation's `MFSetAttributeSize` / `MFSetAttributeRatio` convention.
#[inline]
pub const fn pack_u32_pair(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | (low as u64)
}

/// Tracks submitted display timestamps and synthesizes strictly monotonic decoding
/// timestamps (`dts_us <= pts_us`) across non-reordered streams, B-frame reordering,
/// B-pyramid (`b_frames >= 3`), and variable-frame-rate (VFR) hitches.
///
/// Uses the standard FFmpeg/OBS index-shifted PTS queue (`dts_k = input_pts[k - R]`),
/// pre-seeded backward on the first submitted frame by `R` steps of
/// `nominal_frame_duration_us`, so arbitrary VFR hitches never violate `dts <= pts`.
///
/// Used by both `MfHmftEncoder` (when vendor MFTs omit `MFSampleExtension_DecodeTimestamp`)
/// and `NvencNativeEncoder` (since `NV_ENC_LOCK_BITSTREAM` reports only PTS).
#[derive(Debug, Clone)]
pub struct MonotonicDtsTracker {
    reorder_frames: u8,
    nominal_frame_duration_us: u32,
    dts_queue: VecDeque<ClockUs>,
    seeded: bool,
    last_dts: Option<ClockUs>,
}

impl MonotonicDtsTracker {
    /// Creates a new tracker for a stream with `reorder_frames` B-frame reorder depth and
    /// `nominal_frame_duration_us` nominal frame spacing.
    pub fn new(reorder_frames: u8, nominal_frame_duration_us: u32) -> Self {
        Self {
            reorder_frames,
            nominal_frame_duration_us: nominal_frame_duration_us.max(1),
            dts_queue: VecDeque::new(),
            seeded: false,
            last_dts: None,
        }
    }

    /// Records the presentation timestamp of one newly submitted input frame.
    ///
    /// On the first frame when `reorder_frames > 0`, pre-seeds `reorder_frames` synthetic
    /// pre-roll timestamps stepping backward from `pts_us` by `nominal_frame_duration_us`.
    pub fn record_input_pts(&mut self, pts_us: ClockUs) {
        if !self.seeded && self.reorder_frames > 0 {
            let step = i64::from(self.nominal_frame_duration_us);
            for k in (1..=i64::from(self.reorder_frames)).rev() {
                self.dts_queue
                    .push_back(ClockUs(pts_us.0.saturating_sub(k.saturating_mul(step))));
            }
        }
        self.seeded = true;
        self.dts_queue.push_back(pts_us);
    }

    /// Produces the next strictly monotonic decoding timestamp for an output packet with
    /// presentation timestamp `output_pts_us` and optional driver-provided `vendor_dts_hint`.
    pub fn next_dts(
        &mut self,
        output_pts_us: ClockUs,
        vendor_dts_hint: Option<ClockUs>,
    ) -> ClockUs {
        // Always consume one queued entry per output packet so the FIFO stays aligned with
        // decode order `k` even when vendor DTS hints are accepted.
        let queued_dts = self.dts_queue.pop_front();

        // Accept a driver-supplied DTS hint only when it satisfies both monotonicity and
        // `dts <= pts`.
        if let Some(hint) = vendor_dts_hint
            && hint <= output_pts_us
            && self.last_dts.is_none_or(|prev| hint > prev)
        {
            self.last_dts = Some(hint);
            return hint;
        }

        let mut candidate = if self.reorder_frames == 0 {
            output_pts_us
        } else {
            let base = queued_dts.unwrap_or_else(|| match self.last_dts {
                Some(prev) => ClockUs(
                    prev.0
                        .saturating_add(i64::from(self.nominal_frame_duration_us)),
                ),
                None => output_pts_us,
            });
            if base > output_pts_us {
                output_pts_us
            } else {
                base
            }
        };

        if let Some(prev) = self.last_dts
            && candidate <= prev
        {
            candidate = ClockUs(prev.0.saturating_add(1));
        }

        self.last_dts = Some(candidate);
        candidate
    }

    /// Resets queued timestamps (for example after stream flush).
    pub fn reset(&mut self) {
        self.dts_queue.clear();
        self.seeded = false;
        self.last_dts = None;
    }
}

/// Extracts out-of-band codec parameter sets from an encoded keyframe payload when the
/// underlying driver does not expose header bytes prior to the first encoded frame.
///
/// - **H.264:** extracts Annex-B SPS (`nal_type == 7`) and PPS (`nal_type == 8`) NAL units.
/// - **HEVC:** extracts Annex-B VPS (`32`), SPS (`33`), and PPS (`34`) NAL units.
/// - **AV1:** extracts the first `OBU_SEQUENCE_HEADER` (`obu_type == 1`) OBU.
pub fn extract_codec_extradata_from_packet(codec: VideoCodec, packet: &[u8]) -> Option<Vec<u8>> {
    match codec {
        VideoCodec::H264 => extract_annex_b_param_sets(packet, |first_byte| {
            let nal_type = first_byte & 0x1F;
            nal_type == 7 || nal_type == 8
        }),
        VideoCodec::Hevc => extract_annex_b_param_sets(packet, |first_byte| {
            let nal_type = (first_byte >> 1) & 0x3F;
            nal_type == 32 || nal_type == 33 || nal_type == 34
        }),
        VideoCodec::Av1 => extract_av1_sequence_header_obu(packet),
    }
}

fn extract_annex_b_param_sets(packet: &[u8], keep_nal: impl Fn(u8) -> bool) -> Option<Vec<u8>> {
    let mut starts = Vec::new();
    let mut i = 0usize;
    while i + 3 <= packet.len() {
        if i + 4 <= packet.len()
            && packet[i] == 0
            && packet[i + 1] == 0
            && packet[i + 2] == 0
            && packet[i + 3] == 1
        {
            starts.push((i, i + 4));
            i += 4;
        } else if packet[i] == 0 && packet[i + 1] == 0 && packet[i + 2] == 1 {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }

    let mut out = Vec::new();
    for (idx, &(sc_start, payload_start)) in starts.iter().enumerate() {
        let end = starts
            .get(idx + 1)
            .map_or(packet.len(), |&(next_sc, _)| next_sc);
        if payload_start < end && keep_nal(packet[payload_start]) {
            out.extend_from_slice(&packet[sc_start..end]);
        }
    }

    if out.is_empty() { None } else { Some(out) }
}

fn extract_av1_sequence_header_obu(packet: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 0usize;
    while pos < packet.len() {
        let obu_start = pos;
        let header = packet[pos];
        pos += 1;

        let obu_type = (header >> 3) & 0x0F;
        let has_extension = (header & 0x04) != 0;
        let has_size_field = (header & 0x02) != 0;

        if has_extension {
            if pos >= packet.len() {
                break;
            }
            pos += 1;
        }

        let obu_end = if has_size_field {
            let (payload_len, bytes_read) = read_leb128(&packet[pos..])?;
            pos += bytes_read;
            let end = pos.checked_add(payload_len)?;
            if end > packet.len() {
                break;
            }
            end
        } else {
            packet.len()
        };

        if obu_type == 1 {
            return Some(packet[obu_start..obu_end].to_vec());
        }
        pos = obu_end;
    }
    None
}

fn read_leb128(data: &[u8]) -> Option<(usize, usize)> {
    let mut value = 0usize;
    for (idx, &byte) in data.iter().take(8).enumerate() {
        value |= ((byte & 0x7F) as usize) << (idx * 7);
        if (byte & 0x80) == 0 {
            return Some((value, idx + 1));
        }
    }
    None
}

#[cfg(windows)]
mod win_impl {
    use std::mem::ManuallyDrop;
    use std::ptr;
    use std::slice;
    use std::sync::Arc;

    use retrace_config::{EncoderConfig, VideoProfile};
    use retrace_core::{
        CodecExtradata, EncodedVideoPacket, EncoderBackendKind, FrameSurface, GpuVendor,
        NativeSurfaceKind, RateControl, RetraceError, VideoCodec, VideoEncoder, VideoFrame,
    };
    use windows::Win32::Foundation::{E_NOTIMPL, VARIANT_FALSE, VARIANT_TRUE};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, ID3D11Device,
        ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, IDXGIAdapter1, IDXGIDevice,
    };
    use windows::Win32::Media::MediaFoundation::{
        CODECAPI_AVEncCommonLowLatency, CODECAPI_AVEncCommonMaxBitRate,
        CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQuality,
        CODECAPI_AVEncCommonQualityVsSpeed, CODECAPI_AVEncCommonRateControlMode,
        CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
        CODECAPI_AVEncVideoEncodeQP, CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode,
        ICodecAPI, IMF2DBuffer, IMFActivate, IMFAttributes, IMFDXGIDeviceManager, IMFMediaBuffer,
        IMFMediaEvent, IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFShutdown, IMFTransform,
        MEError, METransformDrainComplete, METransformHaveOutput, METransformNeedInput,
        MF_E_NO_EVENTS_AVAILABLE, MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT,
        MF_E_TRANSFORM_STREAM_CHANGE, MF_EVENT_FLAG_NO_WAIT, MF_EVENT_FLAG_NONE, MF_MT_AVG_BITRATE,
        MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
        MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
        MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION, MFCreateDXGIDeviceManager,
        MFCreateDXGISurfaceBuffer, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
        MFMediaType_Video, MFSTARTUP_NOSOCKET, MFSampleExtension_CleanPoint,
        MFSampleExtension_DecodeTimestamp, MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_ENCODER,
        MFT_ENUM_FLAG, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
        MFT_ENUM_HARDWARE_VENDOR_ID_Attribute, MFT_FRIENDLY_NAME_Attribute,
        MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
        MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
        MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
        MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_AV1, MFVideoFormat_H264,
        MFVideoFormat_HEVC, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
        eAVEncCommonRateControlMode_CBR, eAVEncCommonRateControlMode_PeakConstrainedVBR,
        eAVEncCommonRateControlMode_Quality, eAVEncCommonRateControlMode_UnconstrainedVBR,
        eAVEncH264VProfile_High, eAVEncH264VProfile_Main, eAVEncH265VProfile_Main_420_8,
    };
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::System::Variant::{
        VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_UI4, VT_UI8,
    };
    use windows::core::{Error as WinError, GUID, IUnknown, Interface};

    use crate::factory::EncoderInitParams;
    use crate::hmft::{
        MonotonicDtsTracker, clock_us_to_hns, compute_gop_frames, cqp_to_hmft_quality,
        duration_us_to_hns, expected_nv12_bytes, extract_codec_extradata_from_packet,
        hmft_input_pool_size, hns_to_clock_us, hns_to_duration_us, pack_hmft_video_encode_qp,
        pack_u32_pair,
    };
    use crate::probe::{infer_vendor_from_mft_name, parse_hmft_vendor_id};

    /// Upper bound on async MF event loop iterations per frame or flush to prevent infinite
    /// waits on misbehaving drivers.
    const MAX_ASYNC_EVENT_PUMPS: usize = 512;

    /// RAII guard balancing `MFStartup` with `MFShutdown`.
    pub(crate) struct MfStartupGuard;

    impl MfStartupGuard {
        pub(crate) fn new() -> Result<Self, RetraceError> {
            unsafe {
                MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
                    .map_err(|e| RetraceError::Encoder(format!("MFStartup failed: {e}")))?;
            }
            Ok(Self)
        }
    }

    impl Drop for MfStartupGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = MFShutdown();
            }
        }
    }

    /// RAII lifecycle guard guaranteeing every activated HMFT releases worker threads and
    /// hardware encoder sessions via `IMFShutdown::Shutdown()` + `IMFActivate::ShutdownObject()`
    /// on both initialization failures and encoder teardown.
    struct HmftShutdownGuard {
        activate: IMFActivate,
        transform: IMFTransform,
        streaming_started: bool,
    }

    impl Drop for HmftShutdownGuard {
        fn drop(&mut self) {
            unsafe {
                if self.streaming_started {
                    let _ = self
                        .transform
                        .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
                }
                if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                    let _ = shutdown.Shutdown();
                }
                let _ = self.activate.ShutdownObject();
            }
        }
    }

    /// Safe RAII owner for the COM activation array returned by `MFTEnumEx`.
    pub(crate) struct EnumeratedMfts {
        activates: Vec<IMFActivate>,
    }

    impl EnumeratedMfts {
        pub(crate) fn enumerate_hardware_encoders(codec: VideoCodec) -> Result<Self, RetraceError> {
            let input_type = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_NV12,
            };
            let output_type = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: codec_to_mf_subtype(codec),
            };
            // Strictly enumerate hardware MFTs only (`MFT_ENUM_FLAG_HARDWARE` already covers
            // async GPU HMFTs; adding `MFT_ENUM_FLAG_ASYNCMFT` pulls in software CPU MFTs).
            let flags = MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0);

            let mut raw_ptr: *mut Option<IMFActivate> = ptr::null_mut();
            let mut count: u32 = 0;

            unsafe {
                MFTEnumEx(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    flags,
                    Some(&input_type),
                    Some(&output_type),
                    &mut raw_ptr,
                    &mut count,
                )
                .map_err(|e| {
                    RetraceError::Encoder(format!("MFTEnumEx({codec}) hardware query failed: {e}"))
                })?;
            }

            let mut activates = Vec::with_capacity(count as usize);
            if !raw_ptr.is_null() {
                unsafe {
                    let entries = slice::from_raw_parts_mut(raw_ptr, count as usize);
                    for slot in entries.iter_mut() {
                        if let Some(act) = slot.take() {
                            activates.push(act);
                        }
                    }
                    CoTaskMemFree(Some(raw_ptr.cast()));
                }
            }

            Ok(Self { activates })
        }

        pub(crate) fn as_slice(&self) -> &[IMFActivate] {
            &self.activates
        }
    }

    /// Reads a string attribute from an `IMFAttributes` interface, returning `None` if absent.
    pub(crate) fn read_mf_string_attr(attrs: &IMFAttributes, key: &GUID) -> Option<String> {
        let len = unsafe { attrs.GetStringLength(key).ok()? } as usize;
        let mut buf = vec![0u16; len + 1];
        unsafe {
            attrs.GetString(key, &mut buf, None).ok()?;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    /// Maps a [`VideoCodec`] to its Media Foundation video subtype GUID.
    #[inline]
    pub(crate) fn codec_to_mf_subtype(codec: VideoCodec) -> GUID {
        match codec {
            VideoCodec::H264 => MFVideoFormat_H264,
            VideoCodec::Hevc => MFVideoFormat_HEVC,
            VideoCodec::Av1 => MFVideoFormat_AV1,
        }
    }

    /// Maps a Windows / Media Foundation error into [`RetraceError::DeviceLost`] or
    /// [`RetraceError::Encoder`].
    pub(crate) fn map_mf_err(op: &str, err: WinError) -> RetraceError {
        let code = err.code();
        if code == DXGI_ERROR_DEVICE_REMOVED || code == DXGI_ERROR_DEVICE_RESET {
            return RetraceError::DeviceLost;
        }
        RetraceError::Encoder(format!("{op} failed: {err}"))
    }

    /// Maps a Media Foundation or D3D11 error while also checking `ID3D11Device::GetDeviceRemovedReason`
    /// so TDR errors wrapped in `E_FAIL` / `MF_E_UNEXPECTED` reliably surface as [`RetraceError::DeviceLost`].
    fn map_mf_err_with_device(device: &ID3D11Device, op: &str, err: WinError) -> RetraceError {
        if unsafe { device.GetDeviceRemovedReason() }.is_err() {
            return RetraceError::DeviceLost;
        }
        map_mf_err(op, err)
    }

    /// Universal zero-copy Windows Media Foundation Hardware MFT video encoder.
    ///
    /// Supports NVIDIA, AMD, and Intel hardware encoder MFTs across H.264, HEVC, and AV1
    /// via `IMFDXGIDeviceManager`, `IMFTransform`, and `ICodecAPI`, using an HMFT-owned
    /// NV12 `ID3D11Texture2D` ring pool so async MFT buffering never races with capture's
    /// texture pool.
    pub struct MfHmftEncoder {
        codec: VideoCodec,
        width: u32,
        height: u32,
        nominal_duration_us: u32,
        input_stream_id: u32,
        output_stream_id: u32,
        mft_provides_samples: bool,
        min_output_buffer_size: u32,
        pending_keyframe: bool,
        pending_need_input_tokens: usize,
        has_unflushed_frames: bool,
        stream_drained: bool,
        next_ring_slot: usize,
        extradata: CodecExtradata,
        dts_tracker: MonotonicDtsTracker,
        // Drop order matters: event_gen/codec_api -> mft_guard (IMFShutdown + ShutdownObject)
        // -> HMFT-owned NV12 input ring -> DXGI device manager -> D3D11 context/device -> MFShutdown.
        event_gen: Option<IMFMediaEventGenerator>,
        codec_api: Option<ICodecAPI>,
        mft_guard: HmftShutdownGuard,
        input_ring: Vec<ID3D11Texture2D>,
        _dxgi_manager: IMFDXGIDeviceManager,
        context: ID3D11DeviceContext,
        device: ID3D11Device,
        _mf_guard: MfStartupGuard,
    }

    // SAFETY: D3D11 multithread protection is enabled on `device` during initialization, and
    // `VideoEncoder` methods require `&mut self`, serializing all COM calls to one thread at
    // a time.
    unsafe impl Send for MfHmftEncoder {}

    impl MfHmftEncoder {
        /// Instantiates and configures a hardware Media Foundation encoder MFT bound to
        /// `device` via `IMFDXGIDeviceManager`.
        pub fn new(
            device: ID3D11Device,
            cfg: &EncoderConfig,
            params: &EncoderInitParams,
        ) -> Result<Self, RetraceError> {
            params.validate()?;
            if unsafe { device.GetDeviceRemovedReason() }.is_err() {
                return Err(RetraceError::DeviceLost);
            }
            let mf_guard = MfStartupGuard::new()?;

            // Enable D3D11 multithread protection so MF worker threads can share textures safely.
            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                unsafe {
                    let _ = mt.SetMultithreadProtected(true);
                }
            }
            let context = unsafe {
                device.GetImmediateContext().map_err(|e| {
                    map_mf_err_with_device(&device, "ID3D11Device::GetImmediateContext", e)
                })?
            };

            let device_vendor = query_d3d11_device_vendor(&device);
            let mfts = EnumeratedMfts::enumerate_hardware_encoders(cfg.codec)?;
            let candidates = ordered_matching_activates(mfts.as_slice(), device_vendor);
            if candidates.is_empty() {
                return Err(RetraceError::Unsupported(format!(
                    "no hardware Media Foundation encoder MFT found for {} matching {device_vendor:?}",
                    cfg.codec
                )));
            }

            let effective_b_frames = if cfg.hmft.low_latency {
                0
            } else {
                cfg.hmft.b_frames
            };
            let gop_frames =
                compute_gop_frames(params.fps_num, params.fps_den, cfg.keyframe_interval_secs);

            let mut last_err: Option<RetraceError> = None;
            let mut initialized: Option<InitializedHmft> = None;

            for activate in candidates {
                match init_hmft_candidate(
                    activate,
                    &device,
                    cfg,
                    params,
                    effective_b_frames,
                    gop_frames,
                ) {
                    Ok(ok) => {
                        initialized = Some(ok);
                        break;
                    }
                    Err(RetraceError::DeviceLost) => return Err(RetraceError::DeviceLost),
                    Err(err) => {
                        tracing::debug!(%err, codec = %cfg.codec, "HMFT candidate initialization failed; trying next");
                        last_err = Some(err);
                    }
                }
            }

            let init = match initialized {
                Some(ok) => ok,
                None => {
                    return Err(last_err.unwrap_or_else(|| {
                        RetraceError::Unsupported(format!(
                            "no compatible hardware Media Foundation encoder MFT initialized for {}",
                            cfg.codec
                        ))
                    }));
                }
            };

            // Allocate HMFT-owned NV12 texture ring (>= b_frames + 4) so async MFT buffering
            // never races with capture's 3-slot NV12 texture pool.
            let pool_size = hmft_input_pool_size(effective_b_frames);
            let mut input_ring = Vec::with_capacity(pool_size);
            for _ in 0..pool_size {
                input_ring.push(create_hmft_nv12_texture(
                    &device,
                    params.width,
                    params.height,
                )?);
            }

            let nominal_duration_us = params.nominal_frame_duration_us();
            Ok(Self {
                codec: cfg.codec,
                width: params.width,
                height: params.height,
                nominal_duration_us,
                input_stream_id: init.input_stream_id,
                output_stream_id: init.output_stream_id,
                mft_provides_samples: init.mft_provides_samples,
                min_output_buffer_size: init.min_output_buffer_size,
                pending_keyframe: false,
                pending_need_input_tokens: 0,
                has_unflushed_frames: false,
                stream_drained: false,
                next_ring_slot: 0,
                extradata: init.extradata,
                dts_tracker: MonotonicDtsTracker::new(effective_b_frames, nominal_duration_us),
                event_gen: init.event_gen,
                codec_api: init.codec_api,
                mft_guard: init.mft_guard,
                input_ring,
                _dxgi_manager: init.dxgi_manager,
                context,
                device,
                _mf_guard: mf_guard,
            })
        }

        #[inline]
        fn transform(&self) -> &IMFTransform {
            &self.mft_guard.transform
        }

        #[inline]
        fn is_device_lost(&self) -> bool {
            unsafe { self.device.GetDeviceRemovedReason() }.is_err()
        }

        #[inline]
        fn map_err(&self, op: &str, err: WinError) -> RetraceError {
            map_mf_err_with_device(&self.device, op, err)
        }

        fn check_event_health(
            &self,
            event: &IMFMediaEvent,
            ev_type: u32,
            op: &str,
        ) -> Result<(), RetraceError> {
            let ev_hr = unsafe {
                event
                    .GetStatus()
                    .map_err(|e| self.map_err("IMFMediaEvent::GetStatus", e))?
            };
            if ev_hr.is_err() {
                return Err(self.map_err(op, WinError::from(ev_hr)));
            }
            if ev_type == MEError.0 as u32 {
                if self.is_device_lost() {
                    return Err(RetraceError::DeviceLost);
                }
                return Err(RetraceError::Encoder(format!(
                    "{op}: async HMFT signaled MEError (status 0x{:08x})",
                    ev_hr.0 as u32
                )));
            }
            Ok(())
        }

        fn build_input_sample(
            &self,
            frame: &VideoFrame,
        ) -> Result<(IMFSample, bool), RetraceError> {
            let (buffer, used_ring_slot): (IMFMediaBuffer, bool) = match &frame.surface {
                FrameSurface::NativeHandle(handle) => {
                    if handle.kind() != NativeSurfaceKind::D3d11Texture2D {
                        return Err(RetraceError::InvalidArgument(format!(
                            "MfHmftEncoder requires D3d11Texture2D surface, got {:?}",
                            handle.kind()
                        )));
                    }
                    let raw_ptr = handle.as_raw() as *mut std::ffi::c_void;
                    if raw_ptr.is_null() {
                        return Err(RetraceError::InvalidArgument(
                            "MfHmftEncoder received null D3D11 texture pointer".into(),
                        ));
                    }
                    // SAFETY: `NativeSurfaceHandle` keeps the COM `ID3D11Texture2D` alive for
                    // the duration of `frame`; we only borrow it for a GPU-side CopyResource
                    // into our HMFT-owned NV12 ring texture.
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
                            "MfHmftEncoder expects DXGI_FORMAT_NV12 input texture, got format {}",
                            desc.Format.0
                        )));
                    }
                    if desc.Width != self.width || desc.Height != self.height {
                        return Err(RetraceError::InvalidArgument(format!(
                            "MfHmftEncoder input texture {}x{} does not match encoder {}x{}",
                            desc.Width, desc.Height, self.width, self.height
                        )));
                    }

                    let dst_tex = &self.input_ring[self.next_ring_slot];
                    unsafe {
                        self.context.CopyResource(dst_tex, src_tex);
                    }

                    let unk: IUnknown = dst_tex
                        .cast()
                        .map_err(|e| self.map_err("ID3D11Texture2D::cast::<IUnknown>", e))?;
                    let buf = unsafe {
                        MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &unk, 0, false)
                            .map_err(|e| self.map_err("MFCreateDXGISurfaceBuffer", e))?
                    };
                    if let Ok(buf2d) = buf.cast::<IMF2DBuffer>()
                        && let Ok(len) = unsafe { buf2d.GetContiguousLength() }
                    {
                        let _ = unsafe { buf.SetCurrentLength(len) };
                    }
                    (buf, true)
                }
                FrameSurface::CpuNv12(bytes) => {
                    let expected = expected_nv12_bytes(self.width, self.height);
                    if bytes.len() < expected {
                        return Err(RetraceError::InvalidArgument(format!(
                            "CpuNv12 frame too small: got {} bytes, expected at least {expected}",
                            bytes.len()
                        )));
                    }
                    let buf = unsafe {
                        MFCreateMemoryBuffer(expected as u32)
                            .map_err(|e| self.map_err("MFCreateMemoryBuffer", e))?
                    };
                    unsafe {
                        let mut dst: *mut u8 = ptr::null_mut();
                        buf.Lock(&mut dst, None, None)
                            .map_err(|e| self.map_err("IMFMediaBuffer::Lock", e))?;
                        ptr::copy_nonoverlapping(bytes.as_ptr(), dst, expected);
                        let unlock_res = buf.Unlock();
                        unlock_res.map_err(|e| self.map_err("IMFMediaBuffer::Unlock", e))?;
                        buf.SetCurrentLength(expected as u32)
                            .map_err(|e| self.map_err("IMFMediaBuffer::SetCurrentLength", e))?;
                    }
                    (buf, false)
                }
                FrameSurface::Synthetic => {
                    return Err(RetraceError::InvalidArgument(
                        "MfHmftEncoder cannot encode FrameSurface::Synthetic".into(),
                    ));
                }
            };

            let sample =
                unsafe { MFCreateSample().map_err(|e| self.map_err("MFCreateSample", e))? };
            let duration_us = if frame.duration_us == 0 {
                self.nominal_duration_us
            } else {
                frame.duration_us
            };
            unsafe {
                sample
                    .AddBuffer(&buffer)
                    .map_err(|e| self.map_err("IMFSample::AddBuffer", e))?;
                sample
                    .SetSampleTime(clock_us_to_hns(frame.pts_us))
                    .map_err(|e| self.map_err("IMFSample::SetSampleTime", e))?;
                sample
                    .SetSampleDuration(duration_us_to_hns(duration_us))
                    .map_err(|e| self.map_err("IMFSample::SetSampleDuration", e))?;
            }
            Ok((sample, used_ring_slot))
        }

        /// Applies `CODECAPI_AVEncVideoForceKeyFrame` immediately prior to `ProcessInput`
        /// without clearing `self.pending_keyframe` until `ProcessInput` succeeds.
        fn apply_force_keyframe_property(&self, force_keyframe: bool) {
            if !(force_keyframe || self.pending_keyframe) {
                return;
            }
            if let Some(ref api) = self.codec_api {
                let val = variant_u32(1);
                if let Err(err) = unsafe { api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &val) } {
                    tracing::debug!(%err, "HMFT CODECAPI_AVEncVideoForceKeyFrame rejected");
                }
            }
        }

        fn drain_one_output_sample(&mut self) -> Result<Option<EncodedVideoPacket>, RetraceError> {
            for _attempt in 0..3 {
                let provided_sample = if self.mft_provides_samples {
                    None
                } else {
                    let sample =
                        unsafe { MFCreateSample().map_err(|e| self.map_err("MFCreateSample", e))? };
                    let buf = unsafe {
                        MFCreateMemoryBuffer(self.min_output_buffer_size)
                            .map_err(|e| self.map_err("MFCreateMemoryBuffer(output)", e))?
                    };
                    unsafe {
                        sample
                            .AddBuffer(&buf)
                            .map_err(|e| self.map_err("IMFSample::AddBuffer(output)", e))?;
                    }
                    Some(sample)
                };

                let mut out_buf = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: self.output_stream_id,
                    pSample: ManuallyDrop::new(provided_sample),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status = 0u32;

                let res = unsafe { self.transform().ProcessOutput(0, &mut out_buf, &mut status) };

                // Always reclaim ManuallyDrop COM interfaces so neither success nor error leaks.
                let sample_out = unsafe { ManuallyDrop::take(&mut out_buf[0].pSample) };
                let _events_out = unsafe { ManuallyDrop::take(&mut out_buf[0].pEvents) };

                match res {
                    Ok(()) => {
                        let Some(sample) = sample_out else {
                            return Ok(None);
                        };
                        return self.extract_packet_from_sample(&sample).map(Some);
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.handle_stream_change()?;
                        continue;
                    }
                    Err(e) => return Err(self.map_err("IMFTransform::ProcessOutput", e)),
                }
            }
            Err(RetraceError::Encoder(
                "HMFT repeated MF_E_TRANSFORM_STREAM_CHANGE without producing output".into(),
            ))
        }

        fn handle_stream_change(&mut self) -> Result<(), RetraceError> {
            let new_type = unsafe {
                self.transform()
                    .GetOutputAvailableType(self.output_stream_id, 0)
                    .map_err(|e| self.map_err("IMFTransform::GetOutputAvailableType", e))?
            };
            unsafe {
                self.transform()
                    .SetOutputType(self.output_stream_id, &new_type, 0)
                    .map_err(|e| self.map_err("IMFTransform::SetOutputType(stream_change)", e))?;
            }
            if let Ok(info) = unsafe { self.transform().GetOutputStreamInfo(self.output_stream_id) }
            {
                let provides_mask = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                    as u32;
                self.mft_provides_samples = (info.dwFlags & provides_mask) != 0;
                self.min_output_buffer_size = info.cbSize.max(64 * 1024);
            }
            if let Some(header) =
                read_sequence_header_from_mft(self.transform(), self.output_stream_id)
                && !header.is_empty()
            {
                self.extradata.header_bytes = Arc::from(header);
            }
            Ok(())
        }

        fn extract_packet_from_sample(
            &mut self,
            sample: &IMFSample,
        ) -> Result<EncodedVideoPacket, RetraceError> {
            let buffer = unsafe {
                sample
                    .ConvertToContiguousBuffer()
                    .map_err(|e| self.map_err("IMFSample::ConvertToContiguousBuffer", e))?
            };
            let bytes: Arc<[u8]> = unsafe {
                let mut ptr_data: *mut u8 = ptr::null_mut();
                let mut cur_len: u32 = 0;
                buffer
                    .Lock(&mut ptr_data, None, Some(&mut cur_len))
                    .map_err(|e| self.map_err("IMFMediaBuffer::Lock(output)", e))?;
                let slice_bytes = if cur_len == 0 || ptr_data.is_null() {
                    &[][..]
                } else {
                    slice::from_raw_parts(ptr_data, cur_len as usize)
                };
                let owned: Arc<[u8]> = Arc::from(slice_bytes);
                let unlock_res = buffer.Unlock();
                unlock_res.map_err(|e| self.map_err("IMFMediaBuffer::Unlock(output)", e))?;
                owned
            };

            let is_keyframe =
                unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) } != 0;
            let pts_us = hns_to_clock_us(unsafe { sample.GetSampleTime().unwrap_or(0) });
            let duration_us = hns_to_duration_us(
                unsafe { sample.GetSampleDuration().unwrap_or(0) },
                self.nominal_duration_us,
            );
            let vendor_dts_hint =
                unsafe { sample.GetUINT64(&MFSampleExtension_DecodeTimestamp).ok() }
                    .map(|raw| hns_to_clock_us(raw as i64));
            let dts_us = self.dts_tracker.next_dts(pts_us, vendor_dts_hint);

            if is_keyframe
                && self.extradata.header_bytes.is_empty()
                && let Some(extracted) = extract_codec_extradata_from_packet(self.codec, &bytes)
            {
                self.extradata.header_bytes = Arc::from(extracted);
            }

            Ok(EncodedVideoPacket::new(
                bytes,
                pts_us,
                dts_us,
                duration_us,
                is_keyframe,
            ))
        }

        fn drain_async_available_outputs(
            &mut self,
            packets: &mut Vec<EncodedVideoPacket>,
        ) -> Result<(), RetraceError> {
            let Some(eg) = self.event_gen.clone() else {
                return Ok(());
            };
            for _ in 0..MAX_ASYNC_EVENT_PUMPS {
                let event = match unsafe { eg.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                    Ok(ev) => ev,
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                    Err(e) => return Err(self.map_err("IMFMediaEventGenerator::GetEvent", e)),
                };
                let ev_type = unsafe {
                    event
                        .GetType()
                        .map_err(|e| self.map_err("IMFMediaEvent::GetType", e))?
                };
                self.check_event_health(&event, ev_type, "HMFT async output drain")?;
                if ev_type == METransformHaveOutput.0 as u32 {
                    if let Some(pkt) = self.drain_one_output_sample()? {
                        packets.push(pkt);
                    }
                } else if ev_type == METransformNeedInput.0 as u32 {
                    // Preserve every METransformNeedInput token for subsequent `encode()` calls
                    // so we never drop an input grant and deadlock waiting on `GetEvent`.
                    self.pending_need_input_tokens =
                        self.pending_need_input_tokens.saturating_add(1);
                }
            }
            Ok(())
        }
    }

    impl VideoEncoder for MfHmftEncoder {
        fn backend(&self) -> EncoderBackendKind {
            EncoderBackendKind::MediaFoundationHmft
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
            let (sample, used_ring_slot) = self.build_input_sample(frame)?;

            if self.stream_drained {
                unsafe {
                    self.transform()
                        .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                        .map_err(|e| {
                            self.map_err("IMFTransform::ProcessMessage(START_OF_STREAM)", e)
                        })?;
                }
                self.stream_drained = false;
            }

            let mut packets = Vec::new();

            if let Some(eg) = self.event_gen.clone() {
                // Async MFT protocol: consume a cached METransformNeedInput token if we already
                // received one during an earlier drain; otherwise pump events until one arrives,
                // draining any METransformHaveOutput first and checking MEError/GetStatus so
                // DeviceLost/TDR never blocks indefinitely.
                let mut pumps = 0usize;
                while self.pending_need_input_tokens == 0 && pumps < MAX_ASYNC_EVENT_PUMPS {
                    pumps += 1;
                    let event = unsafe {
                        eg.GetEvent(MF_EVENT_FLAG_NONE)
                            .map_err(|e| self.map_err("IMFMediaEventGenerator::GetEvent", e))?
                    };
                    let ev_type = unsafe {
                        event
                            .GetType()
                            .map_err(|e| self.map_err("IMFMediaEvent::GetType", e))?
                    };
                    self.check_event_health(&event, ev_type, "HMFT async encode wait")?;
                    if ev_type == METransformNeedInput.0 as u32 {
                        self.pending_need_input_tokens =
                            self.pending_need_input_tokens.saturating_add(1);
                    } else if ev_type == METransformHaveOutput.0 as u32
                        && let Some(pkt) = self.drain_one_output_sample()?
                    {
                        packets.push(pkt);
                    }
                }
                if self.pending_need_input_tokens == 0 {
                    if self.is_device_lost() {
                        return Err(RetraceError::DeviceLost);
                    }
                    return Err(RetraceError::Encoder(
                        "async HMFT did not signal METransformNeedInput within event budget".into(),
                    ));
                }
                self.pending_need_input_tokens -= 1;
                self.apply_force_keyframe_property(force_keyframe);
                unsafe {
                    self.transform()
                        .ProcessInput(self.input_stream_id, &sample, 0)
                        .map_err(|e| self.map_err("IMFTransform::ProcessInput", e))?;
                }
                // Mutate stream state only AFTER ProcessInput succeeds.
                self.pending_keyframe = false;
                self.has_unflushed_frames = true;
                self.dts_tracker.record_input_pts(frame.pts_us);
                if used_ring_slot {
                    self.next_ring_slot = (self.next_ring_slot + 1) % self.input_ring.len();
                }
                self.drain_async_available_outputs(&mut packets)?;
            } else {
                // Synchronous MFT protocol.
                self.apply_force_keyframe_property(force_keyframe);
                let input_res = unsafe {
                    self.transform()
                        .ProcessInput(self.input_stream_id, &sample, 0)
                };
                match input_res {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_NOTACCEPTING => {
                        while let Some(pkt) = self.drain_one_output_sample()? {
                            packets.push(pkt);
                        }
                        self.apply_force_keyframe_property(force_keyframe);
                        unsafe {
                            self.transform()
                                .ProcessInput(self.input_stream_id, &sample, 0)
                                .map_err(|e2| {
                                    self.map_err("IMFTransform::ProcessInput(retry)", e2)
                                })?;
                        }
                    }
                    Err(e) => return Err(self.map_err("IMFTransform::ProcessInput", e)),
                }

                // Mutate stream state only AFTER ProcessInput succeeds.
                self.pending_keyframe = false;
                self.has_unflushed_frames = true;
                self.dts_tracker.record_input_pts(frame.pts_us);
                if used_ring_slot {
                    self.next_ring_slot = (self.next_ring_slot + 1) % self.input_ring.len();
                }

                while let Some(pkt) = self.drain_one_output_sample()? {
                    packets.push(pkt);
                }
            }

            Ok(packets)
        }

        fn flush(&mut self) -> Result<Vec<EncodedVideoPacket>, RetraceError> {
            // Idempotent flush: never block on MFT_MESSAGE_COMMAND_DRAIN when no frames were
            // submitted since initialization or the previous flush.
            if !self.has_unflushed_frames {
                self.dts_tracker.reset();
                return Ok(Vec::new());
            }

            unsafe {
                let _ = self
                    .transform()
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                self.transform()
                    .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)
                    .map_err(|e| self.map_err("IMFTransform::ProcessMessage(DRAIN)", e))?;
            }

            let mut packets = Vec::new();
            if let Some(eg) = self.event_gen.clone() {
                let mut drain_completed = false;
                for _ in 0..MAX_ASYNC_EVENT_PUMPS {
                    let event = match unsafe { eg.GetEvent(MF_EVENT_FLAG_NONE) } {
                        Ok(ev) => ev,
                        Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                            drain_completed = true;
                            break;
                        }
                        Err(e) => {
                            return Err(self.map_err("IMFMediaEventGenerator::GetEvent(drain)", e));
                        }
                    };
                    let ev_type = unsafe {
                        event
                            .GetType()
                            .map_err(|e| self.map_err("IMFMediaEvent::GetType(drain)", e))?
                    };
                    self.check_event_health(&event, ev_type, "HMFT async flush drain")?;
                    if ev_type == METransformHaveOutput.0 as u32 {
                        if let Some(pkt) = self.drain_one_output_sample()? {
                            packets.push(pkt);
                        }
                    } else if ev_type == METransformDrainComplete.0 as u32 {
                        drain_completed = true;
                        break;
                    }
                }
                if !drain_completed {
                    if self.is_device_lost() {
                        return Err(RetraceError::DeviceLost);
                    }
                    tracing::warn!(
                        max_pumps = MAX_ASYNC_EVENT_PUMPS,
                        "async HMFT flush exhausted event budget without METransformDrainComplete or MF_E_NO_EVENTS_AVAILABLE"
                    );
                }
            } else {
                while let Some(pkt) = self.drain_one_output_sample()? {
                    packets.push(pkt);
                }
            }

            self.pending_need_input_tokens = 0;
            self.has_unflushed_frames = false;
            self.stream_drained = true;
            self.dts_tracker.reset();
            Ok(packets)
        }
    }

    struct InitializedHmft {
        input_stream_id: u32,
        output_stream_id: u32,
        mft_provides_samples: bool,
        min_output_buffer_size: u32,
        extradata: CodecExtradata,
        event_gen: Option<IMFMediaEventGenerator>,
        codec_api: Option<ICodecAPI>,
        mft_guard: HmftShutdownGuard,
        dxgi_manager: IMFDXGIDeviceManager,
    }

    fn init_hmft_candidate(
        activate: &IMFActivate,
        device: &ID3D11Device,
        cfg: &EncoderConfig,
        params: &EncoderInitParams,
        effective_b_frames: u8,
        gop_frames: u32,
    ) -> Result<InitializedHmft, RetraceError> {
        let transform: IMFTransform = unsafe {
            activate.ActivateObject().map_err(|e| {
                map_mf_err_with_device(device, "IMFActivate::ActivateObject(IMFTransform)", e)
            })?
        };
        // Wrap immediately in RAII shutdown guard so any error below calls
        // IMFShutdown::Shutdown() and IMFActivate::ShutdownObject() before unwinding.
        let mut mft_guard = HmftShutdownGuard {
            activate: activate.clone(),
            transform,
            streaming_started: false,
        };

        let event_gen = unlock_async_mft(device, &mft_guard.transform)?;

        let mut reset_token = 0u32;
        let mut manager_opt: Option<IMFDXGIDeviceManager> = None;
        unsafe {
            MFCreateDXGIDeviceManager(&mut reset_token, &mut manager_opt)
                .map_err(|e| map_mf_err_with_device(device, "MFCreateDXGIDeviceManager", e))?;
        }
        let dxgi_manager = manager_opt.ok_or_else(|| {
            RetraceError::Encoder("MFCreateDXGIDeviceManager returned null".into())
        })?;
        unsafe {
            dxgi_manager.ResetDevice(device, reset_token).map_err(|e| {
                map_mf_err_with_device(device, "IMFDXGIDeviceManager::ResetDevice", e)
            })?;
            mft_guard
                .transform
                .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, dxgi_manager.as_raw() as usize)
                .map_err(|e| {
                    map_mf_err_with_device(
                        device,
                        "IMFTransform::ProcessMessage(SET_D3D_MANAGER)",
                        e,
                    )
                })?;
        }

        let (input_stream_id, output_stream_id) = resolve_stream_ids(device, &mft_guard.transform)?;

        // Configure ICodecAPI properties before setting output/input media types.
        let codec_api: Option<ICodecAPI> = mft_guard.transform.cast().ok();
        if let Some(ref api) = codec_api {
            configure_codec_api(api, cfg, gop_frames, effective_b_frames);
        }

        // Media Foundation video encoders require setting output type BEFORE input type.
        let out_type = build_output_media_type(cfg, params)?;
        unsafe {
            mft_guard
                .transform
                .SetOutputType(output_stream_id, &out_type, 0)
                .map_err(|e| map_mf_err_with_device(device, "IMFTransform::SetOutputType", e))?;
        }

        let in_type = build_input_media_type(params)?;
        unsafe {
            mft_guard
                .transform
                .SetInputType(input_stream_id, &in_type, 0)
                .map_err(|e| map_mf_err_with_device(device, "IMFTransform::SetInputType", e))?;
        }

        // Re-apply ICodecAPI settings after media types in case driver resets defaults.
        if let Some(ref api) = codec_api {
            configure_codec_api(api, cfg, gop_frames, effective_b_frames);
        }

        let out_info = unsafe {
            mft_guard
                .transform
                .GetOutputStreamInfo(output_stream_id)
                .map_err(|e| {
                    map_mf_err_with_device(device, "IMFTransform::GetOutputStreamInfo", e)
                })?
        };
        let provides_mask =
            (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
        let mft_provides_samples = (out_info.dwFlags & provides_mask) != 0;
        let min_output_buffer_size = out_info.cbSize.max(64 * 1024);

        unsafe {
            mft_guard
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| {
                    map_mf_err_with_device(
                        device,
                        "IMFTransform::ProcessMessage(BEGIN_STREAMING)",
                        e,
                    )
                })?;
            mft_guard.streaming_started = true;
            mft_guard
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|e| {
                    map_mf_err_with_device(
                        device,
                        "IMFTransform::ProcessMessage(START_OF_STREAM)",
                        e,
                    )
                })?;
        }

        let initial_header = read_sequence_header_from_mft(&mft_guard.transform, output_stream_id)
            .unwrap_or_default();
        let extradata = CodecExtradata::new(
            cfg.codec,
            params.width,
            params.height,
            params.fps_num,
            params.fps_den,
            initial_header,
        );

        Ok(InitializedHmft {
            input_stream_id,
            output_stream_id,
            mft_provides_samples,
            min_output_buffer_size,
            extradata,
            event_gen,
            codec_api,
            mft_guard,
            dxgi_manager,
        })
    }

    fn create_hmft_nv12_texture(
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
                .map_err(|e| {
                    map_mf_err_with_device(device, "CreateTexture2D(HMFT NV12 ring slot)", e)
                })?;
        }
        tex.ok_or_else(|| RetraceError::Encoder("CreateTexture2D(HMFT NV12) returned null".into()))
    }

    fn query_d3d11_device_vendor(device: &ID3D11Device) -> GpuVendor {
        let Ok(dxgi_dev) = device.cast::<IDXGIDevice>() else {
            return GpuVendor::Unknown;
        };
        let Ok(adapter) = (unsafe { dxgi_dev.GetAdapter() }) else {
            return GpuVendor::Unknown;
        };
        let Ok(adapter1) = adapter.cast::<IDXGIAdapter1>() else {
            return GpuVendor::Unknown;
        };
        let Ok(desc) = (unsafe { adapter1.GetDesc1() }) else {
            return GpuVendor::Unknown;
        };
        GpuVendor::from_pci_vendor_id(desc.VendorId)
    }

    fn activate_vendor(act: &IMFActivate) -> GpuVendor {
        let Ok(attrs) = act.cast::<IMFAttributes>() else {
            return GpuVendor::Unknown;
        };
        read_mf_string_attr(&attrs, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute)
            .map(|s| parse_hmft_vendor_id(&s))
            .filter(|&v| v != GpuVendor::Unknown)
            .or_else(|| {
                read_mf_string_attr(&attrs, &MFT_FRIENDLY_NAME_Attribute)
                    .map(|s| infer_vendor_from_mft_name(&s))
            })
            .unwrap_or(GpuVendor::Unknown)
    }

    /// Returns HMFT activation candidates compatible with `device_vendor` in priority order.
    ///
    /// When `device_vendor` is known, strictly excludes HMFTs explicitly tagged for a
    /// different GPU vendor (placing vendor-matched HMFTs first, followed only by untagged
    /// generic HMFTs) so multi-GPU/Optimus systems never attempt to bind an NVIDIA HMFT to
    /// an Intel iGPU device or vice versa.
    fn ordered_matching_activates(
        activates: &[IMFActivate],
        device_vendor: GpuVendor,
    ) -> Vec<&IMFActivate> {
        if device_vendor == GpuVendor::Unknown {
            return activates.iter().collect();
        }
        let mut exact = Vec::new();
        let mut generic = Vec::new();
        for act in activates {
            match activate_vendor(act) {
                v if v == device_vendor => exact.push(act),
                GpuVendor::Unknown => generic.push(act),
                _ => {}
            }
        }
        exact.extend(generic);
        exact
    }

    fn unlock_async_mft(
        device: &ID3D11Device,
        transform: &IMFTransform,
    ) -> Result<Option<IMFMediaEventGenerator>, RetraceError> {
        let Ok(attrs) = (unsafe { transform.GetAttributes() }) else {
            return Ok(None);
        };
        let is_async = unsafe { attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) } != 0;
        if !is_async {
            return Ok(None);
        }
        unsafe {
            attrs
                .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                .map_err(|e| {
                    map_mf_err_with_device(
                        device,
                        "IMFAttributes::SetUINT32(MF_TRANSFORM_ASYNC_UNLOCK)",
                        e,
                    )
                })?;
        }
        let eg: IMFMediaEventGenerator = transform.cast().map_err(|e| {
            map_mf_err_with_device(device, "IMFTransform::cast::<IMFMediaEventGenerator>", e)
        })?;
        Ok(Some(eg))
    }

    fn resolve_stream_ids(
        device: &ID3D11Device,
        transform: &IMFTransform,
    ) -> Result<(u32, u32), RetraceError> {
        let mut in_ids = [0u32; 1];
        let mut out_ids = [0u32; 1];
        match unsafe { transform.GetStreamIDs(&mut in_ids, &mut out_ids) } {
            Ok(()) => Ok((in_ids[0], out_ids[0])),
            Err(e) if e.code() == E_NOTIMPL => Ok((0, 0)),
            Err(e) => Err(map_mf_err_with_device(
                device,
                "IMFTransform::GetStreamIDs",
                e,
            )),
        }
    }

    fn configure_codec_api(api: &ICodecAPI, cfg: &EncoderConfig, gop_frames: u32, b_frames: u8) {
        let set_u32 = |guid: &GUID, val: u32, label: &str| {
            let v = variant_u32(val);
            if let Err(err) = unsafe { api.SetValue(guid, &v) } {
                tracing::debug!(%err, label, val, "optional HMFT ICodecAPI u32 setting skipped");
            }
        };
        let set_u64 = |guid: &GUID, val: u64, label: &str| {
            let v = variant_u64(val);
            if let Err(err) = unsafe { api.SetValue(guid, &v) } {
                tracing::debug!(%err, label, val, "optional HMFT ICodecAPI u64 setting skipped");
            }
        };
        let set_bool = |guid: &GUID, val: bool, label: &str| {
            let v = variant_bool(val);
            if let Err(err) = unsafe { api.SetValue(guid, &v) } {
                tracing::debug!(%err, label, val, "optional HMFT ICodecAPI bool setting skipped");
            }
        };

        let mean_bps = cfg.bitrate_kbps.saturating_mul(1_000);
        match cfg.rate_control {
            RateControl::Cbr => {
                set_u32(
                    &CODECAPI_AVEncCommonRateControlMode,
                    eAVEncCommonRateControlMode_CBR.0 as u32,
                    "RateControlMode=CBR",
                );
                set_u32(&CODECAPI_AVEncCommonMeanBitRate, mean_bps, "MeanBitRate");
            }
            RateControl::Vbr => {
                let peak_rc = variant_u32(eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32);
                if unsafe { api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &peak_rc) }.is_err()
                {
                    set_u32(
                        &CODECAPI_AVEncCommonRateControlMode,
                        eAVEncCommonRateControlMode_UnconstrainedVBR.0 as u32,
                        "RateControlMode=UnconstrainedVBR",
                    );
                }
                set_u32(&CODECAPI_AVEncCommonMeanBitRate, mean_bps, "MeanBitRate");
                let max_bps = cfg
                    .max_bitrate_kbps
                    .unwrap_or_else(|| cfg.bitrate_kbps.saturating_mul(3) / 2)
                    .max(cfg.bitrate_kbps)
                    .saturating_mul(1_000);
                set_u32(&CODECAPI_AVEncCommonMaxBitRate, max_bps, "MaxBitRate");
            }
            RateControl::Cqp => {
                set_u32(
                    &CODECAPI_AVEncCommonRateControlMode,
                    eAVEncCommonRateControlMode_Quality.0 as u32,
                    "RateControlMode=Quality",
                );
                set_u32(
                    &CODECAPI_AVEncCommonQuality,
                    cqp_to_hmft_quality(cfg.cqp),
                    "CommonQuality",
                );
                set_u64(
                    &CODECAPI_AVEncVideoEncodeQP,
                    pack_hmft_video_encode_qp(cfg.cqp),
                    "VideoEncodeQP",
                );
            }
        }

        set_u32(&CODECAPI_AVEncMPVGOPSize, gop_frames, "MPVGOPSize");
        set_u32(
            &CODECAPI_AVEncMPVDefaultBPictureCount,
            u32::from(b_frames),
            "DefaultBPictureCount",
        );
        set_u32(
            &CODECAPI_AVEncCommonQualityVsSpeed,
            u32::from(cfg.hmft.quality_vs_speed.min(100)),
            "QualityVsSpeed",
        );
        set_bool(
            &CODECAPI_AVLowLatencyMode,
            cfg.hmft.low_latency,
            "AVLowLatencyMode",
        );
        set_bool(
            &CODECAPI_AVEncCommonLowLatency,
            cfg.hmft.low_latency,
            "CommonLowLatency",
        );
    }

    fn build_output_media_type(
        cfg: &EncoderConfig,
        params: &EncoderInitParams,
    ) -> Result<IMFMediaType, RetraceError> {
        let mt =
            unsafe { MFCreateMediaType().map_err(|e| map_mf_err("MFCreateMediaType(out)", e))? };
        unsafe {
            mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| map_mf_err("SetGUID(MF_MT_MAJOR_TYPE)", e))?;
            mt.SetGUID(&MF_MT_SUBTYPE, &codec_to_mf_subtype(cfg.codec))
                .map_err(|e| map_mf_err("SetGUID(MF_MT_SUBTYPE)", e))?;
            mt.SetUINT64(
                &MF_MT_FRAME_SIZE,
                pack_u32_pair(params.width, params.height),
            )
            .map_err(|e| map_mf_err("SetUINT64(MF_MT_FRAME_SIZE)", e))?;
            mt.SetUINT64(
                &MF_MT_FRAME_RATE,
                pack_u32_pair(params.fps_num, params.fps_den),
            )
            .map_err(|e| map_mf_err("SetUINT64(MF_MT_FRAME_RATE)", e))?;
            mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
                .map_err(|e| map_mf_err("SetUINT64(MF_MT_PIXEL_ASPECT_RATIO)", e))?;
            mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| map_mf_err("SetUINT32(MF_MT_INTERLACE_MODE)", e))?;
            mt.SetUINT32(&MF_MT_AVG_BITRATE, cfg.bitrate_kbps.saturating_mul(1_000))
                .map_err(|e| map_mf_err("SetUINT32(MF_MT_AVG_BITRATE)", e))?;

            if let Some(profile_id) = map_hmft_profile(cfg.codec, cfg.hmft.profile) {
                let _ = mt.SetUINT32(&MF_MT_MPEG2_PROFILE, profile_id);
            }
        }
        Ok(mt)
    }

    fn build_input_media_type(params: &EncoderInitParams) -> Result<IMFMediaType, RetraceError> {
        let mt =
            unsafe { MFCreateMediaType().map_err(|e| map_mf_err("MFCreateMediaType(in)", e))? };
        unsafe {
            mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| map_mf_err("SetGUID(MF_MT_MAJOR_TYPE)", e))?;
            mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(|e| map_mf_err("SetGUID(MF_MT_SUBTYPE=NV12)", e))?;
            mt.SetUINT64(
                &MF_MT_FRAME_SIZE,
                pack_u32_pair(params.width, params.height),
            )
            .map_err(|e| map_mf_err("SetUINT64(MF_MT_FRAME_SIZE)", e))?;
            mt.SetUINT64(
                &MF_MT_FRAME_RATE,
                pack_u32_pair(params.fps_num, params.fps_den),
            )
            .map_err(|e| map_mf_err("SetUINT64(MF_MT_FRAME_RATE)", e))?;
            mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
                .map_err(|e| map_mf_err("SetUINT64(MF_MT_PIXEL_ASPECT_RATIO)", e))?;
            mt.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| map_mf_err("SetUINT32(MF_MT_INTERLACE_MODE)", e))?;
        }
        Ok(mt)
    }

    fn map_hmft_profile(codec: VideoCodec, profile: VideoProfile) -> Option<u32> {
        match (codec, profile) {
            (VideoCodec::H264, VideoProfile::Main) => Some(eAVEncH264VProfile_Main.0 as u32),
            (VideoCodec::H264, VideoProfile::High | VideoProfile::Auto) => {
                Some(eAVEncH264VProfile_High.0 as u32)
            }
            (VideoCodec::Hevc, VideoProfile::Main10) => {
                tracing::warn!(
                    "HMFT V1 encodes 8-bit NV12 surfaces (10-bit P010 is planned for V2); \
                     downgrading HEVC profile Main10 to Main (4:2:0 8-bit)"
                );
                Some(eAVEncH265VProfile_Main_420_8.0 as u32)
            }
            (VideoCodec::Hevc, VideoProfile::Main | VideoProfile::High | VideoProfile::Auto) => {
                Some(eAVEncH265VProfile_Main_420_8.0 as u32)
            }
            _ => None,
        }
    }

    fn read_sequence_header_from_mft(
        transform: &IMFTransform,
        output_stream_id: u32,
    ) -> Option<Vec<u8>> {
        let out_mt = unsafe { transform.GetOutputCurrentType(output_stream_id).ok()? };
        let len = unsafe { out_mt.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).ok()? } as usize;
        if len == 0 {
            return None;
        }
        let mut blob = vec![0u8; len];
        unsafe {
            out_mt
                .GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut blob, None)
                .ok()?;
        }
        Some(blob)
    }

    fn variant_u32(value: u32) -> VARIANT {
        VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_UI4,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 { ulVal: value },
                }),
            },
        }
    }

    fn variant_u64(value: u64) -> VARIANT {
        VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_UI8,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 { ullVal: value },
                }),
            },
        }
    }

    fn variant_bool(value: bool) -> VARIANT {
        VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_BOOL,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 {
                        boolVal: if value { VARIANT_TRUE } else { VARIANT_FALSE },
                    },
                }),
            },
        }
    }
}

#[cfg(windows)]
pub use win_impl::MfHmftEncoder;
#[cfg(windows)]
pub(crate) use win_impl::{EnumeratedMfts, MfStartupGuard, read_mf_string_attr};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_h264_hevc_and_av1_parameter_sets_from_keyframes() {
        // H.264 Annex-B: SPS (0x67) + PPS (0x68) + IDR slice (0x65)
        let h264_pkt = [
            0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x28, // SPS
            0x00, 0x00, 0x00, 0x01, 0x68, 0xEE, 0x3C, 0x80, // PPS
            0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, // IDR slice
        ];
        let extra = extract_codec_extradata_from_packet(VideoCodec::H264, &h264_pkt).unwrap();
        assert_eq!(extra, &h264_pkt[..16]);

        // HEVC Annex-B: VPS (32 -> 0x40), SPS (33 -> 0x42), PPS (34 -> 0x44), IDR (19 -> 0x26)
        let hevc_pkt = [
            0x00, 0x00, 0x00, 0x01, 0x40, 0x01, // VPS
            0x00, 0x00, 0x00, 0x01, 0x42, 0x01, // SPS
            0x00, 0x00, 0x00, 0x01, 0x44, 0x01, // PPS
            0x00, 0x00, 0x00, 0x01, 0x26, 0x01, // IDR
        ];
        let extra = extract_codec_extradata_from_packet(VideoCodec::Hevc, &hevc_pkt).unwrap();
        assert_eq!(extra, &hevc_pkt[..18]);

        // AV1 OBU: Temporal Delimiter (type 2, size 0) + Sequence Header (type 1, size 4) + Frame
        let av1_pkt = [
            0x12, 0x00, // OBU_TEMPORAL_DELIMITER (type=2, has_size=1, len=0)
            0x0A, 0x04, 0x00, 0x00, 0x00,
            0x42, // OBU_SEQUENCE_HEADER (type=1, has_size=1, len=4)
            0x32, 0x02, 0xAA, 0xBB, // OBU_FRAME (type=6, has_size=1, len=2)
        ];
        let extra = extract_codec_extradata_from_packet(VideoCodec::Av1, &av1_pkt).unwrap();
        assert_eq!(extra, &[0x0A, 0x04, 0x00, 0x00, 0x00, 0x42]);
    }

    #[test]
    fn monotonic_dts_tracker_handles_zero_bframes_and_duplicate_pts() {
        let mut tracker = MonotonicDtsTracker::new(0, 16_666);
        tracker.record_input_pts(ClockUs(100));
        tracker.record_input_pts(ClockUs(100));
        let d0 = tracker.next_dts(ClockUs(100), None);
        let d1 = tracker.next_dts(ClockUs(100), None);
        assert_eq!(d0, ClockUs(100));
        assert!(d1 > d0);
    }

    #[test]
    fn monotonic_dts_tracker_preserves_dts_le_pts_on_vfr_hitches_and_b_pyramid() {
        // Hierarchical B-pyramid with R = 3 (display: I0 b1 B2 b3 P4 b5 B6 b7 P8)
        // under severe VFR hitches (1ms bursts mixed with 500ms & 700ms stalls).
        let input_pts = [
            0i64, 1_000, 2_000, 502_000, // 500ms hitch before b3
            503_000, 504_000, 1_204_000, // 700ms hitch before B6
            1_205_000, 1_206_000,
        ];
        // Decode order for R = 3 B-pyramid: I0, P4, B2, b1, b3, P8, B6, b5, b7
        let decode_indices = [0usize, 4, 2, 1, 3, 8, 6, 5, 7];

        let mut tracker = MonotonicDtsTracker::new(3, 16_666);
        for &pts in &input_pts {
            tracker.record_input_pts(ClockUs(pts));
        }

        let mut prev_dts: Option<ClockUs> = None;
        for idx in decode_indices {
            let pts = ClockUs(input_pts[idx]);
            let dts = tracker.next_dts(pts, None);
            assert!(
                dts <= pts,
                "VFR B-pyramid invariant broken: dts ({dts}) > pts ({pts}) at display frame {idx}"
            );
            if let Some(prev) = prev_dts {
                assert!(
                    dts > prev,
                    "DTS must remain strictly monotonic: prev={prev}, cur={dts}"
                );
            }
            prev_dts = Some(dts);
        }

        // Verify reset() allows clean reuse across streams.
        tracker.reset();
        tracker.record_input_pts(ClockUs(10_000));
        let d0 = tracker.next_dts(ClockUs(10_000), None);
        assert!(d0 <= ClockUs(10_000));
    }

    #[test]
    fn hmft_input_pool_size_always_exceeds_b_frames_plus_four() {
        for bf in 0..=4u8 {
            assert!(hmft_input_pool_size(bf) >= usize::from(bf) + 4);
        }
    }
}
