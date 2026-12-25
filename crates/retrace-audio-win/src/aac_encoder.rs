//! Windows Media Foundation AAC-LC audio encoder (`CLSID_AACMFTEncoder` / `MFT_CATEGORY_AUDIO_ENCODER`)
//! and platform-independent ISO 14496-3 `AudioSpecificConfig` & PCM16 conversion helpers.
//!
//! Pure formatting, timestamp, bitrate-snapping, and `AudioSpecificConfig` helpers compile
//! on all platforms for native Linux TDD. `AacTrackEncoder` is gated behind `#[cfg(windows)]`
//! and performs RAII `IMFShutdown` + `MFShutdown` cleanup on drop.

use retrace_core::ClockUs;

use crate::mixer::AAC_FRAME_SAMPLES;

/// Standard average bytes-per-second rates universally accepted by Windows inbox Media Foundation
/// AAC Encoder MFT for stereo 44.1 kHz and 48 kHz audio (96, 128, 160, and 192 kbps).
const MF_AAC_SUPPORTED_AVG_BYTES_PER_SEC: [u32; 4] = [12_000, 16_000, 20_000, 24_000];

/// Byte size of the `HEAACWAVEINFO` prefix prepended to `AudioSpecificConfig` inside
/// Media Foundation's `MF_MT_USER_DATA` blob for `MFAudioFormat_AAC`.
const MF_AAC_HEAACWAVEINFO_PREFIX_LEN: usize = 12;

/// Builds a 2-byte ISO 14496-3 AAC-LC `AudioSpecificConfig` header for `sample_rate` and `channels`.
///
/// For 48 kHz stereo AAC-LC (Audio Object Type 2, sampling frequency index 3, channel config 2),
/// this produces `[0x11, 0x90]`. For 44.1 kHz stereo AAC-LC, this produces `[0x12, 0x10]`.
pub fn build_aac_lc_audio_specific_config(sample_rate: u32, channels: u16) -> [u8; 2] {
    const FREQ_TABLE: [u32; 13] = [
        96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
        8_000, 7_350,
    ];
    let freq_idx = FREQ_TABLE
        .iter()
        .position(|&f| f == sample_rate)
        .unwrap_or(3) as u16; // default 48 kHz
    let ch_cfg = channels.clamp(1, 7);
    let audio_object_type: u16 = 2; // AAC-LC
    let asc: u16 = (audio_object_type << 11) | (freq_idx << 7) | (ch_cfg << 3);
    asc.to_be_bytes()
}

/// Extracts ISO 14496-3 `AudioSpecificConfig` extradata from Media Foundation's `MF_MT_USER_DATA`
/// blob, stripping the 12-byte `HEAACWAVEINFO` prefix when present and falling back to
/// [`build_aac_lc_audio_specific_config`] if the blob is absent or zeroed.
pub fn extract_aac_audio_specific_config(
    mf_user_data: &[u8],
    sample_rate: u32,
    channels: u16,
) -> Vec<u8> {
    if mf_user_data.len() >= MF_AAC_HEAACWAVEINFO_PREFIX_LEN + 2 {
        let asc = &mf_user_data[MF_AAC_HEAACWAVEINFO_PREFIX_LEN..];
        if asc.iter().any(|&b| b != 0) {
            return asc.to_vec();
        }
    } else if mf_user_data.len() == 2 && mf_user_data.iter().any(|&b| b != 0) {
        return mf_user_data.to_vec();
    }
    build_aac_lc_audio_specific_config(sample_rate, channels).to_vec()
}

/// Maps a requested audio bitrate in kbps onto the nearest byte rate universally supported by
/// Windows Media Foundation's inbox stereo AAC Encoder MFT (`96`, `128`, `160`, or `192` kbps).
pub fn nearest_mf_aac_avg_bytes_per_sec(bitrate_kbps: u32) -> u32 {
    let target_bytes_per_sec = bitrate_kbps.saturating_mul(1000) / 8;
    MF_AAC_SUPPORTED_AVG_BYTES_PER_SEC
        .iter()
        .copied()
        .min_by_key(|&candidate| candidate.abs_diff(target_bytes_per_sec))
        .unwrap_or(24_000)
}

