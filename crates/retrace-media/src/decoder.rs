//! Hardware-accelerated (Windows D3D11VA with automatic software fallback) clip decoder,
//! container metadata prober, accurate seeker, and multi-track live audio preview mixer.

use std::path::Path;

use retrace_core::{ClockUs, RetraceError};
use serde::{Deserialize, Serialize};

/// Single decoded video frame converted to tightly-packed 8-bit RGBA pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedVideoFrame {
    /// Decoded frame width in pixels.
    pub width: u32,
    /// Decoded frame height in pixels.
    pub height: u32,
    /// Presentation timestamp in microseconds relative to the start of the clip.
    pub pts_us: ClockUs,
    /// Tightly-packed `width * height * 4` RGBA8 pixel buffer.
    pub rgba: Vec<u8>,
}

/// Probed metadata for one audio stream inside a media container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbedAudioTrack {
    /// Zero-based logical audio track index (`0..N` among audio streams).
    pub track_index: u8,
    /// Underlying container stream index.
    pub stream_index: usize,
    /// Track title from container metadata (falling back to `"Track N"`).
    pub name: String,
    /// Canonical codec short name (e.g. `"aac"`, `"opus"`).
    pub codec_name: String,
    /// Audio sample rate in Hz (e.g. `48000`).
    pub sample_rate: u32,
    /// Number of audio channels (e.g. `2`).
    pub channels: u16,
    /// Nominal bitrate in bits per second (`0` if unspecified).
    pub bitrate_bps: u64,
}

/// Container and stream metadata probed when opening a clip with [`ClipDecoder::open`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipProbeInfo {
    /// Total clip duration in milliseconds.
    pub duration_ms: u64,
    /// Video frame width in pixels.
    pub width: u32,
    /// Video frame height in pixels.
    pub height: u32,
    /// Nominal video frame rate in frames per second.
    pub fps: f32,
    /// Canonical video codec name (e.g. `"h264"`, `"hevc"`, `"av1"`).
    pub codec_name: String,
    /// Discovered audio tracks in container order.
    pub audio_tracks: Vec<ProbedAudioTrack>,
    /// File size on disk in bytes.
    pub file_size_bytes: u64,
    /// Whether hardware decode acceleration (D3D11VA on Windows) is active.
    pub hw_accel_active: bool,
}

/// Stateful clip demuxer, video decoder (RGBA8 output), and multi-track 48 kHz stereo
/// float32 audio mixer for live playback preview.
pub struct ClipDecoder {
    #[cfg(feature = "ffmpeg")]
    inner: imp::FfmpegClipDecoder,
    #[cfg(not(feature = "ffmpeg"))]
    _private: (),
}

impl ClipDecoder {
    /// Opens a media file at `path` for probing, seeking, video decoding, and multi-track
    /// audio preview.
    ///
    /// On Windows (`#[cfg(windows)]`), setting `prefer_d3d11va = true` attempts to create an
    /// `AV_HWDEVICE_TYPE_D3D11VA` hardware decode context and transfers decoded GPU frames to
    /// CPU memory before RGBA conversion, falling back automatically to software decode if
    /// D3D11VA is unavailable for the codec or adapter.
    pub fn open(path: &Path, prefer_d3d11va: bool) -> Result<Self, RetraceError> {
        #[cfg(not(feature = "ffmpeg"))]
        {
            let _ = (path, prefer_d3d11va);
            Err(crate::ffmpeg_disabled_error("ClipDecoder::open"))
        }

        #[cfg(feature = "ffmpeg")]
        {
            Ok(Self {
                inner: imp::FfmpegClipDecoder::open(path, prefer_d3d11va)?,
            })
        }
    }

    /// Returns a snapshot of container and stream metadata probed when the clip was opened.
    pub fn probe_info(&self) -> ClipProbeInfo {
        #[cfg(not(feature = "ffmpeg"))]
        {
            unreachable!("ClipDecoder cannot be constructed when ffmpeg feature is disabled")
        }

        #[cfg(feature = "ffmpeg")]
        {
            self.inner.probe_info()
        }
    }

