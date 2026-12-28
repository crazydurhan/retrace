use std::sync::Arc;

use retrace_buffer::{BufferStats, ReplayRingBuffer, ReplaySnapshot};
use retrace_core::{
    AudioCodec, AudioTrackMetadata, ClockUs, CodecExtradata, EncodedAudioPacket,
    EncodedVideoPacket, RetraceError, VideoCodec,
};

fn default_video_extradata() -> CodecExtradata {
    CodecExtradata::new(
        VideoCodec::Hevc,
        1920,
        1080,
        60,
        1,
        vec![0x00, 0x00, 0x00, 0x01, 0x40, 0x01],
    )
}

fn default_audio_tracks() -> Vec<AudioTrackMetadata> {
    vec![
        AudioTrackMetadata {
            track_index: 0,
            name: "Game".into(),
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 192,
            extradata: Arc::from([0x11u8, 0x90]),
        },
        AudioTrackMetadata {
            track_index: 1,
            name: "Mic".into(),
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            channels: 2,
            bitrate_kbps: 192,
            extradata: Arc::from([0x11u8, 0x90]),
        },
    ]
}

fn make_test_buffer(max_duration_secs: u32, max_memory_bytes: usize) -> ReplayRingBuffer {
    ReplayRingBuffer::new(
        max_duration_secs,
        max_memory_bytes,
        default_video_extradata(),
        default_audio_tracks(),
    )
}

fn fake_video_pkt(pts_us: i64, is_keyframe: bool, bytes: usize) -> EncodedVideoPacket {
    EncodedVideoPacket::new(
        vec![if is_keyframe { 0x65 } else { 0x41 }; bytes],
        ClockUs(pts_us),
        ClockUs(pts_us),
        16_667,
        is_keyframe,
    )
}

fn fake_bframe_video_pkt(
    pts_us: i64,
    dts_us: i64,
    duration_us: u32,
    is_keyframe: bool,
    bytes: usize,
) -> EncodedVideoPacket {
    EncodedVideoPacket::new(
        vec![if is_keyframe { 0x65 } else { 0x41 }; bytes],
        ClockUs(pts_us),
        ClockUs(dts_us),
        duration_us,
        is_keyframe,
    )
}

fn fake_audio_pkt(track_index: u8, pts_us: i64, bytes: usize) -> EncodedAudioPacket {
    EncodedAudioPacket::new(
        track_index,
        vec![0xAA ^ track_index; bytes],
        ClockUs(pts_us),
        21_333,
    )
}

fn push_two_gops_with_multi_track_audio(rb: &mut ReplayRingBuffer) {
    // Stale pre-keyframe audio (before first video IDR at 1_000_000)
    rb.push_audio(fake_audio_pkt(0, 500_000, 256));
    rb.push_audio(fake_audio_pkt(1, 500_000, 256));

    // GOP 0: starts at 1s
    rb.push_video(fake_video_pkt(1_000_000, true, 16 * 1024));
    rb.push_video(fake_video_pkt(1_500_000, false, 8 * 1024));
    rb.push_audio(fake_audio_pkt(0, 1_000_000, 512));
    rb.push_audio(fake_audio_pkt(1, 1_000_000, 512));
    rb.push_audio(fake_audio_pkt(0, 1_500_000, 512));
    rb.push_audio(fake_audio_pkt(1, 1_500_000, 512));

    // GOP 1: starts at 3s
    rb.push_video(fake_video_pkt(3_000_000, true, 16 * 1024));
    rb.push_video(fake_video_pkt(3_500_000, false, 8 * 1024));
    rb.push_audio(fake_audio_pkt(0, 3_000_000, 512));
    rb.push_audio(fake_audio_pkt(1, 3_000_000, 512));
    rb.push_audio(fake_audio_pkt(0, 3_500_000, 512));
    rb.push_audio(fake_audio_pkt(1, 3_500_000, 512));
}

#[test]
fn snapshot_before_first_keyframe_returns_no_keyframe_error() {
    let mut rb = make_test_buffer(60, 64 * 1024 * 1024);
    assert!(matches!(
        rb.snapshot(30),
        Err(RetraceError::NoKeyframeAvailable)
    ));
    rb.push_video(fake_video_pkt(0, false, 1024));
    assert!(matches!(
        rb.snapshot(30),
        Err(RetraceError::NoKeyframeAvailable)
    ));
}

#[test]
fn evicts_complete_gops_and_respects_ram_ceiling() {
    let mut rb = make_test_buffer(60, 200 * 1024); // tight 200 KiB cap
    for gop in 0..10 {
        rb.push_video(fake_video_pkt(gop * 2_000_000, true, 32 * 1024));
        rb.push_video(fake_video_pkt(gop * 2_000_000 + 500_000, false, 16 * 1024));
    }
    let stats = rb.stats();
    assert!(stats.memory_bytes <= 200 * 1024);
    assert_eq!(stats.gop_count, 4);
    assert_eq!(stats.video_packets, 8);
    assert_eq!(stats.memory_bytes, 4 * 48 * 1024);
    let snap = rb.snapshot(60).unwrap();
    assert!(snap.video_packets[0].is_keyframe);
    assert_eq!(snap.anchor_pts_us, ClockUs(12_000_000));
    assert_eq!(snap.video_packets.len(), 8);
}

