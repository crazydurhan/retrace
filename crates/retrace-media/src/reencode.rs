//! Re-encodes the video of a trimmed clip, so that it can start at any frame or fit a size limit.

use std::ffi::CStr;
use std::mem::ManuallyDrop;
use std::ops::{Deref, DerefMut};
use std::ptr;
use std::sync::{Mutex, MutexGuard};

use ffmpeg_next::ffi;
use retrace_core::RetraceError;

use crate::MonotonicDtsTracker;
use crate::ff::{
    AvFrameGuard, AvPacketGuard, CodecCtxGuard, SwsScaler, av_err, rescale_from_us, rescale_to_us,
};
use crate::fit::{FitPlan, scaled_size};

const TIME_BASE: ffi::AVRational = ffi::AVRational {
    num: 1,
    den: 90_000,
};

/// Clip times come in whole milliseconds, so a frame may seem to reach this far into the range
/// without having been the one on screen.
const BOUNDARY_TOLERANCE_US: i64 = 2_000;

struct Candidate {
    name: &'static CStr,
    options: &'static [(&'static CStr, &'static CStr)],
}

const fn plain(name: &'static CStr) -> Candidate {
    Candidate { name, options: &[] }
}

/// Without this option, Media Foundation encodes on the processor.
const fn mf_hardware(name: &'static CStr) -> Candidate {
    Candidate {
        name,
        options: &[(c"hw_encoding", c"1")],
    }
}

const AV1: &[Candidate] = &[
    plain(c"av1_nvenc"),
    plain(c"av1_amf"),
    plain(c"av1_qsv"),
    mf_hardware(c"av1_mf"),
];
const HEVC: &[Candidate] = &[
    plain(c"hevc_nvenc"),
    plain(c"hevc_amf"),
    plain(c"hevc_qsv"),
    mf_hardware(c"hevc_mf"),
];
/// Ends with encoders that need no graphics card. FFmpeg builds have at most some of them: the
/// one that ships with Retrace has no `libx264`, many Linux systems do.
const H264: &[Candidate] = &[
    plain(c"h264_nvenc"),
    plain(c"h264_amf"),
    plain(c"h264_qsv"),
    mf_hardware(c"h264_mf"),
    plain(c"h264_mf"),
    plain(c"libopenh264"),
    plain(c"libx264"),
];

/// Held while an encoder is opened or closed. FFmpeg starts and stops Media Foundation for each
/// one, and two trims that did so at the same moment have locked each other up for good.
static ENCODER_LIFECYCLE: Mutex<()> = Mutex::new(());

fn lock_lifecycle() -> MutexGuard<'static, ()> {
    ENCODER_LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner())
}

/// An open encoder, which is closed under [`ENCODER_LIFECYCLE`].
struct Encoder(ManuallyDrop<CodecCtxGuard>);

impl Deref for Encoder {
    type Target = CodecCtxGuard;

    fn deref(&self) -> &CodecCtxGuard {
        &self.0
    }
}

impl DerefMut for Encoder {
    fn deref_mut(&mut self) -> &mut CodecCtxGuard {
        &mut self.0
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        let _turn = lock_lifecycle();
        // SAFETY: this is the only place that drops it, and it is not used afterwards.
        unsafe { ManuallyDrop::drop(&mut self.0) };
    }
}

/// A part of a video stream, and where it stands in the output.
pub(crate) struct Source<'a> {
    pub(crate) ictx: &'a ffmpeg_next::format::context::Input,
    pub(crate) stream: usize,
    pub(crate) range_us: (i64, i64),
    pub(crate) offset_us: i64,
}

/// Decodes the packets of source video streams and encodes the frames inside a time range of each.
pub(crate) struct VideoReencoder {
    decoder: CodecCtxGuard,
    encoder: Encoder,
    scaler: SwsScaler,
    decoded: AvFrameGuard,
    converted: AvFrameGuard,
    packet: AvPacketGuard,
    src_time_base: ffi::AVRational,
    out_time_base: ffi::AVRational,
    out_stream: usize,
    start_us: i64,
    end_us: i64,
    offset_us: i64,
    frame_us: i64,
    /// The picture still has something from before this source around its edges.
    clear_edges: bool,
    /// Earliest source time of the next frame, if the output has fewer frames than the source.
    next_due_us: Option<i64>,
    last_pts: Option<i64>,
    dts: MonotonicDtsTracker,
    frames: usize,
    /// End of the last frame in source time.
    reached_us: i64,
}