    /// Seeks backward to the nearest keyframe at or before `pts_us`, flushing all video and
    /// audio decoder/resampler states.
    pub fn seek_us(&mut self, pts_us: ClockUs) -> Result<(), RetraceError> {
        #[cfg(not(feature = "ffmpeg"))]
        {
            let _ = pts_us;
            Err(crate::ffmpeg_disabled_error("ClipDecoder::seek_us"))
        }

        #[cfg(feature = "ffmpeg")]
        {
            self.inner.seek_us(pts_us)
        }
    }

    /// Decodes the next video frame in presentation order as tightly-packed 8-bit RGBA pixels.
    ///
    /// Returns `Ok(None)` cleanly at end-of-stream.
    pub fn next_video_frame(&mut self) -> Result<Option<DecodedVideoFrame>, RetraceError> {
        #[cfg(not(feature = "ffmpeg"))]
        {
            Err(crate::ffmpeg_disabled_error(
                "ClipDecoder::next_video_frame",
            ))
        }

        #[cfg(feature = "ffmpeg")]
        {
            self.inner.next_video_frame_from(i64::MIN)
        }
    }

    /// Like [`Self::next_video_frame`], but leaves out frames before `pts_us`. That costs much less
    /// than converting them.
    pub fn next_video_frame_from(
        &mut self,
        pts_us: ClockUs,
    ) -> Result<Option<DecodedVideoFrame>, RetraceError> {
        #[cfg(not(feature = "ffmpeg"))]
        {
            let _ = pts_us;
            Err(crate::ffmpeg_disabled_error(
                "ClipDecoder::next_video_frame_from",
            ))
        }

        #[cfg(feature = "ffmpeg")]
        {
            self.inner.next_video_frame_from(pts_us.0)
        }
    }

    /// Limits frames to `max_width` × `max_height`, keeping their proportions. Frames are never
    /// enlarged. Without a call, they have the size of the video.
    pub fn set_max_frame_size(&mut self, max_width: u32, max_height: u32) {
        #[cfg(not(feature = "ffmpeg"))]
        let _ = (max_width, max_height);

        #[cfg(feature = "ffmpeg")]
        {
            self.inner.max_frame_size = Some((max_width, max_height));
        }
    }

    /// Returns the last decoded frame again, in the size that applies now.
    pub fn last_video_frame(&mut self) -> Result<Option<DecodedVideoFrame>, RetraceError> {
        #[cfg(not(feature = "ffmpeg"))]
        {
            Err(crate::ffmpeg_disabled_error(
                "ClipDecoder::last_video_frame",
            ))
        }

        #[cfg(feature = "ffmpeg")]
        {
            self.inner.last_video_frame()
        }
    }

    /// Decodes and mixes the next chunk of interleaved 48 kHz stereo `f32` PCM samples across
    /// all audio tracks listed in `enabled_tracks`.
    ///
    /// All audio tracks advance in lockstep so toggling tracks on/off during live preview
    /// remains synchronized. Returns `Ok(None)` when the clip has no audio tracks or all audio
    /// tracks have reached end-of-stream.
    pub fn decode_audio_chunk(
        &mut self,
        enabled_tracks: &[u8],
    ) -> Result<Option<Vec<f32>>, RetraceError> {
        #[cfg(not(feature = "ffmpeg"))]
        {
            let _ = enabled_tracks;
            Err(crate::ffmpeg_disabled_error(
                "ClipDecoder::decode_audio_chunk",
            ))
        }

        #[cfg(feature = "ffmpeg")]
        {
            self.inner.decode_audio_chunk(enabled_tracks)
        }
    }
}

#[cfg(feature = "ffmpeg")]
mod imp {
    use std::collections::VecDeque;
    use std::ffi::CStr;
    use std::path::Path;
    use std::ptr;

    use ffmpeg_next::ffi;
    use retrace_core::{ClockUs, RetraceError};

    use crate::audio_downmix::{DOWNMIX_CHANNELS, mix_stereo_f32_tracks};
    use crate::decoder::{ClipProbeInfo, DecodedVideoFrame, ProbedAudioTrack};
    use crate::ff::{
        AvFrameGuard, AvPacketGuard, CodecCtxGuard, StereoF32Resampler, SwsScaler, av_err,
        init_ffmpeg, probe_duration_us, read_stream_title, rescale_to_us,
    };

