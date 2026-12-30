#![cfg(feature = "ffmpeg")]

use std::path::{Path, PathBuf};
use std::process::Command;

use retrace_buffer::ReplaySnapshot;
use retrace_core::{
    AudioCodec, AudioTrackMetadata, ClockUs, CodecExtradata, ContainerFormat, EncodedAudioPacket,
    EncodedVideoPacket, RetraceError, VideoCodec,
};
use retrace_media::{
    AudioExportMode, ClipDecoder, ClipMuxer, DecodedVideoFrame, LosslessTrimmer, RecordingFile,
    Thumbnailer, TrimProgress, TrimVideo, join_clips,
};

fn detect_h264_encoder() -> &'static str {
    static ENCODER: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    ENCODER.get_or_init(|| {
        let output = Command::new("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .output()
            .expect("ffmpeg CLI must be installed for tests");
        assert!(
            output.status.success(),
            "ffmpeg -encoders failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let listing = String::from_utf8_lossy(&output.stdout);
        for candidate in ["libx264", "libopenh264", "h264_mf"] {
            if listing
                .lines()
                .any(|line| line.split_whitespace().nth(1) == Some(candidate))
            {
                return candidate;
            }
        }
        panic!(
            "no supported H.264 encoder (libx264, libopenh264, h264_mf) found in ffmpeg -encoders"
        );
    })
}

fn require_bframe_fixture() -> bool {
    detect_h264_encoder() == "libx264"
        || std::env::var_os("RETRACE_REQUIRE_BFRAME_FIXTURE").is_some()
}

/// Generates a real multi-track MP4 fixture via the system `ffmpeg` CLI (strictly test-only)
/// containing H.264 video (with B-frames when `libx264` is available, 1s GOP at 30 fps,
/// `640x360`) and `audio_tracks` AAC-LC 48 kHz stereo tracks (distinct sine frequencies per track).
fn generate_ffmpeg_fixture_mp4(
    dir: &Path,
    filename: &str,
    duration_secs: u32,
    audio_tracks: usize,
) -> PathBuf {
    let out = dir.join(filename);
    let encoder = detect_h264_encoder();
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        &format!("testsrc2=size=640x360:rate=30:duration={duration_secs}"),
    ]);

    for idx in 0..audio_tracks {
        let freq = 440 * (idx + 1);
        cmd.args([
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency={freq}:sample_rate=48000:duration={duration_secs}"),
        ]);
    }

    cmd.args(["-map", "0:v:0"]);
    for idx in 0..audio_tracks {
        cmd.args(["-map", &format!("{}:a:0", idx + 1)]);
    }

    cmd.args(["-c:v", encoder, "-pix_fmt", "yuv420p", "-g", "30"]);
    if encoder == "libx264" {
        cmd.args([
            "-preset",
            "ultrafast",
            "-keyint_min",
            "30",
            "-sc_threshold",
            "0",
            "-bf",
            "2",
        ]);
    } else {
        cmd.args(["-b:v", "800k"]);
    }

    if audio_tracks > 0 {
        cmd.args(["-c:a", "aac", "-ac", "2", "-ar", "48000", "-b:a", "128k"]);
        for idx in 0..audio_tracks {
            let title = match idx {
                0 => "Oyun",
                1 => "Mikrofon",
                _ => "VoiceApp",
            };
            cmd.args([&format!("-metadata:s:a:{idx}"), &format!("title={title}")]);
        }
    }

    cmd.arg(&out);

    let output = cmd
        .output()
        .expect("ffmpeg CLI must be installed for tests");
    assert!(
        output.status.success(),
        "ffmpeg fixture generation failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    out
}

/// Demuxes a real H.264 (with B-frames) + 2-track AAC fixture into an in-memory [`ReplaySnapshot`]
/// whose timestamps are shifted forward by `base_offset_us` to verify non-zero PTS/DTS rebasing.
fn generate_real_h264_two_track_aac_snapshot_with_bframes() -> ReplaySnapshot {
    let dir = tempfile::tempdir().unwrap();
    let fixture = generate_ffmpeg_fixture_mp4(dir.path(), "source_bframes.mp4", 3, 2);

    ffmpeg_next::init().unwrap();
    let mut ictx = ffmpeg_next::format::input(&fixture).unwrap();

    let video_stream = ictx
        .streams()
        .best(ffmpeg_next::media::Type::Video)
        .expect("fixture must contain video stream");
    let video_idx = video_stream.index();
    let video_tb = video_stream.time_base();
    let vpar = video_stream.parameters();
    let (width, height, v_extradata) = unsafe {
        let ptr = vpar.as_ptr();
        let extra = if (*ptr).extradata.is_null() || (*ptr).extradata_size <= 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts((*ptr).extradata, (*ptr).extradata_size as usize).to_vec()
        };
        ((*ptr).width as u32, (*ptr).height as u32, extra)
    };
    let fps = video_stream.avg_frame_rate();

    let mut audio_stream_map = Vec::new();
    let mut audio_tracks = Vec::new();
    for stream in ictx.streams() {
        if stream.parameters().medium() == ffmpeg_next::media::Type::Audio {
            let track_index = audio_tracks.len() as u8;
            let apar = stream.parameters();
            let (sample_rate, channels, bitrate, a_extradata) = unsafe {
                let ptr = apar.as_ptr();
                let extra = if (*ptr).extradata.is_null() || (*ptr).extradata_size <= 0 {
                    Vec::new()
                } else {
                    std::slice::from_raw_parts((*ptr).extradata, (*ptr).extradata_size as usize)
                        .to_vec()
                };
                (
                    (*ptr).sample_rate as u32,
                    (*ptr).ch_layout.nb_channels as u16,
                    ((*ptr).bit_rate.max(0) as u32) / 1000,
                    extra,
                )
            };
            let name = match track_index {
                0 => "Oyun".to_string(),
                1 => "Mikrofon".to_string(),
                n => format!("Track {}", n + 1),
            };
            audio_tracks.push(AudioTrackMetadata {
                track_index,
                name,
                codec: AudioCodec::Aac,
                sample_rate,
                channels,
                bitrate_kbps: bitrate.max(128),
                extradata: a_extradata.into(),
            });
            audio_stream_map.push((stream.index(), track_index, stream.time_base()));
        }
    }

    let shift_us: i64 = 15_000_000;
    let us_tb = ffmpeg_next::Rational::new(1, 1_000_000);
    let mut video_packets = Vec::new();
    let mut audio_packets = Vec::new();
    let mut saw_bframe_reorder = false;

    for (stream, packet) in ictx.packets() {
        let sidx = stream.index();
        let data = packet.data().unwrap_or(&[]).to_vec();
        if sidx == video_idx {
            let pts_us = packet
                .pts()
                .map(|p| unsafe {
                    ffmpeg_next::ffi::av_rescale_q(p, video_tb.into(), us_tb.into())
                })
                .unwrap_or(0)
                + shift_us;
            let dts_us = packet
                .dts()
                .map(|d| unsafe {
                    ffmpeg_next::ffi::av_rescale_q(d, video_tb.into(), us_tb.into())
                })
                .unwrap_or(pts_us - shift_us)
                + shift_us;
            if dts_us < pts_us {
                saw_bframe_reorder = true;
            }
            let dur_us = unsafe {
                ffmpeg_next::ffi::av_rescale_q(
                    packet.duration().max(1),
                    video_tb.into(),
                    us_tb.into(),
                )
            }
            .max(1) as u32;
            video_packets.push(EncodedVideoPacket::new(
                data,
                ClockUs(pts_us),
                ClockUs(dts_us),
                dur_us,
                packet.is_key(),
            ));
        } else if let Some(&(_, track_index, atb)) =
            audio_stream_map.iter().find(|&&(idx, _, _)| idx == sidx)
        {
            let pts_us = packet
                .pts()
                .or_else(|| packet.dts())
                .map(|p| unsafe { ffmpeg_next::ffi::av_rescale_q(p, atb.into(), us_tb.into()) })
                .unwrap_or(0)
                + shift_us;
            let dur_us = unsafe {
                ffmpeg_next::ffi::av_rescale_q(packet.duration().max(1), atb.into(), us_tb.into())
            }
            .max(1) as u32;
            audio_packets.push(EncodedAudioPacket::new(
                track_index,
                data,
                ClockUs(pts_us),
                dur_us,
            ));
        }
    }

    if require_bframe_fixture() {
        assert!(
            saw_bframe_reorder,
            "test fixture must exercise B-frames with dts_us < pts_us"
        );
    }
    assert!(
        video_packets.first().is_some_and(|p| p.is_keyframe),
        "first video packet must be IDR keyframe"
    );

    let anchor_pts_us = video_packets[0].pts_us;
    audio_packets.sort_by_key(|p| (p.pts_us, p.track_index));

    ReplaySnapshot {
        anchor_pts_us,
        video_extradata: CodecExtradata::new(
            VideoCodec::H264,
            width,
            height,
            fps.numerator().max(1) as u32,
            fps.denominator().max(1) as u32,
            v_extradata,
        ),
        audio_tracks,
        video_packets,
        audio_packets,
    }
}