#[test]
fn rapid_back_to_back_snapshots_share_arc_payloads_safely() {
    let mut rb = make_test_buffer(60, 32 * 1024 * 1024);
    push_two_gops_with_multi_track_audio(&mut rb);
    let snap1 = rb.snapshot(30).unwrap();
    let snap2 = rb.snapshot(30).unwrap();
    assert_eq!(snap1.video_packets.len(), snap2.video_packets.len());
    assert_eq!(snap1.audio_packets.len(), snap2.audio_packets.len());
    assert!(Arc::ptr_eq(
        &snap1.video_packets[0].data,
        &snap2.video_packets[0].data
    ));
    assert!(Arc::ptr_eq(
        &snap1.audio_packets[0].data,
        &snap2.audio_packets[0].data
    ));
    assert!(Arc::ptr_eq(
        &snap1.video_extradata.header_bytes,
        &snap2.video_extradata.header_bytes
    ));
    assert!(
        snap1
            .audio_packets
            .iter()
            .all(|p| p.pts_us >= snap1.anchor_pts_us)
    );
    // Neither snapshot should have mutated or evicted anything from the ring buffer.
    assert_eq!(rb.stats().gop_count, 2);
    assert_eq!(rb.stats().video_packets, 4);
    assert_eq!(rb.stats().audio_packets, 8);
}

#[test]
fn drops_leading_non_keyframes_until_first_idr_and_tracks_stats_cleanly() {
    let mut rb = make_test_buffer(60, 16 * 1024 * 1024);
    rb.push_video(fake_video_pkt(0, false, 4096));
    rb.push_video(fake_video_pkt(16_667, false, 4096));
    rb.push_video(fake_video_pkt(33_333, false, 4096));

    assert_eq!(
        rb.stats(),
        BufferStats {
            buffered_duration_us: 0,
            memory_bytes: 0,
            video_packets: 0,
            audio_packets: 0,
            gop_count: 0,
            memory_limited: false,
        }
    );
    assert_eq!(rb.oldest_keyframe_pts_us(), None);

    rb.push_video(fake_video_pkt(50_000, true, 8192));
    rb.push_video(fake_video_pkt(66_667, false, 2048));

    let stats = rb.stats();
    assert_eq!(stats.gop_count, 1);
    assert_eq!(stats.video_packets, 2);
    assert_eq!(stats.memory_bytes, 8192 + 2048);
    assert_eq!(stats.buffered_duration_us, (66_667 + 16_667) - 50_000);
    assert_eq!(rb.oldest_keyframe_pts_us(), Some(ClockUs(50_000)));
}

#[test]
fn evicts_complete_gops_by_duration_and_trims_associated_audio() {
    // 10-second duration limit, generous RAM cap.
    let mut rb = make_test_buffer(10, 64 * 1024 * 1024);

    // Push 10 GOPs of 2 seconds each (0s..=18s, P-frame at +500ms, audio at +0ms & +500ms).
    for gop in 0..10 {
        let base_pts = gop * 2_000_000;
        rb.push_video(fake_video_pkt(base_pts, true, 4096));
        rb.push_audio(fake_audio_pkt(0, base_pts, 256));
        rb.push_audio(fake_audio_pkt(1, base_pts, 256));
        rb.push_video(fake_video_pkt(base_pts + 500_000, false, 2048));
        rb.push_audio(fake_audio_pkt(0, base_pts + 500_000, 256));
        rb.push_audio(fake_audio_pkt(1, base_pts + 500_000, 256));
    }

    // Newest video pts is 18.5s.
    // Remaining keyframes must start at 8.0s (since 18.5 - 8.0 = 10.5s >= 10s,
    // whereas next keyframe 10.0s gives 18.5 - 10.0 = 8.5s < 10s).
    // Retained GOPs: 8s, 10s, 12s, 14s, 16s, 18s -> 6 GOPs, 12 video packets, 24 audio packets.
    let stats = rb.stats();
    assert_eq!(rb.oldest_keyframe_pts_us(), Some(ClockUs(8_000_000)));
    assert_eq!(stats.gop_count, 6);
    assert_eq!(stats.video_packets, 12);
    assert_eq!(stats.audio_packets, 24);
    assert_eq!(stats.memory_bytes, 6 * (4096 + 2048 + 4 * 256));

    // A full 10-second snapshot must cover >= 10 seconds and start with an IDR keyframe.
    let snap = rb.snapshot(10).unwrap();
    assert!(snap.video_packets[0].is_keyframe);
    assert_eq!(snap.anchor_pts_us, ClockUs(8_000_000));
    assert!(snap.duration_us() >= 10_000_000);
    assert!(
        snap.audio_packets
            .iter()
            .all(|p| p.pts_us >= snap.anchor_pts_us)
    );
}

