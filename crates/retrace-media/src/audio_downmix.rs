//! Multi-track audio downmix pipeline: decodes selected audio tracks, resamples to
//! 48 kHz stereo `f32`, mixes cleanly with clamping, and encodes a single stereo AAC-LC
//! track via FFmpeg's built-in LGPL native `aac` encoder.

/// Standard stereo mixing and AAC output sample rate in Hz.
pub const DOWNMIX_SAMPLE_RATE: u32 = 48_000;

/// Standard stereo channel count for downmixed output.
pub const DOWNMIX_CHANNELS: u16 = 2;

/// Mixes `tracks` (interleaved stereo `f32` slices of equal or shorter length) by summing
/// active samples into `out` and clamping each output sample to `[-1.0, 1.0]`.
pub fn mix_stereo_f32_tracks(tracks: &[&[f32]], out: &mut [f32]) {
    out.fill(0.0);
    for track in tracks {
        for (dst, &src) in out.iter_mut().zip(track.iter()) {
            *dst += src;
        }
    }
    for sample in out.iter_mut() {
        *sample = sample.clamp(-1.0, 1.0);
    }
}

#[cfg(feature = "ffmpeg")]
pub(crate) mod pipeline {
    use std::collections::VecDeque;
    use std::ptr;

    use ffmpeg_next::ffi;
    use retrace_core::RetraceError;

    use crate::MonotonicDtsTracker;
    use crate::audio_downmix::{DOWNMIX_CHANNELS, DOWNMIX_SAMPLE_RATE, mix_stereo_f32_tracks};
    use crate::ff::{
        AvFrameGuard, AvPacketGuard, CodecCtxGuard, StereoF32Resampler, av_err, rescale_from_us,
        rescale_to_us, set_stream_title,
    };

    /// Maximum timestamp drift tolerance (1 ms = 48 stereo frames at 48 kHz) before inserting
    /// explicit silence padding to preserve A/V sync across track gaps.
    const GAP_TOLERANCE_FRAMES: i64 = 48;

    /// Per-source-track decoder and resampler state for streaming multi-track downmix.
    struct TrackDecodeState {
        src_stream_index: usize,
        src_time_base: ffi::AVRational,
        decoder: CodecCtxGuard,
        resampler: StereoF32Resampler,
        /// Interleaved 48 kHz stereo `f32` samples ready to be mixed (`2` floats per frame).
        pcm_queue: VecDeque<f32>,
        /// Next expected stereo frame index relative to `rebase_origin_us`.
        cursor_frames: i64,
        /// First output frame that belongs to this source.
        start_frame: i64,
        eof: bool,
    }

    /// Streaming multi-track audio downmixer writing a single stereo AAC-LC stream using
    /// FFmpeg's built-in LGPL native `aac` encoder.
    pub(crate) struct StereoAacDownmixer {
        tracks: Vec<TrackDecodeState>,
        encoder: CodecCtxGuard,
        out_stream_index: usize,
        out_time_base: ffi::AVRational,
        encoder_time_base: ffi::AVRational,
        frame_size: usize,
        supports_small_last_frame: bool,
        encoded_frames: i64,
        output_ts_shift: Option<i64>,
        dts_tracker: MonotonicDtsTracker,
        rebase_origin_us: Option<i64>,
        max_output_frames: Option<i64>,
        decode_frame: AvFrameGuard,
        encode_frame: AvFrameGuard,
        enc_pkt: AvPacketGuard,
        /// Scratch buffer reused across resampler conversions.
        resample_scratch: Vec<f32>,
    }

