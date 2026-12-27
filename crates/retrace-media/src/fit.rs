//! How a clip is encoded so that its file stays below a size limit, such as that of a chat.

use retrace_core::RetraceError;

/// Below this many bits per second, video and audio together are not worth watching.
const MIN_TOTAL_BIT_RATE: u64 = 300_000;

/// Part of the limit that is planned for. The rest is for the container, and for encoders that do
/// not keep exactly to their rate.
const PLANNED_PART: (u64, u64) = (93, 100);

/// Bits that one pixel of one frame needs, in thousandths, for a picture without visible blocks.
const MILLIBITS_PER_PIXEL: u64 = 40;

/// Shorter side and frame rate, best first.
const PICTURES: [(u32, u32); 5] = [(1080, 60), (720, 60), (720, 30), (480, 30), (360, 30)];

/// The longest part of a clip that can be made to fit in `max_bytes`, in milliseconds.
pub fn longest_that_fits_ms(max_bytes: u64) -> u64 {
    planned_bits(max_bytes) * 1_000 / MIN_TOTAL_BIT_RATE
}

fn planned_bits(max_bytes: u64) -> u64 {
    max_bytes * 8 * PLANNED_PART.0 / PLANNED_PART.1
}

/// Settings for one attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FitPlan {
    /// Bits per second of the video.
    pub(crate) video_bit_rate: u64,
    pub(crate) audio_kbps: u32,
    /// Largest shorter side of the picture.
    pub(crate) max_side: u32,
    pub(crate) max_fps: u32,
}

impl FitPlan {
    /// The best picture and sound that this rate allows for a video of this size.
    pub(crate) fn new(
        (width, height): (u32, u32),
        fps: u32,
        total_bit_rate: u64,
        has_audio: bool,
    ) -> Self {
        let audio_kbps = match total_bit_rate {
            _ if !has_audio => 0,
            2_000_000.. => 128,
            800_000.. => 96,
            _ => 64,
        };
        let video_bit_rate = total_bit_rate
            .saturating_sub(u64::from(audio_kbps) * 1_000)
            .max(1);
        let good_enough = |&(max_side, max_fps): &(u32, u32)| {
            let (width, height) = scaled_size(width, height, max_side);
            let pixels = u64::from(width) * u64::from(height) * u64::from(fps.min(max_fps));
            pixels * MILLIBITS_PER_PIXEL / 1_000 <= video_bit_rate
        };
        let (max_side, max_fps) = *PICTURES
            .iter()
            .find(|picture| good_enough(picture))
            .unwrap_or(&PICTURES[PICTURES.len() - 1]);
        Self {
            video_bit_rate,
            audio_kbps,
            max_side,
            max_fps,
        }
    }
}

/// Bits per second for video and audio together, with which `duration_ms` fits in `max_bytes`.
pub(crate) fn total_bit_rate(max_bytes: u64, duration_ms: u64) -> Result<u64, RetraceError> {
    if duration_ms > longest_that_fits_ms(max_bytes) {
        return Err(RetraceError::InvalidArgument(format!(
            "{duration_ms} ms of video do not fit in {max_bytes} bytes"
        )));
    }
    Ok(planned_bits(max_bytes) * 1_000 / duration_ms.max(1))
}

/// Scales down so that the shorter side is at most `max_side`. Both sides are even, as encoders
/// want them.
pub(crate) fn scaled_size(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    let side = width.min(height);
    if side <= max_side {
        return (width & !1, height & !1);
    }
    let scale = |length: u32| {
        let scaled = u64::from(length) * u64::from(max_side) / u64::from(side);
        (scaled as u32).max(2) & !1
    };
    (scale(width), scale(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEN_MB: u64 = 10_000_000;

    fn plan(size: (u32, u32), secs: u64) -> FitPlan {
        FitPlan::new(
            size,
            60,
            total_bit_rate(TEN_MB, secs * 1_000).unwrap(),
            true,
        )
    }

    #[test]
    fn longer_clips_get_a_smaller_picture() {
        let picture = |secs| {
            let plan = plan((2560, 1440), secs);
            (plan.max_side, plan.max_fps)
        };
        assert_eq!(picture(10), (1080, 60));
        assert_eq!(picture(30), (720, 60));
        assert_eq!(picture(60), (720, 30));
        assert_eq!(picture(120), (480, 30));
        assert_eq!(picture(240), (360, 30));
    }

    #[test]
    fn a_plan_leaves_room_below_the_limit() {
        for secs in [1, 15, 60, 247] {
            let plan = plan((1920, 1080), secs);
            let bits = (plan.video_bit_rate + u64::from(plan.audio_kbps) * 1_000) * secs;
            assert!(bits <= TEN_MB * 8 * 94 / 100, "{secs} s");
        }
        assert_eq!(longest_that_fits_ms(TEN_MB), 248_000);
        assert!(total_bit_rate(TEN_MB, 249_000).is_err());
    }

    #[test]
    fn pictures_keep_their_shape_and_are_never_enlarged() {
        assert_eq!(scaled_size(1920, 1080, 720), (1280, 720));
        assert_eq!(scaled_size(3440, 1440, 480), (1146, 480));
        assert_eq!(scaled_size(1080, 1920, 720), (720, 1280));
        assert_eq!(scaled_size(641, 361, 720), (640, 360));
    }
}