#[test]
fn never_evicts_sole_remaining_gop_even_above_tiny_ram_cap() {
    // Cap smaller than a single keyframe.
    let mut rb = make_test_buffer(60, 1024);
    rb.push_video(fake_video_pkt(0, true, 16 * 1024));
    rb.push_video(fake_video_pkt(500_000, false, 8 * 1024));

    assert_eq!(rb.stats().gop_count, 1);
    assert_eq!(rb.stats().video_packets, 2);
    assert_eq!(rb.stats().memory_bytes, 24 * 1024);

    // Pushing a second GOP evicts the first GOP completely and keeps only the newest GOP.
    rb.push_video(fake_video_pkt(2_000_000, true, 12 * 1024));
    rb.push_video(fake_video_pkt(2_500_000, false, 4 * 1024));

    assert_eq!(rb.stats().gop_count, 1);
    assert_eq!(rb.stats().video_packets, 2);
    assert_eq!(rb.stats().memory_bytes, 16 * 1024);
    let snap = rb.snapshot(60).unwrap();
    assert_eq!(snap.anchor_pts_us, ClockUs(2_000_000));
    assert!(snap.video_packets[0].is_keyframe);
}

#[test]
fn snapshot_selects_tightest_covering_keyframe_and_merges_multitrack_audio() {
    let mut rb = make_test_buffer(60, 64 * 1024 * 1024);
    // 6 GOPs at 0s, 2s, 4s, 6s, 8s, 10s (newest pts = 10.5s).
    for gop in 0..6 {
        let base = gop * 2_000_000;
        rb.push_video(fake_video_pkt(base, true, 4096));
        rb.push_video(fake_video_pkt(base + 500_000, false, 2048));
        // Push track 1 before track 0 deliberately to verify deterministic ordering.
        rb.push_audio(fake_audio_pkt(1, base + 500_000, 128));
        rb.push_audio(fake_audio_pkt(0, base + 500_000, 128));
        rb.push_audio(fake_audio_pkt(1, base, 128));
        rb.push_audio(fake_audio_pkt(0, base, 128));
    }

    // Request 4 seconds back from 10.5s -> target 6.5s -> nearest keyframe <= 6.5s is 6.0s.
    let snap4 = rb.snapshot(4).unwrap();
    assert_eq!(snap4.anchor_pts_us, ClockUs(6_000_000));
    assert!(snap4.video_packets[0].is_keyframe);
    assert_eq!(snap4.video_packets.len(), 6); // GOPs at 6s, 8s, 10s
    assert_eq!(snap4.audio_packets.len(), 12);
    assert!(
        snap4
            .audio_packets
            .iter()
            .all(|p| p.pts_us >= ClockUs(6_000_000))
    );
    // Verify deterministic (pts_us, track_index) ordering in merged snapshot audio.
    for pair in snap4.audio_packets.windows(2) {
        let a = (pair[0].pts_us, pair[0].track_index);
        let b = (pair[1].pts_us, pair[1].track_index);
        assert!(a <= b, "audio packets out of order: {a:?} > {b:?}");
    }

    // Request 0 seconds -> returns newest GOP only (10s).
    let snap0 = rb.snapshot(0).unwrap();
    assert_eq!(snap0.anchor_pts_us, ClockUs(10_000_000));
    assert_eq!(snap0.video_packets.len(), 2);

    // Request more than buffered -> falls back to oldest keyframe (0s).
    let snap_all = rb.snapshot(120).unwrap();
    assert_eq!(snap_all.anchor_pts_us, ClockUs(0));
    assert_eq!(snap_all.video_packets.len(), 12);
}

#[test]
fn b_frame_stream_preserves_decode_order_dts_lt_pts_and_monotonic_duration() {
    let mut rb = make_test_buffer(60, 64 * 1024 * 1024);

    // GOP 0 with B-frame reordering: decode order I0, P3, B1, B2.
    let gop0 = [
        fake_bframe_video_pkt(10_000_000, 9_966_666, 16_667, true, 8192),
        fake_bframe_video_pkt(10_050_000, 9_983_333, 16_667, false, 4096),
        fake_bframe_video_pkt(10_016_667, 10_000_000, 16_667, false, 2048),
        fake_bframe_video_pkt(10_033_333, 10_016_667, 16_667, false, 2048),
    ];
    for pkt in &gop0 {
        rb.push_video(pkt.clone());
    }
    // Even though the last pushed packet was B2 (pts = 10_033_333), max presentation end is
    // P3 (10_050_000 + 16_667 = 10_066_667), so duration must not regress to B2!
    assert_eq!(rb.stats().buffered_duration_us, 66_667);

    // GOP 1 with B-frame reordering: decode order I1, P1, B1.
    let gop1 = [
        fake_bframe_video_pkt(12_000_000, 11_966_666, 16_667, true, 8192),
        fake_bframe_video_pkt(12_050_000, 11_983_333, 16_667, false, 4096),
        fake_bframe_video_pkt(12_016_667, 12_000_000, 16_667, false, 2048),
    ];
    for pkt in &gop1 {
        rb.push_video(pkt.clone());
    }

    assert_eq!(rb.stats().gop_count, 2);
    let snap = rb.snapshot(1).unwrap();
    // Requesting 1s back from max_pts (12_050_000) -> target 11_050_000 -> selects GOP 0 (10s).
    assert_eq!(snap.anchor_pts_us, ClockUs(10_000_000));
    assert_eq!(snap.video_packets.len(), 7);
    assert!(snap.video_packets[0].dts_us < snap.video_packets[0].pts_us);
    // Verify strictly monotonic DTS order preserved exactly as pushed.
    for pair in snap.video_packets.windows(2) {
        assert!(pair[0].dts_us < pair[1].dts_us);
    }

    // Requesting 0s selects GOP 1 cleanly on its IDR boundary.
    let snap_latest = rb.snapshot(0).unwrap();
    assert_eq!(snap_latest.anchor_pts_us, ClockUs(12_000_000));
    assert_eq!(snap_latest.video_packets.len(), 3);
    assert!(snap_latest.video_packets[0].is_keyframe);
    assert!(snap_latest.video_packets[0].dts_us < snap_latest.video_packets[0].pts_us);
}