    impl StereoAacDownmixer {
        /// Opens decoders for `selected_src_streams`, initializes FFmpeg's native LGPL `aac`
        /// encoder, and adds the single stereo AAC output stream to `octx`.
        pub(crate) fn new(
            ictx: &ffmpeg_next::format::context::Input,
            selected_src_streams: &[usize],
            bitrate_kbps: u32,
            octx: &mut ffmpeg_next::format::context::Output,
            track_title: &str,
        ) -> Result<Self, RetraceError> {
            if selected_src_streams.is_empty() {
                return Err(RetraceError::InvalidArgument(
                    "StereoAacDownmixer requires at least one source audio stream".into(),
                ));
            }
            if bitrate_kbps == 0 {
                return Err(RetraceError::InvalidArgument(
                    "downmix AAC bitrate_kbps must be > 0".into(),
                ));
            }

            let tracks = Self::open_tracks(ictx, selected_src_streams)?;

            // 2. Explicitly select FFmpeg's built-in LGPL native "aac" encoder.
            let enc_codec = unsafe { ffi::avcodec_find_encoder_by_name(c"aac".as_ptr()) };
            if enc_codec.is_null() {
                return Err(RetraceError::Media(
                    "FFmpeg built-in LGPL native 'aac' encoder is unavailable".into(),
                ));
            }

            let mut encoder = unsafe { CodecCtxGuard::alloc(enc_codec)? };
            let encoder_time_base = ffi::AVRational {
                num: 1,
                den: DOWNMIX_SAMPLE_RATE as i32,
            };

            let (frame_size, supports_small_last_frame) = unsafe {
                let ctx = encoder.as_mut_ptr();
                (*ctx).sample_fmt = ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP;
                (*ctx).sample_rate = DOWNMIX_SAMPLE_RATE as i32;
                (*ctx).bit_rate = i64::from(bitrate_kbps) * 1_000;
                (*ctx).time_base = encoder_time_base;
                (*ctx).profile = ffi::FF_PROFILE_AAC_LOW;
                ffi::av_channel_layout_uninit(&raw mut (*ctx).ch_layout);
                ffi::av_channel_layout_default(
                    &raw mut (*ctx).ch_layout,
                    i32::from(DOWNMIX_CHANNELS),
                );
                // Always emit global AudioSpecificConfig extradata for fMP4/MKV headers.
                (*ctx).flags |= ffi::AV_CODEC_FLAG_GLOBAL_HEADER as i32;

                let open_rc = ffi::avcodec_open2(ctx, enc_codec, ptr::null_mut());
                if open_rc < 0 {
                    return Err(av_err(open_rc, "avcodec_open2(native aac)"));
                }
                let fs = if (*ctx).frame_size > 0 {
                    (*ctx).frame_size as usize
                } else {
                    1024
                };
                let small_last =
                    ((*enc_codec).capabilities & (ffi::AV_CODEC_CAP_SMALL_LAST_FRAME as i32)) != 0;
                (fs, small_last)
            };

            // 3. Add single stereo AAC stream to output container.
            let mut out_stream = octx.add_stream(None::<ffmpeg_next::Codec>).map_err(|e| {
                RetraceError::Media(format!("failed to add downmix audio stream: {e}"))
            })?;
            let out_stream_index = out_stream.index();
            unsafe {
                let st = out_stream.as_mut_ptr();
                let rc = ffi::avcodec_parameters_from_context((*st).codecpar, encoder.as_ptr());
                if rc < 0 {
                    return Err(av_err(rc, "avcodec_parameters_from_context(aac)"));
                }
                (*(*st).codecpar).codec_tag = 0;
                (*st).time_base = encoder_time_base;
                set_stream_title(st, track_title);
            }

            Ok(Self {
                tracks,
                encoder,
                out_stream_index,
                out_time_base: encoder_time_base,
                encoder_time_base,
                frame_size,
                supports_small_last_frame,
                encoded_frames: 0,
                output_ts_shift: None,
                dts_tracker: MonotonicDtsTracker::default(),
                rebase_origin_us: None,
                max_output_frames: None,
                decode_frame: AvFrameGuard::alloc()?,
                encode_frame: AvFrameGuard::alloc()?,
                enc_pkt: AvPacketGuard::alloc()?,
                resample_scratch: Vec::new(),
            })
        }

