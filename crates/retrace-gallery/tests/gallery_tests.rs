use std::path::Path;

use retrace_gallery::{
    DEFAULT_QUERY_LIMIT, GalleryFilter, GalleryStore, MATCHES_FOLDER, is_supported_clip_path,
    parse_app_name_from_filename, parse_timestamp_from_filename,
};

#[cfg(feature = "ffmpeg")]
mod ffmpeg_fixtures {
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::OnceLock;

    fn detect_h264_encoder() -> &'static str {
        static ENCODER: OnceLock<&'static str> = OnceLock::new();
        ENCODER.get_or_init(|| {
            let output = Command::new("ffmpeg")
                .args(["-hide_banner", "-encoders"])
                .output()
                .expect("ffmpeg CLI must be installed for gallery integration tests");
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

    fn render_fixture_bytes(ext: &str, duration_secs: u32, audio_tracks: usize) -> Vec<u8> {
        let dir = tempfile::tempdir().expect("create temp dir for ffmpeg fixture");
        let out = dir.path().join(format!("fixture.{ext}"));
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
            cmd.args(["-preset", "ultrafast"]);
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
                cmd.args([
                    &format!("-metadata:s:a:{idx}"),
                    &format!("title={title}"),
                    &format!("-metadata:s:a:{idx}"),
                    &format!("handler_name={title}"),
                ]);
            }
        }

        cmd.arg(&out);

        let output = cmd
            .output()
            .expect("ffmpeg CLI must be installed for gallery integration tests");
        assert!(
            output.status.success(),
            "ffmpeg fixture generation failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        std::fs::read(&out).expect("read generated fixture bytes")
    }

    pub fn write_small_fixture_mp4(dir: &Path, filename: &str) -> PathBuf {
        static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
        let data = BYTES.get_or_init(|| render_fixture_bytes("mp4", 1, 2));
        let path = dir.join(filename);
        std::fs::write(&path, data).expect("write mp4 fixture");
        path
    }

    pub fn write_longer_fixture_mp4(dir: &Path, filename: &str) -> PathBuf {
        static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
        let data = BYTES.get_or_init(|| render_fixture_bytes("mp4", 2, 1));
        let path = dir.join(filename);
        std::fs::write(&path, data).expect("write longer mp4 fixture");
        path
    }

    pub fn write_small_fixture_mkv(dir: &Path, filename: &str) -> PathBuf {
        static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
        let data = BYTES.get_or_init(|| render_fixture_bytes("mkv", 1, 2));
        let path = dir.join(filename);
        std::fs::write(&path, data).expect("write mkv fixture");
        path
    }

    pub fn assert_valid_jpeg(path: &Path) {
        let bytes = std::fs::read(path).expect("read cached JPEG thumbnail");
        assert!(bytes.len() > 128, "JPEG thumbnail should be non-trivial");
        assert_eq!(&bytes[..2], &[0xFF, 0xD8], "JPEG SOI marker missing");
        assert_eq!(
            &bytes[bytes.len() - 2..],
            &[0xFF, 0xD9],
            "JPEG EOI marker missing"
        );
    }
}

#[test]
fn supported_clip_path_filters_extensions_and_temp_files() {
    assert!(is_supported_clip_path(Path::new(
        "2026-12-22_20-00-00_Valorant.mp4"
    )));
    assert!(is_supported_clip_path(Path::new("clip.MP4")));
    assert!(is_supported_clip_path(Path::new("clip.mkv")));
    assert!(is_supported_clip_path(Path::new("clip.MKV")));
    assert!(is_supported_clip_path(Path::new("clip.Mp4")));

    assert!(!is_supported_clip_path(Path::new(
        "partial.mp4.retrace.tmp"
    )));
    assert!(!is_supported_clip_path(Path::new(
        "partial.mkv.RETRACE.TMP"
    )));
    assert!(!is_supported_clip_path(Path::new("partial.tmp")));
    assert!(!is_supported_clip_path(Path::new("partial.TMP")));
    assert!(!is_supported_clip_path(Path::new("partial.mp4.tmp")));
    assert!(!is_supported_clip_path(Path::new("notes.txt")));
    assert!(!is_supported_clip_path(Path::new("thumb.jpg")));
    assert!(!is_supported_clip_path(Path::new("clip.webm")));
    assert!(!is_supported_clip_path(Path::new(".mp4")));
}

#[test]
fn parse_app_name_handles_standard_multi_word_and_trimmed_filenames() {
    assert_eq!(
        parse_app_name_from_filename("2026-12-22_20-00-00_Valorant.mp4"),
        "Valorant"
    );
    assert_eq!(
        parse_app_name_from_filename("2026-12-22_20-00-00_Counter_Strike_2.mkv"),
        "Counter_Strike_2"
    );
    assert_eq!(
        parse_app_name_from_filename("2026-12-22_20-00-00_Valorant_trimmed.mp4"),
        "Valorant"
    );
    assert_eq!(
        parse_app_name_from_filename("2026-12-22_20-00-00_Valorant_trimmed_2.mp4"),
        "Valorant"
    );
    assert_eq!(
        parse_app_name_from_filename("2026-12-22_20-00-00_Dota_2_trimmed_12_trimmed.MP4"),
        "Dota_2"
    );
    assert_eq!(
        parse_app_name_from_filename("Valorant_trimmed_3.mp4"),
        "Valorant"
    );
    assert_eq!(
        parse_app_name_from_filename("2026-12-22_20-00-00.mp4"),
        "Unknown"
    );
    assert_eq!(
        parse_app_name_from_filename("2026-12-22_20-00-00_.mp4"),
        "Unknown"
    );
    assert_eq!(
        parse_app_name_from_filename("2026-12-22_20-00-00_BeamNG.drive_trimmed.mp4"),
        "BeamNG.drive"
    );
    assert_eq!(
        parse_app_name_from_filename("2026-12-22_20-00-00_Masaüstü_trimmed_2.mp4"),
        "Masaüstü"
    );
    assert_eq!(
        parse_app_name_from_filename("2026-12-22_20-00-00_ゲーム_TRIMMED.mp4"),
        "ゲーム"
    );
    assert_eq!(
        parse_app_name_from_filename("2026-12-22_20-00-00__trimmed.mp4"),
        "Unknown"
    );
    assert_eq!(
        parse_app_name_from_filename("2026-12-22_20-00-00_Oyun_trimmed_joined_discord_2.mp4"),
        "Oyun"
    );
    assert_eq!(
        parse_app_name_from_filename("custom_clip_name.mp4"),
        "custom_clip_name"
    );
}

#[test]
fn parse_timestamp_from_filename_validates_calendar_dates() {
    assert_eq!(
        parse_timestamp_from_filename("1970-01-01_00-00-00_Epoch.mp4"),
        Some(0)
    );
    assert_eq!(
        parse_timestamp_from_filename("2000-01-01_00-00-00_Y2K.mp4"),
        Some(946_684_800)
    );
    assert_eq!(
        parse_timestamp_from_filename("2024-02-29_12-30-45_LeapDay.mp4"),
        Some(1_709_209_845)
    );
    // Non-leap year Feb 29 must be rejected.
    assert_eq!(
        parse_timestamp_from_filename("2025-02-29_12-30-45_BadLeap.mp4"),
        None
    );
    // Out-of-range month/hour must be rejected.
    assert_eq!(
        parse_timestamp_from_filename("2026-13-01_00-00-00_BadMonth.mp4"),
        None
    );
    assert_eq!(
        parse_timestamp_from_filename("2026-12-22_24-00-00_BadHour.mp4"),
        None
    );
    assert_eq!(parse_timestamp_from_filename("plain_name.mp4"), None);
}

#[test]
fn open_enables_wal_mode_and_empty_query_works() {
    fn assert_send<T: Send>() {}
    assert_send::<GalleryStore>();

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("nested").join("gallery.db");
    let thumb_dir = dir.path().join("nested").join("thumbs");

    let mut store = GalleryStore::open(&db_path, &thumb_dir).unwrap();
    assert!(db_path.exists());
    assert!(thumb_dir.is_dir());
    assert_eq!(store.journal_mode().unwrap().to_ascii_lowercase(), "wal");
    assert_eq!(GalleryFilter::default().limit, DEFAULT_QUERY_LIMIT);
    assert_eq!(GalleryFilter::default().offset, 0);
    assert!(store.query(&GalleryFilter::default()).unwrap().is_empty());
    assert!(store.list_apps().unwrap().is_empty());
    assert_eq!(store.count().unwrap(), 0);

    // Syncing a non-existent directory and registering a directory must return errors cleanly.
    assert!(
        store
            .sync_directory(&dir.path().join("does_not_exist"))
            .is_err()
    );
    assert!(store.register_clip(&thumb_dir, "BadPath").is_err());
}

// Review Focus #4: scanner ignores *.retrace.tmp and prunes externally deleted clips.
#[cfg(feature = "ffmpeg")]
#[test]
fn sync_indexes_clips_ignores_tmp_and_prunes_deleted_files() {
    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    std::fs::create_dir_all(&clips).unwrap();
    let clip_path =
        ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_20-00-00_Valorant.mp4");
    std::fs::write(clips.join("partial.mp4.retrace.tmp"), b"incomplete").unwrap();
    std::fs::write(clips.join("scratch.tmp"), b"incomplete").unwrap();
    std::fs::write(clips.join("readme.txt"), b"ignore me").unwrap();

    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();
    let report = store.sync_directory(&clips).unwrap();
    assert_eq!(report.added, 1);
    assert_eq!(report.updated, 0);
    assert_eq!(report.skipped, 0);
    assert_eq!(report.pruned, 0);
    assert_eq!(report.failed, 0);

    let rows = store
        .query(&GalleryFilter {
            search: Some("Valorant".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rows.len(), 1);
    let rec = &rows[0];
    assert_eq!(rec.file_name, "2026-12-22_20-00-00_Valorant.mp4");
    assert_eq!(rec.app_name, "Valorant");
    assert_eq!(rec.width, 640);
    assert_eq!(rec.height, 360);
    assert!(rec.duration_ms >= 900);
    assert!(rec.size_bytes > 0);
    assert!((rec.fps - 30.0).abs() < 1.0, "unexpected fps {}", rec.fps);
    assert_eq!(rec.codec, "h264");
    assert_eq!(rec.audio_track_names, vec!["Oyun", "Mikrofon"]);

    let thumb_path = rec.thumbnail_path.as_ref().expect("thumbnail expected");
    assert!(thumb_path.exists());
    ffmpeg_fixtures::assert_valid_jpeg(thumb_path);

    let saved_thumb = thumb_path.clone();
    std::fs::remove_file(&clip_path).unwrap();
    let report2 = store.sync_directory(&clips).unwrap();
    assert_eq!(report2.pruned, 1);
    assert!(store.query(&GalleryFilter::default()).unwrap().is_empty());
    assert!(
        !saved_thumb.exists(),
        "orphaned cached thumbnail should be removed on prune"
    );
}

#[cfg(feature = "ffmpeg")]
#[test]
fn sync_supports_mkv_uppercase_extensions_incremental_skip_and_reindex_on_modify() {
    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    std::fs::create_dir_all(&clips).unwrap();
    let mkv_path = ffmpeg_fixtures::write_small_fixture_mkv(
        &clips,
        "2026-12-22_20-10-00_Counter_Strike_2.mkv",
    );
    let mp4_path =
        ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_20-15-00_Apex_Legends.MP4");

    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();

    let r1 = store.sync_directory(&clips).unwrap();
    assert_eq!(r1.added, 2);
    assert_eq!(r1.skipped, 0);
    assert_eq!(r1.updated, 0);
    assert_eq!(r1.failed, 0);

    // Second sync with unchanged files must skip both clips without re-probing.
    let r2 = store.sync_directory(&clips).unwrap();
    assert_eq!(r2.added, 0);
    assert_eq!(r2.updated, 0);
    assert_eq!(r2.skipped, 2);
    assert_eq!(r2.pruned, 0);

    let before_mp4 = store.get_clip_by_path(&mp4_path).unwrap().unwrap();
    let old_thumb = before_mp4.thumbnail_path.clone().unwrap();
    assert!(old_thumb.exists());

    // Overwrite the MP4 with a longer 2s, 1-track clip so size_bytes and mtime both change.
    ffmpeg_fixtures::write_longer_fixture_mp4(&clips, "2026-12-22_20-15-00_Apex_Legends.MP4");

    let r3 = store.sync_directory(&clips).unwrap();
    assert_eq!(r3.added, 0);
    assert_eq!(r3.updated, 1);
    assert_eq!(r3.skipped, 1);
    assert_eq!(r3.pruned, 0);

    let after_mp4 = store.get_clip_by_path(&mp4_path).unwrap().unwrap();
    assert_eq!(after_mp4.id, before_mp4.id);
    assert!(after_mp4.duration_ms >= 1800);
    assert_ne!(after_mp4.size_bytes, before_mp4.size_bytes);
    assert_eq!(after_mp4.audio_track_names, vec!["Oyun"]);
    let new_thumb = after_mp4.thumbnail_path.as_ref().unwrap();
    assert!(new_thumb.exists());
    if new_thumb != &old_thumb {
        assert!(
            !old_thumb.exists(),
            "stale thumbnail should be cleaned up on re-index"
        );
    }

    // MKV clip remains indexed with both tracks intact.
    let mkv_rec = store.get_clip_by_path(&mkv_path).unwrap().unwrap();
    assert_eq!(mkv_rec.app_name, "Counter_Strike_2");
    assert_eq!(mkv_rec.audio_track_names, vec!["Oyun", "Mikrofon"]);
}

#[cfg(feature = "ffmpeg")]
#[test]
fn sync_prunes_only_within_target_dir_and_parses_trimmed_app_names() {
    let dir = tempfile::tempdir().unwrap();
    let clips_a = dir.path().join("clips_a");
    let clips_b = dir.path().join("clips_b");
    std::fs::create_dir_all(&clips_a).unwrap();
    std::fs::create_dir_all(&clips_b).unwrap();

    let trimmed_1 = ffmpeg_fixtures::write_small_fixture_mp4(
        &clips_a,
        "2026-12-22_20-00-00_Valorant_trimmed.mp4",
    );
    let _trimmed_2 = ffmpeg_fixtures::write_small_fixture_mp4(
        &clips_a,
        "2026-12-22_20-05-00_Dota_2_trimmed_3.mp4",
    );
    let other_clip =
        ffmpeg_fixtures::write_small_fixture_mp4(&clips_b, "2026-12-22_20-10-00_Hades.mp4");

    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();
    store.sync_directory(&clips_a).unwrap();
    store.register_clip(&other_clip, "Hades").unwrap();

    let val = store.get_clip_by_path(&trimmed_1).unwrap().unwrap();
    assert_eq!(val.app_name, "Valorant");

    let dota_rows = store
        .query(&GalleryFilter {
            app_name: Some("Dota_2".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(dota_rows.len(), 1);
    assert_eq!(dota_rows[0].app_name, "Dota_2");

    // Delete one clip in clips_a AND delete the clip in clips_b; syncing clips_a must ONLY
    // prune clips under clips_a and must NOT touch clips_b.
    std::fs::remove_file(&trimmed_1).unwrap();
    std::fs::remove_file(&other_clip).unwrap();

    let report = store.sync_directory(&clips_a).unwrap();
    assert_eq!(report.pruned, 1);
    assert_eq!(store.count().unwrap(), 2);
    assert!(store.get_clip_by_path(&other_clip).unwrap().is_some());
}

#[cfg(feature = "ffmpeg")]
#[test]
fn query_orders_newest_first_filters_case_insensitively_escapes_like_and_paginates() {
    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    std::fs::create_dir_all(&clips).unwrap();

    ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_18-00-00_Valorant.mp4");
    ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_19-00-00_Counter_Strike_2.mp4");
    ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_20-00-00_100%_Speedrun.mp4");
    ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_21-00-00_Apex.mp4");

    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();
    let report = store.sync_directory(&clips).unwrap();
    assert_eq!(report.added, 4);

    // Newest first by created_at_unix DESC, id DESC.
    let all = store.query(&GalleryFilter::default()).unwrap();
    let names: Vec<&str> = all.iter().map(|c| c.app_name.as_str()).collect();
    assert_eq!(
        names,
        vec!["Apex", "100%_Speedrun", "Counter_Strike_2", "Valorant"]
    );

    // Distinct sorted app names for UI dropdown.
    assert_eq!(
        store.list_apps().unwrap(),
        ["100%_Speedrun", "Apex", "Counter_Strike_2", "Valorant"].map(|app| (app.to_string(), 1))
    );

    // Case-insensitive search across app_name and file_name.
    let search_val = store
        .query(&GalleryFilter {
            search: Some("valorant".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(search_val.len(), 1);
    assert_eq!(search_val[0].app_name, "Valorant");

    let search_time = store
        .query(&GalleryFilter {
            search: Some("19-00-00".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(search_time.len(), 1);
    assert_eq!(search_time[0].app_name, "Counter_Strike_2");

    // SQL LIKE wildcard escaping: '%' and '_' must match literally, not as wildcards.
    let search_pct = store
        .query(&GalleryFilter {
            search: Some("100%".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(search_pct.len(), 1);
    assert_eq!(search_pct[0].app_name, "100%_Speedrun");

    let search_underscore_no_wildcard = store
        .query(&GalleryFilter {
            search: Some("v_lorant".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(
        search_underscore_no_wildcard.is_empty(),
        "unescaped '_' wildcard would falsely match 'Valorant'"
    );

    // Exact app_name filter (case-insensitive) does not match substrings.
    let app_sub = store
        .query(&GalleryFilter {
            app_name: Some("Val".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(app_sub.is_empty());

    let app_exact = store
        .query(&GalleryFilter {
            app_name: Some("counter_strike_2".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(app_exact.len(), 1);
    assert_eq!(app_exact[0].app_name, "Counter_Strike_2");

    // Pagination: limit & offset, plus limit == 0.
    let page = store
        .query(&GalleryFilter {
            limit: 2,
            offset: 1,
            ..Default::default()
        })
        .unwrap();
    let page_names: Vec<&str> = page.iter().map(|c| c.app_name.as_str()).collect();
    assert_eq!(page_names, vec!["100%_Speedrun", "Counter_Strike_2"]);

    let empty_page = store
        .query(&GalleryFilter {
            limit: 0,
            offset: 0,
            ..Default::default()
        })
        .unwrap();
    assert!(empty_page.is_empty());
}

#[cfg(feature = "ffmpeg")]
#[test]
fn register_clip_upserts_and_preserves_explicit_app_name_across_resync() {
    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    std::fs::create_dir_all(&clips).unwrap();
    let clip_path =
        ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_20-00-00_generic.mp4");

    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();

    // Blank explicit app_name falls back to filename-parsed app_name.
    let rec0 = store.register_clip(&clip_path, "   ").unwrap();
    assert_eq!(rec0.app_name, "generic");

    let rec1 = store.register_clip(&clip_path, "Elden Ring").unwrap();
    assert_eq!(rec1.id, rec0.id);
    assert_eq!(rec1.app_name, "Elden Ring");
    assert!(rec1.thumbnail_path.as_ref().unwrap().exists());

    // Re-registering the same clip updates app_name in place without creating duplicates.
    let rec2 = store
        .register_clip(&clip_path, "Elden Ring: Shadow")
        .unwrap();
    assert_eq!(rec2.id, rec1.id);
    assert_eq!(rec2.app_name, "Elden Ring: Shadow");
    assert_eq!(store.count().unwrap(), 1);

    // Syncing unchanged directory skips the clip and keeps the explicit app_name.
    let report = store.sync_directory(&clips).unwrap();
    assert_eq!(report.skipped, 1);
    assert_eq!(report.added, 0);
    assert_eq!(report.updated, 0);
    let fetched = store.get_clip(rec2.id).unwrap().unwrap();
    assert_eq!(fetched.app_name, "Elden Ring: Shadow");
}

#[cfg(feature = "ffmpeg")]
#[test]
fn delete_clip_handles_keep_file_remove_file_and_already_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    std::fs::create_dir_all(&clips).unwrap();
    let p1 = ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_20-00-00_Clip1.mp4");
    let p2 = ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_20-01-00_Clip2.mp4");
    let p3 = ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_20-02-00_Clip3.mp4");

    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();
    let r1 = store.register_clip(&p1, "Clip1").unwrap();
    let r2 = store.register_clip(&p2, "Clip2").unwrap();
    let r3 = store.register_clip(&p3, "Clip3").unwrap();

    // Case A: delete_file = false removes DB row and cached thumbnail, keeps video file.
    let t1 = r1.thumbnail_path.clone().unwrap();
    store.delete_clip(r1.id, false).unwrap();
    assert!(store.get_clip(r1.id).unwrap().is_none());
    assert!(!t1.exists());
    assert!(p1.exists());

    // Case B: delete_file = true removes DB row, cached thumbnail, and video file.
    let t2 = r2.thumbnail_path.clone().unwrap();
    store.delete_clip(r2.id, true).unwrap();
    assert!(store.get_clip(r2.id).unwrap().is_none());
    assert!(!t2.exists());
    assert!(!p2.exists());

    // Case C: delete_file = true when file is already gone succeeds gracefully.
    let t3 = r3.thumbnail_path.clone().unwrap();
    std::fs::remove_file(&p3).unwrap();
    store.delete_clip(r3.id, true).unwrap();
    assert!(store.get_clip(r3.id).unwrap().is_none());
    assert!(!t3.exists());

    // Case D: a file that could not be disposed of stays in the gallery.
    let r1 = store.register_clip(&p1, "Clip1").unwrap();
    let refused = store.delete_clip_with(r1.id, |path| {
        assert!(path.ends_with(p1.file_name().unwrap()));
        Err(retrace_core::RetraceError::InvalidArgument("busy".into()))
    });
    assert!(refused.is_err());
    assert!(store.get_clip(r1.id).unwrap().is_some());

    // Case E: deleting an unknown id is a graceful no-op.
    store.delete_clip(999_999, true).unwrap();
}

#[cfg(feature = "ffmpeg")]
#[test]
fn corrupt_clip_does_not_abort_sync_and_missing_thumbnail_is_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    std::fs::create_dir_all(&clips).unwrap();
    std::fs::write(
        clips.join("2026-12-22_19-00-00_Corrupt.mp4"),
        b"not a valid mp4",
    )
    .unwrap();
    let valid_path =
        ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_20-00-00_Valid.mp4");

    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();
    let report = store.sync_directory(&clips).unwrap();
    assert_eq!(report.added, 1);
    assert_eq!(report.failed, 1);

    let rec = store.get_clip_by_path(&valid_path).unwrap().unwrap();
    let thumb = rec.thumbnail_path.clone().unwrap();
    assert!(thumb.exists());

    // Remove the cached thumbnail externally and verify sync regenerates it.
    std::fs::remove_file(&thumb).unwrap();
    assert!(!thumb.exists());

    let report2 = store.sync_directory(&clips).unwrap();
    assert_eq!(report2.updated, 1);
    assert_eq!(report2.failed, 1); // corrupt file still fails cleanly
    let repaired = store.get_clip_by_path(&valid_path).unwrap().unwrap();
    assert!(repaired.thumbnail_path.as_ref().unwrap().exists());
}

#[cfg(feature = "ffmpeg")]
#[test]
fn thumbnail_extraction_failure_sets_thumbnail_path_none_without_failing_sync() {
    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    let thumbs = dir.path().join("thumbs_blocked");
    std::fs::create_dir_all(&clips).unwrap();
    std::fs::create_dir_all(&thumbs).unwrap();
    ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_20-00-00_NoThumb.mp4");

    let mut store = GalleryStore::open(&dir.path().join("gallery.db"), &thumbs).unwrap();

    // Replace the thumbnail cache directory with a regular file so thumbnail creation
    // deterministically fails cross-platform (including when tests run as UID 0).
    std::fs::remove_dir_all(&thumbs).unwrap();
    std::fs::write(&thumbs, b"blocker").unwrap();

    let report = store.sync_directory(&clips).unwrap();
    assert_eq!(report.added, 1);
    assert_eq!(report.failed, 0);

    let rows = store.query(&GalleryFilter::default()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].app_name, "NoThumb");
    assert_eq!(rows[0].thumbnail_path, None);
}

#[cfg(all(feature = "ffmpeg", unix))]
#[test]
fn sync_deduplicates_symlink_alias_in_same_directory() {
    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    std::fs::create_dir_all(&clips).unwrap();

    let real_clip =
        ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_20-00-00_Valorant.mp4");
    let alias_clip = clips.join("2026-12-22_20-00-00_Valorant_alias.mp4");
    std::os::unix::fs::symlink(&real_clip, &alias_clip).unwrap();

    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();

    let report = store.sync_directory(&clips).unwrap();
    assert_eq!(report.added, 1);
    assert_eq!(report.updated, 0);
    assert_eq!(report.skipped, 0);
    assert_eq!(report.pruned, 0);
    assert_eq!(report.failed, 0);
    assert_eq!(store.count().unwrap(), 1);

    // Re-syncing must also count the canonical file only once in `skipped`.
    let report2 = store.sync_directory(&clips).unwrap();
    assert_eq!(report2.added, 0);
    assert_eq!(report2.updated, 0);
    assert_eq!(report2.skipped, 1);
    assert_eq!(report2.pruned, 0);
    assert_eq!(report2.failed, 0);
}

#[cfg(feature = "ffmpeg")]
#[test]
fn gallery_metadata_persists_identically_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    let db_path = dir.path().join("gallery.db");
    let thumb_dir = dir.path().join("thumbs");
    std::fs::create_dir_all(&clips).unwrap();
    let clip_path =
        ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_20-30-00_Overwatch.mp4");

    let before = {
        let mut store = GalleryStore::open(&db_path, &thumb_dir).unwrap();
        store.sync_directory(&clips).unwrap();
        store.get_clip_by_path(&clip_path).unwrap().unwrap()
    };

    let reopened = GalleryStore::open(&db_path, &thumb_dir).unwrap();
    let after = reopened.get_clip(before.id).unwrap().unwrap();
    assert_eq!(after, before);
}

#[cfg(feature = "ffmpeg")]
#[test]
fn limit_deletes_only_the_oldest_recorded_clips_that_are_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    std::fs::create_dir_all(&clips).unwrap();
    let clip = |minute: u32, name: &str| {
        let name = format!("2026-12-22_20-0{minute}-00_{name}.mp4");
        ffmpeg_fixtures::write_small_fixture_mp4(&clips, &name)
    };
    let own_video = clip(0, "Holiday");
    let trimmed = clip(1, "Trimmed");
    let kept = clip(2, "Kept");
    let recorded: Vec<_> = (3..7).map(|minute| clip(minute, "Game")).collect();

    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();
    store.register_clip(&trimmed, "Game").unwrap();
    let kept_id = store.register_recorded_clip(&kept, "Game").unwrap().id;
    store.set_kept(kept_id, true).unwrap();
    for path in &recorded {
        assert!(store.register_recorded_clip(path, "Game").unwrap().recorded);
    }
    // Finds the video that the user put there, and must not forget the marks.
    store.sync_directory(&clips).unwrap();
    assert_eq!(store.count().unwrap(), 7);

    let size = std::fs::metadata(&recorded[0]).unwrap().len();
    let newest = recorded.last().unwrap();
    assert_eq!(store.delete_oldest_recorded(size * 4, newest).unwrap(), 0);
    assert_eq!(store.delete_oldest_recorded(size * 3, newest).unwrap(), 1);
    assert!(!recorded[0].exists() && recorded[1].exists());

    // A file that changed after recording belongs to the user.
    std::fs::OpenOptions::new()
        .append(true)
        .open(&recorded[1])
        .and_then(|mut file| std::io::Write::write_all(&mut file, &[0; 8]))
        .unwrap();
    store.sync_directory(&clips).unwrap();

    assert_eq!(store.delete_oldest_recorded(0, newest).unwrap(), 1);
    assert!(recorded[1].exists() && !recorded[2].exists());
    assert!(newest.exists(), "the clip that was just saved stays");
    assert!(own_video.exists() && trimmed.exists() && kept.exists());
    assert_eq!(store.count().unwrap(), 5);

    store.set_kept(kept_id, false).unwrap();
    assert_eq!(store.delete_oldest_recorded(size, newest).unwrap(), 1);
    assert!(!kept.exists());
}

#[cfg(feature = "ffmpeg")]
#[test]
fn automatic_clips_have_a_limit_of_their_own() {
    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    std::fs::create_dir_all(&clips).unwrap();
    let clip = |minute: u32| {
        let name = format!("2026-12-22_20-0{minute}-00_cs2.mp4");
        ffmpeg_fixtures::write_small_fixture_mp4(&clips, &name)
    };
    let pressed = clip(0);
    let automatic: Vec<_> = (1..7).map(clip).collect();

    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();
    let own = store.register_recorded_clip(&pressed, "cs2").unwrap();
    assert_eq!(own.auto_kills, None);
    let ids: Vec<_> = automatic
        .iter()
        .map(|path| {
            let clip = store.register_automatic_clip(path, "cs2", 4).unwrap();
            assert!(clip.recorded);
            assert_eq!(clip.auto_kills, Some(4));
            clip.id
        })
        .collect();
    store.set_kept(ids[0], true).unwrap();
    let named = store.rename_clip(ids[1], "Ace", 1_800_000_000).unwrap();
    store.sync_directory(&clips).unwrap();
    assert_eq!(store.get_clip(ids[1]).unwrap().unwrap(), named);
    assert_eq!(named.auto_kills, Some(4));
    assert_eq!(store.count_automatic().unwrap(), 6);
    let only_automatic = GalleryFilter {
        automatic: true,
        ..Default::default()
    };
    let found = store.query(&only_automatic).unwrap();
    assert_eq!(found.len(), 6);
    assert!(found.iter().all(|clip| clip.id != own.id));

    // Clips that the user kept or named do not count, and neither does the user's own.
    let size = std::fs::metadata(&pressed).unwrap().len();
    let newest = automatic.last().unwrap();
    assert_eq!(store.delete_oldest_automatic(size * 4, newest).unwrap(), 0);
    assert_eq!(store.delete_oldest_automatic(size * 3, newest).unwrap(), 1);
    assert!(!automatic[2].exists() && automatic[3].exists());
    assert_eq!(store.delete_oldest_automatic(0, newest).unwrap(), 2);
    assert!(pressed.exists() && automatic[0].exists() && named.file_path.exists());
    assert!(newest.exists(), "the clip that was just saved stays");

    // The other limit leaves them alone too.
    assert_eq!(store.delete_oldest_recorded(0, &clips).unwrap(), 1);
    assert!(!pressed.exists() && newest.exists());

    // Another file in the place of an automatic clip is not one.
    std::fs::OpenOptions::new()
        .append(true)
        .open(newest)
        .and_then(|mut file| std::io::Write::write_all(&mut file, &[0; 8]))
        .unwrap();
    store.sync_directory(&clips).unwrap();
    let changed = store.get_clip(ids[5]).unwrap().unwrap();
    assert_eq!((changed.recorded, changed.auto_kills), (false, None));
}

#[cfg(feature = "ffmpeg")]
#[test]
fn a_named_clip_stays_the_same_clip() {
    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    std::fs::create_dir_all(&clips).unwrap();
    let clip = |name: &str| ffmpeg_fixtures::write_small_fixture_mp4(&clips, name);
    let first = clip("2026-12-22_20-00-00_Game.mp4");
    let second = clip("2026-12-22_20-01-00_Game.mp4");
    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();
    let before = store.register_recorded_clip(&first, "Game").unwrap();
    store.set_kept(before.id, true).unwrap();
    let other = store.register_recorded_clip(&second, "Game").unwrap();
    assert!(!before.named);

    let named = store
        .rename_clip(before.id, "  Son: ace? ", 1_800_000_000)
        .unwrap();
    assert_eq!(named.file_name, "Son ace.mp4");
    assert!(named.named && named.recorded && named.kept);
    assert_eq!(named.id, before.id);
    assert_eq!(named.app_name, "Game");
    assert_eq!(named.created_at_unix, 1_800_000_000);
    assert_eq!(named.thumbnail_path, before.thumbnail_path);
    assert!(named.file_path.exists() && !first.exists());

    // It is not taken for a new file.
    store.sync_directory(&clips).unwrap();
    assert_eq!(store.count().unwrap(), 2);
    assert_eq!(store.get_clip(before.id).unwrap().unwrap(), named);

    // The same name again, on another clip and on its own.
    let twin = store.rename_clip(other.id, "Son ace", 1).unwrap();
    assert_eq!(twin.file_name, "Son ace (2).mp4");
    let same = store.rename_clip(before.id, "Son ace", 1).unwrap();
    assert_eq!(same.file_name, "Son ace.mp4");

    // Nothing changes if the file cannot be renamed.
    assert!(store.rename_clip(before.id, " ?: ", 1).is_err());
    std::fs::remove_file(&same.file_path).unwrap();
    assert!(store.rename_clip(before.id, "Gone", 1).is_err());
    assert_eq!(store.get_clip(before.id).unwrap().unwrap(), same);
}

#[test]
fn databases_from_older_versions_are_upgraded() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("gallery.db");
    let thumbs = dir.path().join("thumbs");
    drop(GalleryStore::open(&db, &thumbs).unwrap());
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "ALTER TABLE clips DROP COLUMN recorded;
             ALTER TABLE clips DROP COLUMN kept;
             ALTER TABLE clips DROP COLUMN named;
             ALTER TABLE clips DROP COLUMN auto_kills;
             INSERT INTO clips (file_path, file_name, app_name, created_at_unix, mtime_secs,
                 mtime_nanos, duration_ms, size_bytes, width, height, fps, codec, audio_track_names)
             VALUES ('/old.mp4', 'old.mp4', 'Game', 1, 1, 0, 1, 1, 1, 1, 60, 'h264', '[]');",
        )
        .unwrap();

    for _ in 0..2 {
        let store = GalleryStore::open(&db, &thumbs).unwrap();
        let clips = store.query(&GalleryFilter::default()).unwrap();
        assert_eq!(clips.len(), 1);
        assert!(!clips[0].recorded && !clips[0].kept && !clips[0].named);
    }
}

fn gallery_with_many_clips(db: &Path, thumbs: &Path) {
    drop(GalleryStore::open(db, thumbs).unwrap());
    let mut conn = rusqlite::Connection::open(db).unwrap();
    let tx = conn.transaction().unwrap();
    for i in 0..500 {
        tx.execute(
            "INSERT INTO clips (file_path, file_name, app_name, created_at_unix, mtime_secs,
                 mtime_nanos, duration_ms, size_bytes, width, height, fps, codec, audio_track_names)
             VALUES (?1, 'clip.mp4', 'Game', 1, 1, 0, 1, 1, 1, 1, 60, 'h264', '[]')",
            [format!("/clips/{i}.mp4")],
        )
        .unwrap();
    }
    tx.commit().unwrap();
}

#[test]
fn a_healthy_gallery_is_not_rebuilt() {
    let dir = tempfile::tempdir().unwrap();
    let (db, thumbs) = (dir.path().join("gallery.db"), dir.path().join("thumbs"));
    let (_, rebuilt) = GalleryStore::open_or_rebuild(&db, &thumbs).unwrap();
    assert!(!rebuilt, "a new gallery is not a damaged one");
    gallery_with_many_clips(&db, &thumbs);

    let (store, rebuilt) = GalleryStore::open_or_rebuild(&db, &thumbs).unwrap();
    assert!(!rebuilt);
    assert_eq!(store.count().unwrap(), 500);
}

#[test]
fn a_file_that_is_no_database_is_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let (db, thumbs) = (dir.path().join("gallery.db"), dir.path().join("thumbs"));
    std::fs::write(&db, vec![0x5a; 8192]).unwrap();
    std::fs::write(dir.path().join("gallery.db-wal"), b"old").unwrap();

    let (store, rebuilt) = GalleryStore::open_or_rebuild(&db, &thumbs).unwrap();
    assert!(rebuilt);
    assert_eq!(store.count().unwrap(), 0);
    let damaged = std::fs::read(dir.path().join("gallery.db.damaged")).unwrap();
    assert_eq!(damaged, vec![0x5a; 8192]);
}

/// Such a file opens without an error and fails only when the damaged part is read.
#[test]
fn damage_inside_the_gallery_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let (db, thumbs) = (dir.path().join("gallery.db"), dir.path().join("thumbs"));
    // An older damaged copy must not be in the way.
    std::fs::write(dir.path().join("gallery.db.damaged"), b"older").unwrap();
    gallery_with_many_clips(&db, &thumbs);
    let mut bytes = std::fs::read(&db).unwrap();
    let middle = bytes.len() / 2 / 4096 * 4096;
    bytes[middle..middle + 8192].fill(0xff);
    std::fs::write(&db, bytes).unwrap();
    assert!(GalleryStore::open(&db, &thumbs).is_ok());

    let (store, rebuilt) = GalleryStore::open_or_rebuild(&db, &thumbs).unwrap();
    assert!(rebuilt);
    assert_eq!(store.count().unwrap(), 0);
}

#[cfg(feature = "ffmpeg")]
#[test]
fn matches_are_kept_apart_from_clips_and_have_a_limit_of_their_own() {
    let dir = tempfile::tempdir().unwrap();
    let clips = dir.path().join("clips");
    let matches = clips.join("Matches");
    std::fs::create_dir_all(&matches).unwrap();
    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();

    let clip = ffmpeg_fixtures::write_small_fixture_mp4(&clips, "2026-12-22_20-00-00_Game.mp4");
    store.register_recorded_clip(&clip, "Game").unwrap();
    let saved: Vec<_> = (1..4)
        .map(|minute| {
            let name = format!("2026-12-22_20-{minute:02}-00_Game.mp4");
            let path = ffmpeg_fixtures::write_small_fixture_mp4(&matches, &name);
            let id = store.register_match(&path, "Shooter").unwrap().id;
            (path, id)
        })
        .collect();

    // The Clips page shows none of them, and counts none.
    let shown = store.query(&GalleryFilter::default()).unwrap();
    assert_eq!(shown.len(), 1);
    assert_eq!(store.count().unwrap(), 1);
    assert_eq!(store.list_apps().unwrap(), [("Game".to_string(), 1)]);
    let only_matches = GalleryFilter {
        matches: true,
        ..GalleryFilter::default()
    };
    let matches = store.query(&only_matches).unwrap();
    assert_eq!(matches.len(), 3);
    assert!(matches.iter().all(|found| found.full_match) && !shown[0].full_match);
    assert_eq!(store.count_matches().unwrap(), 3);
    assert_eq!(
        store.list_match_apps().unwrap(),
        [("Shooter".to_string(), 3)]
    );

    // Neither limit touches what the other one is for.
    let none = dir.path();
    assert_eq!(store.delete_oldest_recorded(0, none).unwrap(), 1);
    assert_eq!(store.query(&only_matches).unwrap().len(), 3);
    store.set_kept(saved[0].1, true).unwrap();
    let size = std::fs::metadata(&saved[1].0).unwrap().len();
    assert_eq!(store.delete_oldest_matches(size).unwrap(), 1);
    let left: Vec<_> = saved.iter().map(|(path, _)| path.exists()).collect();
    assert_eq!(left, [true, false, true]);
}

#[cfg(feature = "ffmpeg")]
#[test]
fn the_window_finds_matches_but_not_the_one_that_is_being_written() {
    let dir = tempfile::tempdir().unwrap();
    let matches = dir.path().join(MATCHES_FOLDER);
    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();
    // Nobody has recorded a match yet.
    store.refresh_matches(&matches).unwrap();
    std::fs::create_dir_all(&matches).unwrap();
    let old = ffmpeg_fixtures::write_small_fixture_mp4(&matches, "2026-12-22_20-00-00_Old.mp4");
    let current = ffmpeg_fixtures::write_small_fixture_mp4(&matches, "2026-12-22_20-01-00_New.mp4");
    store.match_begun(&current, "Shooter").unwrap();

    store.refresh_matches(&matches).unwrap();
    assert_eq!(store.count_matches().unwrap(), 1);

    std::fs::remove_file(&old).unwrap();
    store.refresh_matches(&matches).unwrap();
    assert_eq!(store.count_matches().unwrap(), 0);
    // The engine still knows about it.
    store.sync_matches(&matches, &Default::default()).unwrap();
    assert_eq!(
        store.list_match_apps().unwrap(),
        [("Shooter".to_string(), 1)]
    );
}

#[cfg(feature = "ffmpeg")]
#[test]
fn matches_that_a_crash_interrupted_are_found_again() {
    let dir = tempfile::tempdir().unwrap();
    let matches = dir.path().join("Matches");
    std::fs::create_dir_all(&matches).unwrap();
    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();
    let interrupted =
        ffmpeg_fixtures::write_small_fixture_mp4(&matches, "2026-12-22_20-00-00_a.mp4");
    let current = ffmpeg_fixtures::write_small_fixture_mp4(&matches, "2026-12-22_20-01-00_b.mp4");
    let copied = ffmpeg_fixtures::write_small_fixture_mp4(&matches, "2026-12-22_20-02-00_c.mp4");
    store.match_begun(&interrupted, "Shooter").unwrap();
    store.match_begun(&current, "Shooter").unwrap();
    // It ended before anything was written.
    store
        .match_begun(&matches.join("gone.mp4"), "Shooter")
        .unwrap();

    let only_matches = GalleryFilter {
        matches: true,
        ..GalleryFilter::default()
    };
    for _ in 0..2 {
        let being_written = [current.clone()].into();
        store.sync_matches(&matches, &being_written).unwrap();
        let found = store.query(&only_matches).unwrap();
        let names: Vec<_> = found
            .iter()
            .map(|clip| (clip.file_name.as_str(), clip.app_name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("2026-12-22_20-02-00_c.mp4", "c"),
                ("2026-12-22_20-00-00_a.mp4", "Shooter")
            ]
        );
    }

    // Someone put the third file there, so it is not Retrace's to delete.
    assert_eq!(store.delete_oldest_matches(0).unwrap(), 1);
    assert!(!interrupted.exists() && copied.exists());

    store.register_match(&current, "Shooter").unwrap();
    store.sync_matches(&matches, &Default::default()).unwrap();
    assert_eq!(store.query(&only_matches).unwrap().len(), 2);
}

#[cfg(feature = "ffmpeg")]
#[test]
fn a_match_keeps_its_marks() {
    let dir = tempfile::tempdir().unwrap();
    let matches = dir.path().join(MATCHES_FOLDER);
    std::fs::create_dir_all(&matches).unwrap();
    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();
    let finished = ffmpeg_fixtures::write_small_fixture_mp4(&matches, "2026-12-22_20-00-00_a.mp4");
    let crashed = ffmpeg_fixtures::write_small_fixture_mp4(&matches, "2026-12-22_20-01-00_b.mp4");
    for (path, kills) in [(&finished, vec![200, 700]), (&crashed, vec![400])] {
        store.match_begun(path, "cs2").unwrap();
        store.set_match_marks(path, &kills, &[500]).unwrap();
    }

    let record = store.register_match(&finished, "cs2").unwrap();
    assert_eq!(record.kill_marks, [200, 700]);
    assert_eq!(record.user_marks, [500]);
    store.sync_matches(&matches, &Default::default()).unwrap();
    let found = store.get_clip_by_path(&crashed).unwrap().unwrap();
    assert_eq!(found.kill_marks, [400], "also after a crash");
    assert_eq!(found.user_marks, [500]);
    let named = store.rename_clip(record.id, "Final", 0).unwrap();
    store.sync_matches(&matches, &Default::default()).unwrap();
    let named = store.get_clip(named.id).unwrap().unwrap();
    assert_eq!(named.kill_marks, [200, 700], "also with another name");
}

#[cfg(feature = "ffmpeg")]
#[test]
fn a_gallery_from_before_the_marks_can_be_used() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("gallery.db");
    let thumbs = dir.path().join("thumbs");
    drop(GalleryStore::open(&db_path, &thumbs).unwrap());
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "ALTER TABLE clips DROP COLUMN kill_marks;
         ALTER TABLE clips DROP COLUMN user_marks;
         ALTER TABLE unfinished_matches DROP COLUMN kill_marks;
         ALTER TABLE unfinished_matches DROP COLUMN user_marks;",
    )
    .unwrap();
    drop(conn);

    let mut store = GalleryStore::open(&db_path, &thumbs).unwrap();
    let path = ffmpeg_fixtures::write_small_fixture_mp4(dir.path(), "a.mp4");
    store.match_begun(&path, "cs2").unwrap();
    store.set_match_marks(&path, &[100], &[]).unwrap();
    assert_eq!(
        store.register_match(&path, "cs2").unwrap().kill_marks,
        [100]
    );
}