#[test]
fn pre_keyframe_audio_is_bounded_and_trimmed_on_first_keyframe() {
    let mut rb = make_test_buffer(60, 2048);

    // Audio packets arrive before any video keyframe (e.g. during encoder lookahead).
    // Pushing 6 x 512 bytes = 3072 bytes must stay bounded <= 2048 bytes (keeps newest 4).
    for i in 0..6 {
        rb.push_audio(fake_audio_pkt(0, i * 100_000, 512));
    }
    assert!(rb.stats().memory_bytes <= 2048);
    assert_eq!(rb.stats().audio_packets, 4); // pts: 200k, 300k, 400k, 500k
    assert!(matches!(
        rb.snapshot(10),
        Err(RetraceError::NoKeyframeAvailable)
    ));

    // Now the first video IDR arrives at pts = 350_000 (with generous RAM cap via new buffer test
    // or small keyframe): audio at 200k and 300k must be trimmed, while 400k and 500k survive!
    rb.set_limits(60, 64 * 1024);
    rb.push_video(fake_video_pkt(350_000, true, 4096));

    assert_eq!(rb.stats().audio_packets, 2);
    let snap = rb.snapshot(10).unwrap();
    assert_eq!(snap.anchor_pts_us, ClockUs(350_000));
    let audio_pts: Vec<i64> = snap.audio_packets.iter().map(|p| p.pts_us.0).collect();
    assert_eq!(audio_pts, vec![400_000, 500_000]);
}

#[test]
fn audio_push_drops_stale_packets_and_triggers_ram_ceiling_eviction() {
    // 2 GOPs of 40 KiB each = 80 KiB; cap at 90 KiB.
    let mut rb = make_test_buffer(60, 90 * 1024);

    rb.push_video(fake_video_pkt(2_000_000, true, 40 * 1024));
    rb.push_video(fake_video_pkt(4_000_000, true, 40 * 1024));
    assert_eq!(rb.stats().gop_count, 2);

    // Audio older than oldest retained keyframe (2_000_000) is dropped immediately.
    rb.push_audio(fake_audio_pkt(0, 1_999_999, 4 * 1024));
    assert_eq!(rb.stats().audio_packets, 0);
    assert_eq!(rb.stats().memory_bytes, 80 * 1024);

    // Audio inside GOP 0 fits within 90 KiB.
    rb.push_audio(fake_audio_pkt(0, 2_500_000, 8 * 1024));
    assert_eq!(rb.stats().memory_bytes, 88 * 1024);
    assert_eq!(rb.stats().gop_count, 2);

    // Next audio packet pushes memory to 96 KiB > 90 KiB -> evicts GOP 0 (40 KiB)
    // AND trims GOP 0's audio at 2_500_000 (8 KiB) -> drops straight to 48 KiB!
    rb.push_audio(fake_audio_pkt(0, 4_500_000, 8 * 1024));
    assert_eq!(rb.stats().gop_count, 1);
    assert_eq!(rb.stats().audio_packets, 1);
    assert_eq!(rb.stats().memory_bytes, 48 * 1024);
    assert_eq!(rb.oldest_keyframe_pts_us(), Some(ClockUs(4_000_000)));
}