fn write_fixture_clip(dir: &Path, name: &str) -> PathBuf {
    generate_ffmpeg_fixture_mp4(dir, name, 3, 1)
}

fn write_fixture_two_track_clip(dir: &Path, name: &str) -> PathBuf {
    generate_ffmpeg_fixture_mp4(dir, name, 3, 2)
}

/// Demuxes `path` with FFmpeg and verifies Review Focus #3 container packet invariants:
/// - every packet has valid `pts`, and when `require_dts` is true (fMP4), every packet also has
///   valid `dts` with `pts >= dts`,
/// - per-stream `dts` (whenever present, and unconditionally on fMP4) is strictly monotonic
///   (`dts > prev_dts`),
/// - leading video presentation timestamp is rebased near `0us` (`0 <= min_video_pts_us < 500_000`),
/// - when `expect_bframe_reorder` is true, B-frame reordering is preserved on video (`dts < pts`
///   on fMP4, or non-monotonic presentation order `pts < max_video_pts` on PTS-only Matroska).
fn assert_demuxed_packet_invariants(path: &Path, require_dts: bool, expect_bframe_reorder: bool) {
    use std::collections::HashMap;

    ffmpeg_next::init().unwrap();
    let mut ictx = ffmpeg_next::format::input(path).unwrap();
    let video_idx = ictx
        .streams()
        .best(ffmpeg_next::media::Type::Video)
        .expect("muxed file must contain a video stream")
        .index();
    let video_tb = ictx.stream(video_idx).unwrap().time_base();
    let us_tb = ffmpeg_next::Rational::new(1, 1_000_000);

    let mut prev_dts_by_stream: HashMap<usize, i64> = HashMap::new();
    let mut video_packets = 0usize;
    let mut saw_dts_lt_pts = false;
    let mut saw_pts_reorder = false;
    let mut min_video_pts_us: Option<i64> = None;
    let mut max_video_pts: Option<i64> = None;

    for (stream, packet) in ictx.packets() {
        let sidx = stream.index();
        let pts = packet.pts().expect("muxed packet must carry PTS");
        let dts = if require_dts {
            Some(packet.dts().expect("muxed fMP4 packet must carry DTS"))
        } else {
            packet.dts()
        };

        if let Some(dts) = dts {
            assert!(
                pts >= dts,
                "stream {sidx} packet violated pts >= dts (pts={pts}, dts={dts}) in {}",
                path.display()
            );
            if let Some(&prev_dts) = prev_dts_by_stream.get(&sidx) {
                assert!(
                    dts > prev_dts,
                    "stream {sidx} DTS must be strictly monotonic: {dts} <= {prev_dts} in {}",
                    path.display()
                );
            }
            prev_dts_by_stream.insert(sidx, dts);
        }

        if sidx == video_idx {
            video_packets += 1;
            if let Some(dts) = dts
                && dts < pts
            {
                saw_dts_lt_pts = true;
            }
            if let Some(prev_max) = max_video_pts
                && pts < prev_max
            {
                saw_pts_reorder = true;
            }
            max_video_pts = Some(max_video_pts.map_or(pts, |m| m.max(pts)));

            let pts_us =
                unsafe { ffmpeg_next::ffi::av_rescale_q(pts, video_tb.into(), us_tb.into()) };
            min_video_pts_us = Some(min_video_pts_us.map_or(pts_us, |m| m.min(pts_us)));
        }
    }

    assert!(
        video_packets > 0,
        "muxed file {} contained no video packets",
        path.display()
    );
    let min_pts = min_video_pts_us.expect("at least one video packet must exist");
    assert!(
        (0..500_000).contains(&min_pts),
        "expected video PTS rebased near 0us (< 500_000us), got {min_pts}us in {}",
        path.display()
    );
    if expect_bframe_reorder {
        if require_dts {
            assert!(
                saw_dts_lt_pts,
                "expected muxed fMP4 {} to preserve B-frame dts < pts",
                path.display()
            );
        } else {
            assert!(
                saw_dts_lt_pts || saw_pts_reorder,
                "expected muxed MKV {} to preserve B-frame reorder",
                path.display()
            );
        }
    }
}