    /// Interleaved stereo frame chunk size returned by [`FfmpegClipDecoder::decode_audio_chunk`]
    /// (`1024` stereo frames = `2048` f32 samples = `21.33 ms` at 48 kHz).
    const LIVE_AUDIO_CHUNK_FRAMES: usize = 1024;

    /// Upper bound on queued packets for an unconsumed stream queue to prevent unbounded memory
    /// growth when callers drain only video or only audio on very long recordings.
    const MAX_QUEUED_PACKETS: usize = 65_536;

    /// `get_format` callback installed when D3D11VA hardware acceleration is requested.
    ///
    /// Selects `AV_PIX_FMT_D3D11` if offered by the decoder; otherwise delegates to
    /// `avcodec_default_get_format` so FFmpeg picks a compatible software pixel format rather
    /// than an unconfigured hardware format (such as `DXVA2_VLD` or `CUDA`).
    unsafe extern "C" fn select_d3d11va_pix_fmt(
        ctx: *mut ffi::AVCodecContext,
        pix_fmts: *const ffi::AVPixelFormat,
    ) -> ffi::AVPixelFormat {
        if pix_fmts.is_null() {
            return ffi::AVPixelFormat::AV_PIX_FMT_NONE;
        }
        unsafe {
            let mut cursor = pix_fmts;
            while *cursor != ffi::AVPixelFormat::AV_PIX_FMT_NONE {
                if *cursor == ffi::AVPixelFormat::AV_PIX_FMT_D3D11 {
                    return ffi::AVPixelFormat::AV_PIX_FMT_D3D11;
                }
                cursor = cursor.add(1);
            }
            ffi::avcodec_default_get_format(ctx, pix_fmts)
        }
    }

    /// Attempts to configure `AV_HWDEVICE_TYPE_D3D11VA` hardware decoding on `dec_ctx`.
    ///
    /// Compiled on all targets when `feature = "ffmpeg"` is enabled so FFmpeg FFI calls stay
    /// type-checked under Linux CI; invoked at runtime only on Windows when `prefer_d3d11va` is true.
    unsafe fn try_configure_d3d11va(
        codec: *const ffi::AVCodec,
        dec_ctx: *mut ffi::AVCodecContext,
    ) -> bool {
        unsafe {
            let mut supported = false;
            let mut idx = 0i32;
            loop {
                let cfg = ffi::avcodec_get_hw_config(codec, idx);
                if cfg.is_null() {
                    break;
                }
                let uses_hw_device =
                    ((*cfg).methods & (ffi::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX as i32)) != 0;
                if uses_hw_device
                    && (*cfg).device_type == ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA
                {
                    supported = true;
                    break;
                }
                idx += 1;
            }

            if !supported {
                return false;
            }

            let mut hw_device_ctx: *mut ffi::AVBufferRef = ptr::null_mut();
            let rc = ffi::av_hwdevice_ctx_create(
                &raw mut hw_device_ctx,
                ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA,
                ptr::null(),
                ptr::null_mut(),
                0,
            );
            if rc < 0 || hw_device_ctx.is_null() {
                tracing::warn!(
                    averror = rc,
                    "D3D11VA hardware device creation failed; falling back to software decode"
                );
                return false;
            }

            // Ownership of the initial AVBufferRef transfers to `dec_ctx` and is released on
            // `avcodec_free_context`.
            (*dec_ctx).hw_device_ctx = hw_device_ctx;
            (*dec_ctx).get_format = Some(select_d3d11va_pix_fmt);
            true
        }
    }

    struct AudioTrackDecoder {
        track_index: u8,
        stream_index: usize,
        decoder: CodecCtxGuard,
        resampler: StereoF32Resampler,
        packet_queue: VecDeque<AvPacketGuard>,
        pcm_queue: VecDeque<f32>,
        eof: bool,
    }

