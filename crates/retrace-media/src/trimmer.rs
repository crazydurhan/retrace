//! Clip trimmer, keyframe-snapped and lossless or exact and re-encoded, with multi-track stream copy and optional
//! share-ready stereo AAC-LC audio downmix.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use retrace_core::{ClockUs, RetraceError};
use serde::{Deserialize, Serialize};

#[cfg(feature = "ffmpeg")]
use crate::fit::FitPlan;

/// Audio stream export strategy for [`LosslessTrimmer::trim_clip`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioExportMode {
    /// Losslessly stream-copy only the selected zero-based audio tracks as separate streams.
    KeepSelectedSeparate {
        /// Zero-based logical audio track indices to preserve.
        track_indices: Vec<u8>,
    },
    /// Decode selected audio tracks, mix to 48 kHz stereo float32, and encode a single stereo
    /// AAC-LC track via FFmpeg's built-in LGPL native `aac` encoder (ideal for web/sharing).
    DownmixStereoAac {
        /// Zero-based logical audio track indices to mix together.
        track_indices: Vec<u8>,
        /// Target AAC-LC bitrate in kbps (e.g. `192`).
        bitrate_kbps: u32,
    },
    /// Export video stream only with no audio tracks.
    MuteAll,
}

/// What a trim does with the video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrimVideo {
    /// Copies it from the keyframe before the start on.
    Copy,
    /// Like [`Self::Copy`], but the MP4 begins with its whole index, so that browsers play it while
    /// it loads.
    CopyForWeb,
    /// Encodes it again, so that it starts at exactly the requested frame.
    Exact,
    /// Like [`Self::Exact`], but as H.264 and small enough that the file has at most `max_bytes`.
    /// [`crate::longest_that_fits_ms`] tells what is too long for that.
    Fit {
        /// Size limit of the file.
        max_bytes: u64,
    },
}

/// Metadata summarizing a completed lossless trim operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrimResult {
    /// Final atomic output path written on disk.
    pub output_path: PathBuf,
    /// Actual start timestamp snapped to the nearest keyframe at or before requested `start_us`.
    pub actual_start_us: ClockUs,
    /// Actual end timestamp covered by the trimmed clip in source coordinates.
    pub actual_end_us: ClockUs,
    /// Output clip duration in milliseconds.
    pub duration_ms: u64,
    /// Final output file size in bytes.
    pub size_bytes: u64,
    /// Number of output audio tracks written.
    pub audio_track_count: usize,
    /// Number of video packets written.
    pub video_packet_count: usize,
}

/// Shows from another thread how far a trim is, and can stop it.
#[derive(Debug, Default)]
pub struct TrimProgress {
    /// Finished part in thousandths.
    done: AtomicU32,
    cancelled: AtomicBool,
}

impl TrimProgress {
    /// Finished part, from `0.0` to `1.0`.
    pub fn fraction(&self) -> f32 {
        self.done.load(Ordering::Relaxed) as f32 / 1_000.0
    }

    /// Makes the trim end with [`RetraceError::Cancelled`], unless it is about to finish anyway.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Whether [`Self::cancel`] was called.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    #[cfg(feature = "ffmpeg")]
    pub(crate) fn reach(&self, position_us: i64, start_us: i64, end_us: i64) {
        let part = (position_us - start_us) as f64 / (end_us - start_us).max(1) as f64;
        let done = (part.clamp(0.0, 1.0) * 1_000.0) as u32;
        self.done.fetch_max(done, Ordering::Relaxed);
    }

    #[cfg(feature = "ffmpeg")]
    fn start_over(&self) {
        self.done.store(0, Ordering::Relaxed);
    }
}

/// Stateless lossless GOP-snapped clip trimmer.
pub struct LosslessTrimmer;

impl LosslessTrimmer {
    /// Trims `src` to `[start_us, end_us]` and writes the result atomically to `dest`.
    ///
    /// - Rejects `start_us < 0`, `start_us >= end_us`, out-of-range `start_us >= duration` or
    ///   `end_us > duration`, out-of-range audio track indices, and canonicalized in-place
    ///   overwrite (`src == dest`).
    /// - Snaps `start_us` backward to the nearest preceding video keyframe (`AV_PKT_FLAG_KEY`)
    ///   and copies video packets losslessly with zero re-encoding.
    /// - Writes to `<dest>.retrace.tmp` and atomically renames on success; removes `.retrace.tmp`
    ///   on any error.
    pub fn trim_clip(
        src: &Path,
        dest: &Path,
        start_us: ClockUs,
        end_us: ClockUs,
        audio_mode: AudioExportMode,
    ) -> Result<TrimResult, RetraceError> {
        let progress = TrimProgress::default();
        Self::trim(
            src,
            dest,
            start_us,
            end_us,
            audio_mode,
            TrimVideo::Copy,
            &progress,
        )
    }

