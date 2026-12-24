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

/// Packs a `(high, low)` pair of `u32` values into a `u64` attribute matching Media
/// Foundation's `MFSetAttributeSize` / `MFSetAttributeRatio` convention.
#[inline]
pub const fn pack_u32_pair(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | (low as u64)
}

/// Tracks submitted display timestamps and synthesizes strictly monotonic decoding
/// timestamps (`dts_us <= pts_us`) across both non-reordered streams and B-frame reordering.
///
/// Used by both `MfHmftEncoder` (when vendor MFTs omit `MFSampleExtension_DecodeTimestamp`)
/// and `NvencNativeEncoder` (since `NV_ENC_LOCK_BITSTREAM` reports only PTS).
#[derive(Debug, Clone)]
pub struct MonotonicDtsTracker {
    reorder_frames: u8,
    nominal_frame_duration_us: u32,
    input_pts_queue: VecDeque<ClockUs>,
    last_dts: Option<ClockUs>,
}

impl MonotonicDtsTracker {
    /// Creates a new tracker for a stream with `reorder_frames` B-frame reorder depth and
    /// `nominal_frame_duration_us` nominal frame spacing.
    pub fn new(reorder_frames: u8, nominal_frame_duration_us: u32) -> Self {
        Self {
            reorder_frames,
            nominal_frame_duration_us: nominal_frame_duration_us.max(1),
            input_pts_queue: VecDeque::new(),
            last_dts: None,
        }
    }

    /// Records the presentation timestamp of one newly submitted input frame.
    pub fn record_input_pts(&mut self, pts_us: ClockUs) {
        self.input_pts_queue.push_back(pts_us);
    }

    /// Produces the next strictly monotonic decoding timestamp for an output packet with
    /// presentation timestamp `output_pts_us` and optional driver-provided `vendor_dts_hint`.
    pub fn next_dts(
        &mut self,
        output_pts_us: ClockUs,
        vendor_dts_hint: Option<ClockUs>,
    ) -> ClockUs {
        let queued_pts = self.input_pts_queue.pop_front();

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
            let offset_us = i64::from(self.reorder_frames)
                .saturating_mul(i64::from(self.nominal_frame_duration_us));
            let base = queued_pts.unwrap_or_else(|| match self.last_dts {
                Some(prev) => ClockUs(
                    prev.0
                        .saturating_add(i64::from(self.nominal_frame_duration_us))
                        .saturating_add(offset_us),
                ),
                None => output_pts_us,
            });
            let shifted = ClockUs(base.0.saturating_sub(offset_us));
            if shifted > output_pts_us {
                output_pts_us
            } else {
                shifted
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
        self.input_pts_queue.clear();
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
    use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Multithread, ID3D11Texture2D};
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
        IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFTransform, METransformDrainComplete,
        METransformHaveOutput, METransformNeedInput, MF_E_NO_EVENTS_AVAILABLE, MF_E_NOTACCEPTING,
        MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_EVENT_FLAG_NO_WAIT,
        MF_EVENT_FLAG_NONE, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
        MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_MPEG2_PROFILE,
        MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK,
        MF_VERSION, MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType,
        MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFSTARTUP_NOSOCKET,
        MFSampleExtension_CleanPoint, MFSampleExtension_DecodeTimestamp, MFShutdown, MFStartup,
        MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE,
        MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_HARDWARE_VENDOR_ID_Attribute,
        MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
        MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
        MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
        MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_AV1, MFVideoFormat_H264,
        MFVideoFormat_HEVC, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
        eAVEncCommonRateControlMode_CBR, eAVEncCommonRateControlMode_PeakConstrainedVBR,
        eAVEncCommonRateControlMode_Quality, eAVEncCommonRateControlMode_UnconstrainedVBR,
        eAVEncH264VProfile_High, eAVEncH264VProfile_Main, eAVEncH265VProfile_Main_420_8,
        eAVEncH265VProfile_Main_420_10,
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
        hns_to_clock_us, hns_to_duration_us, pack_hmft_video_encode_qp, pack_u32_pair,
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
            let flags = MFT_ENUM_FLAG(
                MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_ASYNCMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0,
            );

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

    /// Universal zero-copy Windows Media Foundation Hardware MFT video encoder.
    ///
    /// Supports NVIDIA, AMD, and Intel hardware encoder MFTs across H.264, HEVC, and AV1
    /// via `IMFDXGIDeviceManager`, `IMFTransform`, and `ICodecAPI`.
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
        extradata: CodecExtradata,
        dts_tracker: MonotonicDtsTracker,
        event_gen: Option<IMFMediaEventGenerator>,
        codec_api: Option<ICodecAPI>,
        transform: IMFTransform,
        _dxgi_manager: IMFDXGIDeviceManager,
        _device: ID3D11Device,
        _mf_guard: MfStartupGuard,
    }