    pub(crate) struct FfmpegClipDecoder {
        ictx: ffmpeg_next::format::context::Input,
        probe: ClipProbeInfo,
        video_stream_index: usize,
        video_time_base: ffi::AVRational,
        video_decoder: CodecCtxGuard,
        video_packet_queue: VecDeque<AvPacketGuard>,
        video_flushed: bool,
        last_video_pts_us: Option<i64>,
        raw_video_frame: AvFrameGuard,
        /// The last decoded frame in CPU memory.
        last_video_frame: AvFrameGuard,
        pub(crate) max_frame_size: Option<(u32, u32)>,
        sws_scaler: SwsScaler,
        audio_tracks: Vec<AudioTrackDecoder>,
        raw_audio_frame: AvFrameGuard,
        resample_scratch: Vec<f32>,
        demux_eof: bool,
    }

    impl FfmpegClipDecoder {
        pub(crate) fn open(path: &Path, prefer_d3d11va: bool) -> Result<Self, RetraceError> {
            init_ffmpeg()?;

            let file_size_bytes = std::fs::metadata(path)?.len();

            let mut ictx = ffmpeg_next::format::input(path).map_err(|e| {
                av_err(
                    e.into(),
                    &format!("failed to open media file '{}'", path.display()),
                )
            })?;

            // Locate primary video stream.
            let video_stream_index = ictx
                .streams()
                .best(ffmpeg_next::media::Type::Video)
                .map(|s| s.index())
                .ok_or_else(|| {
                    RetraceError::Media(format!("no video stream found in '{}'", path.display()))
                })?;

            let (
                video_time_base,
                width,
                height,
                fps,
                video_codec_name,
                video_decoder,
                hw_accel_active,
            ) = unsafe {
                let st = *(*ictx.as_ptr()).streams.add(video_stream_index);
                let par = (*st).codecpar;
                let codec_id = (*par).codec_id;
                let decoder_codec = ffi::avcodec_find_decoder(codec_id);
                if decoder_codec.is_null() {
                    return Err(RetraceError::Media(format!(
                        "no decoder available for video codec {:?}",
                        codec_id
                    )));
                }

                let mut dec_ctx = CodecCtxGuard::alloc(decoder_codec)?;
                let rc = ffi::avcodec_parameters_to_context(dec_ctx.as_mut_ptr(), par);
                if rc < 0 {
                    return Err(av_err(rc, "avcodec_parameters_to_context(video)"));
                }

                let mut hw_active = false;
                if cfg!(windows) && prefer_d3d11va {
                    hw_active = try_configure_d3d11va(decoder_codec, dec_ctx.as_mut_ptr());
                }

                let open_rc =
                    ffi::avcodec_open2(dec_ctx.as_mut_ptr(), decoder_codec, ptr::null_mut());
                if open_rc < 0 {
                    if hw_active {
                        // Clean retry using pure software decode if D3D11VA open failed.
                        tracing::warn!(
                            averror = open_rc,
                            "D3D11VA decoder open failed; retrying with software decode"
                        );
                        dec_ctx = CodecCtxGuard::alloc(decoder_codec)?;
                        let rc2 = ffi::avcodec_parameters_to_context(dec_ctx.as_mut_ptr(), par);
                        if rc2 < 0 {
                            return Err(av_err(rc2, "avcodec_parameters_to_context(sw retry)"));
                        }
                        let open_rc2 = ffi::avcodec_open2(
                            dec_ctx.as_mut_ptr(),
                            decoder_codec,
                            ptr::null_mut(),
                        );
                        if open_rc2 < 0 {
                            return Err(av_err(open_rc2, "avcodec_open2(video software)"));
                        }
                        hw_active = false;
                    } else {
                        return Err(av_err(open_rc, "avcodec_open2(video)"));
                    }
                }

                let codec_name = {
                    let name_ptr = ffi::avcodec_get_name(codec_id);
                    if name_ptr.is_null() {
                        "unknown".to_string()
                    } else {
                        CStr::from_ptr(name_ptr).to_string_lossy().into_owned()
                    }
                };

                let fps = rational_to_fps((*st).avg_frame_rate)
                    .or_else(|| rational_to_fps((*st).r_frame_rate))
                    .unwrap_or(0.0);

                (
                    (*st).time_base,
                    (*par).width.max(0) as u32,
                    (*par).height.max(0) as u32,
                    fps,
                    codec_name,
                    dec_ctx,
                    hw_active,
                )
            };

            // Open decoders for every audio stream in container order.
            let mut probed_audio = Vec::new();
            let mut audio_tracks = Vec::new();
            let nb_streams = unsafe { (*ictx.as_ptr()).nb_streams as usize };

            for sidx in 0..nb_streams {
                unsafe {
                    let st = *(*ictx.as_ptr()).streams.add(sidx);
                    let par = (*st).codecpar;
                    if (*par).codec_type != ffi::AVMediaType::AVMEDIA_TYPE_AUDIO {
                        continue;
                    }
                    let track_index = u8::try_from(probed_audio.len()).map_err(|_| {
                        RetraceError::Media(
                            "clip exceeds maximum supported 255 audio tracks".into(),
                        )
                    })?;
                    let codec_id = (*par).codec_id;
                    let codec_name = {
                        let p = ffi::avcodec_get_name(codec_id);
                        if p.is_null() {
                            "unknown".to_string()
                        } else {
                            CStr::from_ptr(p).to_string_lossy().into_owned()
                        }
                    };
                    let title = read_stream_title(st, track_index);
                    let sample_rate = (*par).sample_rate.max(0) as u32;
                    let channels = (*par).ch_layout.nb_channels.max(0) as u16;
                    let bitrate_bps = (*par).bit_rate.max(0) as u64;

                    let decoder_codec = ffi::avcodec_find_decoder(codec_id);
                    if decoder_codec.is_null() {
                        return Err(RetraceError::Media(format!(
                            "no decoder available for audio stream {sidx} ({codec_name})"
                        )));
                    }
                    let mut dec_ctx = CodecCtxGuard::alloc(decoder_codec)?;
                    let rc = ffi::avcodec_parameters_to_context(dec_ctx.as_mut_ptr(), par);
                    if rc < 0 {
                        return Err(av_err(rc, "avcodec_parameters_to_context(audio)"));
                    }
                    let open_rc =
                        ffi::avcodec_open2(dec_ctx.as_mut_ptr(), decoder_codec, ptr::null_mut());
                    if open_rc < 0 {
                        return Err(av_err(open_rc, "avcodec_open2(audio)"));
                    }

                    probed_audio.push(ProbedAudioTrack {
                        track_index,
                        stream_index: sidx,
                        name: title,
                        codec_name,
                        sample_rate,
                        channels,
                        bitrate_bps,
                    });
                    audio_tracks.push(AudioTrackDecoder {
                        track_index,
                        stream_index: sidx,
                        decoder: dec_ctx,
                        resampler: StereoF32Resampler::new(),
                        packet_queue: VecDeque::new(),
                        pcm_queue: VecDeque::new(),
                        eof: false,
                    });
                }
            }

            let duration_us = probe_duration_us(&mut ictx, video_stream_index);
            let duration_ms = (duration_us.max(0) as u64) / 1_000;

            let probe = ClipProbeInfo {
                duration_ms,
                width,
                height,
                fps,
                codec_name: video_codec_name,
                audio_tracks: probed_audio,
                file_size_bytes,
                hw_accel_active,
            };

            Ok(Self {
                ictx,
                probe,
                video_stream_index,
                video_time_base,
                video_decoder,
                video_packet_queue: VecDeque::new(),
                video_flushed: false,
                last_video_pts_us: None,
                raw_video_frame: AvFrameGuard::alloc()?,
                last_video_frame: AvFrameGuard::alloc()?,
                max_frame_size: None,
                sws_scaler: SwsScaler::new(),
                audio_tracks,
                raw_audio_frame: AvFrameGuard::alloc()?,
                resample_scratch: Vec::new(),
                demux_eof: false,
            })
        }