    /// Like [`Self::trim_clip`], but starts at the frame shown at `start_us` instead of the
    /// keyframe before it. This re-encodes the video, on the graphics card where possible, which
    /// takes longer and costs a little quality.
    pub fn trim_clip_exact(
        src: &Path,
        dest: &Path,
        start_us: ClockUs,
        end_us: ClockUs,
        audio_mode: AudioExportMode,
    ) -> Result<TrimResult, RetraceError> {
        let progress = TrimProgress::default();
        Self::trim(
            src,
            dest,
            start_us,
            end_us,
            audio_mode,
            TrimVideo::Exact,
            &progress,
        )
    }

    /// Trims as `video` says, for a caller that watches or stops it through `progress`. A stopped
    /// trim leaves no file.
    #[cfg_attr(not(feature = "ffmpeg"), allow(unused_variables))]
    pub fn trim(
        src: &Path,
        dest: &Path,
        start_us: ClockUs,
        end_us: ClockUs,
        audio_mode: AudioExportMode,
        video: TrimVideo,
        progress: &TrimProgress,
    ) -> Result<TrimResult, RetraceError> {
        validate_trim_preconditions(src, dest, start_us, end_us, &audio_mode)?;

        #[cfg(not(feature = "ffmpeg"))]
        {
            Err(crate::ffmpeg_disabled_error("LosslessTrimmer::trim_clip"))
        }

        #[cfg(feature = "ffmpeg")]
        {
            let for_web = !matches!(video, TrimVideo::Copy | TrimVideo::Exact);
            let write = |audio_mode, exact, fit: Option<&FitPlan>| {
                write_trim(
                    src, dest, start_us, end_us, audio_mode, exact, fit, for_web, progress,
                )
            };
            let written = match video {
                TrimVideo::Copy | TrimVideo::CopyForWeb => write(audio_mode, false, None)?,
                TrimVideo::Exact => write(audio_mode, true, None)?,
                TrimVideo::Fit { max_bytes } => {
                    let duration_ms = (end_us.0 - start_us.0) as u64 / 1_000;
                    write_fitting(src, duration_ms, max_bytes, audio_mode, progress, write)?
                }
            };
            written.finish(progress)
        }
    }
}

/// Validates platform-independent trim arguments before opening FFmpeg or touching the filesystem.
fn validate_trim_preconditions(
    src: &Path,
    dest: &Path,
    start_us: ClockUs,
    end_us: ClockUs,
    audio_mode: &AudioExportMode,
) -> Result<(), RetraceError> {
    if start_us.0 < 0 {
        return Err(RetraceError::InvalidArgument(format!(
            "trim start_us must be non-negative, got {start_us}"
        )));
    }
    if start_us >= end_us {
        return Err(RetraceError::InvalidArgument(format!(
            "trim range must satisfy start_us < end_us (got {start_us}..{end_us})"
        )));
    }
    if let AudioExportMode::DownmixStereoAac { bitrate_kbps, .. } = audio_mode
        && *bitrate_kbps == 0
    {
        return Err(RetraceError::InvalidArgument(
            "DownmixStereoAac bitrate_kbps must be > 0".into(),
        ));
    }
    if crate::paths_refer_to_same_file(src, dest)? {
        return Err(RetraceError::InvalidArgument(format!(
            "refusing in-place trim overwrite: '{}' and '{}' resolve to the same file",
            src.display(),
            dest.display()
        )));
    }
    Ok(())
}

#[cfg(feature = "ffmpeg")]
enum AudioPipeline {
    None,
    CopySeparate {
        /// Maps `source_stream_index -> (out_stream_index, src_time_base)`.
        stream_map: std::collections::HashMap<usize, (usize, ffmpeg_next::ffi::AVRational)>,
    },
    Downmix(crate::audio_downmix::pipeline::StereoAacDownmixer),
}

