//! Re-encodes the video of a trimmed clip, so that it can start at any frame.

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

/// Decodes the packets of a source video stream and encodes the frames inside a time range.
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
    frame_us: i64,
    last_pts: Option<i64>,
    dts: MonotonicDtsTracker,
    frames: usize,
    /// End of the last frame in source time.
    reached_us: i64,
}

impl VideoReencoder {
    /// Opens the first encoder that works on this computer and adds its stream to `octx`.
    pub(crate) fn new(
        ictx: &ffmpeg_next::format::context::Input,
        stream: usize,
        range_us: (i64, i64),
        octx: &mut ffmpeg_next::format::context::Output,
    ) -> Result<Self, RetraceError> {
        let in_stream = unsafe { *(*ictx.as_ptr()).streams.add(stream) };
        let (src_time_base, frame_rate, codec_id) = unsafe {
            let usable = |rate: ffi::AVRational| {
                rate.num > 0 && rate.den > 0 && rate.num / rate.den <= 1_000
            };
            let rate = [(*in_stream).avg_frame_rate, (*in_stream).r_frame_rate]
                .into_iter()
                .find(|rate| usable(*rate))
                .unwrap_or(ffi::AVRational { num: 60, den: 1 });
            (
                (*in_stream).time_base,
                rate,
                (*(*in_stream).codecpar).codec_id,
            )
        };

        let decoder = open_decoder(in_stream)?;
        let bit_rate = target_bit_rate(ictx, decoder.as_ptr(), frame_rate);

        let same_codec = match codec_id {
            ffi::AVCodecID::AV_CODEC_ID_AV1 => AV1,
            ffi::AVCodecID::AV_CODEC_ID_HEVC => HEVC,
            _ => &[],
        };
        let mut opened = None;
        let turn = lock_lifecycle();
        for candidate in same_codec.iter().chain(H264) {
            match open_encoder(candidate, decoder.as_ptr(), frame_rate, bit_rate) {
                Ok(encoder) => {
                    tracing::info!(encoder = ?candidate.name, bit_rate, "re-encoding a clip");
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
            frame_us: (1_000_000 * i64::from(frame_rate.den) / i64::from(frame_rate.num)).max(1),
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

    /// Decodes one source packet, or drains the decoder and the encoder with `None`.
    pub(crate) fn push(
        &mut self,
        packet: Option<&mut AvPacketGuard>,
        octx: &mut ffmpeg_next::format::context::Output,
    ) -> Result<(), RetraceError> {
        let draining = packet.is_none();
        let raw = packet.map_or(ptr::null(), |packet| packet.as_mut_ptr().cast_const());
        let rc = unsafe { ffi::avcodec_send_packet(self.decoder.as_mut_ptr(), raw) };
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
        if draining {
            self.send(ptr::null(), octx)?;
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
        let pts = rescale_from_us((pts_us - self.start_us).max(0), TIME_BASE);
        let pts = self.last_pts.map_or(pts, |last| pts.max(last + 1));
        self.last_pts = Some(pts);
        self.reached_us = self.reached_us.max((pts_us + duration_us).min(self.end_us));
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
            self.scaler.convert_frame(self.decoded.as_ptr(), frame)?;
            (*frame).pts = pts;
            (*frame).color_range = (*self.encoder.as_ptr()).color_range;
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
    frame_rate: ffi::AVRational,
    bit_rate: i64,
) -> Result<CodecCtxGuard, RetraceError> {
    unsafe {
        let codec = ffi::avcodec_find_encoder_by_name(candidate.name.as_ptr());
        if codec.is_null() {
            return Err(RetraceError::Media("not part of this FFmpeg".to_string()));
        }
        let mut encoder = CodecCtxGuard::alloc(codec)?;
        let ctx = encoder.as_mut_ptr();
        // Hardware encoders want even sizes.
        (*ctx).width = (*decoder).width & !1;
        (*ctx).height = (*decoder).height & !1;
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