        pub(crate) fn probe_info(&self) -> ClipProbeInfo {
            self.probe.clone()
        }

        pub(crate) fn seek_us(&mut self, pts_us: ClockUs) -> Result<(), RetraceError> {
            if pts_us.0 < 0 {
                return Err(RetraceError::InvalidArgument(format!(
                    "seek timestamp must be non-negative, got {pts_us}"
                )));
            }

            unsafe {
                let rc = ffi::av_seek_frame(
                    self.ictx.as_mut_ptr(),
                    -1,
                    pts_us.0,
                    ffi::AVSEEK_FLAG_BACKWARD,
                );
                if rc < 0 {
                    return Err(av_err(rc, "av_seek_frame"));
                }
                ffi::avcodec_flush_buffers(self.video_decoder.as_mut_ptr());
                for track in &mut self.audio_tracks {
                    ffi::avcodec_flush_buffers(track.decoder.as_mut_ptr());
                    track.resampler.reset();
                    track.packet_queue.clear();
                    track.pcm_queue.clear();
                    track.eof = false;
                }
            }

            self.video_packet_queue.clear();
            self.video_flushed = false;
            self.last_video_pts_us = None;
            self.demux_eof = false;
            Ok(())
        }

        pub(crate) fn next_video_frame_from(
            &mut self,
            from_us: i64,
        ) -> Result<Option<DecodedVideoFrame>, RetraceError> {
            loop {
                self.raw_video_frame.unref();
                let rc = unsafe {
                    ffi::avcodec_receive_frame(
                        self.video_decoder.as_mut_ptr(),
                        self.raw_video_frame.as_mut_ptr(),
                    )
                };

                if rc == 0 {
                    let pts = unsafe { (*self.raw_video_frame.as_ptr()).best_effort_timestamp };
                    if pts != ffi::AV_NOPTS_VALUE
                        && rescale_to_us(pts, self.video_time_base) < from_us
                    {
                        continue;
                    }
                    let frame = self.convert_received_video_frame()?;
                    return Ok(Some(frame));
                }
                if rc == ffi::AVERROR_EOF {
                    return Ok(None);
                }
                if rc != ffi::AVERROR(ffi::EAGAIN) {
                    return Err(av_err(rc, "avcodec_receive_frame(video)"));
                }

                // Decoder needs more input packets.
                if let Some(mut pkt) = self.video_packet_queue.pop_front() {
                    let send_rc = unsafe {
                        ffi::avcodec_send_packet(self.video_decoder.as_mut_ptr(), pkt.as_mut_ptr())
                    };
                    if send_rc == ffi::AVERROR(ffi::EAGAIN) {
                        self.video_packet_queue.push_front(pkt);
                    } else if send_rc < 0 {
                        return Err(av_err(send_rc, "avcodec_send_packet(video)"));
                    }
                    continue;
                }

                if !self.demux_eof {
                    self.demux_one_packet()?;
                    continue;
                }

                if !self.video_flushed {
                    self.video_flushed = true;
                    let flush_rc = unsafe {
                        ffi::avcodec_send_packet(self.video_decoder.as_mut_ptr(), ptr::null())
                    };
                    if flush_rc < 0 && flush_rc != ffi::AVERROR_EOF {
                        return Err(av_err(flush_rc, "avcodec_send_packet(video flush)"));
                    }
                    continue;
                }

                return Ok(None);
            }
        }

