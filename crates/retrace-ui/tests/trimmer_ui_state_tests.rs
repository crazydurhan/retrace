use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use retrace_core::ClockUs;
use retrace_media::{AudioExportMode, DecodedVideoFrame};
use retrace_ui::player::{
    AudioSampleQueue, ClipGroup, ClipPlayerController, ClipsFilterState, MIN_TRIM_WINDOW_MS, Mark,
    PlayerSnapshot, PlayerStatus, TimelineView, TrimRangeState, format_timestamp_ms,
    frame_to_render_image, next_cut_path, next_discord_path, next_mark, next_trimmed_path,
    scale_f32_samples_into, strip_windows_verbatim_prefix,
};

#[test]
fn trim_range_clamps_bounds_and_builds_expected_audio_export_mode() {
    let mut trim = TrimRangeState::for_clip(60_000, vec!["Oyun".into(), "Microphone".into()]);
    trim.set_start_ms(12_000);
    trim.set_end_ms(48_500);
    assert_eq!(
        trim.export_audio_mode(),
        AudioExportMode::DownmixStereoAac {
            track_indices: vec![0, 1],
            bitrate_kbps: 192,
        }
    );
    let separate = |track_indices| AudioExportMode::KeepSelectedSeparate { track_indices };
    trim.set_downmix_to_stereo(false);
    assert_eq!(trim.export_audio_mode(), separate(vec![0, 1]));

    // There is nothing to mix into one track, so it is not encoded again.
    trim.set_downmix_to_stereo(true);
    trim.set_track_enabled(1, false);
    assert_eq!(trim.export_audio_mode(), separate(vec![0]));
}

#[test]
fn trimmed_output_path_never_overwrites_source() {
    let src = Path::new("/tmp/Valorant.mp4");
    let out = next_trimmed_path(src);
    assert_ne!(out, src);
    assert!(
        out.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("Valorant_trimmed")
    );
}

#[test]
fn trim_range_enforces_min_500ms_window_and_short_clip_bounds() {
    assert_eq!(MIN_TRIM_WINDOW_MS, 500);

    let mut trim = TrimRangeState::for_clip(10_000, vec!["Oyun".into()]);
    assert_eq!(trim.start_ms, 0);
    assert_eq!(trim.end_ms, 10_000);
    assert!(trim.downmix_to_stereo);

    // Moving start past end clamps to end - 500 ms.
    trim.set_end_ms(5_000);
    trim.set_start_ms(9_999);
    assert_eq!(trim.start_ms, 4_500);
    assert_eq!(trim.end_ms, 5_000);
    assert_eq!(trim.selected_duration_ms(), 500);

    // Moving end before start clamps to start + 500 ms.
    trim.set_start_ms(3_000);
    trim.set_end_ms(1_000);
    assert_eq!(trim.start_ms, 3_000);
    assert_eq!(trim.end_ms, 3_500);

    // Moving end past clip duration clamps strictly to duration_ms.
    trim.set_end_ms(999_000);
    assert_eq!(trim.end_ms, 10_000);

    // Short clip (< 500 ms) clamps strictly to [0, duration_ms].
    let mut short = TrimRangeState::for_clip(300, vec![]);
    short.set_start_ms(200);
    assert_eq!(short.start_ms, 0);
    short.set_end_ms(50);
    assert_eq!(short.end_ms, 300);
    short.set_end_ms(1_000);
    assert_eq!(short.end_ms, 300);

    // Zero-length clip stays safely at [0, 0].
    let mut empty = TrimRangeState::for_clip(0, vec![]);
    empty.set_start_ms(100);
    empty.set_end_ms(100);
    assert_eq!(empty.start_ms, 0);
    assert_eq!(empty.end_ms, 0);
    assert_eq!(empty.start_ratio(), 0.0);
    assert_eq!(empty.end_ratio(), 1.0);
}