#[cfg(feature = "ffmpeg")]
impl AudioPipeline {
    #[allow(clippy::too_many_arguments)]
    fn process_packet(
        &mut self,
        src_stream_idx: usize,
        pts_us: i64,
        pkt: &mut crate::ff::AvPacketGuard,
        rebase_origin_us: i64,
        end_us: i64,
        out_tbs: &[ffmpeg_next::ffi::AVRational],
        dts_trackers: &mut [crate::MonotonicDtsTracker],
        octx: &mut ffmpeg_next::format::context::Output,
        finished_audio_streams: &mut std::collections::HashSet<usize>,
    ) -> Result<(), RetraceError> {
        use ffmpeg_next::ffi;

        use crate::ff::{av_err, rescale_from_us, rescale_to_us};

        match self {
            Self::None => Ok(()),
            Self::CopySeparate { stream_map } => {
                let Some(&(out_sidx, src_tb)) = stream_map.get(&src_stream_idx) else {
                    return Ok(());
                };
                if pts_us < rebase_origin_us {
                    return Ok(());
                }
                if pts_us >= end_us {
                    finished_audio_streams.insert(src_stream_idx);
                    return Ok(());
                }

                let rel_us = pts_us.saturating_sub(rebase_origin_us).max(0);
                let out_tb = out_tbs[out_sidx];
                let raw_ts = rescale_from_us(rel_us, out_tb);
                let (norm_pts, norm_dts) = dts_trackers[out_sidx].normalize(raw_ts, raw_ts);

                unsafe {
                    let p = pkt.as_mut_ptr();
                    let dur_us = if (*p).duration > 0 {
                        rescale_to_us((*p).duration, src_tb).max(1)
                    } else {
                        1
                    };
                    (*p).stream_index = out_sidx as i32;
                    (*p).pts = norm_pts;
                    (*p).dts = norm_dts;
                    (*p).duration = rescale_from_us(dur_us, out_tb).max(1);
                    (*p).pos = -1;
                    let wrc = ffi::av_interleaved_write_frame(octx.as_mut_ptr(), p);
                    if wrc < 0 {
                        return Err(av_err(wrc, "av_interleaved_write_frame(trim audio copy)"));
                    }
                }
                Ok(())
            }
            Self::Downmix(dm) => {
                // Allow a small tail margin past `end_us` so AAC priming/delay completes;
                // `StereoAacDownmixer` strictly caps emitted samples to `max_output_frames`.
                if pts_us >= end_us.saturating_add(100_000) {
                    finished_audio_streams.insert(src_stream_idx);
                    return Ok(());
                }
                unsafe {
                    dm.push_packet(src_stream_idx, pkt.as_mut_ptr(), octx)?;
                }
                Ok(())
            }
        }
    }
}

/// A complete trim that has not got its final name yet. Dropping it deletes the file.
#[cfg(feature = "ffmpeg")]
struct WrittenTrim {
    guard: crate::TempFileGuard,
    result: TrimResult,
}

#[cfg(feature = "ffmpeg")]
impl WrittenTrim {
    fn finish(self, progress: &TrimProgress) -> Result<TrimResult, RetraceError> {
        if progress.is_cancelled() {
            return Err(RetraceError::Cancelled);
        }
        self.guard.flush_to_disk();
        self.guard.commit()?;
        progress.reach(1, 0, 1);
        Ok(self.result)
    }
}

/// Attempts at fitting a size limit. The first one nearly always fits.
#[cfg(feature = "ffmpeg")]
const FIT_ATTEMPTS: usize = 5;