        pub(crate) fn decode_audio_chunk(
            &mut self,
            enabled_tracks: &[u8],
        ) -> Result<Option<Vec<f32>>, RetraceError> {
            if self.audio_tracks.is_empty() {
                return Ok(None);
            }

            let channels = usize::from(DOWNMIX_CHANNELS);
            let target_samples = LIVE_AUDIO_CHUNK_FRAMES * channels;

            // Fill every audio track up to `target_samples` (or EOF) so all tracks stay
            // synchronized when the user toggles tracks on/off live in the player.
            loop {
                let mut need_demux = false;
                let mut all_ready = true;

                for track in &mut self.audio_tracks {
                    if track.pcm_queue.len() >= target_samples || track.eof {
                        continue;
                    }
                    all_ready = false;

                    // Drain already-buffered decoded frames first.
                    Self::drain_track_frames(
                        track,
                        &mut self.raw_audio_frame,
                        &mut self.resample_scratch,
                    )?;
                    if track.pcm_queue.len() >= target_samples {
                        continue;
                    }

                    if let Some(mut pkt) = track.packet_queue.pop_front() {
                        let send_rc = unsafe {
                            ffi::avcodec_send_packet(track.decoder.as_mut_ptr(), pkt.as_mut_ptr())
                        };
                        if send_rc == ffi::AVERROR(ffi::EAGAIN) {
                            track.packet_queue.push_front(pkt);
                        } else if send_rc < 0 {
                            return Err(av_err(send_rc, "avcodec_send_packet(audio)"));
                        }
                        Self::drain_track_frames(
                            track,
                            &mut self.raw_audio_frame,
                            &mut self.resample_scratch,
                        )?;
                    } else if !self.demux_eof {
                        need_demux = true;
                    } else {
                        // Demux reached EOF and track queue is empty: flush decoder + resampler.
                        unsafe {
                            let _ =
                                ffi::avcodec_send_packet(track.decoder.as_mut_ptr(), ptr::null());
                        }
                        Self::drain_track_frames(
                            track,
                            &mut self.raw_audio_frame,
                            &mut self.resample_scratch,
                        )?;
                        self.resample_scratch.clear();
                        let flushed = track.resampler.flush(&mut self.resample_scratch)?;
                        if flushed > 0 {
                            track
                                .pcm_queue
                                .extend(self.resample_scratch.iter().copied());
                        }
                        track.eof = true;
                    }
                }

                if all_ready {
                    break;
                }
                if need_demux {
                    self.demux_one_packet()?;
                }
            }

            let available_samples = self
                .audio_tracks
                .iter()
                .map(|t| t.pcm_queue.len())
                .max()
                .unwrap_or(0)
                .min(target_samples)
                & !1; // keep stereo L/R pairs aligned

            if available_samples == 0 {
                return Ok(None);
            }

            let mut active_bufs: Vec<Vec<f32>> = Vec::with_capacity(enabled_tracks.len());
            for track in &mut self.audio_tracks {
                let is_enabled = enabled_tracks.contains(&track.track_index);
                let pop_len = track.pcm_queue.len().min(available_samples);
                if is_enabled {
                    let mut buf = vec![0.0f32; available_samples];
                    for dst in buf.iter_mut().take(pop_len) {
                        *dst = track.pcm_queue.pop_front().unwrap_or(0.0);
                    }
                    active_bufs.push(buf);
                } else {
                    for _ in 0..pop_len {
                        let _ = track.pcm_queue.pop_front();
                    }
                }
            }

            let slices: Vec<&[f32]> = active_bufs.iter().map(Vec::as_slice).collect();
            let mut mixed = vec![0.0f32; available_samples];
            mix_stereo_f32_tracks(&slices, &mut mixed);
            Ok(Some(mixed))
        }