#[test]
fn trim_range_returns_mute_all_when_all_tracks_disabled_or_no_tracks() {
    let mut trim = TrimRangeState::for_clip(15_000, vec!["Oyun".into(), "Microphone".into()]);
    trim.toggle_track(0);
    trim.toggle_track(1);
    assert_eq!(trim.enabled_track_indices(), Vec::<u8>::new());
    assert_eq!(trim.export_audio_mode(), AudioExportMode::MuteAll);

    // Out-of-bounds track indices are safely ignored.
    trim.toggle_track(99);
    trim.set_track_enabled(99, true);
    assert_eq!(trim.export_audio_mode(), AudioExportMode::MuteAll);

    trim.set_downmix_to_stereo(false);
    assert_eq!(trim.export_audio_mode(), AudioExportMode::MuteAll);

    let no_audio = TrimRangeState::for_clip(15_000, vec![]);
    assert_eq!(no_audio.export_audio_mode(), AudioExportMode::MuteAll);
}

#[test]
fn trim_range_timestamps_microseconds_and_ratios() {
    let mut trim = TrimRangeState::for_clip(60_000, vec!["Oyun".into()]);
    trim.set_start_ms(12_000);
    trim.set_end_ms(48_500);
    assert_eq!(trim.start_us(), ClockUs(12_000_000));
    assert_eq!(trim.end_us(), ClockUs(48_500_000));
    assert!((trim.start_ratio() - 0.2).abs() < 1e-4);
    assert!((trim.end_ratio() - (48.5 / 60.0)).abs() < 1e-4);
    assert_eq!(format_timestamp_ms(12_000), "00:12.0");
    assert_eq!(format_timestamp_ms(48_500), "00:48.5");
    assert_eq!(format_timestamp_ms(60_000), "01:00.0");
    assert_eq!(format_timestamp_ms(3_661_200), "01:01:01.2");
    assert_eq!(trim.format_selected_duration(), "36.5 s");
}

#[test]
fn trimmed_output_path_increments_suffix_when_candidates_exist() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("Valorant.mp4");
    fs::write(&src, b"src").unwrap();

    let first = next_trimmed_path(&src);
    assert_eq!(first, dir.path().join("Valorant_trimmed.mp4"));
    fs::write(&first, b"1").unwrap();

    let second = next_trimmed_path(&src);
    assert_eq!(second, dir.path().join("Valorant_trimmed_2.mp4"));
    fs::write(&second, b"2").unwrap();

    let third = next_trimmed_path(&src);
    assert_eq!(third, dir.path().join("Valorant_trimmed_3.mp4"));

    // Extension is preserved for MKV clips.
    let mkv = dir.path().join("CS2.mkv");
    fs::write(&mkv, b"mkv").unwrap();
    assert_eq!(next_trimmed_path(&mkv), dir.path().join("CS2_trimmed.mkv"));
}

#[test]
fn clips_filter_state_maps_to_gallery_filter_cleanly() {
    let mut filter = ClipsFilterState::default();
    let gf = filter.to_gallery_filter();
    assert_eq!(gf.search, None);
    assert_eq!(gf.app_name, None);
    // The clip list shows every clip and builds only the rows on screen.
    assert_eq!(gf.limit, usize::MAX);
    assert_eq!(gf.offset, 0);

    filter.set_search_query("  Valorant  ");
    filter.group = ClipGroup::App("CS2".to_string());
    let gf = filter.to_gallery_filter();
    assert_eq!(gf.search.as_deref(), Some("Valorant"));
    assert_eq!(gf.app_name.as_deref(), Some("CS2"));

    assert!(!gf.automatic);

    filter.group = ClipGroup::Automatic;
    let gf = filter.to_gallery_filter();
    assert_eq!((gf.app_name, gf.automatic), (None, true));

    // Matches are a place of their own, not something that the filter leaves out.
    filter.matches = true;
    assert!(filter.to_gallery_filter().matches);
    filter.clear();
    assert!(filter.matches);
    assert_eq!(filter.search_query, "");
    assert_eq!(filter.group, ClipGroup::All);
    assert!(!filter.is_active());
}