/// Calls `write` with a lower rate each time until the file has at most `max_bytes`.
#[cfg(feature = "ffmpeg")]
fn write_fitting(
    src: &Path,
    duration_ms: u64,
    max_bytes: u64,
    audio_mode: AudioExportMode,
    progress: &TrimProgress,
    write: impl Fn(AudioExportMode, bool, Option<&FitPlan>) -> Result<WrittenTrim, RetraceError>,
) -> Result<WrittenTrim, RetraceError> {
    let info = crate::ClipDecoder::open(src, false)?.probe_info();
    let mut bit_rate = crate::fit::total_bit_rate(max_bytes, duration_ms)?;
    // Chats play only the first track.
    let track_indices = match audio_mode {
        AudioExportMode::MuteAll => Vec::new(),
        AudioExportMode::KeepSelectedSeparate { track_indices }
        | AudioExportMode::DownmixStereoAac { track_indices, .. } => track_indices,
    };
    for _ in 0..FIT_ATTEMPTS {
        let plan = FitPlan::new(
            (info.width, info.height),
            info.fps.round() as u32,
            bit_rate,
            !track_indices.is_empty(),
        );
        let audio_mode = if track_indices.is_empty() {
            AudioExportMode::MuteAll
        } else {
            AudioExportMode::DownmixStereoAac {
                track_indices: track_indices.clone(),
                bitrate_kbps: plan.audio_kbps,
            }
        };
        let written = write(audio_mode, true, Some(&plan))?;
        let size = written.result.size_bytes;
        if size <= max_bytes {
            return Ok(written);
        }
        tracing::info!(size, max_bytes, ?plan, "clip still too large; trying again");
        // As much lower as it was too large, and a little more.
        bit_rate = (u128::from(bit_rate) * u128::from(max_bytes) * 92
            / (u128::from(size.max(1)) * 100)) as u64;
        progress.start_over();
    }
    Err(RetraceError::Media(format!(
        "the encoder did not get the clip below {max_bytes} bytes"
    )))
}

