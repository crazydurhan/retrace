//! Size of the recorded picture, and where the screen goes in it.

use crate::CaptureSessionConfig;

/// Position and size in pixels of the screen inside the recorded picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureArea {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}

/// Returns the size to record a screen of `native` size in.
///
/// `current` is the size of the recording that is already running. A game that lowers the screen
/// resolution does not change it, because a new size means a new encoder and an empty replay. Only
/// a larger screen does, so that it is not recorded in less detail than it has.
pub fn output_size(
    config: &CaptureSessionConfig,
    native: (u32, u32),
    current: Option<(u32, u32)>,
) -> (u32, u32) {
    let chosen = config.output_width.zip(config.output_height);
    let (width, height) = chosen
        .or(current.filter(|size| native.0 <= size.0 && native.1 <= size.1))
        .unwrap_or(native);
    (even(width), even(height))
}

/// Returns where a screen of `source` size goes in a picture of `target` size: as large as it can
/// be without being stretched, and centered.
pub fn fit(source: (u32, u32), target: (u32, u32)) -> PictureArea {
    let scaled = |size: u32, to: u32, from: u32, limit: u32| {
        let from = u64::from(from.max(1));
        let rounded = (u64::from(size) * u64::from(to) + from) / (2 * from) * 2;
        even(rounded.min(u64::from(limit)) as u32)
    };
    let width = scaled(source.0, target.1, source.1, target.0);
    let height = scaled(source.1, target.0, source.0, target.1);
    PictureArea {
        left: ((target.0 - width) / 2) & !1,
        top: ((target.1 - height) / 2) & !1,
        width,
        height,
    }
}

/// NV12 stores one color sample for each 2x2 pixels, so sizes and positions have to be even.
const fn even(size: u32) -> u32 {
    let size = size & !1;
    if size < 2 { 2 } else { size }
}