#[test]
fn a_mark_in_a_match_goes_where_the_user_is() {
    let hour = 3_600_000;
    let mut trim = TrimRangeState::for_match(hour, vec![]);
    let range = |trim: &TrimRangeState| (trim.start_ms, trim.end_ms);
    assert_eq!(range(&trim), (0, 30_000));

    // Far from the old mark, a new one begins or ends there.
    trim.mark_start(1_000_000);
    assert_eq!(range(&trim), (1_000_000, 1_030_000));
    trim.mark_end(1_200_000);
    assert_eq!(range(&trim), (1_000_000, 1_200_000));
    // A little earlier or later only moves the edge.
    trim.mark_start(980_000);
    assert_eq!(range(&trim), (980_000, 1_200_000));
    trim.mark_start(1_100_000);
    assert_eq!(range(&trim), (1_100_000, 1_200_000));
    trim.mark_end(500_000);
    assert_eq!(range(&trim), (470_000, 500_000));
    trim.mark_start(100_000);
    assert_eq!(range(&trim), (100_000, 130_000));

    // At the edges of the match.
    trim.mark_start(hour);
    assert_eq!(range(&trim), (hour - MIN_TRIM_WINDOW_MS, hour));
    trim.mark_end(0);
    assert_eq!(range(&trim), (0, MIN_TRIM_WINDOW_MS));
    assert_eq!(range(&TrimRangeState::for_match(9_000, vec![])), (0, 9_000));

    // In a clip, the other edge stays.
    let mut clip = TrimRangeState::for_clip(60_000, vec![]);
    clip.mark_end(20_000);
    clip.mark_start(40_000);
    assert_eq!(range(&clip), (19_500, 20_000));
}

#[test]
fn the_timeline_of_a_match_shows_a_part_that_follows_the_playhead() {
    let hour = 3_600_000;
    let short = TimelineView::new(200_000, true, 0);
    assert!(!short.is_part());
    assert_eq!((short.start_ms, short.span_ms), (0, 200_000));
    assert!(!TimelineView::new(hour, false, 0).is_part());

    let at = |start| TimelineView::new(hour, true, start);
    let view = at(600_000);
    assert!(view.is_part());
    assert_eq!(view.span_ms, 120_000);
    assert_eq!(view.at(0.5), 660_000);
    assert_eq!(view.ratio(660_000), 0.5);
    assert!(view.ratio(0) < 0.0 && view.ratio(hour) > 1.0);

    assert_eq!(view.following(600_000), at(600_000));
    assert_eq!(view.following(720_000), at(600_000));
    // Playing past its end turns the page, and a jump goes to the middle.
    assert_eq!(view.following(720_100), at(708_100));
    assert_eq!(view.following(2_000_000), at(1_940_000));
    assert_eq!(view.following(10_000), at(0));
    assert_eq!(view.following(hour), at(hour - 120_000));
    // It never leaves the match.
    assert_eq!(at(hour), at(hour - 120_000));
}

#[test]
fn a_clip_cut_from_a_match_is_named_after_its_moment_and_leaves_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path();
    let matches = clips.join("Matches");
    let recorded = matches.join("2026-12-31_23-50-00_Counter-Strike-2.mp4");
    let cut = |src: &Path, start_ms, discord| next_cut_path(src, start_ms, discord);

    let first = cut(&recorded, 630_500, false);
    assert_eq!(
        first,
        clips.join("2027-01-01_00-00-30_Counter-Strike-2.mp4")
    );
    fs::write(&first, b"x").unwrap();
    let second = clips.join("2027-01-01_00-00-30_Counter-Strike-2_trimmed.mp4");
    assert_eq!(cut(&recorded, 630_500, false), second);
    let discord = clips.join("2027-01-01_00-00-30_Counter-Strike-2_discord.mp4");
    assert_eq!(cut(&recorded, 630_500, true), discord);

    let named = matches.join("Final.mp4");
    assert_eq!(cut(&named, 5_000, false), clips.join("Final_trimmed.mp4"));
}