        /// Opens one decoder per selected source audio stream.
        fn open_tracks(
            ictx: &ffmpeg_next::format::context::Input,
            selected_src_streams: &[usize],
        ) -> Result<Vec<TrackDecodeState>, RetraceError> {
            let mut tracks = Vec::with_capacity(selected_src_streams.len());
            for &sidx in selected_src_streams {
                let (codecpar, tb) = unsafe {
                    if sidx >= (*ictx.as_ptr()).nb_streams as usize {
                        return Err(RetraceError::InvalidArgument(format!(
                            "source audio stream index {sidx} out of range"
                        )));
                    }
                    let st = *(*ictx.as_ptr()).streams.add(sidx);
                    ((*st).codecpar, (*st).time_base)
                };

                let decoder_codec = unsafe { ffi::avcodec_find_decoder((*codecpar).codec_id) };
                if decoder_codec.is_null() {
                    return Err(RetraceError::Media(format!(
                        "no decoder available for source audio stream {sidx}"
                    )));
                }
                let mut dec_ctx = unsafe { CodecCtxGuard::alloc(decoder_codec)? };
                let rc =
                    unsafe { ffi::avcodec_parameters_to_context(dec_ctx.as_mut_ptr(), codecpar) };
                if rc < 0 {
                    return Err(av_err(rc, "avcodec_parameters_to_context(audio)"));
                }
                let rc = unsafe {
                    ffi::avcodec_open2(dec_ctx.as_mut_ptr(), decoder_codec, ptr::null_mut())
                };
                if rc < 0 {
                    return Err(av_err(rc, "avcodec_open2(audio decoder)"));
                }

                tracks.push(TrackDecodeState {
                    src_stream_index: sidx,
                    src_time_base: tb,
                    decoder: dec_ctx,
                    resampler: StereoF32Resampler::new(),
                    pcm_queue: VecDeque::new(),
                    cursor_frames: 0,
                    start_frame: 0,
                    eof: false,
                });
            }
            Ok(tracks)
        }

        /// Goes on with the audio of another clip, or with silence if it has none. The one before
        /// it has to be ended.
        pub(crate) fn start_source(
            &mut self,
            ictx: &ffmpeg_next::format::context::Input,
            src_streams: &[usize],
            rebase_origin_us: i64,
            end_us: i64,
        ) -> Result<(), RetraceError> {
            self.set_rebase_window(rebase_origin_us, end_us);
            if src_streams.is_empty() {
                return Ok(());
            }
            let ended = std::mem::replace(&mut self.tracks, Self::open_tracks(ictx, src_streams)?);
            // What did not fill a whole AAC frame comes first, already mixed.
            let mut queues: Vec<_> = ended
                .into_iter()
                .map(|t| (t.cursor_frames, t.pcm_queue))
                .collect();
            let cursor = queues.iter().map(|(cursor, _)| *cursor).max().unwrap_or(0);
            let slices: Vec<&[f32]> = queues
                .iter_mut()
                .map(|(_, queue)| &*queue.make_contiguous())
                .collect();
            let rest = slices.iter().map(|queue| queue.len()).max().unwrap_or(0);
            let mut mixed = vec![0.0; rest];
            mix_stereo_f32_tracks(&slices, &mut mixed);
            for track in &mut self.tracks {
                track.start_frame = cursor;
                track.cursor_frames = cursor;
                track.pcm_queue.extend(&mixed);
                mixed.fill(0.0);
            }
            Ok(())
        }

        /// Takes the last samples of a clip out of the decoders and adds silence up to its end.
        pub(crate) fn end_source(
            &mut self,
            octx: &mut ffmpeg_next::format::context::Output,
        ) -> Result<(), RetraceError> {
            self.flush_tracks()?;
            let end = self.max_output_frames.unwrap_or(0);
            loop {
                let mut complete = true;
                for track in &mut self.tracks {
                    // A second at a time, because a silent clip can be long.
                    let silence = (end - track.cursor_frames).clamp(0, DOWNMIX_SAMPLE_RATE.into());
                    let samples = silence as usize * usize::from(DOWNMIX_CHANNELS);
                    track.pcm_queue.extend(std::iter::repeat_n(0.0, samples));
                    track.cursor_frames += silence;
                    complete &= track.cursor_frames >= end;
                }
                self.encode_ready_frames(octx, false)?;
                if complete {
                    return Ok(());
                }
            }
        }

