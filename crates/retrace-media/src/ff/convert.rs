//! Converts sound to stereo floats and pictures to other sizes and formats.

use std::ptr;

use ffmpeg_next::ffi;
use retrace_core::RetraceError;

use crate::audio_downmix::{DOWNMIX_CHANNELS, DOWNMIX_SAMPLE_RATE};

use super::av_err;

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
    unsafe fn ensure_configured(&mut self, frame: *const ffi::AVFrame) -> Result<(), RetraceError> {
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
                let rc =
                    ffi::av_channel_layout_copy(&raw mut in_layout, &raw const (*frame).ch_layout);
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
