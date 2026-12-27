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
#[cfg_attr(not(feature = "ffmpeg"), allow(dead_code))]
mod fit;
pub mod muxer;
#[cfg(feature = "ffmpeg")]
mod reencode;
pub mod thumbnail;
pub mod trimmer;

pub use decoder::{ClipDecoder, ClipProbeInfo, DecodedVideoFrame, ProbedAudioTrack};
pub use fit::longest_that_fits_ms;
pub use muxer::{ClipMuxer, SavedClipMeta};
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
        let file = std::fs::OpenOptions::new().write(true).open(&self.tmp_path);
        if let Err(err) = file.and_then(|file| file.sync_all()) {
            tracing::warn!(path = %self.tmp_path.display(), error = %err, "file not flushed");
        }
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

#[cfg(feature = "ffmpeg")]
pub(crate) mod ff {
    use std::ffi::{CStr, CString};
    use std::io::{self, ErrorKind};
    use std::path::Path;
    use std::ptr;
    use std::sync::OnceLock;

    use ffmpeg_next::ffi;
    use retrace_core::{AudioCodec, ContainerFormat, RetraceError, VideoCodec};

    use crate::audio_downmix::{DOWNMIX_CHANNELS, DOWNMIX_SAMPLE_RATE};

    /// Canonical microsecond time base (`1 / 1_000_000`).
    pub(crate) const US_TIME_BASE: ffi::AVRational = ffi::AVRational {
        num: 1,
        den: 1_000_000,
    };

    /// Crash-safe fragmented MP4 `movflags` option string.
    pub(crate) const FMP4_MOVFLAGS: &CStr = c"frag_keyframe+empty_moov+default_base_moof";

    /// Ensures FFmpeg global initialization has completed exactly once per process.
    pub(crate) fn init_ffmpeg() -> Result<(), RetraceError> {
        static INIT: OnceLock<Result<(), String>> = OnceLock::new();
        let res = INIT.get_or_init(|| {
            ffmpeg_next::init().map_err(|e| e.to_string())?;
            unsafe {
                ffi::av_log_set_level(ffi::AV_LOG_ERROR);
            }
            Ok(())
        });
        match res {
            Ok(()) => Ok(()),
            Err(msg) => Err(RetraceError::Media(format!(
                "failed to initialize FFmpeg: {msg}"
            ))),
        }
    }

    /// Turns a negative FFmpeg `AVERROR` status code into an error. A full disk, a missing file,
    /// and a denied access keep their kind, because people can do something about them.
    pub(crate) fn av_err(code: i32, context: &str) -> RetraceError {
        let mut buf = [0u8; 256];
        let msg = unsafe {
            ffi::av_strerror(code, buf.as_mut_ptr().cast(), buf.len());
            CStr::from_ptr(buf.as_ptr().cast())
                .to_string_lossy()
                .into_owned()
        };
        let text = format!("{context}: {msg} (AVERROR={code})");
        // FFmpeg passes on the numbers of the C library, which are the same on every system.
        let kind = match -code {
            2 => ErrorKind::NotFound,
            13 => ErrorKind::PermissionDenied,
            28 => ErrorKind::StorageFull,
            _ => return RetraceError::Media(text),
        };
        RetraceError::Io(io::Error::new(kind, text))
    }

    /// Rescales a timestamp from `tb` into microseconds.
    #[inline]
    pub(crate) fn rescale_to_us(ts: i64, tb: ffi::AVRational) -> i64 {
        unsafe { ffi::av_rescale_q(ts, tb, US_TIME_BASE) }
    }

    /// Rescales a microsecond timestamp into `tb`.
    #[inline]
    pub(crate) fn rescale_from_us(ts_us: i64, tb: ffi::AVRational) -> i64 {
        unsafe { ffi::av_rescale_q(ts_us, US_TIME_BASE, tb) }
    }

    /// Maps [`VideoCodec`] to FFmpeg's [`ffi::AVCodecID`].
    #[inline]
    pub(crate) fn video_codec_id(codec: VideoCodec) -> ffi::AVCodecID {
        match codec {
            VideoCodec::H264 => ffi::AVCodecID::AV_CODEC_ID_H264,
            VideoCodec::Hevc => ffi::AVCodecID::AV_CODEC_ID_HEVC,
            VideoCodec::Av1 => ffi::AVCodecID::AV_CODEC_ID_AV1,
        }
    }

