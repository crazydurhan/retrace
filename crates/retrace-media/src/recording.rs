//! Writes a recording of any length straight to its file.

use std::path::{Path, PathBuf};

use retrace_core::{
    AudioTrackMetadata, ClockUs, CodecExtradata, EncodedAudioPacket, EncodedVideoPacket,
    RetraceError,
};

/// An MP4 file that grows while a game is recorded.
///
/// It plays even if nothing calls [`Self::finish`], because Retrace crashed or the power went out.
/// Finishing it makes it an ordinary MP4 with one index, which opens and seeks faster.
pub struct RecordingFile {
    path: PathBuf,
    #[cfg(feature = "ffmpeg")]
    writer: crate::muxer::PacketWriter,
}

#[cfg(feature = "ffmpeg")]
impl RecordingFile {
    /// Creates the file. `start` becomes its beginning, and `tracks` should all have sound.
    pub fn create(
        path: &Path,
        video: &CodecExtradata,
        tracks: &[&AudioTrackMetadata],
        start: ClockUs,
    ) -> Result<Self, RetraceError> {
        let format = crate::muxer::FileFormat::Recording;
        let writer = crate::muxer::PacketWriter::create(path, format, video, tracks, start.0)?;
        Ok(Self {
            path: path.to_path_buf(),
            writer,
        })
    }

    /// Whether the file has a stream for this audio track.
    pub fn has_track(&self, track_index: u8) -> bool {
        self.writer.has_track(track_index)
    }

    /// Adds packets, each kind in the order in which it was encoded. The first video packet of
    /// the file has to be a keyframe.
    pub fn write(
        &mut self,
        video: &[EncodedVideoPacket],
        audio: &[EncodedAudioPacket],
    ) -> Result<(), RetraceError> {
        self.writer.write_interleaved(video, audio)
    }

    /// Completes the file and closes it.
    pub fn finish(self) -> Result<(), RetraceError> {
        self.writer.finish()?;
        crate::flush_to_disk(&self.path);
        Ok(())
    }
}

#[cfg(not(feature = "ffmpeg"))]
impl RecordingFile {
    /// Needs FFmpeg.
    pub fn create(
        _: &Path,
        _: &CodecExtradata,
        _: &[&AudioTrackMetadata],
        _: ClockUs,
    ) -> Result<Self, RetraceError> {
        Err(crate::ffmpeg_disabled_error("RecordingFile::create"))
    }

    /// Needs FFmpeg.
    pub fn has_track(&self, _: u8) -> bool {
        false
    }

    /// Needs FFmpeg.
    pub fn write(
        &mut self,
        _: &[EncodedVideoPacket],
        _: &[EncodedAudioPacket],
    ) -> Result<(), RetraceError> {
        Err(crate::ffmpeg_disabled_error("RecordingFile::write"))
    }

    /// Needs FFmpeg.
    pub fn finish(self) -> Result<(), RetraceError> {
        Err(crate::ffmpeg_disabled_error("RecordingFile::finish"))
    }
}

impl RecordingFile {
    /// Where the file is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Size of the file so far.
    pub fn size_bytes(&self) -> u64 {
        std::fs::metadata(&self.path).map_or(0, |meta| meta.len())
    }

    /// Makes sure that what was written so far survives a power cut.
    pub fn flush_to_disk(&self) {
        crate::flush_to_disk(&self.path);
    }
}