impl VideoReencoder {
    /// Opens the first encoder that works on this computer and adds its stream to `octx`. With
    /// `fit`, that is always H.264, which every chat and browser plays.
    pub(crate) fn new(
        source: Source<'_>,
        fit: Option<&FitPlan>,
        octx: &mut ffmpeg_next::format::context::Output,
    ) -> Result<Self, RetraceError> {
        let Source {
            ictx,
            stream,
            range_us,
            offset_us,
        } = source;
        let in_stream = unsafe { *(*ictx.as_ptr()).streams.add(stream) };
        let source_rate = frame_rate(in_stream);
        let (src_time_base, codec_id) =
            unsafe { ((*in_stream).time_base, (*(*in_stream).codecpar).codec_id) };
        let slower = fit.map(|fit| ffi::AVRational {
            num: fit.max_fps as i32,
            den: 1,
        });
        // A little more is no reason to drop frames.
        let slower = slower.filter(|slower| per_sec(source_rate) > 1.05 * per_sec(*slower));
        let frame_rate = slower.unwrap_or(source_rate);

        let decoder = open_decoder(in_stream)?;
        let mut picture = Picture {
            // Hardware encoders want even sizes.
            size: unsafe {
                let ctx = decoder.as_ptr();
                ((*ctx).width & !1, (*ctx).height & !1)
            },
            frame_rate,
            bit_rate: target_bit_rate(ictx, decoder.as_ptr(), source_rate),
        };
        if let Some(fit) = fit {
            let (width, height) = (picture.size.0 as u32, picture.size.1 as u32);
            let (width, height) = scaled_size(width, height, fit.max_side);
            picture.size = (width as i32, height as i32);
            picture.bit_rate = picture.bit_rate.min(fit.video_bit_rate as i64);
        }

        let same_codec = match codec_id {
            _ if fit.is_some() => &[],
            ffi::AVCodecID::AV_CODEC_ID_AV1 => AV1,
            ffi::AVCodecID::AV_CODEC_ID_HEVC => HEVC,
            _ => &[],
        };
        let mut opened = None;
        let turn = lock_lifecycle();
        for candidate in same_codec.iter().chain(H264) {
            match open_encoder(candidate, decoder.as_ptr(), &picture) {
                Ok(encoder) => {
                    tracing::info!(encoder = ?candidate.name, ?picture, "re-encoding a clip");
                    opened = Some(Encoder(ManuallyDrop::new(encoder)));
                    break;
                }
                Err(err) => {
                    tracing::debug!(encoder = ?candidate.name, error = %err, "encoder not usable");
                }
            }
        }
        drop(turn);
        let encoder = opened.ok_or_else(|| {
            RetraceError::Media("no video encoder works on this computer".to_string())
        })?;

        let mut out = octx
            .add_stream(None::<ffmpeg_next::Codec>)
            .map_err(|e| RetraceError::Media(format!("failed to add output video stream: {e}")))?;
        let out_stream = out.index();
        let mut converted = AvFrameGuard::alloc()?;
        unsafe {
            let st = out.as_mut_ptr();
            let rc = ffi::avcodec_parameters_from_context((*st).codecpar, encoder.as_ptr());
            if rc < 0 {
                return Err(av_err(rc, "avcodec_parameters_from_context(video)"));
            }
            (*(*st).codecpar).codec_tag = 0;
            (*st).avg_frame_rate = frame_rate;
            (*st).time_base = TIME_BASE;

            let frame = converted.as_mut_ptr();
            (*frame).format = (*encoder.as_ptr()).pix_fmt as i32;
            (*frame).width = (*encoder.as_ptr()).width;
            (*frame).height = (*encoder.as_ptr()).height;
            let rc = ffi::av_frame_get_buffer(frame, 0);
            if rc < 0 {
                return Err(av_err(rc, "av_frame_get_buffer"));
            }
        }

        Ok(Self {
            decoder,
            encoder,
            scaler: SwsScaler::new(),
            decoded: AvFrameGuard::alloc()?,
            converted,
            packet: AvPacketGuard::alloc()?,
            src_time_base,
            out_time_base: TIME_BASE,
            out_stream,
            start_us: range_us.0,
            end_us: range_us.1,
            offset_us,
            frame_us: frame_us(frame_rate),
            clear_edges: true,
            next_due_us: slower.map(|_| i64::MIN),
            last_pts: None,
            dts: MonotonicDtsTracker::default(),
            frames: 0,
            reached_us: range_us.0,
        })
    }

