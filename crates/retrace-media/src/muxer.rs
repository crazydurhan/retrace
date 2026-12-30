//! Multi-track crash-safe fMP4 and MKV muxer for [`ReplaySnapshot`].

use std::path::{Path, PathBuf};

use retrace_buffer::ReplaySnapshot;
#[cfg(feature = "ffmpeg")]
use retrace_core::{AudioTrackMetadata, CodecExtradata, EncodedAudioPacket, EncodedVideoPacket};
use retrace_core::{ContainerFormat, RetraceError, VideoCodec};
use serde::{Deserialize, Serialize};

/// Summary metadata returned after atomically muxing a [`ReplaySnapshot`] to disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedClipMeta {
    /// Final atomic destination path written on disk.
    pub path: PathBuf,
    /// Container format written (`Fmp4` or `Mkv`).
    pub container: ContainerFormat,
    /// Presentation duration of the muxed clip in milliseconds.
    pub duration_ms: u64,
    /// Final file size on disk in bytes.
    pub size_bytes: u64,
    /// Encoded video frame width in pixels.
    pub width: u32,
    /// Encoded video frame height in pixels.
    pub height: u32,
    /// Encoded video codec stored in the output container.
    pub video_codec: VideoCodec,
    /// Number of video packets muxed into the output container.
    pub video_packet_count: usize,
    /// Number of audio tracks muxed into the output container.
    pub audio_track_count: usize,
    /// Total number of audio packets muxed across all audio tracks.
    pub audio_packet_count: usize,
}

/// Stateless atomic multi-track muxer converting in-memory [`ReplaySnapshot`]s into
/// crash-safe Fragmented MP4 (`.mp4`) or Matroska (`.mkv`) files.
pub struct ClipMuxer;

impl ClipMuxer {
    /// Atomically muxes `snapshot` into `dest_path` using the requested `container`.
    ///
    /// - Rebase origin is computed as `min(snapshot.anchor_pts_us, snapshot.video_packets[0].dts_us, min_audio_pts_us)`
    ///   so B-frame streams where the leading IDR keyframe has `dts_us < pts_us` remain
    ///   non-negative, A/V synchronized, and strictly monotonic in DTS per stream without letting
    ///   a corrupt late video DTS pull the clip origin backward.
    /// - Sets `movflags = frag_keyframe+empty_moov+default_base_moof` for [`ContainerFormat::Fmp4`].
    /// - Stages output in `<dest>.retrace.tmp`, flushes and closes the container cleanly, and
    ///   atomically renames to `dest_path`. Removes `.retrace.tmp` on any error.
    pub fn write_snapshot_atomic(
        snapshot: &ReplaySnapshot,
        container: ContainerFormat,
        dest_path: &Path,
    ) -> Result<SavedClipMeta, RetraceError> {
        #[cfg(not(feature = "ffmpeg"))]
        {
            let _ = (snapshot, container, dest_path);
            Err(crate::ffmpeg_disabled_error(
                "ClipMuxer::write_snapshot_atomic",
            ))
        }

        #[cfg(feature = "ffmpeg")]
        {
            write_snapshot_atomic_ffmpeg(snapshot, container, dest_path)
        }
    }
}

