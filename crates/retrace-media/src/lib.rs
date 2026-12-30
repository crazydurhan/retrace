//! Multi-track fMP4/MKV muxer, hardware-accelerated clip decoder, lossless GOP trimmer,
//! stereo AAC downmixer, and JPEG thumbnailer built on LGPL FFmpeg (`libavformat`,
//! `libavcodec`, `libavutil`, `libswresample`, `libswscale`).
//!
//! All production paths are strictly LGPL-2.1+ compliant and never invoke GPL-only software
//! video encoders. Audio downmix encoding exclusively uses FFmpeg's built-in native LGPL
//! `aac` encoder.

#[cfg(any(feature = "ffmpeg", test))]
use std::ffi::OsString;
use std::path::Path;
#[cfg(any(feature = "ffmpeg", test))]
use std::path::PathBuf;
use std::time::Duration;

use retrace_core::RetraceError;

pub mod audio_downmix;
pub mod decoder;
#[cfg(feature = "ffmpeg")]
mod ff;
#[cfg_attr(not(feature = "ffmpeg"), allow(dead_code))]
mod fit;
#[cfg(feature = "ffmpeg")]
mod join;
pub mod muxer;
pub mod recording;
#[cfg(feature = "ffmpeg")]
mod reencode;
pub mod thumbnail;
pub mod trimmer;

pub use decoder::{ClipDecoder, ClipProbeInfo, DecodedVideoFrame, ProbedAudioTrack};
pub use fit::longest_that_fits_ms;
#[cfg(feature = "ffmpeg")]
pub use join::join_clips;
pub use muxer::{ClipMuxer, SavedClipMeta};
pub use recording::RecordingFile;
pub use thumbnail::Thumbnailer;
pub use trimmer::{AudioExportMode, LosslessTrimmer, TrimProgress, TrimResult, TrimVideo};

/// Temporary filename suffix used during atomic write-then-rename operations.
///
/// Downstream scanners (such as `retrace-gallery`) ignore files ending in this suffix.
pub const TEMP_FILE_SUFFIX: &str = ".retrace.tmp";

/// Builds the atomic temporary staging path `<dest>.retrace.tmp` in the same directory as `dest`.
#[cfg(any(feature = "ffmpeg", test))]
pub(crate) fn temp_path_for(dest: &Path) -> Result<PathBuf, RetraceError> {
    let file_name = dest.file_name().ok_or_else(|| {
        RetraceError::InvalidArgument(format!(
            "destination path has no file name: {}",
            dest.display()
        ))
    })?;
    let mut tmp_name = OsString::from(file_name);
    tmp_name.push(TEMP_FILE_SUFFIX);
    Ok(dest.with_file_name(tmp_name))
}

/// RAII guard for `<dest>.retrace.tmp` that automatically removes the temporary file on drop
/// unless [`TempFileGuard::commit`] succeeds.
#[cfg(any(feature = "ffmpeg", test))]
pub(crate) struct TempFileGuard {
    tmp_path: PathBuf,
    dest_path: PathBuf,
    committed: bool,
}

#[cfg(any(feature = "ffmpeg", test))]
impl TempFileGuard {
    /// Creates a new staging guard for `dest_path`.
    pub(crate) fn new(dest_path: &Path) -> Result<Self, RetraceError> {
        let tmp_path = temp_path_for(dest_path)?;
        Ok(Self {
            tmp_path,
            dest_path: dest_path.to_path_buf(),
            committed: false,
        })
    }

    /// Returns the temporary staging file path (`<dest>.retrace.tmp`).
    pub(crate) fn tmp_path(&self) -> &Path {
        &self.tmp_path
    }

    /// Makes sure that the content is on the disk, so that a power cut right after
    /// [`Self::commit`] cannot leave an empty or damaged file under the final name.
    #[cfg(feature = "ffmpeg")]
    pub(crate) fn flush_to_disk(&self) {
        flush_to_disk(&self.tmp_path);
    }

    /// Gives the staged temporary file its final name.
    ///
    /// Callers must ensure all open file handles / FFmpeg output contexts referencing
    /// [`Self::tmp_path`] have been flushed and dropped before invoking this method.
    pub(crate) fn commit(mut self) -> Result<(), RetraceError> {
        move_finished_file(
            &self.tmp_path,
            &self.dest_path,
            |from, to| std::fs::rename(from, to),
            std::thread::sleep,
        )?;
        // After a copy the temporary file is still there.
        self.committed = !self.tmp_path.exists();
        Ok(())
    }
}

/// Makes sure that the content of a file is on the disk and not only on its way there.
pub(crate) fn flush_to_disk(path: &Path) {
    let file = std::fs::OpenOptions::new().write(true).open(path);
    if let Err(err) = file.and_then(|file| file.sync_all()) {
        tracing::warn!(path = %path.display(), error = %err, "file not flushed");
    }
}

/// Pauses between attempts to rename a finished file, about three seconds in all.
#[cfg(any(feature = "ffmpeg", test))]
const RENAME_PAUSES_MS: [u64; 7] = [20, 50, 100, 200, 400, 800, 1_500];