    /// Takes over the time base that the container chose when the header was written.
    pub(crate) fn bind_output_time_base(&mut self, time_base: ffi::AVRational) {
        self.out_time_base = time_base;
    }

    /// Number of frames in the output so far.
    pub(crate) fn frames(&self) -> usize {
        self.frames
    }

    /// Where the output ends, in source time.
    pub(crate) fn reached_us(&self) -> i64 {
        self.reached_us
    }

    /// Goes on with another video, which may have another size, rate, and codec. The one before it
    /// has to be ended.
    pub(crate) fn start_source(&mut self, source: Source<'_>) -> Result<(), RetraceError> {
        let stream = unsafe { *(*source.ictx.as_ptr()).streams.add(source.stream) };
        self.decoder = open_decoder(stream)?;
        self.src_time_base = unsafe { (*stream).time_base };
        (self.start_us, self.end_us) = source.range_us;
        self.offset_us = source.offset_us;
        self.reached_us = self.start_us;
        self.frame_us = frame_us(frame_rate(stream));
        self.clear_edges = true;
        Ok(())
    }

    /// Decodes one source packet.
    pub(crate) fn push(
        &mut self,
        packet: &mut AvPacketGuard,
        octx: &mut ffmpeg_next::format::context::Output,
    ) -> Result<(), RetraceError> {
        self.decode(packet.as_mut_ptr(), octx)
    }

    /// Takes the last frames out of the decoder.
    pub(crate) fn end_source(
        &mut self,
        octx: &mut ffmpeg_next::format::context::Output,
    ) -> Result<(), RetraceError> {
        self.decode(ptr::null(), octx)
    }

    /// Takes the last packets out of the encoder.
    pub(crate) fn finish(
        &mut self,
        octx: &mut ffmpeg_next::format::context::Output,
    ) -> Result<(), RetraceError> {
        self.send(ptr::null(), octx)
    }

    fn decode(
        &mut self,
        packet: *const ffi::AVPacket,
        octx: &mut ffmpeg_next::format::context::Output,
    ) -> Result<(), RetraceError> {
        let rc = unsafe { ffi::avcodec_send_packet(self.decoder.as_mut_ptr(), packet) };
        // All frames are taken out after each packet, so the decoder is never full here.
        if rc < 0 {
            return Err(av_err(rc, "avcodec_send_packet(trim)"));
        }
        loop {
            self.decoded.unref();
            let rc = unsafe {
                ffi::avcodec_receive_frame(self.decoder.as_mut_ptr(), self.decoded.as_mut_ptr())
            };
            if rc == ffi::AVERROR(ffi::EAGAIN) || rc == ffi::AVERROR_EOF {
                break;
            }
            if rc < 0 {
                return Err(av_err(rc, "avcodec_receive_frame(trim)"));
            }
            if let Some(pts) = self.pts_in_range() {
                self.encode(pts, octx)?;
            }
        }
        Ok(())
    }