#[cfg(feature = "ffmpeg")]
fn write_snapshot_atomic_ffmpeg(
    snapshot: &ReplaySnapshot,
    container: ContainerFormat,
    dest_path: &Path,
) -> Result<SavedClipMeta, RetraceError> {
    use std::collections::HashSet;

    use crate::TempFileGuard;

    if snapshot.video_packets.is_empty()
        || !snapshot.video_packets[0].is_keyframe
        || snapshot.video_packets[0].data.is_empty()
    {
        return Err(RetraceError::NoKeyframeAvailable);
    }

    if snapshot.video_extradata.width == 0 || snapshot.video_extradata.height == 0 {
        return Err(RetraceError::InvalidArgument(
            "video_extradata width and height must be non-zero".into(),
        ));
    }

    let mut track_indices = HashSet::new();
    for track in &snapshot.audio_tracks {
        if track.sample_rate == 0 || track.channels == 0 {
            return Err(RetraceError::InvalidArgument(format!(
                "audio track {} has invalid sample_rate ({}) or channels ({})",
                track.track_index, track.sample_rate, track.channels
            )));
        }
        if !track_indices.insert(track.track_index) {
            return Err(RetraceError::InvalidArgument(format!(
                "duplicate audio track_index {} in snapshot",
                track.track_index
            )));
        }
    }

    for pkt in &snapshot.audio_packets {
        if !track_indices.contains(&pkt.track_index) {
            return Err(RetraceError::InvalidArgument(format!(
                "audio packet references unknown track_index {}",
                pkt.track_index
            )));
        }
    }

    // Nothing was recorded for the other tracks, and players show an empty one as broken sound.
    let sounding_tracks: Vec<_> = snapshot
        .audio_tracks
        .iter()
        .filter(|track| {
            let mut packets = snapshot.audio_packets.iter();
            packets.any(|pkt| pkt.track_index == track.track_index && !pkt.data.is_empty())
        })
        .collect();

    // Compute unified non-negative rebase origin anchored to the leading IDR keyframe so
    // B-frame streams (first_dts < anchor_pts) stay non-negative while preserving exact A/V
    // presentation alignment and preventing a corrupt later DTS from pulling the origin backward.
    let video_dts_origin = snapshot.video_packets[0].dts_us.0;
    let min_audio_pts = snapshot
        .audio_packets
        .iter()
        .map(|p| p.pts_us.0)
        .min()
        .unwrap_or(snapshot.anchor_pts_us.0);
    let base_us = snapshot
        .anchor_pts_us
        .0
        .min(video_dts_origin)
        .min(min_audio_pts);

    let guard = TempFileGuard::new(dest_path)?;

    // Scope the writer so its file handle is flushed and closed before the atomic rename.
    let (video_packet_count, audio_packet_count) = {
        let mut writer = PacketWriter::create(
            guard.tmp_path(),
            FileFormat::Clip(container),
            &snapshot.video_extradata,
            &sounding_tracks,
            base_us,
        )?;
        writer.write_interleaved(&snapshot.video_packets, &snapshot.audio_packets)?;
        writer.finish()?
    };

    if video_packet_count == 0 {
        return Err(RetraceError::Media(
            "snapshot contained no non-empty video packets".into(),
        ));
    }

    // Atomically move `<dest>.retrace.tmp` -> `dest_path`.
    guard.flush_to_disk();
    guard.commit()?;

    let size_bytes = std::fs::metadata(dest_path)?.len();
    let duration_ms = snapshot.duration_us() / 1_000;

    Ok(SavedClipMeta {
        path: dest_path.to_path_buf(),
        container,
        duration_ms,
        size_bytes,
        width: snapshot.video_extradata.width,
        height: snapshot.video_extradata.height,
        video_codec: snapshot.video_extradata.video_codec,
        video_packet_count,
        audio_track_count: sounding_tracks.len(),
        audio_packet_count,
    })
}

/// Kind of file that a [`PacketWriter`] creates.
#[cfg(feature = "ffmpeg")]
#[derive(Debug, Clone, Copy)]
pub(crate) enum FileFormat {
    /// A clip whose packets are all there already.
    Clip(ContainerFormat),
    /// An MP4 that is written for hours.
    Recording,
}

/// Writes packets into a container file, without encoding anything.
#[cfg(feature = "ffmpeg")]
pub(crate) struct PacketWriter {
    octx: ffmpeg_next::format::context::Output,
    video_stream_idx: usize,
    track_to_stream: std::collections::HashMap<u8, usize>,
    /// Time bases of the streams, which some containers choose themselves.
    stream_tbs: Vec<ffmpeg_next::ffi::AVRational>,
    dts_trackers: Vec<crate::MonotonicDtsTracker>,
    /// Timestamp that becomes zero in the file.
    base_us: i64,
    video_written: usize,
    audio_written: usize,
}