#[test]
fn player_snapshot_volume_mute_and_progress_helpers() {
    let mut snap = PlayerSnapshot::idle();
    assert_eq!(snap.status, PlayerStatus::Idle);
    assert_eq!(snap.effective_volume(), 1.0);
    assert_eq!(snap.progress_ratio(), 0.0);

    snap.duration_ms = 60_000;
    snap.position_ms = 18_000;
    snap.volume = 0.65;
    assert!((snap.progress_ratio() - 0.3).abs() < 1e-4);
    assert!((snap.effective_volume() - 0.65).abs() < 1e-4);

    snap.muted = true;
    assert_eq!(snap.effective_volume(), 0.0);
    snap.volume = f32::NAN;
    snap.muted = false;
    assert_eq!(snap.effective_volume(), 0.0);
}

#[test]
fn frames_become_bgra_images() {
    let frame = |rgba: Vec<u8>| DecodedVideoFrame {
        width: 2,
        height: 1,
        pts_us: ClockUs(0),
        rgba,
    };
    // Pure red and half-transparent blue.
    let image = frame_to_render_image(frame(vec![255, 0, 0, 255, 0, 0, 255, 128])).unwrap();
    assert_eq!(image.as_bytes(0).unwrap(), [0, 0, 255, 255, 255, 0, 0, 128]);
    assert!(frame_to_render_image(frame(vec![0; 3])).is_none());
}

#[test]
fn scale_f32_samples_clamps_gain_and_handles_non_finite() {
    let mut out = Vec::new();
    scale_f32_samples_into(&[0.5, -1.5, f32::NAN, 0.25], 0.5, &mut out);
    let decoded: Vec<f32> = out
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    assert!((decoded[0] - 0.25).abs() < 1e-6);
    assert!((decoded[1] - (-0.75)).abs() < 1e-6);
    assert_eq!(decoded[2], 0.0);
    assert!((decoded[3] - 0.125).abs() < 1e-6);

    scale_f32_samples_into(&[0.8, -0.8], f32::INFINITY, &mut out);
    assert!(out.iter().all(|&b| b == 0));
}