    /// Output time of the decoded frame, unless it lies outside the range.
    fn pts_in_range(&mut self) -> Option<i64> {
        let (pts_us, duration_us) = unsafe {
            let frame = self.decoded.as_ptr();
            let pts = (*frame).best_effort_timestamp;
            if pts == ffi::AV_NOPTS_VALUE {
                return None;
            }
            let duration = if (*frame).duration > 0 {
                rescale_to_us((*frame).duration, self.src_time_base)
            } else {
                self.frame_us
            };
            (rescale_to_us(pts, self.src_time_base), duration)
        };
        // The frame on screen at the start began a little earlier.
        if pts_us + duration_us <= self.start_us + BOUNDARY_TOLERANCE_US || pts_us >= self.end_us {
            return None;
        }
        let end_us = (pts_us + duration_us).min(self.end_us);
        self.reached_us = self.reached_us.max(end_us);
        if let Some(due) = self.next_due_us {
            if pts_us + duration_us / 2 < due {
                return None;
            }
            self.next_due_us = Some(due.saturating_add(self.frame_us).max(pts_us));
        }
        let pts = rescale_from_us((pts_us - self.start_us).max(0) + self.offset_us, TIME_BASE);
        let pts = self.last_pts.map_or(pts, |last| pts.max(last + 1));
        self.last_pts = Some(pts);
        Some(pts)
    }

    fn encode(
        &mut self,
        pts: i64,
        octx: &mut ffmpeg_next::format::context::Output,
    ) -> Result<(), RetraceError> {
        unsafe {
            let frame = self.converted.as_mut_ptr();
            // The encoder may still hold the previous picture.
            let rc = ffi::av_frame_make_writable(frame);
            if rc < 0 {
                return Err(av_err(rc, "av_frame_make_writable"));
            }
            (*frame).color_range = (*self.encoder.as_ptr()).color_range;
            let mut inner = AvFrameGuard::alloc()?;
            let whole = centered(self.decoded.as_ptr(), frame, inner.as_mut_ptr());
            if std::mem::take(&mut self.clear_edges) && !whole {
                blacken(frame);
            }
            self.scaler
                .convert_frame(self.decoded.as_ptr(), inner.as_mut_ptr())?;
            (*frame).pts = pts;
            (*frame).colorspace = (*self.encoder.as_ptr()).colorspace;
            (*frame).color_primaries = (*self.encoder.as_ptr()).color_primaries;
            (*frame).color_trc = (*self.encoder.as_ptr()).color_trc;
        }
        self.frames += 1;
        self.send(self.converted.as_ptr(), octx)
    }

    /// Hands a frame to the encoder, or ends the stream with null, and writes what is finished.
    fn send(
        &mut self,
        frame: *const ffi::AVFrame,
        octx: &mut ffmpeg_next::format::context::Output,
    ) -> Result<(), RetraceError> {
        let rc = unsafe { ffi::avcodec_send_frame(self.encoder.as_mut_ptr(), frame) };
        if rc < 0 {
            return Err(av_err(rc, "avcodec_send_frame(trim)"));
        }
        loop {
            self.packet.unref();
            let packet = self.packet.as_mut_ptr();
            unsafe {
                let rc = ffi::avcodec_receive_packet(self.encoder.as_mut_ptr(), packet);
                if rc == ffi::AVERROR(ffi::EAGAIN) || rc == ffi::AVERROR_EOF {
                    return Ok(());
                }
                if rc < 0 {
                    return Err(av_err(rc, "avcodec_receive_packet(trim)"));
                }
                if (*packet).duration <= 0 {
                    (*packet).duration = rescale_from_us(self.frame_us, TIME_BASE);
                }
                ffi::av_packet_rescale_ts(packet, TIME_BASE, self.out_time_base);
                let dts = if (*packet).dts == ffi::AV_NOPTS_VALUE {
                    (*packet).pts
                } else {
                    (*packet).dts
                };
                ((*packet).pts, (*packet).dts) = self.dts.normalize((*packet).pts, dts);
                (*packet).stream_index = self.out_stream as i32;
                (*packet).pos = -1;
                let rc = ffi::av_interleaved_write_frame(octx.as_mut_ptr(), packet);
                if rc < 0 {
                    return Err(av_err(rc, "av_interleaved_write_frame(re-encoded video)"));
                }
            }
        }
    }
}

/// What the output looks like.
#[derive(Debug)]
struct Picture {
    size: (i32, i32),
    frame_rate: ffi::AVRational,
    bit_rate: i64,
}

fn frame_us(rate: ffi::AVRational) -> i64 {
    (1_000_000 * i64::from(rate.den) / i64::from(rate.num)).max(1)
}