#[test]
fn muxer_writes_crash_safe_fmp4_with_bframe_dts_and_multi_track_audio() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("clip.mp4");
    let snap = generate_real_h264_two_track_aac_snapshot_with_bframes();
    let meta = ClipMuxer::write_snapshot_atomic(&snap, ContainerFormat::Fmp4, &dest).unwrap();
    assert!(dest.exists());
    assert!(!dir.path().join("clip.mp4.retrace.tmp").exists());
    assert_eq!(meta.audio_track_count, 2);
    assert!(meta.size_bytes > 0);
    assert!(meta.duration_ms >= 2000);

    // Verify fMP4 boxes (`mvex` + `moof`) are written (crash-safe fragmented MP4).
    let raw_bytes = std::fs::read(&dest).unwrap();
    assert!(
        raw_bytes.windows(4).any(|w| w == b"moof"),
        "expected fragmented MP4 moof box"
    );
    assert!(
        raw_bytes.windows(4).any(|w| w == b"mvex"),
        "expected fragmented MP4 mvex box"
    );

    // Review Focus #3: verify demuxed packets preserve B-frame dts < pts, strict per-stream DTS
    // monotonicity, and rebase near 0us despite +15s source snapshot timestamps.
    assert_demuxed_packet_invariants(&dest, true, require_bframe_fixture());

    let mut decoder = ClipDecoder::open(&dest, false).unwrap();
    let probe = decoder.probe_info();
    assert_eq!(probe.audio_tracks.len(), 2);
    assert!(probe.duration_ms >= 2000);
    assert_eq!(probe.width, 640);
    assert_eq!(probe.height, 360);
    assert_eq!(probe.file_size_bytes, meta.size_bytes);

    let first_frame: DecodedVideoFrame = decoder
        .next_video_frame()
        .unwrap()
        .expect("muxed fMP4 should decode at least one video frame");
    assert_eq!(first_frame.width, 640);
    assert_eq!(first_frame.height, 360);
    assert_eq!(first_frame.rgba.len(), (640 * 360 * 4) as usize);
    assert!(
        (0..500_000).contains(&first_frame.pts_us.0),
        "first decoded frame should be rebased near 0us, got {}",
        first_frame.pts_us
    );

    // A frame can be asked for again in another size, but is never enlarged.
    for (max, expected) in [((320, 320), (320, 180)), ((4000, 4000), (640, 360))] {
        decoder.set_max_frame_size(max.0, max.1);
        let again = decoder.last_video_frame().unwrap().expect("last frame");
        assert_eq!((again.width, again.height), expected);
        assert_eq!(again.rgba.len(), (expected.0 * expected.1 * 4) as usize);
        assert_eq!(again.pts_us, first_frame.pts_us);
    }

    // Crash-safety check: truncating the final 25% of the fMP4 (removing mfra & last fragment)
    // must still produce a decodable file.
    let truncated = dir.path().join("truncated.mp4");
    std::fs::write(&truncated, &raw_bytes[..raw_bytes.len() * 3 / 4]).unwrap();
    let mut trunc_dec = ClipDecoder::open(&truncated, false).unwrap();
    assert!(
        trunc_dec.next_video_frame().unwrap().is_some(),
        "truncated fMP4 should remain playable"
    );
}

#[test]
fn muxer_writes_mkv_with_bframes_and_preserves_track_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("clip.mkv");
    let snap = generate_real_h264_two_track_aac_snapshot_with_bframes();
    let meta = ClipMuxer::write_snapshot_atomic(&snap, ContainerFormat::Mkv, &dest).unwrap();
    assert!(dest.exists());
    assert!(!dir.path().join("clip.mkv.retrace.tmp").exists());
    assert_eq!(meta.container, ContainerFormat::Mkv);
    assert_eq!(meta.audio_track_count, 2);

    assert_demuxed_packet_invariants(&dest, false, require_bframe_fixture());

    let mut decoder = ClipDecoder::open(&dest, false).unwrap();
    let probe = decoder.probe_info();
    assert_eq!(probe.audio_tracks.len(), 2);
    assert_eq!(probe.audio_tracks[0].name, "Oyun");
    assert_eq!(probe.audio_tracks[1].name, "Mikrofon");
    assert!(probe.duration_ms >= 2000);
    let first_frame = decoder.next_video_frame().unwrap().unwrap();
    assert!(
        (0..500_000).contains(&first_frame.pts_us.0),
        "first MKV frame should be rebased near 0us, got {}",
        first_frame.pts_us
    );
}

#[test]
fn muxer_rejects_empty_snapshot_and_handles_non_monotonic_dts() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("empty.mp4");
    let snap = generate_real_h264_two_track_aac_snapshot_with_bframes();

    // 1. Empty snapshot must fail cleanly without leaving a `.retrace.tmp` file.
    let mut empty_snap = snap.clone();
    empty_snap.video_packets.clear();
    let err = ClipMuxer::write_snapshot_atomic(&empty_snap, ContainerFormat::Fmp4, &dest)
        .expect_err("empty snapshot must fail");
    assert!(matches!(err, RetraceError::NoKeyframeAvailable));
    assert!(!dest.exists());
    assert!(!dir.path().join("empty.mp4.retrace.tmp").exists());

    // 2. Leading keyframe with empty payload must also be rejected so output never starts
    // on a subsequent non-keyframe packet.
    let empty_kf_dest = dir.path().join("empty_kf.mp4");
    let mut empty_kf_snap = snap.clone();
    empty_kf_snap.video_packets[0].data = Vec::new().into();
    let err =
        ClipMuxer::write_snapshot_atomic(&empty_kf_snap, ContainerFormat::Fmp4, &empty_kf_dest)
            .expect_err("empty leading keyframe payload must fail");
    assert!(matches!(err, RetraceError::NoKeyframeAvailable));
    assert!(!empty_kf_dest.exists());
    assert!(!dir.path().join("empty_kf.mp4.retrace.tmp").exists());

    // 3. Duplicate/jittered DTS values must be clamped strictly monotonically on actual output.
    let mut jitter_snap = snap.clone();
    if jitter_snap.video_packets.len() > 5 {
        let prev_dts = jitter_snap.video_packets[2].dts_us;
        jitter_snap.video_packets[3].dts_us = prev_dts;
        jitter_snap.video_packets[4].dts_us = ClockUs(prev_dts.0 - 1_000);
    }
    let jitter_dest = dir.path().join("jitter.mp4");
    let meta = ClipMuxer::write_snapshot_atomic(&jitter_snap, ContainerFormat::Fmp4, &jitter_dest)
        .unwrap();
    assert!(meta.size_bytes > 0);
    assert!(!dir.path().join("jitter.mp4.retrace.tmp").exists());
    assert_demuxed_packet_invariants(&jitter_dest, true, false);
    let mut jitter_dec = ClipDecoder::open(&jitter_dest, false).unwrap();
    let jitter_first = jitter_dec.next_video_frame().unwrap().unwrap();
    assert!(
        (0..500_000).contains(&jitter_first.pts_us.0),
        "jittered clip first frame should be rebased near 0us, got {}",
        jitter_first.pts_us
    );

    // 4. Corrupt late packet with `dts_us = 0` must not drag `base_us` back to 0 (keeping the
    // +15s snapshot rebased near 0us with strictly monotonic per-stream DTS).
    let mut corrupt_dts_snap = snap;
    assert!(corrupt_dts_snap.video_packets.len() > 5);
    corrupt_dts_snap.video_packets[5].dts_us = ClockUs(0);
    let corrupt_dest = dir.path().join("corrupt_late_dts.mp4");
    let corrupt_meta =
        ClipMuxer::write_snapshot_atomic(&corrupt_dts_snap, ContainerFormat::Fmp4, &corrupt_dest)
            .unwrap();
    assert!(corrupt_meta.size_bytes > 0);
    assert!(!dir.path().join("corrupt_late_dts.mp4.retrace.tmp").exists());
    assert_demuxed_packet_invariants(&corrupt_dest, true, false);
    let mut corrupt_dec = ClipDecoder::open(&corrupt_dest, false).unwrap();
    let corrupt_first = corrupt_dec.next_video_frame().unwrap().unwrap();
    assert!(
        (0..500_000).contains(&corrupt_first.pts_us.0),
        "late corrupt dts=0 must not break rebasing to 0us, got {}",
        corrupt_first.pts_us
    );
}

