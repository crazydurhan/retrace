//! What the FFmpeg code here has in common.

mod convert;

use std::ffi::{CStr, CString};
use std::io::{self, ErrorKind};
use std::path::Path;
use std::ptr;
use std::sync::OnceLock;

use ffmpeg_next::ffi;
use retrace_core::{AudioCodec, ContainerFormat, RetraceError, VideoCodec};

pub(crate) use self::convert::{StereoF32Resampler, SwsScaler};

/// Canonical microsecond time base (`1 / 1_000_000`).
pub(crate) const US_TIME_BASE: ffi::AVRational = ffi::AVRational {
    num: 1,
    den: 1_000_000,
};

/// Crash-safe fragmented MP4 `movflags` option string.
pub(crate) const FMP4_MOVFLAGS: &CStr = c"frag_keyframe+empty_moov+default_base_moof";

/// Like [`FMP4_MOVFLAGS`] while the file is written, but its end replaces the parts with one index.
/// A file with thousands of parts would take long to open.
const RECORDING_MOVFLAGS: &CStr = c"frag_keyframe+empty_moov+default_base_moof+hybrid_fragmented";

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
pub(crate) unsafe fn read_stream_title(stream: *const ffi::AVStream, track_index: u8) -> String {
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

/// Writes the header of an MP4 that grows for hours and still plays if it is cut off.
pub(crate) fn write_recording_header(
    octx: &mut ffmpeg_next::format::context::Output,
) -> Result<(), RetraceError> {
    // FFmpeg has it since 7.1.
    let one_index = unsafe {
        let options = &raw const (*(*octx.as_ptr()).oformat).priv_class;
        let (name, unit) = (c"hybrid_fragmented".as_ptr(), c"movflags".as_ptr());
        let search = ffi::AV_OPT_SEARCH_FAKE_OBJ;
        !ffi::av_opt_find(options.cast_mut().cast(), name, unit, 0, search).is_null()
    };
    let flags = if one_index {
        RECORDING_MOVFLAGS
    } else {
        FMP4_MOVFLAGS
    };
    write_header(octx, Some(flags))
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
                max_stream_dur = max_stream_dur.max(rescale_to_us((*s).duration, (*s).time_base));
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