#[test]
fn update_extradata_preserves_compatible_or_lazy_headers_and_clears_on_change() {
    // Case 1: Lazy header population (initial empty header_bytes -> populated header_bytes).
    let empty_hdr = CodecExtradata::new(VideoCodec::H264, 1920, 1080, 60, 1, Vec::<u8>::new());
    let mut rb = ReplayRingBuffer::new(60, 16 * 1024 * 1024, empty_hdr, default_audio_tracks());
    rb.push_video(fake_video_pkt(0, true, 4096));
    rb.push_audio(fake_audio_pkt(0, 0, 256));

    let populated_hdr = CodecExtradata::new(
        VideoCodec::H264,
        1920,
        1080,
        60,
        1,
        vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x64],
    );
    rb.update_extradata(populated_hdr.clone());
    assert_eq!(rb.stats().gop_count, 1);
    assert_eq!(rb.snapshot(10).unwrap().video_extradata, populated_hdr);

    // Case 2: Identical extradata on soft recovery preserves all GOPs and audio.
    rb.update_extradata(populated_hdr.clone());
    assert_eq!(rb.stats().gop_count, 1);
    assert_eq!(rb.stats().audio_packets, 1);

    // Case 3: Resolution change (1080p -> 1440p) clears incompatible old GOPs cleanly.
    let res_1440p = CodecExtradata::new(
        VideoCodec::H264,
        2560,
        1440,
        60,
        1,
        vec![0x00, 0x00, 0x00, 0x01, 0x67, 0x99],
    );
    rb.update_extradata(res_1440p.clone());
    assert_eq!(rb.stats().gop_count, 0);
    assert_eq!(rb.stats().video_packets, 0);
    assert_eq!(rb.stats().audio_packets, 0);
    assert_eq!(rb.stats().memory_bytes, 0);
    assert!(matches!(
        rb.snapshot(10),
        Err(RetraceError::NoKeyframeAvailable)
    ));
    // Non-keyframe after reconfigure is ignored until fresh IDR arrives.
    rb.push_video(fake_video_pkt(2_000_000, false, 2048));
    assert!(matches!(
        rb.snapshot(10),
        Err(RetraceError::NoKeyframeAvailable)
    ));
    rb.push_video(fake_video_pkt(2_500_000, true, 8192));
    let snap = rb.snapshot(10).unwrap();
    assert_eq!(snap.video_extradata, res_1440p);
    assert_eq!(snap.anchor_pts_us, ClockUs(2_500_000));

    // Case 4: Same resolution/codec but different non-empty SPS/PPS (e.g. NVENC -> HMFT fallback) clears.
    let hmft_hdr = CodecExtradata::new(
        VideoCodec::H264,
        2560,
        1440,
        60,
        1,
        vec![0x00, 0x00, 0x00, 0x01, 0x67, 0xAA],
    );
    rb.update_extradata(hmft_hdr.clone());
    assert_eq!(rb.stats().gop_count, 0);
    assert_eq!(rb.video_extradata(), &hmft_hdr);
}

#[test]
fn snapshots_stay_intact_after_subsequent_evictions_and_clear() {
    let mut rb = make_test_buffer(60, 128 * 1024);
    push_two_gops_with_multi_track_audio(&mut rb);
    let snap = rb.snapshot(30).unwrap();
    let expected_first_bytes = snap.video_packets[0].data.to_vec();

    // Push enough new GOPs to completely evict the snapshotted GOPs from the ring buffer.
    for gop in 2..12 {
        rb.push_video(fake_video_pkt(gop * 2_000_000, true, 32 * 1024));
    }
    rb.clear();
    assert_eq!(rb.stats().memory_bytes, 0);

    // Snapshot remains completely valid and retains its original Arc-backed payloads.
    assert_eq!(snap.video_packets.len(), 4);
    assert_eq!(snap.audio_packets.len(), 8);
    assert_eq!(snap.video_packets[0].data.as_ref(), expected_first_bytes);
}

#[test]
fn set_limits_and_update_audio_tracks_enforce_invariants_immediately() {
    let mut rb = make_test_buffer(60, 64 * 1024 * 1024);
    for gop in 0..6 {
        rb.push_video(fake_video_pkt(gop * 2_000_000, true, 16 * 1024));
        rb.push_audio(fake_audio_pkt(0, gop * 2_000_000, 512));
    }
    assert_eq!(rb.stats().gop_count, 6);

    // Tighten RAM ceiling via set_limits -> immediate GOP eviction.
    rb.set_limits(60, 40 * 1024);
    assert_eq!(rb.max_memory_bytes(), 40 * 1024);
    assert!(rb.stats().memory_bytes <= 40 * 1024);
    assert_eq!(rb.stats().gop_count, 2);

    // Updating audio tracks to a different layout clears stale audio while keeping video GOPs.
    let single_track = vec![default_audio_tracks()[0].clone()];
    rb.update_audio_tracks(single_track.clone());
    assert_eq!(rb.audio_tracks(), single_track.as_slice());
    assert_eq!(rb.stats().audio_packets, 0);
    assert_eq!(rb.stats().gop_count, 2);
}