/// Converts interleaved stereo `f32` samples in `[-1.0, 1.0]` into little-endian signed 16-bit
/// PCM (`PCM16`) bytes suitable for Media Foundation's AAC Encoder MFT input.
///
/// Non-finite samples (`NaN`, `±inf`) are converted to `0`.
pub fn f32_stereo_to_pcm16_le(samples: &[f32], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(samples.len().saturating_mul(2));
    for &sample in samples {
        let pcm = if sample.is_finite() {
            (sample * 32_768.0)
                .round()
                .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
        } else {
            0i16
        };
        out.extend_from_slice(&pcm.to_le_bytes());
    }
}

/// Returns the rounded nominal duration in microseconds of one 1024-sample AAC-LC frame
/// (e.g. `21_333` us at 48 kHz, `23_220` us at 44.1 kHz).
#[inline]
pub const fn aac_frame_duration_us(sample_rate: u32) -> u32 {
    let sr = if sample_rate == 0 {
        48_000u64
    } else {
        sample_rate as u64
    };
    (((AAC_FRAME_SAMPLES as u64) * 1_000_000) + (sr / 2)) as u32 / (sr as u32)
}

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

#[cfg(windows)]
mod win_impl {
    use std::mem::ManuallyDrop;
    use std::ptr;
    use std::sync::Arc;

    use retrace_core::{ClockUs, EncodedAudioPacket, RetraceError};
    use windows::Win32::Media::MediaFoundation::{
        AACMFTEncoder, IMFActivate, IMFMediaType, IMFSample, IMFShutdown, IMFTransform,
        MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
        MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, MF_MT_AAC_PAYLOAD_TYPE,
        MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
        MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
        MF_MT_USER_DATA, MF_VERSION, MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateMediaType,
        MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Audio, MFSTARTUP_NOSOCKET, MFShutdown,
        MFStartup, MFT_CATEGORY_AUDIO_ENCODER, MFT_ENUM_FLAG_LOCALMFT, MFT_ENUM_FLAG_SORTANDFILTER,
        MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
        MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
        MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
        MFT_REGISTER_TYPE_INFO, MFTEnumEx,
    };
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
    use windows::core::{Error as WinError, Interface};

    use crate::aac_encoder::{
        aac_frame_duration_us, clock_us_to_hns, extract_aac_audio_specific_config,
        f32_stereo_to_pcm16_le, hns_to_clock_us, nearest_mf_aac_avg_bytes_per_sec,
    };
    use crate::mixer::{MIXER_CHANNELS, MixedTrackPcm};

    /// Minimum output sample buffer size allocated when the MFT requires caller-allocated samples.
    const MIN_AAC_OUTPUT_BUFFER_BYTES: u32 = 8192;

    /// AAC-LC Level 2 profile/level indication (`0x29`), standard for <= 48 kHz stereo streams.
    const AAC_LC_PROFILE_LEVEL_2: u32 = 0x29;

    struct MfStartupGuard;