#[test]
fn clip_player_controller_handles_controls_and_missing_file_headlessly() {
    let player = ClipPlayerController::new();
    assert_eq!(player.snapshot().status, PlayerStatus::Idle);

    player.set_volume(0.4);
    player.set_muted(true);
    player.set_enabled_tracks(vec![0, 1]);
    player.toggle_audio_track(1);

    let missing = Path::new("/nonexistent/retrace_missing_clip_12345.mp4").to_path_buf();
    player.load(missing);

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut final_snap = player.snapshot();
    while Instant::now() < deadline {
        final_snap = player.snapshot();
        if matches!(final_snap.status, PlayerStatus::Error(_)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    assert!(
        matches!(final_snap.status, PlayerStatus::Error(_)),
        "expected Error status for missing file, got {:?}",
        final_snap.status
    );
    assert!((final_snap.volume - 0.4).abs() < 1e-4);
    assert!(final_snap.muted);
    assert_eq!(final_snap.enabled_tracks, vec![0]);
    assert!(player.take_latest_frame().is_none());
}

#[test]
fn strip_windows_verbatim_prefix_handles_drive_and_unc_paths() {
    assert_eq!(
        strip_windows_verbatim_prefix(r"\\?\C:\Users\dev\Videos\Retrace\Valorant.mp4"),
        r"C:\Users\dev\Videos\Retrace\Valorant.mp4"
    );
    assert_eq!(
        strip_windows_verbatim_prefix(r"\\?\UNC\server\share\Videos\clip.mp4"),
        r"\\server\share\Videos\clip.mp4"
    );
    assert_eq!(
        strip_windows_verbatim_prefix(r"C:\plain\clip.mp4"),
        r"C:\plain\clip.mp4"
    );
    assert_eq!(
        strip_windows_verbatim_prefix(r"\\server\share\clip.mp4"),
        r"\\server\share\clip.mp4"
    );
}

#[test]
fn audio_sample_queue_drains_prefix_with_bounded_capacity() {
    let mut queue = AudioSampleQueue::new();
    let mut scratch = Vec::new();
    let chunk: Vec<f32> = (0..256).map(|i| i as f32).collect();

    // Verify partial peek/consume preserves FIFO ordering and leaves unconsumed samples intact.
    queue.push_samples(&chunk);
    assert_eq!(queue.peek_into(100, &mut scratch), 100);
    assert_eq!(scratch[0], 0.0);
    assert_eq!(scratch[99], 99.0);
    // Simulate failed write: samples stay queued until consume() is called.
    assert_eq!(queue.len(), 256);
    queue.consume(100);
    assert_eq!(queue.len(), 156);
    assert_eq!(queue.peek_into(4, &mut scratch), 4);
    assert_eq!(scratch, vec![100.0, 101.0, 102.0, 103.0]);
    queue.consume(156);
    assert!(queue.is_empty());

    // Push/consume 1,000 chunks while always keeping a non-empty overlap so a naive Vec+offset
    // buffer would grow to 256,000 elements. VecDeque must stay bounded.
    queue.push_samples(&chunk[..64]);
    let mut initial_cap = 0usize;
    for iter in 0..1_000 {
        queue.push_samples(&chunk);
        queue.consume(256);
        if iter == 10 {
            initial_cap = queue.capacity();
        }
    }
    assert_eq!(queue.len(), 64);
    assert!(
        queue.capacity() <= initial_cap.max(512),
        "queue capacity grew unexpectedly: {} (initial {initial_cap})",
        queue.capacity()
    );
    queue.clear();
    assert!(queue.is_empty());
}

#[test]
fn stop_and_wait_synchronously_clears_queued_load_and_resets_idle() {
    let player = ClipPlayerController::new();
    let handle = player.handle();

    // Queue a Load immediately followed by StopAndAck without sleeping: stop_and_wait must
    // process the Load first and only return after resetting back to Idle.
    player.load(Path::new("/nonexistent/retrace_queued_before_stop.mp4").to_path_buf());
    handle.stop_and_wait();

    let snap = player.snapshot();
    assert_eq!(snap.status, PlayerStatus::Idle);
    assert!(snap.loaded_path.is_none());
    assert!(player.take_latest_frame().is_none());
}

#[cfg(all(feature = "ffmpeg", target_os = "linux"))]
#[test]
fn stop_and_wait_closes_decoder_file_descriptor_before_returning() {
    use std::process::Command;

    fn process_holds_fd_for(target: &Path) -> bool {
        let Ok(canon) = fs::canonicalize(target) else {
            return false;
        };
        let Ok(entries) = fs::read_dir("/proc/self/fd") else {
            return false;
        };
        entries.flatten().any(|entry| {
            fs::read_link(entry.path())
                .ok()
                .is_some_and(|link| link == canon)
        })
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let clip = dir.path().join("handle_release_test.mp4");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=64x64:d=0.5",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=48000:cl=stereo",
            "-t",
            "0.5",
            "-c:v",
            "mpeg4",
            "-c:a",
            "aac",
        ])
        .arg(&clip)
        .status()
        .expect("ffmpeg CLI must be available for fd release test");
    assert!(status.success(), "ffmpeg failed to generate test clip");

    let player = ClipPlayerController::new();
    player.load(clip.clone());

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if player.snapshot().status == PlayerStatus::Paused {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(player.snapshot().status, PlayerStatus::Paused);
    assert!(
        process_holds_fd_for(&clip),
        "expected open file descriptor while clip is loaded in ClipDecoder"
    );

    // Pause -> Play cycle keeps session open, then stop_and_wait must release the fd synchronously.
    player.play();
    player.pause();
    player.stop_and_wait();

    assert_eq!(player.snapshot().status, PlayerStatus::Idle);
    assert!(player.snapshot().loaded_path.is_none());
    assert!(player.take_latest_frame().is_none());
    assert!(
        !process_holds_fd_for(&clip),
        "file descriptor remained open after stop_and_wait returned"
    );
    fs::remove_file(&clip).expect("remove_file must succeed immediately after stop_and_wait");
}

#[cfg(all(feature = "ffmpeg", target_os = "linux"))]
#[test]
fn enqueue_stop_barrier_precedes_subsequent_load() {
    use std::process::Command;

    let dir = tempfile::tempdir().expect("tempdir");
    let clip_a = dir.path().join("clip_a.mp4");
    let clip_b = dir.path().join("clip_b.mp4");
    for clip in [&clip_a, &clip_b] {
        let status = Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=green:s=64x64:d=0.3",
                "-t",
                "0.3",
                "-c:v",
                "mpeg4",
            ])
            .arg(clip)
            .status()
            .expect("ffmpeg CLI must be available");
        assert!(status.success());
    }

    let player = ClipPlayerController::new();
    player.load(clip_a.clone());

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if player.snapshot().loaded_path.as_deref() == Some(clip_a.as_path())
            && player.snapshot().status == PlayerStatus::Paused
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(player.snapshot().status, PlayerStatus::Paused);

    // Enqueue stop barrier synchronously on caller thread, then immediately load clip B before
    // waiting on the stop ack (simulating delete-A followed by fast click-B on the UI thread).
    let ack_rx = player.enqueue_stop().expect("stop ack receiver");
    player.load(clip_b.clone());

    ack_rx.recv().expect("stop ack must fire");
    fs::remove_file(&clip_a).expect("clip_a must be deletable after stop ack");

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let snap = player.snapshot();
        if snap.loaded_path.as_deref() == Some(clip_b.as_path())
            && snap.status == PlayerStatus::Paused
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let final_snap = player.snapshot();
    assert_eq!(final_snap.loaded_path.as_deref(), Some(clip_b.as_path()));
    assert_eq!(final_snap.status, PlayerStatus::Paused);
}