        fn drain_track_frames(
            track: &mut AudioTrackDecoder,
            raw_audio_frame: &mut AvFrameGuard,
            resample_scratch: &mut Vec<f32>,
        ) -> Result<(), RetraceError> {
            loop {
                raw_audio_frame.unref();
                let rc = unsafe {
                    ffi::avcodec_receive_frame(
                        track.decoder.as_mut_ptr(),
                        raw_audio_frame.as_mut_ptr(),
                    )
                };
                if rc == ffi::AVERROR(ffi::EAGAIN) || rc == ffi::AVERROR_EOF {
                    break;
                }
                if rc < 0 {
                    return Err(av_err(rc, "avcodec_receive_frame(audio)"));
                }
                resample_scratch.clear();
                let frames = unsafe {
                    track
                        .resampler
                        .convert_frame(raw_audio_frame.as_ptr(), resample_scratch)?
                };
                if frames > 0 {
                    track.pcm_queue.extend(resample_scratch.iter().copied());
                }
            }
            Ok(())
        }

        fn demux_one_packet(&mut self) -> Result<bool, RetraceError> {
            let mut pkt = AvPacketGuard::alloc()?;
            let rc = unsafe { ffi::av_read_frame(self.ictx.as_mut_ptr(), pkt.as_mut_ptr()) };
            if rc == ffi::AVERROR_EOF {
                self.demux_eof = true;
                return Ok(false);
            }
            if rc < 0 {
                return Err(av_err(rc, "av_read_frame"));
            }

            let sidx = unsafe { (*pkt.as_mut_ptr()).stream_index as usize };
            if sidx == self.video_stream_index {
                if self.video_packet_queue.len() >= MAX_QUEUED_PACKETS {
                    let _ = self.video_packet_queue.pop_front();
                }
                self.video_packet_queue.push_back(pkt);
            } else if let Some(track) = self
                .audio_tracks
                .iter_mut()
                .find(|t| t.stream_index == sidx)
            {
                if track.packet_queue.len() >= MAX_QUEUED_PACKETS {
                    let _ = track.packet_queue.pop_front();
                }
                track.packet_queue.push_back(pkt);
            }
            Ok(true)
        }