    impl MfStartupGuard {
        fn new() -> Result<Self, RetraceError> {
            unsafe {
                MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
                    .map_err(|e| RetraceError::Audio(format!("MFStartup failed: {e}")))?;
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

    struct AacMftGuard {
        transform: IMFTransform,
        activate: Option<IMFActivate>,
    }

    impl Drop for AacMftGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = self
                    .transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                let _ = self
                    .transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            }
            if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                unsafe {
                    let _ = shutdown.Shutdown();
                }
            }
            if let Some(ref activate) = self.activate {
                unsafe {
                    let _ = activate.ShutdownObject();
                }
            }
        }
    }

    struct EnumeratedAudioMfts {
        activates: Vec<IMFActivate>,
    }

    impl EnumeratedAudioMfts {
        fn enumerate_aac_encoders() -> Result<Self, RetraceError> {
            let output_type = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Audio,
                guidSubtype: MFAudioFormat_AAC,
            };
            let flags =
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER;
            let mut raw_ptr: *mut Option<IMFActivate> = ptr::null_mut();
            let mut count = 0u32;

            unsafe {
                MFTEnumEx(
                    MFT_CATEGORY_AUDIO_ENCODER,
                    flags,
                    None,
                    Some(&output_type),
                    &mut raw_ptr,
                    &mut count,
                )
                .map_err(|e| RetraceError::Audio(format!("MFTEnumEx(AAC) failed: {e}")))?;
            }

            let mut activates = Vec::with_capacity(count as usize);
            if !raw_ptr.is_null() {
                unsafe {
                    let slice = std::slice::from_raw_parts_mut(raw_ptr, count as usize);
                    for slot in slice {
                        if let Some(act) = slot.take() {
                            activates.push(act);
                        }
                    }
                    CoTaskMemFree(Some(raw_ptr.cast()));
                }
            }

            Ok(Self { activates })
        }
    }

    fn map_audio_mf_err(op: &str, err: WinError) -> RetraceError {
        RetraceError::Audio(format!("{op} failed: {err}"))
    }

    fn instantiate_aac_mft() -> Result<AacMftGuard, RetraceError> {
        if let Ok(found) = EnumeratedAudioMfts::enumerate_aac_encoders() {
            for activate in found.activates {
                match unsafe { activate.ActivateObject::<IMFTransform>() } {
                    Ok(transform) => {
                        return Ok(AacMftGuard {
                            transform,
                            activate: Some(activate),
                        });
                    }
                    Err(err) => {
                        tracing::debug!(%err, "MFTEnumEx AAC candidate ActivateObject failed; trying next");
                    }
                }
            }
        }

        let transform: IMFTransform = unsafe {
            CoCreateInstance(&AACMFTEncoder, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| map_audio_mf_err("CoCreateInstance(CLSID_AACMFTEncoder)", e))?
        };
        Ok(AacMftGuard {
            transform,
            activate: None,
        })
    }

    fn build_aac_output_type(
        sample_rate: u32,
        channels: u16,
        avg_bytes_per_sec: u32,
    ) -> Result<IMFMediaType, RetraceError> {
        let out_type = unsafe {
            MFCreateMediaType().map_err(|e| map_audio_mf_err("MFCreateMediaType(output)", e))?
        };
        unsafe {
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                .map_err(|e| map_audio_mf_err("SetGUID(MF_MT_MAJOR_TYPE)", e))?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)
                .map_err(|e| map_audio_mf_err("SetGUID(MF_MT_SUBTYPE)", e))?;
            out_type
                .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
                .map_err(|e| map_audio_mf_err("SetUINT32(MF_MT_AUDIO_BITS_PER_SAMPLE)", e))?;
            out_type
                .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate)
                .map_err(|e| map_audio_mf_err("SetUINT32(MF_MT_AUDIO_SAMPLES_PER_SECOND)", e))?;
            out_type
                .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(channels))
                .map_err(|e| map_audio_mf_err("SetUINT32(MF_MT_AUDIO_NUM_CHANNELS)", e))?;
            out_type
                .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, avg_bytes_per_sec)
                .map_err(|e| map_audio_mf_err("SetUINT32(MF_MT_AUDIO_AVG_BYTES_PER_SECOND)", e))?;
            // Payload type 0 = raw AAC frames (no ADTS header) for fMP4/MKV muxing.
            out_type
                .SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)
                .map_err(|e| map_audio_mf_err("SetUINT32(MF_MT_AAC_PAYLOAD_TYPE)", e))?;
            out_type
                .SetUINT32(
                    &MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION,
                    AAC_LC_PROFILE_LEVEL_2,
                )
                .map_err(|e| {
                    map_audio_mf_err("SetUINT32(MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION)", e)
                })?;
        }
        Ok(out_type)
    }

    fn build_pcm16_input_type(
        sample_rate: u32,
        channels: u16,
    ) -> Result<IMFMediaType, RetraceError> {
        let block_align = u32::from(channels) * 2;
        let avg_bytes_per_sec = sample_rate.saturating_mul(block_align);
        let in_type = unsafe {
            MFCreateMediaType().map_err(|e| map_audio_mf_err("MFCreateMediaType(input)", e))?
        };
        unsafe {
            in_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                .map_err(|e| map_audio_mf_err("SetGUID(input major)", e))?;
            in_type
                .SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)
                .map_err(|e| map_audio_mf_err("SetGUID(input subtype)", e))?;
            in_type
                .SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)
                .map_err(|e| map_audio_mf_err("SetUINT32(input bits)", e))?;
            in_type
                .SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sample_rate)
                .map_err(|e| map_audio_mf_err("SetUINT32(input sample_rate)", e))?;
            in_type
                .SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(channels))
                .map_err(|e| map_audio_mf_err("SetUINT32(input channels)", e))?;
            in_type
                .SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)
                .map_err(|e| map_audio_mf_err("SetUINT32(input block_align)", e))?;
            in_type
                .SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, avg_bytes_per_sec)
                .map_err(|e| map_audio_mf_err("SetUINT32(input avg_bytes_per_sec)", e))?;
        }
        Ok(in_type)
    }

    fn query_aac_extradata(
        transform: &IMFTransform,
        output_stream_id: u32,
        sample_rate: u32,
        channels: u16,
    ) -> Arc<[u8]> {
        let mut blob = Vec::new();
        if let Ok(cur_type) = unsafe { transform.GetOutputCurrentType(output_stream_id) }
            && let Ok(blob_len) = unsafe { cur_type.GetBlobSize(&MF_MT_USER_DATA) }
            && blob_len > 0
        {
            let mut raw = vec![0u8; blob_len as usize];
            if unsafe { cur_type.GetBlob(&MF_MT_USER_DATA, &mut raw, None) }.is_ok() {
                blob = raw;
            }
        }
        Arc::from(extract_aac_audio_specific_config(
            &blob,
            sample_rate,
            channels,
        ))
    }

    /// Windows Media Foundation AAC-LC encoder for a single stereo audio track (`0..6`).
    ///
    /// Accepts interleaved stereo `f32` [`MixedTrackPcm`] blocks, converts to PCM16, encodes
    /// raw AAC-LC frames via Windows Media Foundation (`MFT_CATEGORY_AUDIO_ENCODER` /
    /// `CLSID_AACMFTEncoder`), and emits QPC-aligned [`EncodedAudioPacket`]s together with
    /// ISO 14496-3 `AudioSpecificConfig` extradata (e.g. `[0x11, 0x90]` for 48 kHz stereo).
    pub struct AacTrackEncoder {
        track_index: u8,
        sample_rate: u32,
        nominal_frame_duration_us: u32,
        input_stream_id: u32,
        output_stream_id: u32,
        mft_provides_samples: bool,
        min_output_buffer_size: u32,
        last_input_pts_us: ClockUs,
        extradata: Arc<[u8]>,
        pcm_scratch: Vec<u8>,
        // Drop order matters: shut down and release MFT before calling MFShutdown.
        mft_guard: AacMftGuard,
        _mf_guard: MfStartupGuard,
    }

    // SAFETY: All `AacTrackEncoder` methods require `&mut self`, serializing all synchronous COM
    // calls to one thread at a time within an MTA-initialized process.
    unsafe impl Send for AacTrackEncoder {}

    impl AacTrackEncoder {
        /// Initializes a Media Foundation AAC-LC encoder MFT for `track_index` (`0..6`) at
        /// `sample_rate` (`48_000` or `44_100` Hz) and target `bitrate_kbps` (default `192`).
        pub fn new(
            track_index: u8,
            sample_rate: u32,
            bitrate_kbps: u32,
        ) -> Result<Self, RetraceError> {
            if sample_rate != 48_000 && sample_rate != 44_100 {
                return Err(RetraceError::InvalidArgument(format!(
                    "AacTrackEncoder requires 48000 or 44100 Hz sample rate, got {sample_rate}"
                )));
            }

            let mf_guard = MfStartupGuard::new()?;
            let mft_guard = instantiate_aac_mft()?;

            // Query stream IDs (inbox AAC MFT returns E_NOTIMPL for GetStreamIDs, meaning 0 / 0).
            let mut in_id = [0u32; 1];
            let mut out_id = [0u32; 1];
            let (input_stream_id, output_stream_id) =
                match unsafe { mft_guard.transform.GetStreamIDs(&mut in_id, &mut out_id) } {
                    Ok(()) => (in_id[0], out_id[0]),
                    Err(_) => (0, 0),
                };

            // Microsoft's inbox AAC Encoder MFT (CLSID_AACMFTEncoder) requires setting the
            // AAC output media type BEFORE the PCM16 input media type (otherwise SetInputType
            // returns MF_E_TRANSFORM_TYPE_NOT_SET).
            let requested_avg_bps = bitrate_kbps.saturating_mul(1000) / 8;
            let snapped_avg_bps = nearest_mf_aac_avg_bytes_per_sec(bitrate_kbps);
            let out_type = build_aac_output_type(sample_rate, MIXER_CHANNELS, requested_avg_bps)?;
            if let Err(first_err) = unsafe {
                mft_guard
                    .transform
                    .SetOutputType(output_stream_id, &out_type, 0)
            } {
                if snapped_avg_bps == requested_avg_bps {
                    return Err(map_audio_mf_err(
                        "IMFTransform::SetOutputType(AAC)",
                        first_err,
                    ));
                }
                tracing::debug!(
                    requested_kbps = bitrate_kbps,
                    fallback_kbps = (snapped_avg_bps * 8) / 1000,
                    %first_err,
                    "MF AAC encoder rejected custom bitrate; snapping to standard MF AAC bitrate"
                );
                let fallback_type =
                    build_aac_output_type(sample_rate, MIXER_CHANNELS, snapped_avg_bps)?;
                unsafe {
                    mft_guard
                        .transform
                        .SetOutputType(output_stream_id, &fallback_type, 0)
                        .map_err(|e| {
                            map_audio_mf_err("IMFTransform::SetOutputType(AAC fallback)", e)
                        })?;
                }
            }

            let input_type = build_pcm16_input_type(sample_rate, MIXER_CHANNELS)?;
            unsafe {
                mft_guard
                    .transform
                    .SetInputType(input_stream_id, &input_type, 0)
                    .map_err(|e| map_audio_mf_err("IMFTransform::SetInputType(PCM16)", e))?;
            }

            let extradata = query_aac_extradata(
                &mft_guard.transform,
                output_stream_id,
                sample_rate,
                MIXER_CHANNELS,
            );

            let out_info = unsafe {
                mft_guard
                    .transform
                    .GetOutputStreamInfo(output_stream_id)
                    .map_err(|e| map_audio_mf_err("IMFTransform::GetOutputStreamInfo", e))?
            };
            let mft_provides_samples = (out_info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32))
                != 0;
            let min_output_buffer_size = out_info.cbSize.max(MIN_AAC_OUTPUT_BUFFER_BYTES);

            unsafe {
                mft_guard
                    .transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                    .map_err(|e| map_audio_mf_err("ProcessMessage(BEGIN_STREAMING)", e))?;
                mft_guard
                    .transform
                    .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                    .map_err(|e| map_audio_mf_err("ProcessMessage(START_OF_STREAM)", e))?;
            }

            Ok(Self {
                track_index,
                sample_rate,
                nominal_frame_duration_us: aac_frame_duration_us(sample_rate),
                input_stream_id,
                output_stream_id,
                mft_provides_samples,
                min_output_buffer_size,
                last_input_pts_us: ClockUs::ZERO,
                extradata,
                pcm_scratch: Vec::with_capacity(4096),
                mft_guard,
                _mf_guard: mf_guard,
            })
        }

        /// Returns the zero-based track index (`0..6`) tagged on emitted packets.
        #[inline]
        pub const fn track_index(&self) -> u8 {
            self.track_index
        }

        /// Returns the ISO 14496-3 `AudioSpecificConfig` extradata bytes for container muxing.
        #[inline]
        pub fn extradata(&self) -> Arc<[u8]> {
            Arc::clone(&self.extradata)
        }

        /// Encodes one stereo `f32` [`MixedTrackPcm`] block and returns zero or more compressed
        /// raw AAC-LC packets aligned to [`ClockUs`].
        pub fn encode_block(
            &mut self,
            block: &MixedTrackPcm,
        ) -> Result<Vec<EncodedAudioPacket>, RetraceError> {
            if block.samples.is_empty() {
                return Ok(Vec::new());
            }

            f32_stereo_to_pcm16_le(&block.samples, &mut self.pcm_scratch);
            let byte_len = u32::try_from(self.pcm_scratch.len()).map_err(|_| {
                RetraceError::Audio("audio PCM block exceeds u32::MAX bytes".into())
            })?;
            let frames = (block.samples.len() / usize::from(MIXER_CHANNELS)) as u64;
            let duration_us = ((frames * 1_000_000) / u64::from(self.sample_rate))
                .max(1)
                .min(u64::from(u32::MAX)) as u32;

            let sample = self.build_pcm_sample(byte_len, block.pts_us, duration_us)?;
            self.last_input_pts_us = block.pts_us;

            let mut packets = Vec::new();
            match unsafe {
                self.mft_guard
                    .transform
                    .ProcessInput(self.input_stream_id, &sample, 0)
            } {
                Ok(()) => {}
                Err(err) if err.code() == MF_E_NOTACCEPTING => {
                    self.drain_available_outputs(&mut packets)?;
                    unsafe {
                        self.mft_guard
                            .transform
                            .ProcessInput(self.input_stream_id, &sample, 0)
                            .map_err(|e| {
                                map_audio_mf_err("IMFTransform::ProcessInput(retry)", e)
                            })?;
                    }
                }
                Err(err) => {
                    return Err(map_audio_mf_err("IMFTransform::ProcessInput(AAC)", err));
                }
            }

            self.drain_available_outputs(&mut packets)?;
            Ok(packets)
        }

        /// Drains any buffered AAC-LC frames at end of stream (`MFT_MESSAGE_COMMAND_DRAIN`).
        pub fn flush(&mut self) -> Result<Vec<EncodedAudioPacket>, RetraceError> {
            unsafe {
                self.mft_guard
                    .transform
                    .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)
                    .map_err(|e| map_audio_mf_err("ProcessMessage(COMMAND_DRAIN)", e))?;
            }
            let mut packets = Vec::new();
            self.drain_available_outputs(&mut packets)?;
            Ok(packets)
        }

        fn build_pcm_sample(
            &self,
            byte_len: u32,
            pts_us: ClockUs,
            duration_us: u32,
        ) -> Result<IMFSample, RetraceError> {
            let buffer = unsafe {
                MFCreateMemoryBuffer(byte_len)
                    .map_err(|e| map_audio_mf_err("MFCreateMemoryBuffer(PCM16)", e))?
            };
            unsafe {
                let mut dst: *mut u8 = ptr::null_mut();
                buffer
                    .Lock(&mut dst, None, None)
                    .map_err(|e| map_audio_mf_err("IMFMediaBuffer::Lock(input)", e))?;
                ptr::copy_nonoverlapping(self.pcm_scratch.as_ptr(), dst, byte_len as usize);
                let unlock_res = buffer.Unlock();
                unlock_res.map_err(|e| map_audio_mf_err("IMFMediaBuffer::Unlock(input)", e))?;
                buffer
                    .SetCurrentLength(byte_len)
                    .map_err(|e| map_audio_mf_err("IMFMediaBuffer::SetCurrentLength", e))?;
            }

            let sample = unsafe {
                MFCreateSample().map_err(|e| map_audio_mf_err("MFCreateSample(input)", e))?
            };
            unsafe {
                sample
                    .AddBuffer(&buffer)
                    .map_err(|e| map_audio_mf_err("IMFSample::AddBuffer(input)", e))?;
                sample
                    .SetSampleTime(clock_us_to_hns(pts_us))
                    .map_err(|e| map_audio_mf_err("IMFSample::SetSampleTime", e))?;
                sample
                    .SetSampleDuration((i64::from(duration_us)).saturating_mul(10))
                    .map_err(|e| map_audio_mf_err("IMFSample::SetSampleDuration", e))?;
            }
            Ok(sample)
        }

        fn drain_available_outputs(
            &mut self,
            out_packets: &mut Vec<EncodedAudioPacket>,
        ) -> Result<(), RetraceError> {
            while let Some(pkt) = self.drain_one_output_sample()? {
                out_packets.push(pkt);
            }
            Ok(())
        }

        fn drain_one_output_sample(&mut self) -> Result<Option<EncodedAudioPacket>, RetraceError> {
            for _attempt in 0..3 {
                let provided_sample = if self.mft_provides_samples {
                    None
                } else {
                    let sample = unsafe {
                        MFCreateSample()
                            .map_err(|e| map_audio_mf_err("MFCreateSample(output)", e))?
                    };
                    let buf = unsafe {
                        MFCreateMemoryBuffer(self.min_output_buffer_size)
                            .map_err(|e| map_audio_mf_err("MFCreateMemoryBuffer(output)", e))?
                    };
                    unsafe {
                        sample
                            .AddBuffer(&buf)
                            .map_err(|e| map_audio_mf_err("IMFSample::AddBuffer(output)", e))?;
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

                let res = unsafe {
                    self.mft_guard
                        .transform
                        .ProcessOutput(0, &mut out_buf, &mut status)
                };

                // Always reclaim COM pointers from ManuallyDrop to guarantee zero refcount leaks.
                let [entry] = out_buf;
                let returned_sample = ManuallyDrop::into_inner(entry.pSample);
                let _returned_events = ManuallyDrop::into_inner(entry.pEvents);

                match res {
                    Ok(()) => {
                        let Some(sample) = returned_sample else {
                            return Ok(None);
                        };
                        return self.extract_packet_from_sample(&sample);
                    }
                    Err(err) if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                        return Ok(None);
                    }
                    Err(err) if err.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.handle_stream_change()?;
                    }
                    Err(err) => {
                        return Err(map_audio_mf_err("IMFTransform::ProcessOutput(AAC)", err));
                    }
                }
            }
            Ok(None)
        }

        fn handle_stream_change(&mut self) -> Result<(), RetraceError> {
            let new_type = unsafe {
                self.mft_guard
                    .transform
                    .GetOutputAvailableType(self.output_stream_id, 0)
                    .map_err(|e| map_audio_mf_err("GetOutputAvailableType(stream change)", e))?
            };
            unsafe {
                self.mft_guard
                    .transform
                    .SetOutputType(self.output_stream_id, &new_type, 0)
                    .map_err(|e| map_audio_mf_err("SetOutputType(stream change)", e))?;
            }
            self.extradata = query_aac_extradata(
                &self.mft_guard.transform,
                self.output_stream_id,
                self.sample_rate,
                MIXER_CHANNELS,
            );
            if let Ok(out_info) = unsafe {
                self.mft_guard
                    .transform
                    .GetOutputStreamInfo(self.output_stream_id)
            } {
                self.mft_provides_samples = (out_info.dwFlags
                    & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                        | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32))
                    != 0;
                self.min_output_buffer_size = out_info.cbSize.max(MIN_AAC_OUTPUT_BUFFER_BYTES);
            }
            Ok(())
        }

        fn extract_packet_from_sample(
            &self,
            sample: &IMFSample,
        ) -> Result<Option<EncodedAudioPacket>, RetraceError> {
            let buf = unsafe {
                sample
                    .ConvertToContiguousBuffer()
                    .map_err(|e| map_audio_mf_err("IMFSample::ConvertToContiguousBuffer", e))?
            };

            let payload = unsafe {
                let mut ptr_bytes: *mut u8 = ptr::null_mut();
                let mut current_len = 0u32;
                buf.Lock(&mut ptr_bytes, None, Some(&mut current_len))
                    .map_err(|e| map_audio_mf_err("IMFMediaBuffer::Lock(output)", e))?;
                let bytes = if !ptr_bytes.is_null() && current_len > 0 {
                    std::slice::from_raw_parts(ptr_bytes, current_len as usize).to_vec()
                } else {
                    Vec::new()
                };
                let unlock_res = buf.Unlock();
                unlock_res.map_err(|e| map_audio_mf_err("IMFMediaBuffer::Unlock(output)", e))?;
                bytes
            };

            if payload.is_empty() {
                return Ok(None);
            }

            let pts_us = unsafe { sample.GetSampleTime() }
                .map(hns_to_clock_us)
                .unwrap_or(self.last_input_pts_us);

            let duration_us = unsafe { sample.GetSampleDuration() }
                .ok()
                .and_then(|hns| {
                    if hns > 0 {
                        u32::try_from(hns / 10).ok().filter(|&v| v > 0)
                    } else {
                        None
                    }
                })
                .unwrap_or(self.nominal_frame_duration_us);

            Ok(Some(EncodedAudioPacket::new(
                self.track_index,
                payload,
                pts_us,
                duration_us,
            )))
        }
    }
}

#[cfg(windows)]
pub use win_impl::AacTrackEncoder;