/// Renames a finished file. A virus scanner may hold a new file for a moment, which makes Windows
/// refuse that, so it tries again and finally makes a copy.
#[cfg(any(feature = "ffmpeg", test))]
fn move_finished_file(
    tmp: &Path,
    dest: &Path,
    mut rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    mut pause: impl FnMut(Duration),
) -> Result<(), RetraceError> {
    let mut pauses = RENAME_PAUSES_MS.into_iter();
    loop {
        let Err(err) = rename(tmp, dest).map_err(RetraceError::Io) else {
            return Ok(());
        };
        if !matches!(err.code(), "FILE_IN_USE" | "NO_ACCESS") {
            return Err(err);
        }
        if let Some(ms) = pauses.next() {
            pause(Duration::from_millis(ms));
            continue;
        }
        tracing::warn!(path = %tmp.display(), error = %err, "finished file is held; copying it");
        // Never writes over anything, so whatever is there after a failure is only a part.
        let copied = std::fs::File::create_new(dest).and_then(|mut to| {
            let copied = std::fs::File::open(tmp)
                .and_then(|mut from| std::io::copy(&mut from, &mut to))
                .and_then(|_| to.sync_all());
            drop(to);
            copied.inspect_err(|_| {
                let _ = std::fs::remove_file(dest);
            })
        });
        return copied.map_err(|copy_err| {
            tracing::warn!(path = %dest.display(), error = %copy_err, "copy failed too");
            err
        });
    }
}

#[cfg(any(feature = "ffmpeg", test))]
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if !self.committed
            && let Err(err) = std::fs::remove_file(&self.tmp_path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(
                path = %self.tmp_path.display(),
                error = %err,
                "failed to remove temporary staging file"
            );
        }
    }
}

/// Removes unfinished files that a crash or a power cut left in `dir`, and returns how many.
///
/// Files younger than `min_age` stay, because another process may still be writing them.
pub fn remove_leftovers(dir: &Path, min_age: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let is_leftover = |entry: &std::fs::DirEntry| {
        let name = entry.file_name();
        name.to_string_lossy().ends_with(TEMP_FILE_SUFFIX)
            && entry.metadata().is_ok_and(|meta| {
                let age = meta.modified().ok().and_then(|time| time.elapsed().ok());
                meta.is_file() && age.is_some_and(|age| age >= min_age)
            })
    };
    let mut removed = 0;
    for entry in entries.flatten().filter(is_leftover) {
        match std::fs::remove_file(entry.path()) {
            Ok(()) => removed += 1,
            Err(err) => {
                tracing::debug!(path = %entry.path().display(), error = %err, "leftover file stays");
            }
        }
    }
    removed
}

/// Checks whether `src` and `dest` resolve to the same canonical filesystem path so callers
/// never overwrite a source clip in place (including relative aliases and symlinked parents).
pub(crate) fn paths_refer_to_same_file(src: &Path, dest: &Path) -> Result<bool, RetraceError> {
    let canon_src = std::fs::canonicalize(src).map_err(|err| {
        RetraceError::InvalidArgument(format!(
            "source clip path '{}' is not accessible: {err}",
            src.display()
        ))
    })?;

    if dest.exists() {
        let canon_dest = std::fs::canonicalize(dest)?;
        return Ok(canon_src == canon_dest);
    }

    let Some(file_name) = dest.file_name() else {
        return Err(RetraceError::InvalidArgument(format!(
            "destination path has no file name: {}",
            dest.display()
        )));
    };

    let parent = match dest.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };

    if parent.exists() {
        let canon_parent = std::fs::canonicalize(parent)?;
        return Ok(canon_src == canon_parent.join(file_name));
    }

    Ok(false)
}

/// Joins nothing, because this build has no FFmpeg.
#[cfg(not(feature = "ffmpeg"))]
pub fn join_clips(
    _clips: &[std::path::PathBuf],
    _dest: &Path,
    _progress: &TrimProgress,
) -> Result<(), RetraceError> {
    Err(ffmpeg_disabled_error("join_clips"))
}

/// Enforces strictly monotonic per-stream DTS values and preserves `pts >= dts` after
/// timestamp rebasing and timebase quantization.
#[cfg(any(feature = "ffmpeg", test))]
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct MonotonicDtsTracker {
    last_dts: Option<i64>,
}

#[cfg(any(feature = "ffmpeg", test))]
impl MonotonicDtsTracker {
    /// Adjusts a `(pts, dts)` pair (in output stream timebase units) so `dts` is strictly
    /// greater than any previous packet's `dts` on this stream and `pts >= dts`.
    pub(crate) fn normalize(&mut self, pts: i64, dts: i64) -> (i64, i64) {
        let mut adjusted_dts = dts;
        if let Some(prev) = self.last_dts
            && adjusted_dts <= prev
        {
            adjusted_dts = prev.saturating_add(1);
        }
        let adjusted_pts = pts.max(adjusted_dts);
        self.last_dts = Some(adjusted_dts);
        (adjusted_pts, adjusted_dts)
    }
}