/// Makes `inner` the largest part in the middle of `frame` that has the shape of `picture`, without
/// buffers of its own. Returns whether that is all of it.
///
/// # Safety
/// All must be valid frames, `frame` an NV12 or YUV420P one that outlives the use of `inner`.
unsafe fn centered(
    picture: *const ffi::AVFrame,
    frame: *const ffi::AVFrame,
    inner: *mut ffi::AVFrame,
) -> bool {
    unsafe {
        let size = ((*frame).width, (*frame).height);
        let (width, height) = fitted_size(((*picture).width, (*picture).height), size);
        // Chroma has half the resolution, so everything has to be even.
        let (x, y) = (((size.0 - width) / 2) & !1, ((size.1 - height) / 2) & !1);
        (*inner).format = (*frame).format;
        ((*inner).width, (*inner).height) = (width, height);
        (*inner).linesize = (*frame).linesize;
        let nv12 = (*frame).format == ffi::AVPixelFormat::AV_PIX_FMT_NV12 as i32;
        for plane in 0..if nv12 { 2 } else { 3 } {
            let (x, y) = match plane {
                0 => (x, y),
                _ if nv12 => (x, y / 2),
                _ => (x / 2, y / 2),
            };
            let start = y as isize * (*frame).linesize[plane] as isize + x as isize;
            (*inner).data[plane] = (*frame).data[plane].offset(start);
        }
        (width, height) == size
    }
}

/// The largest even size with the shape of `picture` inside `frame`. A difference of a few pixels
/// is no reason for black edges.
fn fitted_size(picture: (i32, i32), frame: (i32, i32)) -> (i32, i32) {
    let (picture_w, picture_h) = (i64::from(picture.0.max(1)), i64::from(picture.1.max(1)));
    let (frame_w, frame_h) = (i64::from(frame.0), i64::from(frame.1));
    let width = (frame_h * picture_w / picture_h).min(frame_w);
    let height = (frame_w * picture_h / picture_w).min(frame_h);
    if frame_w - width <= 8 && frame_h - height <= 8 {
        return frame;
    }
    (((width as i32) & !1).max(2), ((height as i32) & !1).max(2))
}

/// # Safety
/// `frame` must be a valid, writable NV12 or YUV420P frame.
unsafe fn blacken(frame: *mut ffi::AVFrame) {
    unsafe {
        let full_range = (*frame).color_range == ffi::AVColorRange::AVCOL_RANGE_JPEG;
        let black = if full_range { 0 } else { 16 };
        for plane in 0..3 {
            let data = (*frame).data[plane];
            if data.is_null() {
                break;
            }
            let (value, rows) = match plane {
                0 => (black, (*frame).height),
                _ => (128, (*frame).height / 2),
            };
            ptr::write_bytes(
                data,
                value,
                (*frame).linesize[plane] as usize * rows as usize,
            );
        }
    }
}

fn per_sec(rate: ffi::AVRational) -> f64 {
    f64::from(rate.num) / f64::from(rate.den)
}

/// Frames per second of a video, or 60 if it does not say.
fn frame_rate(stream: *const ffi::AVStream) -> ffi::AVRational {
    let rates = unsafe { [(*stream).avg_frame_rate, (*stream).r_frame_rate] };
    let usable =
        |rate: &ffi::AVRational| rate.num > 0 && rate.den > 0 && rate.num / rate.den <= 1_000;
    let known = rates.into_iter().find(usable);
    known.unwrap_or(ffi::AVRational { num: 60, den: 1 })
}

fn open_decoder(stream: *const ffi::AVStream) -> Result<CodecCtxGuard, RetraceError> {
    unsafe {
        let codec = ffi::avcodec_find_decoder((*(*stream).codecpar).codec_id);
        if codec.is_null() {
            return Err(RetraceError::Media(
                "no decoder for the video of this clip".to_string(),
            ));
        }
        let mut decoder = CodecCtxGuard::alloc(codec)?;
        let ctx = decoder.as_mut_ptr();
        let rc = ffi::avcodec_parameters_to_context(ctx, (*stream).codecpar);
        if rc < 0 {
            return Err(av_err(rc, "avcodec_parameters_to_context(trim)"));
        }
        (*ctx).pkt_timebase = (*stream).time_base;
        (*ctx).thread_count = 0;
        let rc = ffi::avcodec_open2(ctx, codec, ptr::null_mut());
        if rc < 0 {
            return Err(av_err(rc, "avcodec_open2(trim decoder)"));
        }
        Ok(decoder)
    }
}