#[test]
fn trimmer_rejects_inverted_range_and_in_place_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let src = write_fixture_clip(dir.path(), "source.mp4");
    assert!(
        LosslessTrimmer::trim_clip(
            &src,
            &src,
            ClockUs(0),
            ClockUs(1_000_000),
            AudioExportMode::MuteAll,
        )
        .is_err()
    );

    // Also guard canonicalized equivalent path (`dir/./source.mp4`).
    let alias_src = dir.path().join(".").join("source.mp4");
    assert!(
        LosslessTrimmer::trim_clip(
            &src,
            &alias_src,
            ClockUs(0),
            ClockUs(1_000_000),
            AudioExportMode::MuteAll,
        )
        .is_err()
    );

    let dst = dir.path().join("out.mp4");
    assert!(
        LosslessTrimmer::trim_clip(
            &src,
            &dst,
            ClockUs(2_000_000),
            ClockUs(1_000_000),
            AudioExportMode::MuteAll,
        )
        .is_err()
    );
    assert!(
        LosslessTrimmer::trim_clip(
            &src,
            &dst,
            ClockUs(1_000_000),
            ClockUs(1_000_000),
            AudioExportMode::MuteAll,
        )
        .is_err()
    );
    assert!(
        LosslessTrimmer::trim_clip(
            &src,
            &dst,
            ClockUs(60_000_000),
            ClockUs(65_000_000),
            AudioExportMode::MuteAll,
        )
        .is_err()
    );
    assert!(matches!(
        LosslessTrimmer::trim_clip(
            &src,
            &dst,
            ClockUs(0),
            ClockUs(60_000_000),
            AudioExportMode::MuteAll,
        ),
        Err(RetraceError::InvalidArgument(_))
    ));
    assert!(!dst.exists());
    assert!(!dir.path().join("out.mp4.retrace.tmp").exists());
}

#[test]
fn trimmer_lossless_copy_and_discord_stereo_downmix_produce_valid_clips() {
    let dir = tempfile::tempdir().unwrap();
    let src = write_fixture_two_track_clip(dir.path(), "two_track.mp4");

    // 1. Keep both audio tracks separately (lossless copy)
    let sep = dir.path().join("sep.mp4");
    let sep_res = LosslessTrimmer::trim_clip(
        &src,
        &sep,
        ClockUs(0),
        ClockUs(2_000_000),
        AudioExportMode::KeepSelectedSeparate {
            track_indices: vec![0, 1],
        },
    )
    .unwrap();
    assert_eq!(sep_res.audio_track_count, 2);
    assert!(!dir.path().join("sep.mp4.retrace.tmp").exists());
    let sep_probe = ClipDecoder::open(&sep, false).unwrap().probe_info();
    assert_eq!(sep_probe.audio_tracks.len(), 2);

    // 2. Keep only track 1 (lossless copy)
    let single = dir.path().join("track1_only.mp4");
    LosslessTrimmer::trim_clip(
        &src,
        &single,
        ClockUs(0),
        ClockUs(2_000_000),
        AudioExportMode::KeepSelectedSeparate {
            track_indices: vec![1],
        },
    )
    .unwrap();
    assert_eq!(
        ClipDecoder::open(&single, false)
            .unwrap()
            .probe_info()
            .audio_tracks
            .len(),
        1
    );

    // 3. Downmix both tracks into single stereo AAC-LC (single-track sharing mode)
    let mix = dir.path().join("discord_mix.mp4");
    let mix_res = LosslessTrimmer::trim_clip(
        &src,
        &mix,
        ClockUs(0),
        ClockUs(2_000_000),
        AudioExportMode::DownmixStereoAac {
            track_indices: vec![0, 1],
            bitrate_kbps: 192,
        },
    )
    .unwrap();
    assert_eq!(mix_res.audio_track_count, 1);
    assert!(!dir.path().join("discord_mix.mp4.retrace.tmp").exists());

    let mut mix_dec = ClipDecoder::open(&mix, false).unwrap();
    let mix_probe = mix_dec.probe_info();
    assert_eq!(mix_probe.audio_tracks.len(), 1);
    assert_eq!(mix_probe.audio_tracks[0].channels, 2);
    assert_eq!(mix_probe.audio_tracks[0].sample_rate, 48_000);
    assert!(mix_dec.next_video_frame().unwrap().is_some());

    // Confirm downmixed audio contains non-silent energy within [-1.0, 1.0].
    let mut energy = 0.0f64;
    let mut chunks = 0usize;
    while let Some(pcm) = mix_dec.decode_audio_chunk(&[0]).unwrap() {
        for &s in &pcm {
            assert!(
                (-1.0..=1.0).contains(&s),
                "decoded PCM sample out of range: {s}"
            );
            energy += f64::from(s) * f64::from(s);
        }
        chunks += 1;
        if chunks >= 10 {
            break;
        }
    }
    assert!(
        chunks > 0 && energy > 1.0,
        "downmixed AAC should not be silent"
    );

    // 4. MuteAll exports video-only clip
    let muted = dir.path().join("muted.mp4");
    LosslessTrimmer::trim_clip(
        &src,
        &muted,
        ClockUs(0),
        ClockUs(2_000_000),
        AudioExportMode::MuteAll,
    )
    .unwrap();
    let mut muted_dec = ClipDecoder::open(&muted, false).unwrap();
    assert!(muted_dec.probe_info().audio_tracks.is_empty());
    assert!(muted_dec.next_video_frame().unwrap().is_some());
}

#[test]
fn trimmer_snaps_nonzero_start_to_keyframe_and_rebases_output() {
    let dir = tempfile::tempdir().unwrap();
    let src = generate_ffmpeg_fixture_mp4(dir.path(), "four_sec.mp4", 4, 2);
    let dst = dir.path().join("mid_trim.mp4");

    let res = LosslessTrimmer::trim_clip(
        &src,
        &dst,
        ClockUs(1_500_000),
        ClockUs(3_200_000),
        AudioExportMode::DownmixStereoAac {
            track_indices: vec![0, 1],
            bitrate_kbps: 192,
        },
    )
    .unwrap();

    assert!(res.actual_start_us <= ClockUs(1_500_000));
    assert!(res.video_packet_count > 10);
    assert!(res.duration_ms >= 1500);

    let mut dec = ClipDecoder::open(&dst, false).unwrap();
    let probe = dec.probe_info();
    assert_eq!(probe.audio_tracks.len(), 1);
    let frame = dec
        .next_video_frame()
        .unwrap()
        .expect("mid-trimmed clip must start with decodable keyframe");
    assert!(
        frame.pts_us.0 <= 200_000,
        "rebased first frame should start near 0us, got {}",
        frame.pts_us
    );
}