/// Shared error helper returned when `retrace-media` is built with `--no-default-features`.
#[cfg(not(feature = "ffmpeg"))]
pub(crate) fn ffmpeg_disabled_error(operation: &str) -> RetraceError {
    tracing::warn!(operation, "ffmpeg feature is disabled");
    RetraceError::Media("ffmpeg feature disabled".to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        MonotonicDtsTracker, TempFileGuard, move_finished_file, paths_refer_to_same_file,
        remove_leftovers, temp_path_for,
    };

    /// A finished file and a rename that Windows refuses `refusals` times.
    fn move_with_refusals(refusals: usize, dest_exists_as_folder: bool) -> (bool, usize, String) {
        let dir = tempfile::tempdir().unwrap();
        let (tmp, dest) = (dir.path().join("a.retrace.tmp"), dir.path().join("a.mp4"));
        std::fs::write(&tmp, b"complete").unwrap();
        if dest_exists_as_folder {
            std::fs::create_dir(&dest).unwrap();
        }
        let (mut calls, mut pauses) = (0, 0);
        let moved = move_finished_file(
            &tmp,
            &dest,
            |from, to| {
                calls += 1;
                if calls <= refusals {
                    return Err(std::io::ErrorKind::PermissionDenied.into());
                }
                std::fs::rename(from, to)
            },
            |_| pauses += 1,
        );
        let content = std::fs::read_to_string(&dest).unwrap_or_default();
        (moved.is_ok(), pauses, content)
    }

    #[test]
    fn a_finished_file_waits_for_a_program_that_holds_it() {
        assert_eq!(move_with_refusals(0, false), (true, 0, "complete".into()));
        assert_eq!(move_with_refusals(3, false), (true, 3, "complete".into()));
    }

    #[test]
    fn a_finished_file_that_stays_held_is_copied() {
        let (moved, _, content) = move_with_refusals(usize::MAX, false);
        assert!(moved);
        assert_eq!(content, "complete");
        assert!(!move_with_refusals(usize::MAX, true).0);
    }

    #[test]
    fn a_rename_that_cannot_work_is_not_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut pauses = 0;
        let moved = move_finished_file(
            &dir.path().join("none"),
            &dir.path().join("a.mp4"),
            |from, to| std::fs::rename(from, to),
            |_| pauses += 1,
        );
        assert!(moved.is_err());
        assert_eq!(pauses, 0);
    }

    #[test]
    fn only_old_unfinished_files_are_removed() {
        use std::time::{Duration, SystemTime};
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, age_secs: u64| {
            let path = dir.path().join(name);
            let file = std::fs::File::create(&path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(age_secs))
                .unwrap();
            path
        };
        let leftover = file("a.mp4.retrace.tmp", 7_200);
        let in_use = file("b.mp4.retrace.tmp", 60);
        let clip = file("c.mp4", 7_200);
        let foreign = file("d.tmp", 7_200);
        let folder = dir.path().join("e.retrace.tmp");
        std::fs::create_dir(&folder).unwrap();

        assert_eq!(remove_leftovers(dir.path(), Duration::from_secs(3_600)), 1);
        assert!(!leftover.exists());
        assert!(in_use.exists() && clip.exists() && foreign.exists() && folder.exists());
        assert_eq!(
            remove_leftovers(&dir.path().join("none"), Duration::ZERO),
            0
        );
    }

    #[test]
    fn monotonic_dts_tracker_enforces_strict_order_and_pts_ge_dts() {
        let mut tracker = MonotonicDtsTracker::default();
        assert_eq!(tracker.normalize(100, 50), (100, 50));
        assert_eq!(tracker.normalize(50, 50), (51, 51));
        assert_eq!(tracker.normalize(40, 10), (52, 52));
        assert_eq!(tracker.normalize(80, 60), (80, 60));
    }

    #[test]
    fn temp_file_guard_cleans_up_on_drop_and_commits_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("clip.mp4");
        let tmp = temp_path_for(&dest).unwrap();
        assert_eq!(tmp, dir.path().join("clip.mp4.retrace.tmp"));

        {
            let guard = TempFileGuard::new(&dest).unwrap();
            std::fs::write(guard.tmp_path(), b"partial").unwrap();
            assert!(tmp.exists());
        }
        assert!(!tmp.exists());
        assert!(!dest.exists());

        let guard = TempFileGuard::new(&dest).unwrap();
        std::fs::write(guard.tmp_path(), b"complete").unwrap();
        guard.commit().unwrap();
        assert!(!tmp.exists());
        assert_eq!(std::fs::read(&dest).unwrap(), b"complete");
    }

    #[test]
    fn paths_refer_to_same_file_detects_canonical_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("source.mp4");
        std::fs::write(&src, b"data").unwrap();
        let alias = dir.path().join(".").join("source.mp4");
        let other = dir.path().join("other.mp4");

        assert!(paths_refer_to_same_file(&src, &src).unwrap());
        assert!(paths_refer_to_same_file(&src, &alias).unwrap());
        assert!(!paths_refer_to_same_file(&src, &other).unwrap());
    }
}