        fn convert_received_video_frame(&mut self) -> Result<DecodedVideoFrame, RetraceError> {
            unsafe {
                let raw_ptr = self.raw_video_frame.as_ptr();
                let pts_raw = if (*raw_ptr).best_effort_timestamp != ffi::AV_NOPTS_VALUE {
                    Some((*raw_ptr).best_effort_timestamp)
                } else if (*raw_ptr).pts != ffi::AV_NOPTS_VALUE {
                    Some((*raw_ptr).pts)
                } else {
                    None
                };
                let pts_us = match pts_raw {
                    Some(ts) => rescale_to_us(ts, self.video_time_base),
                    None => self.last_video_pts_us.map_or(0, |prev| prev + 16_667),
                };
                self.last_video_pts_us = Some(pts_us);

                // Scaling needs CPU memory, so download the frame if the GPU decoded it. The GPU
                // surface goes back to the decoder's pool right away.
                let is_hw_frame = !(*raw_ptr).hw_frames_ctx.is_null()
                    || (*raw_ptr).format == ffi::AVPixelFormat::AV_PIX_FMT_D3D11 as i32;
                self.last_video_frame.unref();
                if is_hw_frame {
                    let rc = ffi::av_hwframe_transfer_data(
                        self.last_video_frame.as_mut_ptr(),
                        raw_ptr,
                        0,
                    );
                    self.raw_video_frame.unref();
                    if rc < 0 {
                        return Err(av_err(rc, "av_hwframe_transfer_data"));
                    }
                } else {
                    ffi::av_frame_move_ref(
                        self.last_video_frame.as_mut_ptr(),
                        self.raw_video_frame.as_mut_ptr(),
                    );
                }
            }
            self.last_video_frame()?
                .ok_or_else(|| RetraceError::Media("decoded video frame is empty".into()))
        }

        pub(crate) fn last_video_frame(
            &mut self,
        ) -> Result<Option<DecodedVideoFrame>, RetraceError> {
            let frame = self.last_video_frame.as_ptr();
            let Some(pts_us) = self.last_video_pts_us else {
                return Ok(None);
            };
            unsafe {
                if (*frame).data[0].is_null() {
                    return Ok(None);
                }
                let source = ((*frame).width.max(0) as u32, (*frame).height.max(0) as u32);
                let (width, height) = match self.max_frame_size {
                    Some(max) => fit_within(source, max),
                    None => source,
                };
                let rgba =
                    self.sws_scaler
                        .scale_frame_to_rgba(frame, width as i32, height as i32)?;
                Ok(Some(DecodedVideoFrame {
                    width,
                    height,
                    pts_us: ClockUs(pts_us),
                    rgba,
                }))
            }
        }
    }

    /// Shrinks `source` to fit within `max`, keeping its proportions. It is never enlarged.
    fn fit_within(source: (u32, u32), max: (u32, u32)) -> (u32, u32) {
        let (width, height) = (f64::from(source.0), f64::from(source.1));
        let scale = (f64::from(max.0) / width)
            .min(f64::from(max.1) / height)
            .min(1.0);
        let fit = |length: f64| ((length * scale).round() as u32).max(1);
        (fit(width), fit(height))
    }

    fn rational_to_fps(r: ffi::AVRational) -> Option<f32> {
        if r.num > 0 && r.den > 0 {
            let val = (r.num as f64) / (r.den as f64);
            if val.is_finite() && val > 0.0 && val <= 1000.0 {
                return Some(val as f32);
            }
        }
        None
    }
}