    /// Maps [`AudioCodec`] to FFmpeg's [`ffi::AVCodecID`].
    #[inline]
    pub(crate) fn audio_codec_id(codec: AudioCodec) -> ffi::AVCodecID {
        match codec {
            AudioCodec::Aac => ffi::AVCodecID::AV_CODEC_ID_AAC,
            AudioCodec::Opus => ffi::AVCodecID::AV_CODEC_ID_OPUS,
        }
    }

    /// Returns the FFmpeg muxer short name for `container`.
    #[inline]
    pub(crate) fn container_format_name(container: ContainerFormat) -> &'static str {
        match container {
            ContainerFormat::Fmp4 => "mp4",
            ContainerFormat::Mkv => "matroska",
        }
    }

    /// Infers an output [`ContainerFormat`] from a destination file extension.
    pub(crate) fn infer_container_from_path(dest: &Path) -> ContainerFormat {
        let ext = dest
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        match ext.as_deref() {
            Some("mkv") => ContainerFormat::Mkv,
            _ => ContainerFormat::Fmp4,
        }
    }

    /// Copies `extradata` bytes into `(*par).extradata` with mandatory
    /// `AV_INPUT_BUFFER_PADDING_SIZE` zero-padded tail allocated via `av_mallocz`.
    ///
    /// # Safety
    /// `par` must be a valid, non-null `AVCodecParameters` pointer.
    pub(crate) unsafe fn copy_extradata_to_codecpar(
        par: *mut ffi::AVCodecParameters,
        extradata: &[u8],
    ) -> Result<(), RetraceError> {
        unsafe {
            if !(*par).extradata.is_null() {
                ffi::av_freep((&raw mut (*par).extradata).cast());
                (*par).extradata_size = 0;
            }
            if extradata.is_empty() {
                return Ok(());
            }
            let alloc_len = extradata
                .len()
                .checked_add(ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize)
                .ok_or_else(|| RetraceError::Media("extradata length overflow".into()))?;
            let buf = ffi::av_mallocz(alloc_len).cast::<u8>();
            if buf.is_null() {
                return Err(RetraceError::Media(
                    "av_mallocz failed allocating codec extradata".into(),
                ));
            }
            ptr::copy_nonoverlapping(extradata.as_ptr(), buf, extradata.len());
            (*par).extradata = buf;
            (*par).extradata_size = i32::try_from(extradata.len())
                .map_err(|_| RetraceError::Media("extradata exceeds i32::MAX".into()))?;
            Ok(())
        }
    }

    /// Synthesizes a minimal 2-byte ISO 14496-3 AAC-LC `AudioSpecificConfig` header when a
    /// caller provides empty extradata for an AAC track.
    pub(crate) fn synthesize_aac_lc_extradata(sample_rate: u32, channels: u16) -> [u8; 2] {
        const FREQ_TABLE: [u32; 13] = [
            96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
            8_000, 7_350,
        ];
        let freq_idx = FREQ_TABLE
            .iter()
            .position(|&f| f == sample_rate)
            .unwrap_or(3) as u16; // default 48 kHz
        let ch_cfg = channels.clamp(1, 7);
        let audio_object_type: u16 = 2; // AAC-LC
        let asc: u16 = (audio_object_type << 11) | (freq_idx << 7) | (ch_cfg << 3);
        asc.to_be_bytes()
    }

    /// Attaches a human-readable track title to a container stream (both `title` for MKV/MP4
    /// and `handler_name` for MP4 track headers).
    ///
    /// # Safety
    /// `stream` must be a valid, non-null `AVStream` pointer.
    pub(crate) unsafe fn set_stream_title(stream: *mut ffi::AVStream, name: &str) {
        if name.is_empty() {
            return;
        }
        let Ok(c_val) = CString::new(name) else {
            return;
        };
        unsafe {
            ffi::av_dict_set(
                &raw mut (*stream).metadata,
                c"title".as_ptr(),
                c_val.as_ptr(),
                0,
            );
            ffi::av_dict_set(
                &raw mut (*stream).metadata,
                c"handler_name".as_ptr(),
                c_val.as_ptr(),
                0,
            );
        }
    }

    /// Reads a human-readable track title from an `AVStream`'s metadata dictionary.
    ///
    /// # Safety
    /// `stream` must be a valid, non-null `AVStream` pointer.
    pub(crate) unsafe fn read_stream_title(
        stream: *const ffi::AVStream,
        track_index: u8,
    ) -> String {
        unsafe {
            let meta = (*stream).metadata;
            if !meta.is_null() {
                for key in [c"title", c"handler_name"] {
                    let entry = ffi::av_dict_get(meta, key.as_ptr(), ptr::null(), 0);
                    if !entry.is_null() && !(*entry).value.is_null() {
                        let value = CStr::from_ptr((*entry).value)
                            .to_string_lossy()
                            .trim()
                            .to_string();
                        let is_generic_mp4_handler = key == c"handler_name"
                            && matches!(
                                value.as_str(),
                                "SoundHandler" | "AudioHandler" | "Core Media Audio"
                            );
                        if !value.is_empty() && !is_generic_mp4_handler {
                            return value;
                        }
                    }
                }
            }
        }
        format!("Track {}", usize::from(track_index) + 1)
    }

    /// Writes the header of an MP4 for a chat: its index is at the start and in one piece, which
    /// players there need to show the length and to begin before the file is complete.
    pub(crate) fn write_shareable_mp4_header(
        octx: &mut ffmpeg_next::format::context::Output,
    ) -> Result<(), RetraceError> {
        write_header(octx, Some(c"+faststart"))
    }

    /// Writes the container header to `octx`, applying crash-safe fMP4 `movflags` when
    /// `container == ContainerFormat::Fmp4`. Ensures the `AVDictionary` is always freed.
    pub(crate) fn write_header_for_container(
        octx: &mut ffmpeg_next::format::context::Output,
        container: ContainerFormat,
    ) -> Result<(), RetraceError> {
        write_header(
            octx,
            (container == ContainerFormat::Fmp4).then_some(FMP4_MOVFLAGS),
        )
    }

    fn write_header(
        octx: &mut ffmpeg_next::format::context::Output,
        movflags: Option<&CStr>,
    ) -> Result<(), RetraceError> {
        let mut dict: *mut ffi::AVDictionary = ptr::null_mut();
        if let Some(flags) = movflags {
            let rc =
                unsafe { ffi::av_dict_set(&raw mut dict, c"movflags".as_ptr(), flags.as_ptr(), 0) };
            if rc < 0 {
                unsafe { ffi::av_dict_free(&raw mut dict) };
                return Err(av_err(rc, "av_dict_set(movflags)"));
            }
        }

        let rc = unsafe { ffi::avformat_write_header(octx.as_mut_ptr(), &raw mut dict) };
        unsafe { ffi::av_dict_free(&raw mut dict) };
        if rc < 0 {
            return Err(av_err(rc, "avformat_write_header"));
        }
        Ok(())
    }

    /// RAII wrapper around `*mut ffi::AVCodecContext` (always freed via `avcodec_free_context`).
    pub(crate) struct CodecCtxGuard {
        ptr: *mut ffi::AVCodecContext,
    }

    impl CodecCtxGuard {
        /// Allocates a new `AVCodecContext` for `codec`.
        ///
        /// # Safety
        /// `codec` must be a valid non-null `AVCodec` pointer (or null).
        pub(crate) unsafe fn alloc(codec: *const ffi::AVCodec) -> Result<Self, RetraceError> {
            let ptr = unsafe { ffi::avcodec_alloc_context3(codec) };
            if ptr.is_null() {
                return Err(RetraceError::Media(
                    "avcodec_alloc_context3 returned null".into(),
                ));
            }
            Ok(Self { ptr })
        }

        #[inline]
        pub(crate) fn as_ptr(&self) -> *const ffi::AVCodecContext {
            self.ptr
        }

        #[inline]
        pub(crate) fn as_mut_ptr(&mut self) -> *mut ffi::AVCodecContext {
            self.ptr
        }
    }

    impl Drop for CodecCtxGuard {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                unsafe {
                    ffi::avcodec_free_context(&raw mut self.ptr);
                }
            }
        }
    }

    /// RAII wrapper around `*mut ffi::AVFrame` (always freed via `av_frame_free`).
    pub(crate) struct AvFrameGuard {
        ptr: *mut ffi::AVFrame,
    }

    impl AvFrameGuard {
        pub(crate) fn alloc() -> Result<Self, RetraceError> {
            let ptr = unsafe { ffi::av_frame_alloc() };
            if ptr.is_null() {
                return Err(RetraceError::Media("av_frame_alloc returned null".into()));
            }
            Ok(Self { ptr })
        }

        #[inline]
        pub(crate) fn as_ptr(&self) -> *const ffi::AVFrame {
            self.ptr
        }

        #[inline]
        pub(crate) fn as_mut_ptr(&mut self) -> *mut ffi::AVFrame {
            self.ptr
        }

        #[inline]
        pub(crate) fn unref(&mut self) {
            unsafe {
                ffi::av_frame_unref(self.ptr);
            }
        }
    }

    impl Drop for AvFrameGuard {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                unsafe {
                    ffi::av_frame_free(&raw mut self.ptr);
                }
            }
        }
    }

    /// RAII wrapper around `*mut ffi::AVPacket` (always freed via `av_packet_free`).
    pub(crate) struct AvPacketGuard {
        ptr: *mut ffi::AVPacket,
    }

    impl AvPacketGuard {
        pub(crate) fn alloc() -> Result<Self, RetraceError> {
            let ptr = unsafe { ffi::av_packet_alloc() };
            if ptr.is_null() {
                return Err(RetraceError::Media("av_packet_alloc returned null".into()));
            }
            Ok(Self { ptr })
        }

        #[inline]
        pub(crate) fn as_mut_ptr(&mut self) -> *mut ffi::AVPacket {
            self.ptr
        }

        #[inline]
        pub(crate) fn unref(&mut self) {
            unsafe {
                ffi::av_packet_unref(self.ptr);
            }
        }
    }

    impl Drop for AvPacketGuard {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                unsafe {
                    ffi::av_packet_free(&raw mut self.ptr);
                }
            }
        }
    }

    /// RAII wrapper around `*mut ffi::SwrContext` that resamples arbitrary decoded audio
    /// frames into 48 kHz stereo interleaved `f32` (`AV_SAMPLE_FMT_FLT`).
    pub(crate) struct StereoF32Resampler {
        swr: *mut ffi::SwrContext,
        in_sample_rate: i32,
        in_sample_fmt: ffi::AVSampleFormat,
        in_channels: i32,
    }

    impl StereoF32Resampler {
        /// Creates a new uninitialized resampler that configures itself lazily on the first
        /// decoded audio frame.
        pub(crate) fn new() -> Self {
            Self {
                swr: ptr::null_mut(),
                in_sample_rate: 0,
                in_sample_fmt: ffi::AVSampleFormat::AV_SAMPLE_FMT_NONE,
                in_channels: 0,
            }
        }

        /// Drops any existing `SwrContext` so buffered resampler state is cleared across seeks.
        pub(crate) fn reset(&mut self) {
            if !self.swr.is_null() {
                unsafe {
                    ffi::swr_free(&raw mut self.swr);
                }
            }
            self.in_sample_rate = 0;
            self.in_sample_fmt = ffi::AVSampleFormat::AV_SAMPLE_FMT_NONE;
            self.in_channels = 0;
        }

        /// Ensures the `SwrContext` matches the format of `frame`.
        ///
        /// # Safety
        /// `frame` must be a valid, non-null `AVFrame` containing decoded audio samples.
        unsafe fn ensure_configured(
            &mut self,
            frame: *const ffi::AVFrame,
        ) -> Result<(), RetraceError> {
            unsafe {
                let sample_rate = (*frame).sample_rate;
                let raw_fmt = (*frame).format;
                if raw_fmt < 0 || raw_fmt >= ffi::AVSampleFormat::AV_SAMPLE_FMT_NB as i32 {
                    return Err(RetraceError::Media(format!(
                        "decoded audio frame has invalid sample format ({raw_fmt})"
                    )));
                }
                let sample_fmt: ffi::AVSampleFormat = std::mem::transmute(raw_fmt);
                let channels = (*frame).ch_layout.nb_channels;

                if sample_rate <= 0 || channels <= 0 {
                    return Err(RetraceError::Media(format!(
                        "decoded audio frame has invalid parameters (rate={sample_rate}, channels={channels})"
                    )));
                }

                if !self.swr.is_null()
                    && self.in_sample_rate == sample_rate
                    && self.in_sample_fmt == sample_fmt
                    && self.in_channels == channels
                {
                    return Ok(());
                }

                self.reset();

                let mut out_layout: ffi::AVChannelLayout = std::mem::zeroed();
                ffi::av_channel_layout_default(&raw mut out_layout, i32::from(DOWNMIX_CHANNELS));

                let mut in_layout: ffi::AVChannelLayout = std::mem::zeroed();
                if (*frame).ch_layout.order == ffi::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC {
                    ffi::av_channel_layout_default(&raw mut in_layout, channels);
                } else {
                    let rc = ffi::av_channel_layout_copy(
                        &raw mut in_layout,
                        &raw const (*frame).ch_layout,
                    );
                    if rc < 0 {
                        ffi::av_channel_layout_uninit(&raw mut out_layout);
                        return Err(av_err(rc, "av_channel_layout_copy"));
                    }
                }

                let mut swr: *mut ffi::SwrContext = ptr::null_mut();
                let rc = ffi::swr_alloc_set_opts2(
                    &raw mut swr,
                    &raw const out_layout,
                    ffi::AVSampleFormat::AV_SAMPLE_FMT_FLT,
                    DOWNMIX_SAMPLE_RATE as i32,
                    &raw const in_layout,
                    sample_fmt,
                    sample_rate,
                    0,
                    ptr::null_mut(),
                );
                ffi::av_channel_layout_uninit(&raw mut out_layout);
                ffi::av_channel_layout_uninit(&raw mut in_layout);

                if rc < 0 || swr.is_null() {
                    if !swr.is_null() {
                        ffi::swr_free(&raw mut swr);
                    }
                    return Err(av_err(rc, "swr_alloc_set_opts2"));
                }

                let init_rc = ffi::swr_init(swr);
                if init_rc < 0 {
                    ffi::swr_free(&raw mut swr);
                    return Err(av_err(init_rc, "swr_init"));
                }

                self.swr = swr;
                self.in_sample_rate = sample_rate;
                self.in_sample_fmt = sample_fmt;
                self.in_channels = channels;
                Ok(())
            }
        }

        /// Converts `frame` into interleaved 48 kHz stereo `f32` samples appended to `out`.
        ///
        /// # Safety
        /// `frame` must be a valid decoded audio `AVFrame`.
        pub(crate) unsafe fn convert_frame(
            &mut self,
            frame: *const ffi::AVFrame,
            out: &mut Vec<f32>,
        ) -> Result<usize, RetraceError> {
            unsafe {
                self.ensure_configured(frame)?;
                let in_samples = (*frame).nb_samples;
                if in_samples <= 0 {
                    return Ok(0);
                }

                let delay = ffi::swr_get_delay(self.swr, i64::from(self.in_sample_rate));
                let max_out_samples = ffi::av_rescale_rnd(
                    delay + i64::from(in_samples),
                    i64::from(DOWNMIX_SAMPLE_RATE),
                    i64::from(self.in_sample_rate),
                    ffi::AVRounding::AV_ROUND_UP,
                )
                .max(1) as usize;

                let start_len = out.len();
                let needed_f32 = max_out_samples * usize::from(DOWNMIX_CHANNELS);
                out.resize(start_len + needed_f32, 0.0);

                let mut out_ptr = out[start_len..].as_mut_ptr().cast::<u8>();
                let converted = ffi::swr_convert(
                    self.swr,
                    &raw mut out_ptr,
                    max_out_samples as i32,
                    (*frame).extended_data.cast::<*const u8>(),
                    in_samples,
                );
                if converted < 0 {
                    out.truncate(start_len);
                    return Err(av_err(converted, "swr_convert"));
                }

                let written_frames = converted as usize;
                out.truncate(start_len + written_frames * usize::from(DOWNMIX_CHANNELS));
                Ok(written_frames)
            }
        }

        /// Drains any buffered delay samples remaining inside the resampler at EOF.
        pub(crate) fn flush(&mut self, out: &mut Vec<f32>) -> Result<usize, RetraceError> {
            if self.swr.is_null() {
                return Ok(0);
            }
            unsafe {
                let pending = ffi::swr_get_out_samples(self.swr, 0);
                if pending <= 0 {
                    return Ok(0);
                }
                let max_out_samples = pending as usize;
                let start_len = out.len();
                out.resize(
                    start_len + max_out_samples * usize::from(DOWNMIX_CHANNELS),
                    0.0,
                );

                let mut out_ptr = out[start_len..].as_mut_ptr().cast::<u8>();
                let converted = ffi::swr_convert(
                    self.swr,
                    &raw mut out_ptr,
                    max_out_samples as i32,
                    ptr::null_mut(),
                    0,
                );
                if converted < 0 {
                    out.truncate(start_len);
                    return Err(av_err(converted, "swr_convert(flush)"));
                }
                let written_frames = converted as usize;
                out.truncate(start_len + written_frames * usize::from(DOWNMIX_CHANNELS));
                Ok(written_frames)
            }
        }
    }

    impl Drop for StereoF32Resampler {
        fn drop(&mut self) {
            self.reset();
        }
    }

    /// RAII wrapper around `*mut ffi::SwsContext` (always freed via `sws_freeContext`).
    pub(crate) struct SwsScaler {
        ctx: *mut ffi::SwsContext,
        src_w: i32,
        src_h: i32,
        src_fmt: ffi::AVPixelFormat,
        dst_w: i32,
        dst_h: i32,
        dst_fmt: ffi::AVPixelFormat,
    }

    impl SwsScaler {
        pub(crate) fn new() -> Self {
            Self {
                ctx: ptr::null_mut(),
                src_w: 0,
                src_h: 0,
                src_fmt: ffi::AVPixelFormat::AV_PIX_FMT_NONE,
                dst_w: 0,
                dst_h: 0,
                dst_fmt: ffi::AVPixelFormat::AV_PIX_FMT_NONE,
            }
        }

        /// Scales a software `AVFrame` into tightly-packed RGBA8 bytes (`dst_w * dst_h * 4`).
        ///
        /// # Safety
        /// `frame` must be a valid CPU-resident decoded video `AVFrame`.
        pub(crate) unsafe fn scale_frame_to_rgba(
            &mut self,
            frame: *const ffi::AVFrame,
            dst_w: i32,
            dst_h: i32,
        ) -> Result<Vec<u8>, RetraceError> {
            unsafe {
                let w = (*frame).width;
                let h = (*frame).height;
                let raw_fmt = (*frame).format;
                if raw_fmt < 0 || raw_fmt >= ffi::AVPixelFormat::AV_PIX_FMT_NB as i32 {
                    return Err(RetraceError::Media(format!(
                        "decoded video frame has invalid pixel format ({raw_fmt})"
                    )));
                }
                let fmt: ffi::AVPixelFormat = std::mem::transmute(raw_fmt);
                if w <= 0 || h <= 0 || dst_w <= 0 || dst_h <= 0 {
                    return Err(RetraceError::Media(format!(
                        "cannot scale a video frame from {w}x{h} to {dst_w}x{dst_h}"
                    )));
                }
                let dst_fmt = ffi::AVPixelFormat::AV_PIX_FMT_RGBA;
                self.ensure_ctx(
                    w,
                    h,
                    fmt,
                    dst_w,
                    dst_h,
                    dst_fmt,
                    ffmpeg_next::software::scaling::Flags::BILINEAR.bits(),
                )?;

                let stride = (dst_w as usize) * 4;
                let mut rgba = vec![0u8; stride * (dst_h as usize)];
                let dst_data = [
                    rgba.as_mut_ptr(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                ];
                let dst_linesize = [stride as i32, 0, 0, 0];

                let scaled_h = ffi::sws_scale(
                    self.ctx,
                    (*frame).data.as_ptr().cast::<*const u8>(),
                    (*frame).linesize.as_ptr(),
                    0,
                    h,
                    dst_data.as_ptr(),
                    dst_linesize.as_ptr(),
                );
                if scaled_h <= 0 {
                    return Err(RetraceError::Media("sws_scale to RGBA failed".into()));
                }
                Ok(rgba)
            }
        }

        /// Converts `src` to the size and pixel format of `dst`.
        ///
        /// # Safety
        /// Both must be valid CPU-resident frames, `dst` with writable buffers.
        pub(crate) unsafe fn convert_frame(
            &mut self,
            src: *const ffi::AVFrame,
            dst: *mut ffi::AVFrame,
        ) -> Result<(), RetraceError> {
            unsafe {
                let known = 0..ffi::AVPixelFormat::AV_PIX_FMT_NB as i32;
                if !known.contains(&(*src).format) || !known.contains(&(*dst).format) {
                    return Err(RetraceError::Media("frame has no pixel format".into()));
                }
                self.ensure_ctx(
                    (*src).width,
                    (*src).height,
                    std::mem::transmute::<i32, ffi::AVPixelFormat>((*src).format),
                    (*dst).width,
                    (*dst).height,
                    std::mem::transmute::<i32, ffi::AVPixelFormat>((*dst).format),
                    ffmpeg_next::software::scaling::Flags::BILINEAR.bits(),
                )?;
                let height = ffi::sws_scale(
                    self.ctx,
                    (*src).data.as_ptr().cast::<*const u8>(),
                    (*src).linesize.as_ptr(),
                    0,
                    (*src).height,
                    (*dst).data.as_ptr(),
                    (*dst).linesize.as_ptr(),
                );
                if height <= 0 {
                    return Err(RetraceError::Media("sws_scale failed".into()));
                }
            }
            Ok(())
        }

        /// Scales tightly-packed RGBA8 pixels into tightly-packed RGB24 pixels of `dst_w x dst_h`.
        pub(crate) fn scale_rgba_to_rgb24(
            &mut self,
            rgba: &[u8],
            src_w: u32,
            src_h: u32,
            dst_w: u32,
            dst_h: u32,
        ) -> Result<Vec<u8>, RetraceError> {
            let expected_len = (src_w as usize)
                .checked_mul(src_h as usize)
                .and_then(|v| v.checked_mul(4))
                .ok_or_else(|| RetraceError::Media("RGBA buffer size overflow".into()))?;
            if rgba.len() != expected_len {
                return Err(RetraceError::Media(format!(
                    "RGBA buffer length mismatch: expected {expected_len}, got {}",
                    rgba.len()
                )));
            }

            self.ensure_ctx(
                src_w as i32,
                src_h as i32,
                ffi::AVPixelFormat::AV_PIX_FMT_RGBA,
                dst_w as i32,
                dst_h as i32,
                ffi::AVPixelFormat::AV_PIX_FMT_RGB24,
                ffmpeg_next::software::scaling::Flags::BICUBIC.bits(),
            )?;

            let dst_stride = (dst_w as usize) * 3;
            let mut rgb = vec![0u8; dst_stride * (dst_h as usize)];
            let src_data = [rgba.as_ptr(), ptr::null(), ptr::null(), ptr::null()];
            let src_linesize = [(src_w as usize * 4) as i32, 0, 0, 0];
            let dst_data = [
                rgb.as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            ];
            let dst_linesize = [dst_stride as i32, 0, 0, 0];

            let scaled_h = unsafe {
                ffi::sws_scale(
                    self.ctx,
                    src_data.as_ptr(),
                    src_linesize.as_ptr(),
                    0,
                    src_h as i32,
                    dst_data.as_ptr(),
                    dst_linesize.as_ptr(),
                )
            };
            if scaled_h <= 0 {
                return Err(RetraceError::Media("sws_scale RGBA -> RGB24 failed".into()));
            }
            Ok(rgb)
        }

        #[allow(clippy::too_many_arguments)]
        fn ensure_ctx(
            &mut self,
            src_w: i32,
            src_h: i32,
            src_fmt: ffi::AVPixelFormat,
            dst_w: i32,
            dst_h: i32,
            dst_fmt: ffi::AVPixelFormat,
            flags: i32,
        ) -> Result<(), RetraceError> {
            if !self.ctx.is_null()
                && self.src_w == src_w
                && self.src_h == src_h
                && self.src_fmt == src_fmt
                && self.dst_w == dst_w
                && self.dst_h == dst_h
                && self.dst_fmt == dst_fmt
            {
                return Ok(());
            }
            if !self.ctx.is_null() {
                unsafe {
                    ffi::sws_freeContext(self.ctx);
                }
                self.ctx = ptr::null_mut();
            }
            let ctx = unsafe {
                ffi::sws_getContext(
                    src_w,
                    src_h,
                    src_fmt,
                    dst_w,
                    dst_h,
                    dst_fmt,
                    flags,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null(),
                )
            };
            if ctx.is_null() {
                return Err(RetraceError::Media(format!(
                    "sws_getContext failed for {src_w}x{src_h} -> {dst_w}x{dst_h}"
                )));
            }
            self.ctx = ctx;
            self.src_w = src_w;
            self.src_h = src_h;
            self.src_fmt = src_fmt;
            self.dst_w = dst_w;
            self.dst_h = dst_h;
            self.dst_fmt = dst_fmt;
            Ok(())
        }
    }

    impl Drop for SwsScaler {
        fn drop(&mut self) {
            if !self.ctx.is_null() {
                unsafe {
                    ffi::sws_freeContext(self.ctx);
                }
            }
        }
    }

    /// Probes clip duration in microseconds, falling back to a lightweight header-only packet
    /// scan if container/stream duration headers are unset (e.g. truncated crash-recovered fMP4).
    pub(crate) fn probe_duration_us(
        ictx: &mut ffmpeg_next::format::context::Input,
        video_stream_index: usize,
    ) -> i64 {
        unsafe {
            let container_dur = (*ictx.as_ptr()).duration;
            if container_dur != ffi::AV_NOPTS_VALUE && container_dur > 0 {
                return container_dur;
            }

            let st = *(*ictx.as_ptr()).streams.add(video_stream_index);
            if (*st).duration != ffi::AV_NOPTS_VALUE && (*st).duration > 0 {
                return rescale_to_us((*st).duration, (*st).time_base);
            }

            let nb_streams = (*ictx.as_ptr()).nb_streams as usize;
            let mut max_stream_dur = 0i64;
            for sidx in 0..nb_streams {
                let s = *(*ictx.as_ptr()).streams.add(sidx);
                if (*s).duration != ffi::AV_NOPTS_VALUE && (*s).duration > 0 {
                    max_stream_dur =
                        max_stream_dur.max(rescale_to_us((*s).duration, (*s).time_base));
                }
            }
            if max_stream_dur > 0 {
                return max_stream_dur;
            }

            // Fallback packet scan for empty_moov fMP4 files without `mfra`.
            let Ok(mut pkt) = AvPacketGuard::alloc() else {
                return 0;
            };
            let mut min_pts: Option<i64> = None;
            let mut max_end: i64 = 0;
            let mut seen_video = 0usize;
            while ffi::av_read_frame(ictx.as_mut_ptr(), pkt.as_mut_ptr()) >= 0 {
                let p = pkt.as_mut_ptr();
                let sidx = (*p).stream_index as usize;
                if sidx == video_stream_index {
                    seen_video += 1;
                    let tb = (*(*(*ictx.as_ptr()).streams.add(sidx))).time_base;
                    let ts = if (*p).pts != ffi::AV_NOPTS_VALUE {
                        Some((*p).pts)
                    } else if (*p).dts != ffi::AV_NOPTS_VALUE {
                        Some((*p).dts)
                    } else {
                        None
                    };
                    if let Some(ts) = ts {
                        let pts_us = rescale_to_us(ts, tb);
                        let dur_us = if (*p).duration > 0 {
                            rescale_to_us((*p).duration, tb)
                        } else {
                            0
                        };
                        min_pts = Some(min_pts.map_or(pts_us, |m| m.min(pts_us)));
                        max_end = max_end.max(pts_us.saturating_add(dur_us));
                    }
                }
                pkt.unref();
            }

            let _ = ffi::av_seek_frame(ictx.as_mut_ptr(), -1, 0, ffi::AVSEEK_FLAG_BACKWARD);

            if seen_video <= 1 {
                return 0;
            }
            min_pts.map_or(0, |start| max_end.saturating_sub(start).max(0))
        }
    }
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