#[cfg(all(feature = "ffmpeg", target_os = "linux"))]
#[test]
fn clips_are_kept_and_deleted_together() {
    use std::process::Command;

    use retrace_gallery::GalleryStore;
    use retrace_ui::player::{delete_clips_from_store, set_clips_kept};

    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    fs::create_dir_all(&clips).unwrap();
    let paths = ["a", "b", "c", "d"].map(|name| clips.join(format!("{name}.mp4")));
    for path in &paths {
        let status = Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi"])
            .args(["-i", "color=c=blue:s=64x64:d=0.2", "-c:v", "mpeg4"])
            .arg(path)
            .status()
            .expect("ffmpeg CLI must be available");
        assert!(status.success());
    }
    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();
    let ids = paths
        .each_ref()
        .map(|path| store.register_clip(path, "Game").unwrap().id);
    let kept = |store: &GalleryStore| ids.map(|id| store.get_clip(id).unwrap().map(|c| c.kept));

    set_clips_kept(dir.path(), &ids[..2], true).unwrap();
    assert_eq!(
        kept(&store),
        [Some(true), Some(true), Some(false), Some(false)]
    );

    // A file that is already gone does not keep the others from being deleted.
    fs::remove_file(&paths[1]).unwrap();
    delete_clips_from_store(dir.path(), &ids[..3]).unwrap();
    assert_eq!(kept(&store), [None, None, None, Some(false)]);
    assert_eq!(
        paths.each_ref().map(|path| path.exists()),
        [false, false, false, true]
    );

    // A clip whose file cannot be deleted stays in the gallery.
    fs::remove_file(&paths[3]).unwrap();
    fs::create_dir_all(paths[3].join("in the way")).unwrap();
    assert!(delete_clips_from_store(dir.path(), &ids).is_err());
    assert_eq!(kept(&store)[3], Some(false));
}

#[test]
fn a_copy_for_discord_is_an_mp4_with_a_name_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("CS2.mkv");
    let first = next_discord_path(&src);
    assert_eq!(first, dir.path().join("CS2_discord.mp4"));
    fs::write(&first, b"1").unwrap();
    assert_eq!(
        next_discord_path(&src),
        dir.path().join("CS2_discord_2.mp4")
    );
}