#[test]
fn exact_trim_starts_at_the_requested_frame() {
    fn frames(path: &Path) -> Vec<(i64, Vec<u8>)> {
        let mut decoder = ClipDecoder::open(path, false).unwrap();
        std::iter::from_fn(|| decoder.next_video_frame().unwrap())
            .map(|frame| (frame.pts_us.0, frame.rgba))
            .collect()
    }
    fn difference(a: &[u8], b: &[u8]) -> u64 {
        a.iter()
            .zip(b)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum()
    }

    let dir = tempfile::tempdir().unwrap();
    let src = generate_ffmpeg_fixture_mp4(dir.path(), "source.mp4", 4, 2);
    let source = frames(&src);
    let first = source
        .iter()
        .position(|(pts, _)| *pts >= 1_490_000)
        .unwrap();

    for (name, audio, tracks) in [
        (
            "mix.mp4",
            AudioExportMode::DownmixStereoAac {
                track_indices: vec![0, 1],
                bitrate_kbps: 192,
            },
            1,
        ),
        (
            "separate.mkv",
            AudioExportMode::KeepSelectedSeparate {
                track_indices: vec![0, 1],
            },
            2,
        ),
        ("silent.mp4", AudioExportMode::MuteAll, 0),
    ] {
        let dst = dir.path().join(name);
        let res = LosslessTrimmer::trim_clip_exact(
            &src,
            &dst,
            ClockUs(1_500_000),
            ClockUs(3_200_000),
            audio,
        )
        .unwrap();
        assert_eq!(res.actual_start_us, ClockUs(1_500_000));
        assert_eq!(res.duration_ms, 1_700);
        assert_eq!(res.video_packet_count, 51);
        assert_demuxed_packet_invariants(&dst, true, false);
        let probe = ClipDecoder::open(&dst, false).unwrap().probe_info();
        assert_eq!(probe.audio_tracks.len(), tracks);

        let output = frames(&dst);
        assert_eq!(output.len(), 51, "{name}");
        assert!(output[0].0 < 2_000, "{name} starts at {}", output[0].0);
        for idx in [0, 25, 50] {
            let own = difference(&output[idx].1, &source[first + idx].1);
            for neighbor in [first + idx - 1, first + idx + 1] {
                assert!(
                    own < difference(&output[idx].1, &source[neighbor].1),
                    "{name}: frame {idx} is not the requested one"
                );
            }
        }
    }
}

#[test]
fn trim_reports_progress_and_stops_without_leaving_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let src = generate_ffmpeg_fixture_mp4(dir.path(), "source.mp4", 4, 1);
    let trim = |name: &str, video, progress: &TrimProgress| {
        LosslessTrimmer::trim(
            &src,
            &dir.path().join(name),
            ClockUs(1_500_000),
            ClockUs(3_000_000),
            AudioExportMode::MuteAll,
            video,
            progress,
        )
    };
    let max_bytes = 200_000;
    for (name, video) in [
        ("copy", TrimVideo::Copy),
        ("exact", TrimVideo::Exact),
        ("fit", TrimVideo::Fit { max_bytes }),
    ] {
        let progress = TrimProgress::default();
        assert_eq!(progress.fraction(), 0.0);
        trim(&format!("{name}.mp4"), video, &progress).unwrap();
        assert_eq!(progress.fraction(), 1.0);

        let stopped = TrimProgress::default();
        stopped.cancel();
        let err = trim("stopped.mp4", video, &stopped).unwrap_err();
        assert!(matches!(err, RetraceError::Cancelled), "{err}");
    }
    let mut names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["copy.mp4", "exact.mp4", "fit.mp4", "source.mp4"]);
}

#[test]
fn a_clip_fits_a_size_limit_and_plays_everywhere() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("source.mkv");
    // Noise is the hardest thing to encode, so the first attempt can be too large.
    let made = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg("testsrc2=size=1280x720:rate=60:duration=4,noise=alls=40:allf=t")
        .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=4"])
        .args(["-f", "lavfi", "-i", "sine=frequency=880:duration=4"])
        .args(["-map", "0:v", "-map", "1:a", "-map", "2:a", "-c:v"])
        .args([detect_h264_encoder(), "-pix_fmt", "yuv420p"])
        .args(["-b:v", "8M", "-g", "60", "-c:a", "aac"])
        .arg(&src)
        .status()
        .unwrap();
    assert!(made.success());
    let fit = |name: &str, max_bytes| {
        let dest = dir.path().join(name);
        LosslessTrimmer::trim(
            &src,
            &dest,
            ClockUs(500_000),
            ClockUs(3_500_000),
            AudioExportMode::DownmixStereoAac {
                track_indices: vec![0, 1],
                bitrate_kbps: 192,
            },
            TrimVideo::Fit { max_bytes },
            &TrimProgress::default(),
        )
        .map(|result| {
            let info = ClipDecoder::open(&dest, false).unwrap().probe_info();
            (result, info)
        })
    };

    let (result, info) = fit("small.mp4", 300_000).unwrap();
    assert!(result.size_bytes <= 300_000, "{}", result.size_bytes);
    assert!(result.size_bytes > 120_000, "{}", result.size_bytes);
    // MKV rounds its times to milliseconds.
    assert!((2_998..=3_000).contains(&result.duration_ms));
    assert_eq!(info.codec_name, "h264");
    assert_eq!(info.audio_tracks.len(), 1);
    // The smaller one if the encoder went over the limit at first.
    let size = (info.width, info.height);
    assert!([(852, 480), (640, 360)].contains(&size), "{size:?}");
    assert!((info.fps - 30.0).abs() < 1.0, "{} fps", info.fps);
    assert!((89..=91).contains(&result.video_packet_count));
    // Chats read the length from the start of the file.
    let bytes = std::fs::read(dir.path().join("small.mp4")).unwrap();
    let at = |tag: &[u8]| bytes.windows(4).position(|window| window == tag);
    assert!(at(b"moov").unwrap() < at(b"mdat").unwrap());
    assert_eq!(at(b"moof"), None);

    // With room to spare, nothing is taken away.
    let (result, info) = fit("large.mp4", 10_000_000).unwrap();
    assert!(result.size_bytes <= 10_000_000, "{}", result.size_bytes);
    assert_eq!((info.width, info.height), (1280, 720));
    assert!((info.fps - 60.0).abs() < 1.0, "{} fps", info.fps);

    let err = fit("impossible.mp4", 20_000).unwrap_err();
    assert!(matches!(err, RetraceError::InvalidArgument(_)), "{err}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
}

/// Opening and closing encoders in parallel has locked up Media Foundation.
#[test]
fn trims_at_the_same_time_all_finish() {
    let dir = tempfile::tempdir().unwrap();
    let src = generate_ffmpeg_fixture_mp4(dir.path(), "source.mp4", 2, 1);
    std::thread::scope(|scope| {
        for thread in 0..4 {
            let (src, dir) = (&src, dir.path());
            scope.spawn(move || {
                for round in 0..5 {
                    let res = LosslessTrimmer::trim_clip_exact(
                        src,
                        &dir.join(format!("{thread}_{round}.mp4")),
                        ClockUs(500_000),
                        ClockUs(700_000),
                        AudioExportMode::MuteAll,
                    )
                    .unwrap();
                    assert_eq!(res.video_packet_count, 6);
                }
            });
        }
    });
}