#[cfg(feature = "ffmpeg")]
#[allow(clippy::too_many_arguments)]
fn write_trim(
    src: &Path,
    dest: &Path,
    start_us: ClockUs,
    end_us: ClockUs,
    audio_mode: AudioExportMode,
    exact: bool,
    fit: Option<&FitPlan>,
    for_web: bool,
    progress: &TrimProgress,
) -> Result<WrittenTrim, RetraceError> {
    use std::collections::{HashMap, HashSet};

    use ffmpeg_next::ffi;

    use crate::audio_downmix::pipeline::StereoAacDownmixer;
    use crate::ff::{
        AvPacketGuard, av_err, container_format_name, infer_container_from_path, init_ffmpeg,
        probe_duration_us, read_stream_title, rescale_from_us, rescale_to_us, set_stream_title,
        write_header_for_container, write_shareable_mp4_header,
    };
    use crate::reencode::{Source, VideoReencoder};
    use crate::{MonotonicDtsTracker, TempFileGuard};

    init_ffmpeg()?;

    let mut ictx = ffmpeg_next::format::input(src).map_err(|e| {
        av_err(
            e.into(),
            &format!("failed to open source clip '{}'", src.display()),
        )
    })?;

    // Locate video stream and enumerate all audio streams in container order.
    let video_stream_idx = ictx
        .streams()
        .best(ffmpeg_next::media::Type::Video)
        .map(|s| s.index())
        .ok_or_else(|| {
            RetraceError::Media(format!(
                "source clip '{}' has no video stream",
                src.display()
            ))
        })?;

    let (video_in_tb, source_audio_streams) = unsafe {
        let nb = (*ictx.as_ptr()).nb_streams as usize;
        let vst = *(*ictx.as_ptr()).streams.add(video_stream_idx);
        let mut audio_streams = Vec::new();
        for sidx in 0..nb {
            let st = *(*ictx.as_ptr()).streams.add(sidx);
            if (*(*st).codecpar).codec_type == ffi::AVMediaType::AVMEDIA_TYPE_AUDIO {
                let logical_idx = audio_streams.len() as u8;
                let title = read_stream_title(st, logical_idx);
                audio_streams.push((sidx, (*st).time_base, title));
            }
        }
        ((*vst).time_base, audio_streams)
    };

    // Probe total duration and validate `start_us` and `end_us` bounds.
    let clip_duration_us = probe_duration_us(&mut ictx, video_stream_idx);
    if clip_duration_us > 0 {
        if start_us.0 >= clip_duration_us {
            return Err(RetraceError::InvalidArgument(format!(
                "trim start_us ({start_us}) is at or beyond clip duration ({clip_duration_us}us)"
            )));
        }
        if end_us.0 > clip_duration_us {
            return Err(RetraceError::InvalidArgument(format!(
                "trim end_us ({end_us}) exceeds clip duration ({clip_duration_us}us)"
            )));
        }
    }

    // Resolve and validate selected logical audio tracks.
    let selected_audio: Vec<(usize, ffi::AVRational, String)> = match &audio_mode {
        AudioExportMode::MuteAll => Vec::new(),
        AudioExportMode::KeepSelectedSeparate { track_indices }
        | AudioExportMode::DownmixStereoAac { track_indices, .. } => {
            let mut seen = HashSet::new();
            let mut resolved = Vec::new();
            for &tidx in track_indices {
                if !seen.insert(tidx) {
                    continue;
                }
                let entry = source_audio_streams.get(usize::from(tidx)).ok_or_else(|| {
                    RetraceError::InvalidArgument(format!(
                        "audio track index {tidx} out of range (clip has {} audio track(s))",
                        source_audio_streams.len()
                    ))
                })?;
                resolved.push(entry.clone());
            }
            resolved
        }
    };

    // Determine exact nearest preceding video keyframe timestamp when `start_us > 0`.
    let target_keyframe_pts_us = if start_us.0 > 0 {
        find_nearest_preceding_keyframe_us(&mut ictx, video_stream_idx, video_in_tb, start_us.0)?
    } else {
        None
    };

    // Seek input container back to the keyframe target (or clip start).
    let seek_target_us = target_keyframe_pts_us.unwrap_or(0).max(0);
    unsafe {
        let rc = ffi::av_seek_frame(
            ictx.as_mut_ptr(),
            -1,
            seek_target_us,
            ffi::AVSEEK_FLAG_BACKWARD,
        );
        if rc < 0 && seek_target_us > 0 {
            let rc0 = ffi::av_seek_frame(ictx.as_mut_ptr(), -1, 0, ffi::AVSEEK_FLAG_BACKWARD);
            if rc0 < 0 {
                return Err(av_err(rc0, "av_seek_frame(reset)"));
            }
        }
    }

    let out_container = infer_container_from_path(dest);
    let fmt_name = container_format_name(out_container);
    let guard = TempFileGuard::new(dest)?;

    let (actual_start_us, actual_end_us, video_packet_count, audio_track_count) = {
        let mut octx = ffmpeg_next::format::output_as(guard.tmp_path(), fmt_name).map_err(|e| {
            av_err(
                e.into(),
                &format!("failed to open '{}'", guard.tmp_path().display()),
            )
        })?;

        // 1. Add the video stream, copied unless the cut has to be exact.
        let mut reencoder = None;
        let out_video_idx = if exact {
            reencoder = Some(VideoReencoder::new(
                Source {
                    ictx: &ictx,
                    stream: video_stream_idx,
                    range_us: (start_us.0, end_us.0),
                    offset_us: 0,
                },
                fit,
                &mut octx,
            )?);
            0
        } else {
            let mut vstream = octx.add_stream(None::<ffmpeg_next::Codec>).map_err(|e| {
                RetraceError::Media(format!("failed to add output video stream: {e}"))
            })?;
            let idx = vstream.index();
            unsafe {
                let in_st = *(*ictx.as_ptr()).streams.add(video_stream_idx);
                let out_st = vstream.as_mut_ptr();
                let rc = ffi::avcodec_parameters_copy((*out_st).codecpar, (*in_st).codecpar);
                if rc < 0 {
                    return Err(av_err(rc, "avcodec_parameters_copy(video)"));
                }
                (*(*out_st).codecpar).codec_tag = 0;
                (*out_st).avg_frame_rate = (*in_st).avg_frame_rate;
                (*out_st).r_frame_rate = (*in_st).r_frame_rate;
                (*out_st).time_base = (*in_st).time_base;
            }
            idx
        };

        // 2. Configure audio streams based on `AudioExportMode`.
        let (mut audio_pipeline, out_audio_track_count) = match &audio_mode {
            AudioExportMode::MuteAll => (AudioPipeline::None, 0usize),
            AudioExportMode::KeepSelectedSeparate { .. } if selected_audio.is_empty() => {
                (AudioPipeline::None, 0usize)
            }
            AudioExportMode::DownmixStereoAac { .. } if selected_audio.is_empty() => {
                (AudioPipeline::None, 0usize)
            }
            AudioExportMode::KeepSelectedSeparate { .. } => {
                let mut stream_map = HashMap::with_capacity(selected_audio.len());
                for (src_sidx, src_tb, title) in &selected_audio {
                    let mut astream = octx.add_stream(None::<ffmpeg_next::Codec>).map_err(|e| {
                        RetraceError::Media(format!("failed to add output audio stream: {e}"))
                    })?;
                    let out_sidx = astream.index();
                    unsafe {
                        let in_st = *(*ictx.as_ptr()).streams.add(*src_sidx);
                        let out_st = astream.as_mut_ptr();
                        let rc =
                            ffi::avcodec_parameters_copy((*out_st).codecpar, (*in_st).codecpar);
                        if rc < 0 {
                            return Err(av_err(rc, "avcodec_parameters_copy(audio)"));
                        }
                        (*(*out_st).codecpar).codec_tag = 0;
                        (*out_st).time_base = (*in_st).time_base;
                        set_stream_title(out_st, title);
                    }
                    stream_map.insert(*src_sidx, (out_sidx, *src_tb));
                }
                let count = selected_audio.len();
                (AudioPipeline::CopySeparate { stream_map }, count)
            }
            AudioExportMode::DownmixStereoAac { bitrate_kbps, .. } => {
                let src_indices: Vec<usize> =
                    selected_audio.iter().map(|(sidx, _, _)| *sidx).collect();
                let title = if selected_audio.len() == 1 {
                    selected_audio[0].2.clone()
                } else {
                    "Stereo Mix".to_string()
                };
                let downmixer =
                    StereoAacDownmixer::new(&ictx, &src_indices, *bitrate_kbps, &mut octx, &title)?;
                (AudioPipeline::Downmix(downmixer), 1usize)
            }
        };

        // 3. Write output container header and capture post-header timebases.
        if for_web {
            write_shareable_mp4_header(&mut octx)?;
        } else {
            write_header_for_container(&mut octx, out_container)?;
        }

        let num_out_streams = octx.nb_streams() as usize;
        let mut out_tbs = Vec::with_capacity(num_out_streams);
        for sidx in 0..num_out_streams {
            let tb = unsafe { (*(*(*octx.as_ptr()).streams.add(sidx))).time_base };
            out_tbs.push(tb);
        }
        if let AudioPipeline::Downmix(ref mut dm) = audio_pipeline {
            dm.bind_output_time_base(&octx);
        }

        if let Some(reencoder) = &mut reencoder {
            reencoder.bind_output_time_base(out_tbs[out_video_idx]);
        }

        let mut dts_trackers = vec![MonotonicDtsTracker::default(); num_out_streams];

        // 4. Demux & stream-copy video + copy/downmix selected audio packets.
        let mut anchor_video_pts_us: Option<i64> = None;
        let mut rebase_origin_us: i64 = 0;
        let mut video_done = false;
        let mut video_packet_count = 0usize;
        let mut max_video_end_us: i64 = 0;
        let mut finished_audio_streams: HashSet<usize> = HashSet::new();
        let selected_audio_count = selected_audio.len();

        // Buffer audio packets that appear shortly before the anchor video keyframe so the
        // first ~50-100ms of audio right at the trim boundary are preserved cleanly.
        let mut pending_audio: Vec<(usize, i64, AvPacketGuard)> = Vec::new();
        let mut read_pkt = AvPacketGuard::alloc()?;

        loop {
            if progress.is_cancelled() {
                return Err(RetraceError::Cancelled);
            }
            read_pkt.unref();
            let rc = unsafe { ffi::av_read_frame(ictx.as_mut_ptr(), read_pkt.as_mut_ptr()) };
            if rc == ffi::AVERROR_EOF {
                break;
            }
            if rc < 0 {
                return Err(av_err(rc, "av_read_frame(trim)"));
            }

            let sidx = unsafe { (*read_pkt.as_mut_ptr()).stream_index as usize };

            if sidx == video_stream_idx {
                if video_done {
                    continue;
                }
                let (pts_us, dts_us, dur_us, is_key) = unsafe {
                    let p = read_pkt.as_mut_ptr();
                    let raw_pts = if (*p).pts != ffi::AV_NOPTS_VALUE {
                        (*p).pts
                    } else if (*p).dts != ffi::AV_NOPTS_VALUE {
                        (*p).dts
                    } else {
                        0
                    };
                    let raw_dts = if (*p).dts != ffi::AV_NOPTS_VALUE {
                        (*p).dts
                    } else {
                        raw_pts
                    };
                    let pts_u = rescale_to_us(raw_pts, video_in_tb);
                    let dts_u = rescale_to_us(raw_dts, video_in_tb);
                    let dur_u = if (*p).duration > 0 {
                        rescale_to_us((*p).duration, video_in_tb).max(1)
                    } else {
                        1
                    };
                    let key = ((*p).flags & ffi::AV_PKT_FLAG_KEY) != 0;
                    (pts_u, dts_u, dur_u, key)
                };

                if anchor_video_pts_us.is_none() {
                    if !is_key {
                        continue;
                    }
                    if let Some(target_kf) = target_keyframe_pts_us {
                        // Advance to the exact nearest preceding keyframe <= start_us.
                        if pts_us + 1_000 < target_kf {
                            continue;
                        }
                    }

                    let anchor_pts = pts_us;
                    let origin = if exact {
                        start_us.0
                    } else {
                        pts_us.min(dts_us)
                    };
                    anchor_video_pts_us = Some(anchor_pts);
                    rebase_origin_us = origin;
                    max_video_end_us = anchor_pts;

                    if let AudioPipeline::Downmix(ref mut dm) = audio_pipeline {
                        dm.set_rebase_window(origin, end_us.0);
                    }

                    for (a_sidx, a_pts_us, mut a_pkt) in pending_audio.drain(..) {
                        audio_pipeline.process_packet(
                            a_sidx,
                            a_pts_us,
                            &mut a_pkt,
                            origin,
                            end_us.0,
                            &out_tbs,
                            &mut dts_trackers,
                            &mut octx,
                            &mut finished_audio_streams,
                        )?;
                    }
                }

                let anchor_pts = anchor_video_pts_us.expect("anchor set above");
                // An exact cut decodes from the keyframe on, which also takes time.
                progress.reach(dts_us, anchor_pts, end_us.0);

                // Skip open-GOP leading B-frames whose presentation timestamp precedes the anchor.
                if pts_us < anchor_pts {
                    continue;
                }

                // Stop video once decode order reaches `end_us` so preceding B-frames keep their
                // reference frames intact.
                if (exact || video_packet_count > 0) && dts_us >= end_us.0 {
                    video_done = true;
                    if selected_audio_count == 0
                        || finished_audio_streams.len() >= selected_audio_count
                    {
                        break;
                    }
                    continue;
                }

                if let Some(reencoder) = &mut reencoder {
                    reencoder.push(&mut read_pkt, &mut octx)?;
                    continue;
                }

                let rel_dts_us = dts_us.saturating_sub(rebase_origin_us).max(0);
                let rel_pts_us = pts_us
                    .max(dts_us)
                    .saturating_sub(rebase_origin_us)
                    .max(rel_dts_us);

                let out_tb = out_tbs[out_video_idx];
                let raw_dts = rescale_from_us(rel_dts_us, out_tb);
                let raw_pts = rescale_from_us(rel_pts_us, out_tb);
                let (norm_pts, norm_dts) = dts_trackers[out_video_idx].normalize(raw_pts, raw_dts);
                let out_dur = rescale_from_us(dur_us, out_tb).max(1);

                unsafe {
                    let p = read_pkt.as_mut_ptr();
                    (*p).stream_index = out_video_idx as i32;
                    (*p).pts = norm_pts;
                    (*p).dts = norm_dts;
                    (*p).duration = out_dur;
                    (*p).pos = -1;
                    let wrc = ffi::av_interleaved_write_frame(octx.as_mut_ptr(), p);
                    if wrc < 0 {
                        return Err(av_err(wrc, "av_interleaved_write_frame(trim video)"));
                    }
                }
                video_packet_count += 1;
                max_video_end_us = max_video_end_us.max(pts_us.saturating_add(dur_us));
            } else if let Some(&(_, a_in_tb, _)) =
                selected_audio.iter().find(|&&(idx, _, _)| idx == sidx)
            {
                let a_pts_us = unsafe {
                    let p = read_pkt.as_mut_ptr();
                    let raw = if (*p).pts != ffi::AV_NOPTS_VALUE {
                        (*p).pts
                    } else if (*p).dts != ffi::AV_NOPTS_VALUE {
                        (*p).dts
                    } else {
                        0
                    };
                    rescale_to_us(raw, a_in_tb)
                };

                if anchor_video_pts_us.is_none() {
                    let cutoff = target_keyframe_pts_us.unwrap_or(0).saturating_sub(500_000);
                    if a_pts_us >= cutoff {
                        let mut cloned = AvPacketGuard::alloc()?;
                        let crc = unsafe {
                            ffi::av_packet_ref(cloned.as_mut_ptr(), read_pkt.as_mut_ptr())
                        };
                        if crc < 0 {
                            return Err(av_err(crc, "av_packet_ref(pending audio)"));
                        }
                        if pending_audio.len() > 512 {
                            pending_audio.remove(0);
                        }
                        pending_audio.push((sidx, a_pts_us, cloned));
                    }
                    continue;
                }

                audio_pipeline.process_packet(
                    sidx,
                    a_pts_us,
                    &mut read_pkt,
                    rebase_origin_us,
                    end_us.0,
                    &out_tbs,
                    &mut dts_trackers,
                    &mut octx,
                    &mut finished_audio_streams,
                )?;

                if video_done && finished_audio_streams.len() >= selected_audio_count {
                    break;
                }
            }
        }

        if let Some(reencoder) = &mut reencoder {
            reencoder.end_source(&mut octx)?;
            reencoder.finish(&mut octx)?;
            video_packet_count = reencoder.frames();
            max_video_end_us = reencoder.reached_us();
        }
        if let AudioPipeline::Downmix(dm) = audio_pipeline {
            dm.finish(&mut octx)?;
        }

        if video_packet_count == 0 {
            return Err(RetraceError::Media(format!(
                "no video found within trim range {start_us}..{end_us}"
            )));
        }

        let trailer_rc = unsafe { ffi::av_write_trailer(octx.as_mut_ptr()) };
        if trailer_rc < 0 {
            return Err(av_err(trailer_rc, "av_write_trailer(trim)"));
        }

        let actual_start = anchor_video_pts_us.filter(|_| !exact).unwrap_or(start_us.0);
        let actual_end = max_video_end_us.max(actual_start);
        (
            actual_start,
            actual_end,
            video_packet_count,
            out_audio_track_count,
        )
    };

    drop(ictx);
    let size_bytes = std::fs::metadata(guard.tmp_path())?.len();
    let duration_ms = (actual_end_us.saturating_sub(actual_start_us).max(0) as u64) / 1_000;

    let result = TrimResult {
        output_path: dest.to_path_buf(),
        actual_start_us: ClockUs(actual_start_us),
        actual_end_us: ClockUs(actual_end_us),
        duration_ms,
        size_bytes,
        audio_track_count,
        video_packet_count,
    };
    Ok(WrittenTrim { guard, result })
}