#[cfg(feature = "ffmpeg")]
#[test]
fn a_clip_keeps_its_time_when_it_gets_a_name() {
    use retrace_gallery::GalleryStore;
    use retrace_ui::library::recorded_at;
    use retrace_ui::player::rename_clip;

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("2026-12-22_20-00-00_CS2.mp4");
    make_test_clip(&file);
    let data = dir.path().join("data");
    let clip = GalleryStore::open(&data.join("gallery.db"), &data.join("thumbs"))
        .unwrap()
        .register_recorded_clip(&file, "CS2")
        .unwrap();

    let named = rename_clip(&data, &clip, "Son ace").unwrap();
    assert_eq!(named.file_name, "Son ace.mp4");
    assert_eq!(recorded_at(&named), recorded_at(&clip));
    let dated = rename_clip(&data, &named, "2026-12-22_20-00-00_CS2").unwrap();
    assert_eq!(recorded_at(&dated), recorded_at(&clip));
}

#[cfg(feature = "ffmpeg")]
fn make_test_clip(file: &Path) {
    let made = std::process::Command::new("ffmpeg")
        .args(["-loglevel", "error", "-f", "lavfi", "-i"])
        .args(["testsrc2=size=160x90:rate=30:duration=1", "-c:v", "mpeg4"])
        .arg(file)
        .status()
        .unwrap();
    assert!(made.success());
}

#[cfg(feature = "ffmpeg")]
#[test]
fn a_clip_cut_from_a_match_is_among_the_clips() {
    use retrace_media::{TrimProgress, TrimVideo};
    use retrace_ui::player::{TrimRequest, load_gallery_snapshot, trim_and_register_clip};

    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    let matches = clips.join("Matches");
    fs::create_dir_all(&matches).unwrap();
    let file = matches.join("2026-12-22_20-00-00_CS2.mp4");
    make_test_clip(&file);
    let data = dir.path().join("data");
    let shown = |matches| {
        let filter = ClipsFilterState {
            matches,
            ..ClipsFilterState::default()
        };
        load_gallery_snapshot(&data, &filter.to_gallery_filter(), Some(&clips)).unwrap()
    };
    let before = shown(true);
    assert_eq!((before.clips.len(), before.matches), (1, 1));
    assert_eq!(before.apps, [("CS2".to_string(), 1)]);
    assert!(shown(false).clips.is_empty() && shown(false).apps.is_empty());

    let request = TrimRequest {
        src: before.clips[0].file_path.clone(),
        app_name: "CS2".into(),
        start_us: ClockUs(0),
        end_us: ClockUs(100_000),
        audio_mode: AudioExportMode::MuteAll,
        video: TrimVideo::Copy,
        named: false,
        from_match: true,
    };
    let cut = trim_and_register_clip(&data, &request, &TrimProgress::default()).unwrap();
    let after = shown(false);
    assert_eq!(after.clips[0].id, cut.id);
    assert!(!after.clips[0].full_match);
    assert_eq!((after.clips.len(), after.matches), (1, 1));
}

#[cfg(feature = "ffmpeg")]
#[test]
fn a_joined_clip_belongs_to_the_first_one() {
    use retrace_gallery::GalleryStore;
    use retrace_media::TrimProgress;
    use retrace_ui::player::join_and_register_clips;

    let dir = tempfile::tempdir().unwrap();
    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();
    let mut clips = Vec::new();
    for (name, app) in [("Final", "CS2"), ("2026-12-27_10-00-00_Apex", "Apex")] {
        let file = dir.path().join(format!("{name}.mp4"));
        make_test_clip(&file);
        clips.push(store.register_clip(&file, app).unwrap());
    }
    store.mark_named(clips[0].id).unwrap();
    clips[0].named = true;

    let joined = join_and_register_clips(dir.path(), &clips, &TrimProgress::default()).unwrap();
    assert_eq!(
        joined.file_path,
        clips[0].file_path.with_file_name("Final_joined.mp4")
    );
    assert_eq!(joined.app_name, "CS2");
    assert!(joined.named);
    assert!(joined.duration_ms > clips[0].duration_ms.max(clips[1].duration_ms));
    assert!(clips.iter().all(|clip| clip.file_path.exists()));
}