#[test]
fn a_missing_file_and_a_full_disk_are_told_apart() {
    let dir = tempfile::tempdir().unwrap();
    let err = ClipDecoder::open(&dir.path().join("gone.mp4"), false)
        .map(drop)
        .unwrap_err();
    assert_eq!(err.code(), "NOT_FOUND");

    #[cfg(target_os = "linux")]
    {
        let src = generate_ffmpeg_fixture_mp4(dir.path(), "source.mp4", 2, 1);
        let dest = dir.path().join("trimmed.mp4");
        let staged = dir.path().join("trimmed.mp4.retrace.tmp");
        // Every write to this device fails as on a full disk.
        std::os::unix::fs::symlink("/dev/full", &staged).unwrap();
        let err = LosslessTrimmer::trim_clip(
            &src,
            &dest,
            ClockUs(0),
            ClockUs(1_000_000),
            AudioExportMode::MuteAll,
        )
        .unwrap_err();
        assert_eq!(err.code(), "DISK_FULL", "{err}");
        assert!(!dest.exists() && staged.symlink_metadata().is_err());
    }
}

#[test]
fn decoder_seeks_and_mixes_selected_audio_tracks_for_live_preview() {
    let dir = tempfile::tempdir().unwrap();
    let src = generate_ffmpeg_fixture_mp4(dir.path(), "preview.mp4", 4, 2);
    let mut dec = ClipDecoder::open(&src, false).unwrap();

    // Decode first two video frames and verify monotonic PTS.
    let f1 = dec.next_video_frame().unwrap().unwrap();
    let f2 = dec.next_video_frame().unwrap().unwrap();
    assert!(f2.pts_us > f1.pts_us);

    // Seek to 2.0s and verify frame jumps forward.
    dec.seek_us(ClockUs(2_000_000)).unwrap();
    let f_seek = dec.next_video_frame().unwrap().unwrap();
    assert!(
        f_seek.pts_us.0 >= 1_000_000,
        "seek to 2s should land at or near keyframe >= 1s, got {}",
        f_seek.pts_us
    );

    // Seek back to 0 and test live multi-track audio mixing vs mute.
    dec.seek_us(ClockUs::ZERO).unwrap();
    let chunk_both = dec.decode_audio_chunk(&[0, 1]).unwrap().unwrap();
    assert!(!chunk_both.is_empty());
    assert_eq!(chunk_both.len() % 2, 0);
    let active_energy: f64 = chunk_both
        .iter()
        .map(|&s| f64::from(s) * f64::from(s))
        .sum();
    assert!(active_energy > 0.01);

    let chunk_muted = dec.decode_audio_chunk(&[]).unwrap().unwrap();
    assert!(chunk_muted.iter().all(|&s| s == 0.0));
}

#[test]
fn thumbnailer_extracts_valid_scaled_jpeg_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let src = write_fixture_clip(dir.path(), "thumb_src.mp4");
    let thumb = dir.path().join("thumb.jpg");

    Thumbnailer::extract_jpeg(&src, &thumb, 320).unwrap();
    assert!(thumb.exists());
    assert!(!dir.path().join("thumb.jpg.retrace.tmp").exists());

    let bytes = std::fs::read(&thumb).unwrap();
    assert!(bytes.len() > 100);
    assert_eq!(&bytes[..2], &[0xFF, 0xD8], "valid JPEG must start with SOI");
    assert_eq!(
        &bytes[bytes.len() - 2..],
        &[0xFF, 0xD9],
        "valid JPEG must end with EOI"
    );

    // Probe the generated JPEG with ClipDecoder to verify exact scaled dimensions.
    let probe = ClipDecoder::open(&thumb, false).unwrap().probe_info();
    assert_eq!(probe.width, 320);
    assert_eq!(probe.height, 180);

    // Invalid max_width = 0 must fail cleanly.
    let bad_thumb = dir.path().join("bad.jpg");
    assert!(Thumbnailer::extract_jpeg(&src, &bad_thumb, 0).is_err());
    assert!(!bad_thumb.exists());
    assert!(!dir.path().join("bad.jpg.retrace.tmp").exists());
}

#[test]
fn muxer_handles_annex_b_h264_and_synthesizes_missing_aac_extradata() {
    let dir = tempfile::tempdir().unwrap();
    let src_mp4 = generate_ffmpeg_fixture_mp4(dir.path(), "src.mp4", 2, 1);

    // Convert video stream to Annex B format (as emitted by Windows NVENC / HMFT).
    let annexb_mkv = dir.path().join("annexb.ts");
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&src_mp4)
        .args(["-c:v", "copy", "-bsf:v", "h264_mp4toannexb", "-c:a", "copy"])
        .arg(&annexb_mkv)
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg Annex B conversion failed");

    // Demux Annex B video packets + raw AAC packets from MPEG-TS, intentionally omitting
    // AAC extradata to verify automatic ISO 14496-3 AudioSpecificConfig synthesis.
    ffmpeg_next::init().unwrap();
    let mut ictx = ffmpeg_next::format::input(&annexb_mkv).unwrap();
    let v_stream = ictx
        .streams()
        .best(ffmpeg_next::media::Type::Video)
        .unwrap();
    let v_idx = v_stream.index();
    let v_tb = v_stream.time_base();
    let a_stream = ictx
        .streams()
        .best(ffmpeg_next::media::Type::Audio)
        .unwrap();
    let a_idx = a_stream.index();
    let a_tb = a_stream.time_base();
    let us_tb = ffmpeg_next::Rational::new(1, 1_000_000);

    let mut video_packets = Vec::new();
    let mut audio_packets = Vec::new();
    let mut annexb_sps_pps = Vec::new();

    for (stream, packet) in ictx.packets() {
        let data = packet.data().unwrap_or(&[]).to_vec();
        if stream.index() == v_idx {
            if video_packets.is_empty() && !packet.is_key() {
                continue;
            }
            if annexb_sps_pps.is_empty() && packet.is_key() {
                // Extract Annex B SPS (type 7) and PPS (type 8) NALUs from keyframe.
                annexb_sps_pps = extract_annexb_sps_pps(&data);
            }
            let pts_us = unsafe {
                ffmpeg_next::ffi::av_rescale_q(
                    packet.pts().or_else(|| packet.dts()).unwrap_or(0),
                    v_tb.into(),
                    us_tb.into(),
                )
            };
            let dts_us = unsafe {
                ffmpeg_next::ffi::av_rescale_q(
                    packet.dts().or_else(|| packet.pts()).unwrap_or(0),
                    v_tb.into(),
                    us_tb.into(),
                )
            };
            video_packets.push(EncodedVideoPacket::new(
                data,
                ClockUs(pts_us),
                ClockUs(dts_us),
                33_333,
                packet.is_key(),
            ));
        } else if stream.index() == a_idx && !video_packets.is_empty() {
            // Strip 7-byte ADTS header if MPEG-TS framed AAC with ADTS.
            let raw_aac = if data.len() > 7 && data[0] == 0xFF && (data[1] & 0xF0) == 0xF0 {
                let header_len = if (data[1] & 0x01) == 0 { 9 } else { 7 };
                data[header_len.min(data.len())..].to_vec()
            } else {
                data
            };
            let pts_us = unsafe {
                ffmpeg_next::ffi::av_rescale_q(
                    packet.pts().or_else(|| packet.dts()).unwrap_or(0),
                    a_tb.into(),
                    us_tb.into(),
                )
            };
            audio_packets.push(EncodedAudioPacket::new(0, raw_aac, ClockUs(pts_us), 21_333));
        }
    }

    assert!(!annexb_sps_pps.is_empty(), "expected Annex B SPS/PPS NALUs");
    assert!(video_packets.len() > 10);

    let snap = ReplaySnapshot {
        anchor_pts_us: video_packets[0].pts_us,
        video_extradata: CodecExtradata::new(VideoCodec::H264, 640, 360, 30, 1, annexb_sps_pps),
        audio_tracks: vec![AudioTrackMetadata {
            track_index: 0,
            name: "Game".into(),
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 128,
            extradata: Vec::new().into(), // Exercise AAC-LC AudioSpecificConfig synthesis!
        }],
        video_packets,
        audio_packets,
    };

    for (container, name) in [
        (ContainerFormat::Fmp4, "annexb_out.mp4"),
        (ContainerFormat::Mkv, "annexb_out.mkv"),
    ] {
        let out = dir.path().join(name);
        let meta = ClipMuxer::write_snapshot_atomic(&snap, container, &out).unwrap();
        assert!(meta.size_bytes > 0);
        let mut dec = ClipDecoder::open(&out, false).unwrap();
        let probe = dec.probe_info();
        assert_eq!(probe.width, 640);
        assert_eq!(probe.height, 360);
        assert_eq!(probe.audio_tracks.len(), 1);
        assert!(dec.next_video_frame().unwrap().is_some());
        assert!(dec.decode_audio_chunk(&[0]).unwrap().is_some());
    }
}