#[test]
fn send_sync_static_bounds_and_snapshot_helpers() {
    fn assert_send_sync_static<T: Send + Sync + 'static>() {}
    assert_send_sync_static::<ReplayRingBuffer>();
    assert_send_sync_static::<ReplaySnapshot>();
    assert_send_sync_static::<BufferStats>();

    let mut rb = make_test_buffer(60, 32 * 1024 * 1024);
    push_two_gops_with_multi_track_audio(&mut rb);
    let snap = rb.snapshot(30).unwrap();

    assert_eq!(snap.end_pts_us(), ClockUs(3_500_000 + 16_667));
    assert_eq!(snap.duration_us(), 2_516_667);
    assert_eq!(
        snap.total_payload_bytes(),
        2 * (16 * 1024 + 8 * 1024) + 8 * 512
    );
    assert_eq!(snap.audio_packets_for_track(0).count(), 4);
    assert_eq!(snap.audio_packets_for_track(1).count(), 4);
    assert_eq!(snap.audio_packets_for_track(2).count(), 0);
}

#[test]
fn single_gop_retains_its_audio_on_tiny_cap_but_bounds_audio_only_flood() {
    let mut rb = make_test_buffer(60, 2048);

    // Single video GOP (16 KiB) exceeds tiny 2 KiB cap, yet must stay retained with its small audio.
    rb.push_video(fake_video_pkt(0, true, 16 * 1024));
    rb.push_audio(fake_audio_pkt(0, 100_000, 512));
    assert_eq!(rb.stats().gop_count, 1);
    assert_eq!(rb.stats().audio_packets, 1);
    assert_eq!(rb.stats().memory_bytes, 16 * 1024 + 512);

    // If audio alone floods beyond the 2 KiB RAM cap while video is stalled on 1 GOP,
    // oldest audio packets are trimmed so audio itself never grows unbounded.
    for i in 1..10 {
        rb.push_audio(fake_audio_pkt(0, (i + 1) * 100_000, 512));
    }
    assert_eq!(rb.stats().gop_count, 1);
    assert_eq!(rb.stats().audio_packets, 4); // 4 * 512 == 2048 bytes cap
    assert_eq!(rb.stats().memory_bytes, 16 * 1024 + 2048);
}

#[test]
fn mid_session_high_pts_and_negative_dts_work_without_overflow() {
    let mut rb = make_test_buffer(10, 64 * 1024 * 1024);

    // Start with negative DTS relative to zero PTS (classic B-frame initial IDR).
    rb.push_video(fake_bframe_video_pkt(0, -33_334, 16_667, true, 4096));
    rb.push_audio(fake_audio_pkt(0, 0, 256));
    let snap0 = rb.snapshot(u32::MAX).unwrap();
    assert_eq!(snap0.anchor_pts_us, ClockUs(0));
    assert_eq!(snap0.video_packets[0].dts_us, ClockUs(-33_334));

    // High uptime QPC timestamp (~100 hours in microseconds).
    let base: i64 = 360_000_000_000;
    rb.clear();
    for gop in 0..8 {
        let pts = base + gop * 2_000_000;
        rb.push_video(fake_bframe_video_pkt(pts, pts - 33_334, 16_667, true, 4096));
        rb.push_audio(fake_audio_pkt(0, pts, 256));
    }
    let snap = rb.snapshot(4).unwrap();
    assert!(snap.video_packets[0].is_keyframe);
    assert_eq!(snap.anchor_pts_us, ClockUs(base + 10_000_000));
    assert_eq!(snap.video_packets.len(), 3); // GOPs at +10s, +12s, +14s
}

#[test]
fn encoder_restart_without_headers_keeps_the_buffer() {
    let headers = |bytes: Vec<u8>| CodecExtradata::new(VideoCodec::H264, 1920, 1080, 60, 1, bytes);
    let known = headers(vec![0, 0, 0, 1, 0x67, 0x64]);
    let mut rb = ReplayRingBuffer::new(60, 16 * 1024 * 1024, known.clone(), default_audio_tracks());
    rb.push_video(fake_video_pkt(0, true, 4096));

    // The restarted encoder has no headers yet, then reports the same ones as before.
    rb.update_extradata(headers(Vec::new()));
    assert_eq!(rb.stats().gop_count, 1);
    assert_eq!(rb.snapshot(10).unwrap().video_extradata, known);
    rb.update_extradata(known.clone());
    assert_eq!(rb.stats().gop_count, 1);

    // Different headers after such a restart are still incompatible with the old video.
    rb.update_extradata(headers(Vec::new()));
    rb.update_extradata(headers(vec![0, 0, 0, 1, 0x67, 0x99]));
    assert_eq!(rb.stats().gop_count, 0);

    // A new resolution clears the buffer even without headers.
    rb.push_video(fake_video_pkt(2_000_000, true, 4096));
    rb.update_extradata(CodecExtradata::new(
        VideoCodec::H264,
        2560,
        1440,
        60,
        1,
        Vec::<u8>::new(),
    ));
    assert_eq!(rb.stats().gop_count, 0);
}

#[test]
fn stats_report_when_memory_cuts_the_replay_short() {
    let mut rb = make_test_buffer(10, 64 * 1024);
    for gop in 0..3 {
        rb.push_video(fake_video_pkt(gop * 1_000_000, true, 16 * 1024));
    }
    assert!(!rb.stats().memory_limited, "still filling up");

    for gop in 3..8 {
        rb.push_video(fake_video_pkt(gop * 1_000_000, true, 16 * 1024));
    }
    assert!(rb.stats().memory_limited);

    // Raising the limit lets the buffer reach its full length again.
    rb.set_limits(10, 1024 * 1024);
    assert!(!rb.stats().memory_limited);
    for gop in 8..30 {
        rb.push_video(fake_video_pkt(gop * 1_000_000, true, 16 * 1024));
    }
    assert!(!rb.stats().memory_limited);
    assert!(rb.stats().buffered_duration_us >= 10_000_000);
}