#[cfg(feature = "ffmpeg")]
#[test]
fn clips_play_slower_and_faster() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("clip.mp4");
    make_test_clip(&file);
    let player = ClipPlayerController::new();
    let wait_for = |status: PlayerStatus| {
        let since = Instant::now();
        while player.snapshot().status != status {
            let waited = since.elapsed();
            assert!(waited < Duration::from_secs(10), "{:?}", player.snapshot());
            std::thread::sleep(Duration::from_millis(2));
        }
        since.elapsed().as_secs_f32()
    };
    player.set_speed(2.0);
    player.load(file.clone());
    wait_for(PlayerStatus::Paused);
    assert_eq!(player.snapshot().speed, 2.0);

    // The clip takes a second. A busy computer may need longer, but never less.
    player.play();
    let fast = wait_for(PlayerStatus::Ended);
    assert!((0.4..0.9).contains(&fast), "{fast} s");
    assert!(player.snapshot().position_ms > 850);

    player.set_speed(0.5);
    player.play();
    wait_for(PlayerStatus::Playing);
    std::thread::sleep(Duration::from_millis(500));
    player.set_speed(2.0);
    let changed = wait_for(PlayerStatus::Ended);
    // A quarter was shown slowly, and the rest takes 0.38 s.
    assert!((0.3..0.8).contains(&changed), "{changed} s");
}

#[test]
fn jumping_goes_from_kill_to_kill() {
    // The second and third are one fight.
    let marks = Mark::in_order(&[30_000, 60_000, 63_000, 90_000], &[]);
    let kill = |at_ms| Some(Mark { at_ms, own: false });
    let next = |from, last| next_mark(&marks, from, last, true);
    let before = |from, last| next_mark(&marks, from, last, false);

    assert_eq!(next(0, None), kill(30_000));
    assert_eq!(next(0, None).unwrap().run_up_ms(), 25_000);
    // A jump lands some seconds before the kill, at a place where the video can start.
    assert_eq!(next(23_800, kill(30_000)), kill(60_000));
    assert_eq!(next(54_000, kill(60_000)), kill(90_000));
    assert_eq!(next(84_000, kill(90_000)), None);
    assert_eq!(next(61_000, kill(60_000)), kill(90_000));

    assert_eq!(before(84_000, kill(90_000)), kill(60_000));
    assert_eq!(before(70_000, None), kill(60_000));
    assert_eq!(before(24_000, kill(30_000)), None);
    // The user went elsewhere in the meantime.
    assert_eq!(next(5_000, kill(60_000)), kill(30_000));
    assert_eq!(next_mark(&[], 0, None, true), None);
}

#[test]
fn the_users_own_marks_are_stops_with_a_longer_run_up() {
    let marks = Mark::in_order(&[30_000, 58_000], &[8_000, 60_000]);
    let own = |at_ms| Some(Mark { at_ms, own: true });
    let kill = |at_ms| Some(Mark { at_ms, own: false });

    // They press the key only after something happened.
    let first = next_mark(&marks, 0, None, true);
    assert_eq!(first, own(8_000));
    assert_eq!(first.unwrap().run_up_ms(), 0);
    assert_eq!(own(60_000).unwrap().run_up_ms(), 45_000);
    let third = next_mark(&marks, 25_000, kill(30_000), true);
    assert_eq!(third, kill(58_000));
    assert_eq!(next_mark(&marks, 53_000, third, true), own(60_000));
    assert_eq!(
        next_mark(&marks, 36_000, own(60_000), true),
        None,
        "also from a far start"
    );
    assert_eq!(next_mark(&marks, 45_000, own(60_000), false), kill(58_000));
}