/// Extracts Annex B SPS (NAL type 7) and PPS (NAL type 8) units with 4-byte start codes.
fn extract_annexb_sps_pps(data: &[u8]) -> Vec<u8> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push((i, 3));
            i += 3;
        } else if i + 4 < data.len()
            && data[i] == 0
            && data[i + 1] == 0
            && data[i + 2] == 0
            && data[i + 3] == 1
        {
            starts.push((i, 4));
            i += 4;
        } else {
            i += 1;
        }
    }

    let mut out = Vec::new();
    for (idx, &(pos, sc_len)) in starts.iter().enumerate() {
        let nal_start = pos + sc_len;
        let nal_end = starts
            .get(idx + 1)
            .map_or(data.len(), |&(next_pos, _)| next_pos);
        if nal_start < nal_end {
            let nal_type = data[nal_start] & 0x1F;
            if nal_type == 7 || nal_type == 8 {
                out.extend_from_slice(&[0, 0, 0, 1]);
                out.extend_from_slice(&data[nal_start..nal_end]);
            }
        }
    }
    out
}

#[test]
fn end_to_end_fmp4_and_mkv_mux_then_trim_then_thumbnail() {
    let dir = tempfile::tempdir().unwrap();
    let snap = generate_real_h264_two_track_aac_snapshot_with_bframes();

    // Mux crash-safe fMP4, then trim it to both MP4 (downmix) and MKV (separate tracks).
    let fmp4_clip = dir.path().join("replay.mp4");
    ClipMuxer::write_snapshot_atomic(&snap, ContainerFormat::Fmp4, &fmp4_clip).unwrap();

    let trimmed_mp4 = dir.path().join("replay_trimmed.mp4");
    let trim_mix = LosslessTrimmer::trim_clip(
        &fmp4_clip,
        &trimmed_mp4,
        ClockUs(1_100_000),
        ClockUs(2_600_000),
        AudioExportMode::DownmixStereoAac {
            track_indices: vec![0, 1],
            bitrate_kbps: 192,
        },
    )
    .unwrap();
    assert_eq!(trim_mix.audio_track_count, 1);
    assert!(trim_mix.actual_start_us <= ClockUs(1_100_000));
    assert!(!dir.path().join("replay_trimmed.mp4.retrace.tmp").exists());

    let trimmed_mkv = dir.path().join("replay_trimmed.mkv");
    let trim_mkv = LosslessTrimmer::trim_clip(
        &fmp4_clip,
        &trimmed_mkv,
        ClockUs(0),
        ClockUs(2_000_000),
        AudioExportMode::KeepSelectedSeparate {
            track_indices: vec![0, 1],
        },
    )
    .unwrap();
    assert_eq!(trim_mkv.audio_track_count, 2);
    assert!(!dir.path().join("replay_trimmed.mkv.retrace.tmp").exists());
    assert_eq!(
        ClipDecoder::open(&trimmed_mkv, false)
            .unwrap()
            .probe_info()
            .audio_tracks
            .len(),
        2
    );

    let thumb = dir.path().join("replay_trimmed.jpg");
    Thumbnailer::extract_jpeg(&trimmed_mp4, &thumb, 240).unwrap();
    let thumb_probe = ClipDecoder::open(&thumb, false).unwrap().probe_info();
    assert_eq!(thumb_probe.width, 240);
    assert_eq!(thumb_probe.height, 135);
}

#[test]
fn decoder_and_trimmer_handle_errors_and_hw_fallback_cleanly() {
    let dir = tempfile::tempdir().unwrap();

    // Non-existent and corrupt files fail cleanly without panicking.
    assert!(ClipDecoder::open(&dir.path().join("missing.mp4"), false).is_err());
    let corrupt = dir.path().join("corrupt.mp4");
    std::fs::write(&corrupt, b"not a valid mp4 file").unwrap();
    assert!(ClipDecoder::open(&corrupt, false).is_err());

    let valid = write_fixture_clip(dir.path(), "valid.mp4");

    // Requesting D3D11VA on non-Windows gracefully uses software decode.
    let mut dec = ClipDecoder::open(&valid, true).unwrap();
    #[cfg(not(windows))]
    assert!(!dec.probe_info().hw_accel_active);
    assert!(dec.seek_us(ClockUs(-100)).is_err());
    assert!(dec.next_video_frame().unwrap().is_some());

    // Out-of-range track index and 0 kbps downmix bitrate fail cleanly with no .tmp leftover.
    let out = dir.path().join("bad_out.mp4");
    assert!(matches!(
        LosslessTrimmer::trim_clip(
            &valid,
            &out,
            ClockUs(0),
            ClockUs(1_000_000),
            AudioExportMode::KeepSelectedSeparate {
                track_indices: vec![9],
            },
        ),
        Err(RetraceError::InvalidArgument(_))
    ));
    assert!(matches!(
        LosslessTrimmer::trim_clip(
            &valid,
            &out,
            ClockUs(0),
            ClockUs(1_000_000),
            AudioExportMode::DownmixStereoAac {
                track_indices: vec![0],
                bitrate_kbps: 0,
            },
        ),
        Err(RetraceError::InvalidArgument(_))
    ));
    assert!(!out.exists());
    assert!(!dir.path().join("bad_out.mp4.retrace.tmp").exists());
}

