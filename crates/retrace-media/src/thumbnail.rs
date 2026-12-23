//! Atomic JPEG thumbnail extractor for clip gallery previews.

use std::path::Path;

use retrace_core::RetraceError;

/// Default JPEG quality used for clip gallery thumbnails (0..=100).
pub const DEFAULT_THUMBNAIL_QUALITY: u8 = 85;

/// Stateless JPEG thumbnail generator backed by [`crate::ClipDecoder`] and `libswscale`.
pub struct Thumbnailer;

impl Thumbnailer {
    /// Decodes a representative frame from `src` (~10% into the clip, falling back to the first
    /// decodable frame), scales it proportionally to width `<= max_width`, and writes a valid
    /// JPEG atomically to `dest_jpg` via `<dest_jpg>.retrace.tmp` + rename.
    pub fn extract_jpeg(src: &Path, dest_jpg: &Path, max_width: u32) -> Result<(), RetraceError> {
        if max_width == 0 {
            return Err(RetraceError::InvalidArgument(
                "thumbnail max_width must be > 0".into(),
            ));
        }
        if max_width > u32::from(u16::MAX) {
            return Err(RetraceError::InvalidArgument(format!(
                "thumbnail max_width ({max_width}) exceeds JPEG maximum dimension ({})",
                u16::MAX
            )));
        }

        #[cfg(not(feature = "ffmpeg"))]
        {
            let _ = (src, dest_jpg);
            Err(crate::ffmpeg_disabled_error("Thumbnailer::extract_jpeg"))
        }

        #[cfg(feature = "ffmpeg")]
        {
            extract_jpeg_ffmpeg(src, dest_jpg, max_width)
        }
    }
}

/// Computes proportional `(target_width, target_height)` keeping `target_width <= max_width`
/// and both dimensions `>= 1`.
#[cfg(any(feature = "ffmpeg", test))]
pub(crate) fn compute_scaled_dimensions(src_w: u32, src_h: u32, max_width: u32) -> (u32, u32) {
    if src_w <= max_width || src_w == 0 {
        return (src_w.max(1), src_h.max(1));
    }
    let scaled_h = ((u64::from(src_h) * u64::from(max_width) + (u64::from(src_w) / 2))
        / u64::from(src_w))
    .max(1) as u32;
    (max_width, scaled_h)
}

#[cfg(feature = "ffmpeg")]
fn extract_jpeg_ffmpeg(src: &Path, dest_jpg: &Path, max_width: u32) -> Result<(), RetraceError> {
    use std::io::Write;

    use jpeg_encoder::{ColorType, Encoder};
    use retrace_core::ClockUs;

    use crate::TempFileGuard;
    use crate::decoder::ClipDecoder;
    use crate::ff::SwsScaler;

    let mut decoder = ClipDecoder::open(src, false)?;
    let info = decoder.probe_info();

    // Pick a representative frame ~10% into the clip to avoid black fade-in frames, falling
    // back to the first frame at 0us if seeking past 0 yields EOF.
    let frame = if info.duration_ms >= 1_000 {
        let target_us = ClockUs((info.duration_ms as i64).saturating_mul(100)); // 10% in us
        let seek_frame = if decoder.seek_us(target_us).is_ok() {
            decoder.next_video_frame()?
        } else {
            None
        };
        match seek_frame {
            Some(f) => f,
            None => {
                decoder.seek_us(ClockUs::ZERO)?;
                decoder.next_video_frame()?.ok_or_else(|| {
                    RetraceError::Media(format!(
                        "clip '{}' contains no decodable video frames",
                        src.display()
                    ))
                })?
            }
        }
    } else {
        decoder.next_video_frame()?.ok_or_else(|| {
            RetraceError::Media(format!(
                "clip '{}' contains no decodable video frames",
                src.display()
            ))
        })?
    };

    // Release input file handle and decoder buffers before scaling and atomic rename.
    drop(decoder);

    let (target_w, target_h) = compute_scaled_dimensions(frame.width, frame.height, max_width);
    let target_w_u16 = u16::try_from(target_w)
        .map_err(|_| RetraceError::Media(format!("scaled width {target_w} exceeds u16::MAX")))?;
    let target_h_u16 = u16::try_from(target_h)
        .map_err(|_| RetraceError::Media(format!("scaled height {target_h} exceeds u16::MAX")))?;

    let mut scaler = SwsScaler::new();
    let rgb24 =
        scaler.scale_rgba_to_rgb24(&frame.rgba, frame.width, frame.height, target_w, target_h)?;

    let guard = TempFileGuard::new(dest_jpg)?;
    {
        let mut jpeg_bytes = Vec::with_capacity((target_w as usize) * (target_h as usize) / 2);
        let encoder = Encoder::new(&mut jpeg_bytes, DEFAULT_THUMBNAIL_QUALITY);
        encoder
            .encode(&rgb24, target_w_u16, target_h_u16, ColorType::Rgb)
            .map_err(|e| RetraceError::Media(format!("JPEG thumbnail encoding failed: {e}")))?;

        let mut file = std::fs::File::create(guard.tmp_path())?;
        file.write_all(&jpeg_bytes)?;
        file.flush()?;
    }

    guard.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::compute_scaled_dimensions;

    #[test]
    fn scaled_dimensions_preserve_aspect_ratio_without_upscaling() {
        assert_eq!(compute_scaled_dimensions(1920, 1080, 480), (480, 270));
        assert_eq!(compute_scaled_dimensions(640, 360, 320), (320, 180));
        assert_eq!(compute_scaled_dimensions(320, 180, 480), (320, 180));
    }
}