    // SAFETY: D3D11 multithread protection is enabled on `_device` during initialization, and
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
            let mf_guard = MfStartupGuard::new()?;

            // Enable D3D11 multithread protection so MF worker threads can share textures safely.
            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                unsafe {
                    let _ = mt.SetMultithreadProtected(true);
                }
            }

            let device_vendor = query_d3d11_device_vendor(&device);
            let mfts = EnumeratedMfts::enumerate_hardware_encoders(cfg.codec)?;
            let activate =
                select_matching_activate(mfts.as_slice(), device_vendor).ok_or_else(|| {
                    RetraceError::Unsupported(format!(
                        "no hardware Media Foundation encoder MFT found for {}",
                        cfg.codec
                    ))
                })?;

            let transform: IMFTransform = unsafe {
                activate
                    .ActivateObject()
                    .map_err(|e| map_mf_err("IMFActivate::ActivateObject(IMFTransform)", e))?
            };

            // Unlock asynchronous hardware MFTs (required by virtually all modern GPU HMFTs).
            let event_gen = unlock_async_mft(&transform)?;

            // Create and attach IMFDXGIDeviceManager for zero-copy D3D11 texture input.
            let mut reset_token = 0u32;
            let mut manager_opt: Option<IMFDXGIDeviceManager> = None;
            unsafe {
                MFCreateDXGIDeviceManager(&mut reset_token, &mut manager_opt)
                    .map_err(|e| map_mf_err("MFCreateDXGIDeviceManager", e))?;
            }
            let dxgi_manager = manager_opt.ok_or_else(|| {
                RetraceError::Encoder("MFCreateDXGIDeviceManager returned null".into())
            })?;
            unsafe {
                dxgi_manager
                    .ResetDevice(&device, reset_token)
                    .map_err(|e| map_mf_err("IMFDXGIDeviceManager::ResetDevice", e))?;
                transform
                    .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, dxgi_manager.as_raw() as usize)
                    .map_err(|e| map_mf_err("IMFTransform::ProcessMessage(SET_D3D_MANAGER)", e))?;
            }

            let (input_stream_id, output_stream_id) = resolve_stream_ids(&transform)?;
            let effective_b_frames = if cfg.hmft.low_latency {
                0
            } else {
                cfg.hmft.b_frames
            };
            let gop_frames =
                compute_gop_frames(params.fps_num, params.fps_den, cfg.keyframe_interval_secs);

            // Configure ICodecAPI properties before setting output/input media types.
            let codec_api: Option<ICodecAPI> = transform.cast().ok();
            if let Some(ref api) = codec_api {
                configure_codec_api(api, cfg, gop_frames, effective_b_frames);
            }

            // Media Foundation video encoders require setting output type BEFORE input type.
            let out_type = build_output_media_type(cfg, params)?;
            unsafe {
                transform
                    .SetOutputType(output_stream_id, &out_type, 0)
                    .map_err(|e| map_mf_err("IMFTransform::SetOutputType", e))?;
            }

            let in_type = build_input_media_type(params)?;
            unsafe {
                transform
                    .SetInputType(input_stream_id, &in_type, 0)
                    .map_err(|e| map_mf_err("IMFTransform::SetInputType", e))?;
            }

            // Re-apply ICodecAPI settings after media types in case driver resets defaults.
            if let Some(ref api) = codec_api {
                configure_codec_api(api, cfg, gop_frames, effective_b_frames);
            }

            let out_info = unsafe {
                transform
                    .GetOutputStreamInfo(output_stream_id)
                    .map_err(|e| map_mf_err("IMFTransform::GetOutputStreamInfo", e))?
            };
            let provides_mask = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
                | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
            let mft_provides_samples = (out_info.dwFlags & provides_mask) != 0;
            let min_output_buffer_size = out_info.cbSize.max(64 * 1024);

            unsafe {
                transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                    .map_err(|e| map_mf_err("IMFTransform::ProcessMessage(BEGIN_STREAMING)", e))?;
                transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                    .map_err(|e| map_mf_err("IMFTransform::ProcessMessage(START_OF_STREAM)", e))?;
            }

            let initial_header =
                read_sequence_header_from_mft(&transform, output_stream_id).unwrap_or_default();
            let extradata = CodecExtradata::new(
                cfg.codec,
                params.width,
                params.height,
                params.fps_num,
                params.fps_den,
                initial_header,
            );

            let nominal_duration_us = params.nominal_frame_duration_us();
            Ok(Self {
                codec: cfg.codec,
                width: params.width,
                height: params.height,
                nominal_duration_us,
                input_stream_id,
                output_stream_id,
                mft_provides_samples,
                min_output_buffer_size,
                pending_keyframe: false,
                pending_need_input_tokens: 0,
                extradata,
                dts_tracker: MonotonicDtsTracker::new(effective_b_frames, nominal_duration_us),
                event_gen,
                codec_api,
                transform,
                _dxgi_manager: dxgi_manager,
                _device: device,
                _mf_guard: mf_guard,
            })
        }

        fn build_input_sample(&self, frame: &VideoFrame) -> Result<IMFSample, RetraceError> {
            let buffer: IMFMediaBuffer = match &frame.surface {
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
                    // the duration of `frame`, and `MFCreateDXGISurfaceBuffer` AddRefs it.
                    let texture = unsafe {
                        ID3D11Texture2D::from_raw_borrowed(&raw_ptr).ok_or_else(|| {
                            RetraceError::InvalidArgument(
                                "failed to borrow ID3D11Texture2D from NativeSurfaceHandle".into(),
                            )
                        })?
                    };
                    let unk: IUnknown = texture
                        .cast()
                        .map_err(|e| map_mf_err("ID3D11Texture2D::cast::<IUnknown>", e))?;
                    let buf = unsafe {
                        MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &unk, 0, false)
                            .map_err(|e| map_mf_err("MFCreateDXGISurfaceBuffer", e))?
                    };
                    if let Ok(buf2d) = buf.cast::<IMF2DBuffer>()
                        && let Ok(len) = unsafe { buf2d.GetContiguousLength() }
                    {
                        let _ = unsafe { buf.SetCurrentLength(len) };
                    }
                    buf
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
                            .map_err(|e| map_mf_err("MFCreateMemoryBuffer", e))?
                    };
                    unsafe {
                        let mut dst: *mut u8 = ptr::null_mut();
                        buf.Lock(&mut dst, None, None)
                            .map_err(|e| map_mf_err("IMFMediaBuffer::Lock", e))?;
                        ptr::copy_nonoverlapping(bytes.as_ptr(), dst, expected);
                        let unlock_res = buf.Unlock();
                        unlock_res.map_err(|e| map_mf_err("IMFMediaBuffer::Unlock", e))?;
                        buf.SetCurrentLength(expected as u32)
                            .map_err(|e| map_mf_err("IMFMediaBuffer::SetCurrentLength", e))?;
                    }
                    buf
                }
                FrameSurface::Synthetic => {
                    return Err(RetraceError::InvalidArgument(
                        "MfHmftEncoder cannot encode FrameSurface::Synthetic".into(),
                    ));
                }
            };

            let sample = unsafe { MFCreateSample().map_err(|e| map_mf_err("MFCreateSample", e))? };
            let duration_us = if frame.duration_us == 0 {
                self.nominal_duration_us
            } else {
                frame.duration_us
            };
            unsafe {
                sample
                    .AddBuffer(&buffer)
                    .map_err(|e| map_mf_err("IMFSample::AddBuffer", e))?;
                sample
                    .SetSampleTime(clock_us_to_hns(frame.pts_us))
                    .map_err(|e| map_mf_err("IMFSample::SetSampleTime", e))?;
                sample
                    .SetSampleDuration(duration_us_to_hns(duration_us))
                    .map_err(|e| map_mf_err("IMFSample::SetSampleDuration", e))?;
            }
            Ok(sample)
        }

        fn apply_force_keyframe_if_needed(&mut self, force_keyframe: bool) {
            if !(force_keyframe || self.pending_keyframe) {
                return;
            }
            self.pending_keyframe = false;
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
                        unsafe { MFCreateSample().map_err(|e| map_mf_err("MFCreateSample", e))? };
                    let buf = unsafe {
                        MFCreateMemoryBuffer(self.min_output_buffer_size)
                            .map_err(|e| map_mf_err("MFCreateMemoryBuffer(output)", e))?
                    };
                    unsafe {
                        sample
                            .AddBuffer(&buf)
                            .map_err(|e| map_mf_err("IMFSample::AddBuffer(output)", e))?;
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

                let res = unsafe { self.transform.ProcessOutput(0, &mut out_buf, &mut status) };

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
                    Err(e) => return Err(map_mf_err("IMFTransform::ProcessOutput", e)),
                }
            }
            Err(RetraceError::Encoder(
                "HMFT repeated MF_E_TRANSFORM_STREAM_CHANGE without producing output".into(),
            ))
        }

        fn handle_stream_change(&mut self) -> Result<(), RetraceError> {
            let new_type = unsafe {
                self.transform
                    .GetOutputAvailableType(self.output_stream_id, 0)
                    .map_err(|e| map_mf_err("IMFTransform::GetOutputAvailableType", e))?
            };
            unsafe {
                self.transform
                    .SetOutputType(self.output_stream_id, &new_type, 0)
                    .map_err(|e| map_mf_err("IMFTransform::SetOutputType(stream_change)", e))?;
            }
            if let Ok(info) = unsafe { self.transform.GetOutputStreamInfo(self.output_stream_id) } {
                let provides_mask = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                    as u32;
                self.mft_provides_samples = (info.dwFlags & provides_mask) != 0;
                self.min_output_buffer_size = info.cbSize.max(64 * 1024);
            }
            if let Some(header) =
                read_sequence_header_from_mft(&self.transform, self.output_stream_id)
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
                    .map_err(|e| map_mf_err("IMFSample::ConvertToContiguousBuffer", e))?
            };
            let bytes: Arc<[u8]> = unsafe {
                let mut ptr_data: *mut u8 = ptr::null_mut();
                let mut cur_len: u32 = 0;
                buffer
                    .Lock(&mut ptr_data, None, Some(&mut cur_len))
                    .map_err(|e| map_mf_err("IMFMediaBuffer::Lock(output)", e))?;
                let slice_bytes = if cur_len == 0 || ptr_data.is_null() {
                    &[][..]
                } else {
                    slice::from_raw_parts(ptr_data, cur_len as usize)
                };
                let owned: Arc<[u8]> = Arc::from(slice_bytes);
                let unlock_res = buffer.Unlock();
                unlock_res.map_err(|e| map_mf_err("IMFMediaBuffer::Unlock(output)", e))?;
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
                    Err(e) => return Err(map_mf_err("IMFMediaEventGenerator::GetEvent", e)),
                };
                let ev_type = unsafe {
                    event
                        .GetType()
                        .map_err(|e| map_mf_err("IMFMediaEvent::GetType", e))?
                };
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
            let sample = self.build_input_sample(frame)?;
            self.apply_force_keyframe_if_needed(force_keyframe);
            self.dts_tracker.record_input_pts(frame.pts_us);

            let mut packets = Vec::new();

            if let Some(eg) = self.event_gen.clone() {
                // Async MFT protocol: consume a cached METransformNeedInput token if we already
                // received one during an earlier drain; otherwise pump events until one arrives,
                // draining any METransformHaveOutput first so the driver cannot stall.
                let mut pumps = 0usize;
                while self.pending_need_input_tokens == 0 && pumps < MAX_ASYNC_EVENT_PUMPS {
                    pumps += 1;
                    let event = unsafe {
                        eg.GetEvent(MF_EVENT_FLAG_NONE)
                            .map_err(|e| map_mf_err("IMFMediaEventGenerator::GetEvent", e))?
                    };
                    let ev_type = unsafe {
                        event
                            .GetType()
                            .map_err(|e| map_mf_err("IMFMediaEvent::GetType", e))?
                    };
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
                    return Err(RetraceError::Encoder(
                        "async HMFT did not signal METransformNeedInput within event budget".into(),
                    ));
                }
                self.pending_need_input_tokens -= 1;
                unsafe {
                    self.transform
                        .ProcessInput(self.input_stream_id, &sample, 0)
                        .map_err(|e| map_mf_err("IMFTransform::ProcessInput", e))?;
                }
                self.drain_async_available_outputs(&mut packets)?;
            } else {
                // Synchronous MFT protocol.
                let input_res = unsafe {
                    self.transform
                        .ProcessInput(self.input_stream_id, &sample, 0)
                };
                match input_res {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_NOTACCEPTING => {
                        while let Some(pkt) = self.drain_one_output_sample()? {
                            packets.push(pkt);
                        }
                        unsafe {
                            self.transform
                                .ProcessInput(self.input_stream_id, &sample, 0)
                                .map_err(|e2| {
                                    map_mf_err("IMFTransform::ProcessInput(retry)", e2)
                                })?;
                        }
                    }
                    Err(e) => return Err(map_mf_err("IMFTransform::ProcessInput", e)),
                }

                while let Some(pkt) = self.drain_one_output_sample()? {
                    packets.push(pkt);
                }
            }

            Ok(packets)
        }

        fn flush(&mut self) -> Result<Vec<EncodedVideoPacket>, RetraceError> {
            unsafe {
                let _ = self
                    .transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                self.transform
                    .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)
                    .map_err(|e| map_mf_err("IMFTransform::ProcessMessage(DRAIN)", e))?;
            }

            let mut packets = Vec::new();
            if let Some(eg) = self.event_gen.clone() {
                for _ in 0..MAX_ASYNC_EVENT_PUMPS {
                    let event = match unsafe { eg.GetEvent(MF_EVENT_FLAG_NONE) } {
                        Ok(ev) => ev,
                        Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                        Err(e) => {
                            return Err(map_mf_err("IMFMediaEventGenerator::GetEvent(drain)", e));
                        }
                    };
                    let ev_type = unsafe {
                        event
                            .GetType()
                            .map_err(|e| map_mf_err("IMFMediaEvent::GetType(drain)", e))?
                    };
                    if ev_type == METransformHaveOutput.0 as u32 {
                        if let Some(pkt) = self.drain_one_output_sample()? {
                            packets.push(pkt);
                        }
                    } else if ev_type == METransformDrainComplete.0 as u32 {
                        break;
                    }
                }
            } else {
                while let Some(pkt) = self.drain_one_output_sample()? {
                    packets.push(pkt);
                }
            }

            self.pending_need_input_tokens = 0;
            self.dts_tracker.reset();
            Ok(packets)
        }
    }

    impl Drop for MfHmftEncoder {
        fn drop(&mut self) {
            unsafe {
                let _ = self
                    .transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            }
        }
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

    fn select_matching_activate(
        activates: &[IMFActivate],
        preferred_vendor: GpuVendor,
    ) -> Option<&IMFActivate> {
        if activates.is_empty() {
            return None;
        }
        if preferred_vendor != GpuVendor::Unknown {
            for act in activates {
                if let Ok(attrs) = act.cast::<IMFAttributes>() {
                    let vendor =
                        read_mf_string_attr(&attrs, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute)
                            .map(|s| parse_hmft_vendor_id(&s))
                            .filter(|&v| v != GpuVendor::Unknown)
                            .or_else(|| {
                                read_mf_string_attr(&attrs, &MFT_FRIENDLY_NAME_Attribute)
                                    .map(|s| infer_vendor_from_mft_name(&s))
                            })
                            .unwrap_or(GpuVendor::Unknown);
                    if vendor == preferred_vendor {
                        return Some(act);
                    }
                }
            }
        }
        activates.first()
    }

    fn unlock_async_mft(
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
                    map_mf_err("IMFAttributes::SetUINT32(MF_TRANSFORM_ASYNC_UNLOCK)", e)
                })?;
        }
        let eg: IMFMediaEventGenerator = transform
            .cast()
            .map_err(|e| map_mf_err("IMFTransform::cast::<IMFMediaEventGenerator>", e))?;
        Ok(Some(eg))
    }

    fn resolve_stream_ids(transform: &IMFTransform) -> Result<(u32, u32), RetraceError> {
        let mut in_ids = [0u32; 1];
        let mut out_ids = [0u32; 1];
        match unsafe { transform.GetStreamIDs(&mut in_ids, &mut out_ids) } {
            Ok(()) => Ok((in_ids[0], out_ids[0])),
            Err(e) if e.code() == E_NOTIMPL => Ok((0, 0)),
            Err(e) => Err(map_mf_err("IMFTransform::GetStreamIDs", e)),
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
                Some(eAVEncH265VProfile_Main_420_10.0 as u32)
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
}