        /// Binds the actual post-`write_header` time base for the output audio stream.
        pub(crate) fn bind_output_time_base(
            &mut self,
            octx: &ffmpeg_next::format::context::Output,
        ) {
            unsafe {
                let st = *(*octx.as_ptr()).streams.add(self.out_stream_index);
                self.out_time_base = (*st).time_base;
            }
        }

        /// Configures the clip rebase origin and upper timestamp boundary in microseconds.
        pub(crate) fn set_rebase_window(&mut self, rebase_origin_us: i64, end_us: i64) {
            self.rebase_origin_us = Some(rebase_origin_us);
            let span_us = end_us.saturating_sub(rebase_origin_us).max(0);
            let max_frames = ((i128::from(span_us) * i128::from(DOWNMIX_SAMPLE_RATE) + 500_000)
                / 1_000_000) as i64;
            self.max_output_frames = Some(max_frames.max(0));
        }

        /// Feeds one demuxed source audio packet into its corresponding decoder/resampler
        /// and encodes any full mixed AAC frames now ready across all tracks.
        ///
        /// # Safety
        /// `pkt` must be a valid non-null `AVPacket` pointer.
        pub(crate) unsafe fn push_packet(
            &mut self,
            src_stream_index: usize,
            pkt: *const ffi::AVPacket,
            octx: &mut ffmpeg_next::format::context::Output,
        ) -> Result<usize, RetraceError> {
            let Some(track_pos) = self
                .tracks
                .iter()
                .position(|t| t.src_stream_index == src_stream_index)
            else {
                return Ok(0);
            };

            let rebase_origin_us = self.rebase_origin_us.unwrap_or(0);
            let max_output_frames = self.max_output_frames;

            unsafe {
                const MAX_EAGAIN_RETRIES: usize = 64;
                let track = &mut self.tracks[track_pos];
                let mut eagain_retries = 0usize;

                loop {
                    let send_rc = ffi::avcodec_send_packet(track.decoder.as_mut_ptr(), pkt);
                    if send_rc == 0 {
                        break;
                    }
                    if send_rc == ffi::AVERROR(ffi::EAGAIN) {
                        let drained = Self::drain_decoded_frames_for_track(
                            track,
                            &mut self.decode_frame,
                            &mut self.resample_scratch,
                            rebase_origin_us,
                            max_output_frames,
                        )?;
                        eagain_retries += 1;
                        if drained == 0 || eagain_retries >= MAX_EAGAIN_RETRIES {
                            return Err(RetraceError::Media(format!(
                                "audio decoder remained in EAGAIN without accepting packet (drained={drained}, retries={eagain_retries})"
                            )));
                        }
                        continue;
                    }
                    return Err(av_err(send_rc, "avcodec_send_packet(downmix)"));
                }

                let _ = Self::drain_decoded_frames_for_track(
                    track,
                    &mut self.decode_frame,
                    &mut self.resample_scratch,
                    rebase_origin_us,
                    max_output_frames,
                )?;
            }

            self.encode_ready_frames(octx, false)
        }

        /// Flushes all track decoders, resamplers, remaining queued samples, and the AAC encoder.
        pub(crate) fn finish(
            mut self,
            octx: &mut ffmpeg_next::format::context::Output,
        ) -> Result<usize, RetraceError> {
            self.flush_tracks()?;
            let mut written_packets = self.encode_ready_frames(octx, true)?;

            // Flush native AAC encoder and write all delayed packets.
            let flush_rc =
                unsafe { ffi::avcodec_send_frame(self.encoder.as_mut_ptr(), ptr::null()) };
            if flush_rc < 0 && flush_rc != ffi::AVERROR_EOF {
                return Err(av_err(flush_rc, "avcodec_send_frame(aac flush)"));
            }
            written_packets += self.drain_encoded_packets(octx)?;

            Ok(written_packets)
        }