#[cfg(feature = "ffmpeg")]
fn find_nearest_preceding_keyframe_us(
    ictx: &mut ffmpeg_next::format::context::Input,
    video_stream_idx: usize,
    video_tb: ffmpeg_next::ffi::AVRational,
    start_us: i64,
) -> Result<Option<i64>, RetraceError> {
    use ffmpeg_next::ffi;

    use crate::ff::{AvPacketGuard, rescale_from_us, rescale_to_us};

    let target_tb_ts = rescale_from_us(start_us, video_tb);
    unsafe {
        let rc = ffi::av_seek_frame(
            ictx.as_mut_ptr(),
            video_stream_idx as i32,
            target_tb_ts,
            ffi::AVSEEK_FLAG_BACKWARD,
        );
        if rc < 0 {
            let _ = ffi::av_seek_frame(ictx.as_mut_ptr(), -1, 0, ffi::AVSEEK_FLAG_BACKWARD);
        }
    }

    let mut pkt = AvPacketGuard::alloc()?;
    let mut best_keyframe_us: Option<i64> = None;

    loop {
        pkt.unref();
        let rc = unsafe { ffi::av_read_frame(ictx.as_mut_ptr(), pkt.as_mut_ptr()) };
        if rc < 0 {
            break;
        }
        unsafe {
            let p = pkt.as_mut_ptr();
            if (*p).stream_index as usize != video_stream_idx {
                continue;
            }
            let raw_pts = if (*p).pts != ffi::AV_NOPTS_VALUE {
                (*p).pts
            } else if (*p).dts != ffi::AV_NOPTS_VALUE {
                (*p).dts
            } else {
                continue;
            };
            let pts_us = rescale_to_us(raw_pts, video_tb);
            let is_key = ((*p).flags & ffi::AV_PKT_FLAG_KEY) != 0;
            if is_key && pts_us <= start_us {
                best_keyframe_us = Some(best_keyframe_us.map_or(pts_us, |b| b.max(pts_us)));
            }
            let dts_us = if (*p).dts != ffi::AV_NOPTS_VALUE {
                rescale_to_us((*p).dts, video_tb)
            } else {
                pts_us
            };
            if pts_us > start_us && dts_us > start_us {
                break;
            }
        }
    }

    Ok(best_keyframe_us)
}