#[cfg(feature = "ffmpeg")]
impl PacketWriter {
    /// Creates the file with its streams and header.
    pub(crate) fn create(
        path: &Path,
        format: FileFormat,
        video: &CodecExtradata,
        tracks: &[&AudioTrackMetadata],
        base_us: i64,
    ) -> Result<Self, RetraceError> {
        use ffmpeg_next::ffi;
        use retrace_core::AudioCodec;

        use crate::MonotonicDtsTracker;
        use crate::ff::{
            audio_codec_id, av_err, container_format_name, copy_extradata_to_codecpar, init_ffmpeg,
            set_stream_title, synthesize_aac_lc_extradata, video_codec_id,
            write_header_for_container, write_recording_header,
        };

        init_ffmpeg()?;
        let container = match format {
            FileFormat::Clip(container) => container,
            FileFormat::Recording => ContainerFormat::Fmp4,
        };
        let mut octx = ffmpeg_next::format::output_as(path, container_format_name(container))
            .map_err(|e| av_err(e.into(), &format!("failed to open '{}'", path.display())))?;
        let mut track_to_stream = std::collections::HashMap::with_capacity(tracks.len());

        // 1. Configure video stream without invoking any video encoder (strictly LGPL).
        let video_stream_idx = {
            let mut vstream = octx
                .add_stream(None::<ffmpeg_next::Codec>)
                .map_err(|e| RetraceError::Media(format!("failed to add video stream: {e}")))?;
            let idx = vstream.index();
            let fps_num = video.fps_num.max(1) as i32;
            let fps_den = video.fps_den.max(1) as i32;
            unsafe {
                let st = vstream.as_mut_ptr();
                let par = (*st).codecpar;
                (*par).codec_type = ffi::AVMediaType::AVMEDIA_TYPE_VIDEO;
                (*par).codec_id = video_codec_id(video.video_codec);
                (*par).codec_tag = 0;
                (*par).width = video.width as i32;
                (*par).height = video.height as i32;
                (*par).format = ffi::AVPixelFormat::AV_PIX_FMT_YUV420P as i32;
                copy_extradata_to_codecpar(par, &video.header_bytes)?;
                (*st).avg_frame_rate = ffi::AVRational {
                    num: fps_num,
                    den: fps_den,
                };
                (*st).r_frame_rate = (*st).avg_frame_rate;
                (*st).time_base = ffi::AVRational {
                    num: 1,
                    den: 90_000,
                };
            }
            idx
        };

        // 2. Configure audio streams.
        for track in tracks {
            let mut astream = octx
                .add_stream(None::<ffmpeg_next::Codec>)
                .map_err(|e| RetraceError::Media(format!("failed to add audio stream: {e}")))?;
            let idx = astream.index();
            unsafe {
                let st = astream.as_mut_ptr();
                let par = (*st).codecpar;
                (*par).codec_type = ffi::AVMediaType::AVMEDIA_TYPE_AUDIO;
                (*par).codec_id = audio_codec_id(track.codec);
                (*par).codec_tag = 0;
                (*par).sample_rate = track.sample_rate as i32;
                (*par).bit_rate = i64::from(track.bitrate_kbps) * 1_000;
                ffi::av_channel_layout_uninit(&raw mut (*par).ch_layout);
                ffi::av_channel_layout_default(
                    &raw mut (*par).ch_layout,
                    i32::from(track.channels),
                );
                if !track.extradata.is_empty() {
                    copy_extradata_to_codecpar(par, &track.extradata)?;
                } else if track.codec == AudioCodec::Aac {
                    let asc = synthesize_aac_lc_extradata(track.sample_rate, track.channels);
                    copy_extradata_to_codecpar(par, &asc)?;
                }
                (*st).time_base = ffi::AVRational {
                    num: 1,
                    den: track.sample_rate as i32,
                };
                set_stream_title(st, &track.name);
            }
            track_to_stream.insert(track.track_index, idx);
        }

        match format {
            FileFormat::Clip(container) => write_header_for_container(&mut octx, container)?,
            FileFormat::Recording => write_recording_header(&mut octx)?,
        }

        let num_streams = octx.nb_streams() as usize;
        let mut stream_tbs = Vec::with_capacity(num_streams);
        for sidx in 0..num_streams {
            let tb = unsafe {
                let st = *(*octx.as_ptr()).streams.add(sidx);
                (*st).time_base
            };
            stream_tbs.push(tb);
        }

        Ok(Self {
            octx,
            video_stream_idx,
            track_to_stream,
            stream_tbs,
            dts_trackers: vec![MonotonicDtsTracker::default(); num_streams],
            base_us,
            video_written: 0,
            audio_written: 0,
        })
    }

    /// Whether the file has a stream for this audio track.
    pub(crate) fn has_track(&self, track_index: u8) -> bool {
        self.track_to_stream.contains_key(&track_index)
    }

