//! The copy of a clip that is uploaded. It has to play in browsers and inside Discord.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use retrace_core::{ClockUs, RetraceError};
use retrace_gallery::ClipRecord;
use retrace_media::{
    AudioExportMode, LosslessTrimmer, TrimProgress, TrimVideo, longest_that_fits_ms,
};

use crate::player::TrimRangeState;

/// Enough for 1080p at 60 frames per second. More only takes longer to load, so a short clip stays
/// far below the limit.
const GOOD_BYTES_PER_SEC: u64 = 1_600_000;
/// A limit above 80 MB is a wish for more than that.
const BYTES_PER_SEC_AND_MB: u64 = 20_000;
/// H.264 needs at least this much for a picture.
const MIN_BYTES_PER_SEC: u64 = 60_000;

/// The marked part of a clip, to be shared.
#[derive(Debug, Clone)]
pub struct ShareRequest {
    pub clip: ClipRecord,
    start_us: ClockUs,
    end_us: ClockUs,
    audio_mode: AudioExportMode,
    /// Whether nothing of the clip is left out.
    whole: bool,
    /// Size limit of the copy. Without one, the video stays as it was recorded.
    limit: Option<u64>,
}

fn limit(max_mb: u32) -> Option<u64> {
    (max_mb > 0).then(|| u64::from(max_mb) * 1_000_000)
}

/// The longest part that fits in `max_mb`, in milliseconds. `0` is no limit.
pub fn longest_ms(max_mb: u32) -> u64 {
    limit(max_mb).map_or(u64::MAX, longest_that_fits_ms)
}

impl ShareRequest {
    /// `max_mb` is the setting `sharing.max_mb`.
    pub fn new(clip: ClipRecord, trim: &TrimRangeState, max_mb: u32) -> Self {
        let all_tracks = trim.enabled_track_indices().len() == trim.track_names.len();
        Self {
            clip,
            start_us: trim.start_us(),
            end_us: trim.end_us(),
            audio_mode: trim.export_audio_mode(),
            whole: trim.start_ms == 0 && trim.end_ms >= trim.duration_ms && all_tracks,
            limit: limit(max_mb),
        }
    }

    /// A picture of the clip, if it shows what is shared.
    pub fn picture(&self) -> Option<&Path> {
        self.clip.thumbnail_path.as_deref().filter(|_| self.whole)
    }

    fn max_bytes(&self, limit: u64) -> u64 {
        let ms = u64::try_from((self.end_us.0 - self.start_us.0) / 1_000).unwrap_or(0);
        let recorded = self.clip.size_bytes * 1_000 / self.clip.duration_ms.max(1);
        let good = GOOD_BYTES_PER_SEC.max(limit / 1_000_000 * BYTES_PER_SEC_AND_MB);
        // H.264 needs up to twice as much as newer codecs for the same picture.
        let per_sec = good.min(recorded * 2).max(MIN_BYTES_PER_SEC);
        // Less than a second still needs room for the file itself.
        (ms.max(1_000) * per_sec / 1_000).min(limit)
    }

    /// Whether the file can be uploaded as it is.
    fn is_ready(&self) -> bool {
        let clip = &self.clip;
        let plays = self.limit.is_none_or(|limit| {
            clip.codec == "h264" && clip.size_bytes <= limit && clip.fps < 61.0
        });
        plays
            && self.whole
            && clip.audio_track_names.len() <= 1
            && starts_with_index(&clip.file_path).unwrap_or(false)
    }

    /// Returns the file to upload. A copy goes into `dir`, which the caller deletes afterwards.
    pub fn prepare(&self, dir: &Path, progress: &TrimProgress) -> Result<PathBuf, RetraceError> {
        if self.is_ready() {
            return Ok(self.clip.file_path.clone());
        }
        fs::create_dir_all(dir)?;
        let name = self.clip.file_path.file_stem().unwrap_or_default();
        let mut name = name.to_os_string();
        name.push(".mp4");
        let copy = dir.join(name);
        LosslessTrimmer::trim(
            &self.clip.file_path,
            &copy,
            self.start_us,
            self.end_us,
            self.audio_mode.clone(),
            match self.limit {
                Some(limit) => TrimVideo::Fit {
                    max_bytes: self.max_bytes(limit),
                },
                None => TrimVideo::CopyForWeb,
            },
            progress,
        )?;
        Ok(copy)
    }
}

/// Whether an MP4 begins with its index, so that it plays before all of it is loaded.
fn starts_with_index(path: &Path) -> io::Result<bool> {
    let mut file = File::open(path)?;
    let mut has_index = false;
    loop {
        let mut head = [0; 8];
        file.read_exact(&mut head)?;
        let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
        match &head[4..] {
            b"moov" => has_index = true,
            b"moof" => return Ok(false),
            b"mdat" => return Ok(has_index),
            _ => {}
        }
        // Only the video itself can be so large that its size is written in another way.
        if size < 8 {
            return Ok(false);
        }
        file.seek(SeekFrom::Current(i64::from(size) - 8))?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_with_its_index_first_is_told_from_others() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        let ordered = |kinds: &[&[u8; 4]]| {
            let mut file = Vec::new();
            for kind in kinds {
                file.extend_from_slice(&12u32.to_be_bytes());
                file.extend_from_slice(*kind);
                file.extend_from_slice(b"data");
            }
            fs::write(&path, file).unwrap();
            starts_with_index(&path).unwrap_or(false)
        };
        assert!(ordered(&[b"ftyp", b"moov", b"free", b"mdat"]));
        assert!(!ordered(&[b"ftyp", b"mdat", b"moov"]));
        assert!(!ordered(&[b"ftyp", b"moov", b"moof", b"mdat"]));
        assert!(!ordered(&[b"ftyp"]));
    }
}