/// How loud a file is in a part of it, in decibels.
fn mean_volume(file: &Path, start: f32, secs: f32) -> f32 {
    let output = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-ss",
            &start.to_string(),
            "-t",
            &secs.to_string(),
            "-i",
        ])
        .arg(file)
        .args(["-vn", "-af", "volumedetect", "-f", "null", "-"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stderr).into_owned();
    let volume = text.split("mean_volume: ").nth(1).expect(&text);
    volume.split(' ').next().unwrap().parse().unwrap()
}

#[test]
fn different_clips_are_joined() {
    let dir = tempfile::tempdir().unwrap();
    let wide = generate_ffmpeg_fixture_mp4(dir.path(), "wide.mp4", 2, 2);
    // Another shape, size, rate, container, and no sound.
    let square = dir.path().join("square.mkv");
    let made = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"])
        .args(["color=white:size=240x240:rate=60:duration=1", "-c:v"])
        .args([detect_h264_encoder(), "-pix_fmt", "yuv420p"])
        .arg(&square)
        .status()
        .unwrap();
    assert!(made.success());
    let join = |clips: &[&PathBuf], name: &str, progress: &TrimProgress| {
        let clips: Vec<_> = clips.iter().map(|clip| clip.to_path_buf()).collect();
        let dest = dir.path().join(name);
        join_clips(&clips, &dest, progress).map(|()| dest)
    };

    let progress = TrimProgress::default();
    let joined = join(&[&square, &wide, &square, &wide], "joined.mp4", &progress).unwrap();
    assert_eq!(progress.fraction(), 1.0);
    let mut decoder = ClipDecoder::open(&joined, false).unwrap();
    let info = decoder.probe_info();
    assert_eq!((info.width, info.height), (640, 360));
    assert_eq!(info.audio_tracks.len(), 1);
    assert!((5_900..=6_150).contains(&info.duration_ms), "{info:?}");

    let mut frames = Vec::new();
    while let Some(frame) = decoder.next_video_frame().unwrap() {
        frames.push((frame.pts_us.0, frame));
    }
    assert_eq!(frames.len(), 2 * (60 + 60));
    let gaps = frames.windows(2).map(|pair| pair[1].0 - pair[0].0);
    let gaps: Vec<_> = gaps.collect();
    assert!(
        gaps.iter().all(|gap| (10_000..60_000).contains(gap)),
        "{gaps:?}"
    );
    // The square one stands in the middle between black edges, also after the wide one.
    for at_us in [500_000, 3_500_000] {
        let (_, frame) = frames.iter().find(|(pts, _)| *pts >= at_us).unwrap();
        let pixel = |x: usize| frame.rgba[(180 * 640 + x) * 4];
        assert!(
            pixel(20) < 30 && pixel(620) < 30,
            "{} {}",
            pixel(20),
            pixel(620)
        );
        assert!(pixel(320) > 220, "{}", pixel(320));
    }

    // Sound only where the clips have some.
    for (start, loud) in [(0.1, false), (1.2, true), (3.2, false), (4.3, true)] {
        let volume = mean_volume(&joined, start, 0.6);
        assert_eq!(volume > -40.0, loud, "{volume} dB at {start} s");
    }

    let silent = join(&[&square, &square], "silent.mp4", &TrimProgress::default()).unwrap();
    let info = ClipDecoder::open(&silent, false).unwrap().probe_info();
    assert!(info.audio_tracks.is_empty());

    let stopped = TrimProgress::default();
    stopped.cancel();
    let err = join(&[&wide, &wide], "stopped.mp4", &stopped).unwrap_err();
    assert!(matches!(err, RetraceError::Cancelled));
    let gone = dir.path().join("gone.mp4");
    let err = join(&[&wide, &gone], "gone_joined.mp4", &TrimProgress::default()).unwrap_err();
    assert_eq!(err.code(), "NOT_FOUND");
    assert!(join(&[&wide], "one.mp4", &TrimProgress::default()).is_err());
    assert!(join(&[&wide, &square], "wide.mp4", &TrimProgress::default()).is_err());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 4);
}

/// Writes `times` copies of the fixture after each other, as a long recording would come in.
fn write_long_recording(dest: &Path, times: i64) -> (RecordingFile, i64) {
    let snap = generate_real_h264_two_track_aac_snapshot_with_bframes();
    let start = snap.video_packets[0].dts_us.min(snap.anchor_pts_us);
    let tracks: Vec<_> = snap.audio_tracks.iter().collect();
    let mut file = RecordingFile::create(dest, &snap.video_extradata, &tracks, start).unwrap();
    let length_us = 3_000_000;
    for time in 0..times {
        let later = |at: ClockUs| ClockUs(at.0 + time * length_us);
        let video = snap.video_packets.iter().cloned().map(|mut pkt| {
            pkt.pts_us = later(pkt.pts_us);
            pkt.dts_us = later(pkt.dts_us);
            pkt
        });
        let audio = snap.audio_packets.iter().cloned().map(|mut pkt| {
            pkt.pts_us = later(pkt.pts_us);
            pkt
        });
        file.write(&video.collect::<Vec<_>>(), &audio.collect::<Vec<_>>())
            .unwrap();
    }
    (file, times * length_us / 1_000)
}

fn top_level_boxes(mp4: &Path) -> Vec<String> {
    let bytes = std::fs::read(mp4).unwrap();
    let (mut boxes, mut at) = (Vec::new(), 0);
    while at < bytes.len() {
        let mut size = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        if size == 1 {
            size = u64::from_be_bytes(bytes[at + 8..at + 16].try_into().unwrap()) as usize;
        }
        boxes.push(String::from_utf8_lossy(&bytes[at + 4..at + 8]).into_owned());
        at += size;
    }
    boxes
}

#[test]
fn a_long_recording_plays_from_start_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("match.mp4");
    let (file, length_ms) = write_long_recording(&dest, 4);
    file.finish().unwrap();

    // One index instead of thousands of parts, with every FFmpeg that Windows builds come with.
    if ffmpeg_next::format::version() >> 16 >= 62 {
        assert_eq!(top_level_boxes(&dest).last().unwrap(), "moov");
    }
    assert_demuxed_packet_invariants(&dest, true, require_bframe_fixture());
    let mut decoder = ClipDecoder::open(&dest, false).unwrap();
    let probe = decoder.probe_info();
    assert_eq!(probe.audio_tracks.len(), 2);
    let difference = probe.duration_ms as i64 - length_ms;
    assert!(difference.abs() < 300, "{} ms", probe.duration_ms);
    decoder.seek_us(ClockUs(10_000_000)).unwrap();
    let frame = decoder.next_video_frame().unwrap().expect("a late frame");
    assert!(frame.pts_us.0 >= 8_900_000, "{}", frame.pts_us);
}

#[test]
fn a_recording_that_was_cut_off_still_plays() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("match.mp4");
    let (file, _) = write_long_recording(&dest, 4);
    // What is on the disk while the recording goes on is all that a crash leaves behind.
    file.flush_to_disk();
    let left = dir.path().join("left.mp4");
    std::fs::copy(&dest, &left).unwrap();
    drop(file);

    let mut decoder = ClipDecoder::open(&left, false).unwrap();
    let probe = decoder.probe_info();
    assert!(probe.duration_ms >= 9_000, "{} ms", probe.duration_ms);
    assert!(decoder.next_video_frame().unwrap().is_some());
}