        fn flush_tracks(&mut self) -> Result<(), RetraceError> {
            let rebase_origin_us = self.rebase_origin_us.unwrap_or(0);
            let max_output_frames = self.max_output_frames;

            for track in &mut self.tracks {
                if !track.eof {
                    unsafe {
                        let _ = ffi::avcodec_send_packet(track.decoder.as_mut_ptr(), ptr::null());
                        let _ = Self::drain_decoded_frames_for_track(
                            track,
                            &mut self.decode_frame,
                            &mut self.resample_scratch,
                            rebase_origin_us,
                            max_output_frames,
                        )?;
                    }
                    self.resample_scratch.clear();
                    let flushed_frames = track.resampler.flush(&mut self.resample_scratch)?;
                    if flushed_frames > 0 {
                        Self::append_resampled_to_track(
                            track,
                            &self.resample_scratch,
                            None,
                            rebase_origin_us,
                            max_output_frames,
                        );
                    }
                    track.eof = true;
                }
            }
            Ok(())
        }

        unsafe fn drain_decoded_frames_for_track(
            track: &mut TrackDecodeState,
            decode_frame: &mut AvFrameGuard,
            resample_scratch: &mut Vec<f32>,
            rebase_origin_us: i64,
            max_output_frames: Option<i64>,
        ) -> Result<usize, RetraceError> {
            let mut received_frames = 0usize;
            loop {
                decode_frame.unref();
                let rc = unsafe {
                    ffi::avcodec_receive_frame(
                        track.decoder.as_mut_ptr(),
                        decode_frame.as_mut_ptr(),
                    )
                };
                if rc == ffi::AVERROR(ffi::EAGAIN) || rc == ffi::AVERROR_EOF {
                    break;
                }
                if rc < 0 {
                    return Err(av_err(rc, "avcodec_receive_frame(downmix)"));
                }
                received_frames += 1;

                let raw_pts = unsafe {
                    let f = decode_frame.as_ptr();
                    if (*f).best_effort_timestamp != ffi::AV_NOPTS_VALUE {
                        Some((*f).best_effort_timestamp)
                    } else if (*f).pts != ffi::AV_NOPTS_VALUE {
                        Some((*f).pts)
                    } else {
                        None
                    }
                };
                let frame_pts_us = raw_pts.map(|ts| rescale_to_us(ts, track.src_time_base));

                resample_scratch.clear();
                let produced_frames = unsafe {
                    track
                        .resampler
                        .convert_frame(decode_frame.as_ptr(), resample_scratch)?
                };
                if produced_frames > 0 {
                    Self::append_resampled_to_track(
                        track,
                        resample_scratch,
                        frame_pts_us,
                        rebase_origin_us,
                        max_output_frames,
                    );
                }
            }
            Ok(received_frames)
        }

        fn append_resampled_to_track(
            track: &mut TrackDecodeState,
            interleaved_stereo: &[f32],
            frame_pts_us: Option<i64>,
            rebase_origin_us: i64,
            max_output_frames: Option<i64>,
        ) {
            let channels = usize::from(DOWNMIX_CHANNELS);
            let mut total_frames = (interleaved_stereo.len() / channels) as i64;
            if total_frames == 0 {
                return;
            }

            let mut skip_frames: i64 = 0;

            if let Some(pts_us) = frame_pts_us {
                let numer = i128::from(pts_us.saturating_sub(rebase_origin_us))
                    * i128::from(DOWNMIX_SAMPLE_RATE);
                let target_frame = if numer >= 0 {
                    ((numer + 500_000) / 1_000_000) as i64
                } else {
                    ((numer - 500_000) / 1_000_000) as i64
                };

                if target_frame < track.start_frame {
                    skip_frames = (track.start_frame - target_frame).min(total_frames);
                } else if target_frame > track.cursor_frames + GAP_TOLERANCE_FRAMES {
                    let gap_frames = match max_output_frames {
                        Some(limit) => target_frame.min(limit).saturating_sub(track.cursor_frames),
                        None => target_frame.saturating_sub(track.cursor_frames),
                    };
                    if gap_frames > 0 {
                        let gap_samples = (gap_frames as usize).saturating_mul(channels);
                        track.pcm_queue.reserve(gap_samples);
                        for _ in 0..gap_samples {
                            track.pcm_queue.push_back(0.0);
                        }
                        track.cursor_frames = track.cursor_frames.saturating_add(gap_frames);
                    }
                }
            }

            if skip_frames >= total_frames {
                return;
            }

            let slice = &interleaved_stereo[(skip_frames as usize) * channels..];
            total_frames -= skip_frames;

            let allowed_frames = match max_output_frames {
                Some(limit) => {
                    if track.cursor_frames >= limit {
                        return;
                    }
                    total_frames.min(limit - track.cursor_frames)
                }
                None => total_frames,
            };

            if allowed_frames <= 0 {
                return;
            }

            let keep_samples = (allowed_frames as usize) * channels;
            track.pcm_queue.extend(&slice[..keep_samples]);
            track.cursor_frames = track.cursor_frames.saturating_add(allowed_frames);
        }