const SEC: i64 = 1_000_000;

/// Pushes `secs` seconds of 50 fps video with a keyframe every two seconds, and sound with it.
fn record(rb: &mut ReplayRingBuffer, from_us: i64, secs: i64) {
    for frame in 0..secs * 50 {
        let pts = from_us + frame * 20_000;
        let mut pkt = fake_video_pkt(pts, frame % 100 == 0, 100);
        pkt.duration_us = 20_000;
        rb.push_video(pkt);
        rb.push_audio(fake_audio_pkt(0, pts, 10));
    }
}

fn longest_still_us(snapshot: &ReplaySnapshot) -> i64 {
    snapshot
        .video_packets
        .windows(2)
        .map(|pair| pair[1].pts_us.0 - pair[0].pts_us.0)
        .max()
        .unwrap_or(0)
}

#[test]
fn a_break_longer_than_the_replay_starts_it_over() {
    let mut rb = make_test_buffer(60, 100_000_000);
    record(&mut rb, 0, 60);
    let back = 8 * 3600 * SEC;
    record(&mut rb, back, 10);

    let snapshot = rb.snapshot(60).unwrap();
    assert_eq!(snapshot.duration_us(), 10 * SEC as u64);
    assert_eq!(snapshot.video_packets.len(), 500);
    assert_eq!(snapshot.audio_packets.len(), 500);
    assert_eq!(rb.stats().buffered_duration_us, 10 * SEC as u64);
}

#[test]
fn a_shorter_break_is_cut_out_and_keeps_what_was_before_it() {
    let mut rb = make_test_buffer(60, 100_000_000);
    record(&mut rb, 0, 40);
    // Sound goes on while there is no picture, for example on the lock screen.
    for t in 0..30 * 50 {
        rb.push_audio(fake_audio_pkt(0, 40 * SEC + t * 20_000, 20));
    }
    record(&mut rb, 70 * SEC, 10);

    let snapshot = rb.snapshot(60).unwrap();
    assert_eq!(snapshot.duration_us(), 50 * SEC as u64);
    assert_eq!(snapshot.video_packets.len(), 50 * 50);
    assert_eq!(longest_still_us(&snapshot), 20_000);

    assert!(
        snapshot
            .audio_packets
            .iter()
            .all(|pkt| pkt.data.len() == 10),
        "sound from the break is left out"
    );
    let video: Vec<i64> = snapshot.video_packets.iter().map(|p| p.pts_us.0).collect();
    let audio: Vec<i64> = snapshot.audio_packets.iter().map(|p| p.pts_us.0).collect();
    assert_eq!(video, audio, "sound stays in step with the picture");
}

#[test]
fn a_second_break_is_cut_out_too() {
    let mut rb = make_test_buffer(60, 100_000_000);
    record(&mut rb, 0, 10);
    record(&mut rb, 20 * SEC, 10);
    record(&mut rb, 50 * SEC, 10);

    let snapshot = rb.snapshot(60).unwrap();
    assert_eq!(snapshot.duration_us(), 30 * SEC as u64);
    assert_eq!(longest_still_us(&snapshot), 20_000);
    assert_eq!(snapshot.audio_packets.len(), 30 * 50);
}

#[test]
fn sound_that_returns_before_the_picture_is_kept() {
    let mut rb = make_test_buffer(60, 100_000_000);
    record(&mut rb, 0, 10);
    // The encoder holds the first frames back, so their sound is here first.
    for t in 0..50 {
        rb.push_audio(fake_audio_pkt(0, 40 * SEC + t * 20_000, 30));
    }
    rb.push_video(fake_video_pkt(40 * SEC, true, 100));

    let snapshot = rb.snapshot(60).unwrap();
    let returned: Vec<i64> = snapshot
        .audio_packets
        .iter()
        .filter(|pkt| pkt.data.len() == 30)
        .map(|pkt| pkt.pts_us.0)
        .collect();
    assert_eq!(returned.len(), 50);
    assert_eq!(returned[0], snapshot.video_packets.last().unwrap().pts_us.0);
}

#[test]
fn a_brief_interruption_keeps_its_length_and_its_sound() {
    let mut rb = make_test_buffer(60, 100_000_000);
    record(&mut rb, 0, 10);
    for t in 0..3 * 50 {
        rb.push_audio(fake_audio_pkt(0, 10 * SEC + t * 20_000, 20));
    }
    record(&mut rb, 13 * SEC, 10);

    let snapshot = rb.snapshot(60).unwrap();
    assert_eq!(snapshot.duration_us(), 23 * SEC as u64);
    assert_eq!(snapshot.audio_packets.len(), 23 * 50);
}