/// Bits per second that keep the picture close to the source: somewhat more than the source
/// itself, because it is encoded a second time.
fn target_bit_rate(
    ictx: &ffmpeg_next::format::context::Input,
    decoder: *const ffi::AVCodecContext,
    frame_rate: ffi::AVRational,
) -> i64 {
    unsafe {
        let pixels = i64::from((*decoder).width) * i64::from((*decoder).height);
        let pixels_per_sec = pixels * i64::from(frame_rate.num) / i64::from(frame_rate.den);
        // Audio is part of the container's rate, and small beside the video.
        let source = (*ictx.as_ptr()).bit_rate.max(0);
        (source * 3 / 2).clamp(pixels_per_sec / 12, (pixels_per_sec / 2).max(1_000_000))
    }
}

fn open_encoder(
    candidate: &Candidate,
    decoder: *const ffi::AVCodecContext,
    picture: &Picture,
) -> Result<CodecCtxGuard, RetraceError> {
    let Picture {
        size,
        frame_rate,
        bit_rate,
    } = *picture;
    unsafe {
        let codec = ffi::avcodec_find_encoder_by_name(candidate.name.as_ptr());
        if codec.is_null() {
            return Err(RetraceError::Media("not part of this FFmpeg".to_string()));
        }
        let mut encoder = CodecCtxGuard::alloc(codec)?;
        let ctx = encoder.as_mut_ptr();
        ((*ctx).width, (*ctx).height) = size;
        (*ctx).pix_fmt = if candidate.name == c"libopenh264" {
            ffi::AVPixelFormat::AV_PIX_FMT_YUV420P
        } else {
            ffi::AVPixelFormat::AV_PIX_FMT_NV12
        };
        (*ctx).time_base = TIME_BASE;
        (*ctx).framerate = frame_rate;
        (*ctx).sample_aspect_ratio = (*decoder).sample_aspect_ratio;
        (*ctx).gop_size = (frame_rate.num * 2 / frame_rate.den).max(1);
        (*ctx).max_b_frames = 0;
        (*ctx).bit_rate = bit_rate;
        (*ctx).rc_max_rate = bit_rate * 3 / 2;
        (*ctx).rc_buffer_size = i32::try_from(bit_rate * 2).unwrap_or(i32::MAX);
        (*ctx).colorspace = (*decoder).colorspace;
        (*ctx).color_primaries = (*decoder).color_primaries;
        (*ctx).color_trc = (*decoder).color_trc;
        // `sws_getContext` turns the full-range `yuvj` formats into limited range.
        (*ctx).color_range = if (*decoder).pix_fmt == ffi::AVPixelFormat::AV_PIX_FMT_YUVJ420P {
            ffi::AVColorRange::AVCOL_RANGE_MPEG
        } else {
            (*decoder).color_range
        };
        (*ctx).flags |= ffi::AV_CODEC_FLAG_GLOBAL_HEADER as i32;

        let mut options: *mut ffi::AVDictionary = ptr::null_mut();
        for (key, value) in candidate.options {
            ffi::av_dict_set(&raw mut options, key.as_ptr(), value.as_ptr(), 0);
        }
        let rc = ffi::avcodec_open2(ctx, codec, &raw mut options);
        ffi::av_dict_free(&raw mut options);
        if rc < 0 {
            return Err(av_err(rc, "avcodec_open2"));
        }
        Ok(encoder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_of_another_shape_keep_it() {
        assert_eq!(fitted_size((1280, 720), (1920, 1080)), (1920, 1080));
        assert_eq!(fitted_size((3440, 1440), (1920, 1080)), (1920, 802));
        assert_eq!(fitted_size((1024, 768), (1920, 1080)), (1440, 1080));
        assert_eq!(fitted_size((1366, 768), (1920, 1080)), (1920, 1080));
    }
}