        fn encode_ready_frames(
            &mut self,
            octx: &mut ffmpeg_next::format::context::Output,
            drain_all: bool,
        ) -> Result<usize, RetraceError> {
            let channels = usize::from(DOWNMIX_CHANNELS);
            let frame_samples = self.frame_size * channels;
            let mut written_packets = 0usize;

            loop {
                let chunk_frames = if !drain_all {
                    let min_samples = self
                        .tracks
                        .iter()
                        .map(|t| t.pcm_queue.len())
                        .min()
                        .unwrap_or(0);
                    if min_samples < frame_samples {
                        break;
                    }
                    self.frame_size
                } else {
                    let max_samples = self
                        .tracks
                        .iter()
                        .map(|t| t.pcm_queue.len())
                        .max()
                        .unwrap_or(0);
                    if max_samples == 0 {
                        break;
                    }
                    (max_samples / channels).min(self.frame_size)
                };

                if chunk_frames == 0 {
                    break;
                }

                let emit_frames =
                    if chunk_frames < self.frame_size && !self.supports_small_last_frame {
                        self.frame_size
                    } else {
                        chunk_frames
                    };
                let pop_samples = chunk_frames * channels;
                let emit_samples = emit_frames * channels;

                let mut per_track_bufs: Vec<Vec<f32>> = Vec::with_capacity(self.tracks.len());
                for track in &mut self.tracks {
                    let mut buf = vec![0.0f32; emit_samples];
                    let avail = track.pcm_queue.len().min(pop_samples);
                    for dst in buf.iter_mut().take(avail) {
                        *dst = track.pcm_queue.pop_front().unwrap_or(0.0);
                    }
                    per_track_bufs.push(buf);
                }

                let track_slices: Vec<&[f32]> = per_track_bufs.iter().map(Vec::as_slice).collect();
                let mut mixed = vec![0.0f32; emit_samples];
                mix_stereo_f32_tracks(&track_slices, &mut mixed);

                self.send_mixed_aac_frame(&mixed, emit_frames)?;
                written_packets += self.drain_encoded_packets(octx)?;
            }

            Ok(written_packets)
        }