    /// Writes packets in the order of their time, which keeps the muxer's own queues short.
    pub(crate) fn write_interleaved(
        &mut self,
        video: &[EncodedVideoPacket],
        audio: &[EncodedAudioPacket],
    ) -> Result<(), RetraceError> {
        let (mut video, mut audio) = (video.iter().peekable(), audio.iter().peekable());
        loop {
            let video_first = match (video.peek(), audio.peek()) {
                (Some(vp), Some(ap)) => vp.dts_us.0 <= ap.pts_us.0,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => return Ok(()),
            };
            if video_first {
                video.next().map_or(Ok(()), |pkt| self.write_video(pkt))?;
            } else {
                audio.next().map_or(Ok(()), |pkt| self.write_audio(pkt))?;
            }
        }
    }

    fn write_video(&mut self, vp: &EncodedVideoPacket) -> Result<(), RetraceError> {
        use crate::ff::rescale_from_us;

        if vp.data.is_empty() {
            return Ok(());
        }
        let idx = self.video_stream_idx;
        let tb = self.stream_tbs[idx];
        let dts_us = vp.dts_us.0.saturating_sub(self.base_us).max(0);
        let pts_us = vp
            .pts_us
            .0
            .max(vp.dts_us.0)
            .saturating_sub(self.base_us)
            .max(dts_us);
        let raw_dts = rescale_from_us(dts_us, tb);
        let raw_pts = rescale_from_us(pts_us, tb);
        let (pts, dts) = self.dts_trackers[idx].normalize(raw_pts, raw_dts);
        let duration = rescale_from_us(i64::from(vp.duration_us), tb).max(1);
        write_raw_packet(
            &mut self.octx,
            idx,
            &vp.data,
            pts,
            dts,
            duration,
            vp.is_keyframe,
        )?;
        self.video_written += 1;
        Ok(())
    }

    fn write_audio(&mut self, ap: &EncodedAudioPacket) -> Result<(), RetraceError> {
        use crate::ff::rescale_from_us;

        let Some(&idx) = self.track_to_stream.get(&ap.track_index) else {
            return Ok(());
        };
        if ap.data.is_empty() {
            return Ok(());
        }
        let tb = self.stream_tbs[idx];
        let pts_us = ap.pts_us.0.saturating_sub(self.base_us).max(0);
        let raw_ts = rescale_from_us(pts_us, tb);
        let (pts, dts) = self.dts_trackers[idx].normalize(raw_ts, raw_ts);
        let duration = rescale_from_us(i64::from(ap.duration_us), tb).max(1);
        write_raw_packet(&mut self.octx, idx, &ap.data, pts, dts, duration, true)?;
        self.audio_written += 1;
        Ok(())
    }

    /// Writes the end of the file and closes it. Returns how many video and audio packets it has.
    pub(crate) fn finish(mut self) -> Result<(usize, usize), RetraceError> {
        // Flushes the queues and writes the index (`mfra`, or the cues of MKV).
        let rc = unsafe { ffmpeg_next::ffi::av_write_trailer(self.octx.as_mut_ptr()) };
        if rc < 0 {
            return Err(crate::ff::av_err(rc, "av_write_trailer"));
        }
        Ok((self.video_written, self.audio_written))
    }
}

#[cfg(feature = "ffmpeg")]
fn write_raw_packet(
    octx: &mut ffmpeg_next::format::context::Output,
    stream_index: usize,
    payload: &[u8],
    pts: i64,
    dts: i64,
    duration: i64,
    is_keyframe: bool,
) -> Result<(), RetraceError> {
    use ffmpeg_next::ffi;

    use crate::ff::{AvPacketGuard, av_err};

    let mut pkt = AvPacketGuard::alloc()?;
    let size = i32::try_from(payload.len())
        .map_err(|_| RetraceError::Media("packet payload exceeds i32::MAX".into()))?;

    let rc = unsafe { ffi::av_new_packet(pkt.as_mut_ptr(), size) };
    if rc < 0 {
        return Err(av_err(rc, "av_new_packet"));
    }

    unsafe {
        let p = pkt.as_mut_ptr();
        std::ptr::copy_nonoverlapping(payload.as_ptr(), (*p).data, payload.len());
        (*p).stream_index = stream_index as i32;
        (*p).pts = pts;
        (*p).dts = dts;
        (*p).duration = duration;
        (*p).pos = -1;
        (*p).flags = if is_keyframe { ffi::AV_PKT_FLAG_KEY } else { 0 };

        let write_rc = ffi::av_interleaved_write_frame(octx.as_mut_ptr(), p);
        if write_rc < 0 {
            return Err(av_err(write_rc, "av_interleaved_write_frame"));
        }
    }
    Ok(())
}
