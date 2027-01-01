//! The copy of a clip that is uploaded to be shared by link.
#![cfg(feature = "ffmpeg")]

use std::process::Command;

use retrace_gallery::GalleryStore;
use retrace_media::TrimProgress;
use retrace_ui::drive::copy::ShareRequest;
use retrace_ui::player::TrimRangeState;

#[test]
fn a_clip_becomes_h264_once() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("clip.mkv");
    let made = Command::new("ffmpeg")
        .args(["-loglevel", "error", "-f", "lavfi", "-i"])
        .arg("testsrc2=size=1280x720:rate=120:duration=3")
        .args(["-f", "lavfi", "-i", "sine=duration=3"])
        .args(["-f", "lavfi", "-i", "sine=frequency=880:duration=3"])
        .args(["-map", "0", "-map", "1", "-map", "2"])
        .args(["-c:v", "mpeg4", "-b:v", "20M", "-c:a", "aac"])
        .arg(&src)
        .status()
        .unwrap();
    assert!(made.success());
    let mut store =
        GalleryStore::open(&dir.path().join("gallery.db"), &dir.path().join("thumbs")).unwrap();
    let out = dir.path().join("sharing");
    let request = |clip: &retrace_gallery::ClipRecord, max_mb| {
        let tracks = clip.audio_track_names.clone();
        let trim = TrimRangeState::new(clip.duration_ms, tracks, false);
        ShareRequest::new(clip.clone(), &trim, max_mb)
    };

    let clip = store.register_clip(&src, "Game").unwrap();
    let lossless = request(&clip, 0)
        .prepare(&dir.path().join("lossless"), &TrimProgress::default())
        .unwrap();
    // Browsers wait for the whole file without the index at its start.
    let bytes = std::fs::read(&lossless).unwrap();
    let at = |tag: &[u8]| bytes.windows(4).position(|window| window == tag);
    assert!(at(b"moov").unwrap() < at(b"mdat").unwrap());
    assert_eq!(at(b"moof"), None);
    let lossless = store.register_clip(&lossless, "Game").unwrap();
    assert_eq!(lossless.codec, clip.codec);
    assert!(lossless.fps > 119.0, "{} fps", lossless.fps);
    assert_eq!(lossless.audio_track_names.len(), 1);

    let copy = request(&clip, 80)
        .prepare(&out, &TrimProgress::default())
        .unwrap();
    assert_eq!(copy, out.join("clip.mp4"));
    let clip = store.register_clip(&copy, "Game").unwrap();
    assert_eq!(clip.codec, "h264");
    assert_eq!(clip.audio_track_names.len(), 1);
    assert!(clip.fps < 61.0, "{} fps", clip.fps);
    assert!(clip.size_bytes < 3 * 1_600_000, "{}", clip.size_bytes);

    // A file that plays everywhere is uploaded as it is.
    let again = request(&clip, 80)
        .prepare(&dir.path().join("none"), &TrimProgress::default())
        .unwrap();
    assert_eq!(again, clip.file_path);
    assert!(!dir.path().join("none").exists());
    let again = request(&clip, 0)
        .prepare(&dir.path().join("none"), &TrimProgress::default())
        .unwrap();
    assert_eq!(again, clip.file_path);
}