        fn send_mixed_aac_frame(
            &mut self,
            interleaved_stereo: &[f32],
            nb_samples: usize,
        ) -> Result<(), RetraceError> {
            unsafe {
                self.encode_frame.unref();
                let f = self.encode_frame.as_mut_ptr();
                (*f).nb_samples = nb_samples as i32;
                (*f).format = ffi::AVSampleFormat::AV_SAMPLE_FMT_FLTP as i32;
                (*f).sample_rate = DOWNMIX_SAMPLE_RATE as i32;
                ffi::av_channel_layout_uninit(&raw mut (*f).ch_layout);
                ffi::av_channel_layout_default(
                    &raw mut (*f).ch_layout,
                    i32::from(DOWNMIX_CHANNELS),
                );
                let buf_rc = ffi::av_frame_get_buffer(f, 0);
                if buf_rc < 0 {
                    return Err(av_err(buf_rc, "av_frame_get_buffer(aac)"));
                }
                let writable_rc = ffi::av_frame_make_writable(f);
                if writable_rc < 0 {
                    return Err(av_err(writable_rc, "av_frame_make_writable(aac)"));
                }

                // Deinterleave [L0, R0, L1, R1, ...] into planar FLTP channels.
                let left = std::slice::from_raw_parts_mut((*f).data[0].cast::<f32>(), nb_samples);
                let right = std::slice::from_raw_parts_mut((*f).data[1].cast::<f32>(), nb_samples);
                for i in 0..nb_samples {
                    left[i] = interleaved_stereo[i * 2];
                    right[i] = interleaved_stereo[i * 2 + 1];
                }

                (*f).pts = self.encoded_frames;
                self.encoded_frames = self.encoded_frames.saturating_add(nb_samples as i64);

                let send_rc = ffi::avcodec_send_frame(self.encoder.as_mut_ptr(), f);
                if send_rc < 0 {
                    return Err(av_err(send_rc, "avcodec_send_frame(aac)"));
                }
            }
            Ok(())
        }

        fn drain_encoded_packets(
            &mut self,
            octx: &mut ffmpeg_next::format::context::Output,
        ) -> Result<usize, RetraceError> {
            let mut count = 0usize;
            loop {
                self.enc_pkt.unref();
                let rc = unsafe {
                    ffi::avcodec_receive_packet(
                        self.encoder.as_mut_ptr(),
                        self.enc_pkt.as_mut_ptr(),
                    )
                };
                if rc == ffi::AVERROR(ffi::EAGAIN) || rc == ffi::AVERROR_EOF {
                    break;
                }
                if rc < 0 {
                    return Err(av_err(rc, "avcodec_receive_packet(aac)"));
                }

                unsafe {
                    let pkt = self.enc_pkt.as_mut_ptr();
                    (*pkt).stream_index = self.out_stream_index as i32;
                    (*pkt).pos = -1;

                    let raw_pts = if (*pkt).pts != ffi::AV_NOPTS_VALUE {
                        ffi::av_rescale_q((*pkt).pts, self.encoder_time_base, self.out_time_base)
                    } else {
                        rescale_from_us(0, self.out_time_base)
                    };
                    let raw_dts = if (*pkt).dts != ffi::AV_NOPTS_VALUE {
                        ffi::av_rescale_q((*pkt).dts, self.encoder_time_base, self.out_time_base)
                    } else {
                        raw_pts
                    };
                    let shift = *self
                        .output_ts_shift
                        .get_or_insert_with(|| (-raw_dts.min(raw_pts)).max(0));
                    let shifted_pts = raw_pts.saturating_add(shift).max(0);
                    let shifted_dts = raw_dts.saturating_add(shift).max(0);
                    let (pts, dts) = self.dts_tracker.normalize(shifted_pts, shifted_dts);
                    (*pkt).pts = pts;
                    (*pkt).dts = dts;
                    if (*pkt).duration > 0 {
                        (*pkt).duration = ffi::av_rescale_q(
                            (*pkt).duration,
                            self.encoder_time_base,
                            self.out_time_base,
                        )
                        .max(1);
                    }

                    let write_rc = ffi::av_interleaved_write_frame(octx.as_mut_ptr(), pkt);
                    if write_rc < 0 {
                        return Err(av_err(write_rc, "av_interleaved_write_frame(aac downmix)"));
                    }
                }
                count += 1;
            }
            Ok(count)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mix_stereo_f32_tracks;

    #[test]
    fn mix_stereo_sums_tracks_and_clamps_peaks() {
        let t0 = [0.6f32, -0.7, 0.25, -0.25];
        let t1 = [0.7f32, -0.6, 0.25, 0.50];
        let mut out = [0.0f32; 4];
        mix_stereo_f32_tracks(&[&t0, &t1], &mut out);
        assert_eq!(out, [1.0, -1.0, 0.5, 0.25]);
    }
}