#[test]
fn sound_does_not_pile_up_while_there_is_no_picture() {
    let mut rb = make_test_buffer(60, 100_000_000);
    record(&mut rb, 0, 60);
    let before = rb.stats();
    for t in 0..3600 * 50 {
        rb.push_audio(fake_audio_pkt(0, 60 * SEC + t * 20_000, 100));
        rb.push_audio(fake_audio_pkt(1, 60 * SEC + t * 20_000, 100));
    }
    let after = rb.stats();
    assert_eq!(after.video_packets, before.video_packets);
    assert!(
        after.audio_packets - before.audio_packets <= 2 * 6 * 50,
        "{} more sound packets after an hour",
        after.audio_packets - before.audio_packets
    );

    // A clip saved now ends about where the picture does.
    let snapshot = rb.snapshot(60).unwrap();
    let last_sound = snapshot.audio_packets.iter().map(|pkt| pkt.pts_us).max();
    assert!(last_sound.unwrap() <= ClockUs(snapshot.end_pts_us().0 + 5 * SEC));
}

/// Encoders that use B-frames stamp each packet with the decoding time of an earlier frame, so
/// the first packets after a pause still carry times from before it.
#[test]
fn decoding_times_stay_in_order_across_a_break() {
    for away_secs in [30, 3600] {
        let mut rb = make_test_buffer(60, 100_000_000);
        let mut shown: Vec<i64> = (0..500).map(|n| n * 20_000).collect();
        shown.extend((0..500).map(|n| (10 + away_secs) * SEC + n * 20_000));
        for (n, &pts) in shown.iter().enumerate() {
            let mut pkt = fake_video_pkt(pts, n % 100 == 0, 100);
            pkt.duration_us = 20_000;
            pkt.dts_us = ClockUs(if n < 2 { pts - 40_000 } else { shown[n - 2] });
            rb.push_video(pkt);
        }

        let packets = rb.snapshot(60).unwrap().video_packets;
        for pair in packets.windows(2) {
            assert!(
                pair[0].dts_us < pair[1].dts_us,
                "away {away_secs} s: {} then {}",
                pair[0].dts_us,
                pair[1].dts_us
            );
        }
        for pkt in &packets {
            let ahead = pkt.pts_us.0 - pkt.dts_us.0;
            assert!((0..=60_000).contains(&ahead), "away {away_secs} s: {ahead}");
        }
    }
}

/// Eight hours at 60 fps with two sound tracks, saved every half hour.
#[test]
fn a_long_session_keeps_its_length_and_memory() {
    const FRAME_US: i64 = 16_667;
    const SOUND_US: i64 = 21_333;
    let mut buffer = make_test_buffer(60, 256 * 1024 * 1024);
    let (mut sound_pts, mut most_bytes) = (0, 0);
    for frame in 0..8 * 3_600 * 60i64 {
        let pts = frame * FRAME_US;
        buffer.push_video(fake_video_pkt(pts, frame % 120 == 0, 400));
        while sound_pts <= pts {
            for track in 0..2 {
                buffer.push_audio(fake_audio_pkt(track, sound_pts, 64));
            }
            sound_pts += SOUND_US;
        }
        if frame % (30 * 60 * 60) == 30 * 60 * 60 - 1 {
            let length = buffer.snapshot(60).unwrap().duration_us();
            assert!((59_000_000..=63_000_000).contains(&length), "{length}");
            most_bytes = most_bytes.max(buffer.stats().memory_bytes);
        }
    }
    // A minute, plus at most one group of frames that starts with a key frame.
    let a_second = 60 * 400 + 2 * 47 * 64;
    assert!(most_bytes <= 64 * a_second, "{most_bytes}");
}

#[test]
fn a_part_ends_before_the_newest_frame() {
    let mut rb = ReplayRingBuffer::new(
        60,
        64 * 1024 * 1024,
        default_video_extradata(),
        default_audio_tracks(),
    );
    for half in 0..40 {
        let at = half * 500_000;
        rb.push_video(fake_video_pkt(at, half % 4 == 0, 1024));
        rb.push_audio(fake_audio_pkt(0, at, 64));
    }
    // The newest frame is at 19.5 s. Four seconds up to 14.5 s begin at the keyframe at 10 s.
    let part = rb.snapshot_part(4, ClockUs(5_000_000)).unwrap();
    assert_eq!(part.anchor_pts_us, ClockUs(10_000_000));
    assert_eq!(
        part.video_packets.last().unwrap().pts_us,
        ClockUs(14_500_000)
    );
    assert_eq!(
        part.audio_packets.last().unwrap().pts_us,
        ClockUs(14_500_000)
    );

    assert_eq!(
        rb.snapshot_part(4, ClockUs(0)).unwrap(),
        rb.snapshot(4).unwrap()
    );
    assert!(matches!(
        rb.snapshot_part(4, ClockUs(30_000_000)),
        Err(RetraceError::NoKeyframeAvailable)
    ));
}
