//! Sizes that follow the window, in logical pixels.

use gpui_kit::{Bounds, Pixels, size};

/// Height of the bar with the tabs.
pub const NAV_HEIGHT: f32 = 52.0;
/// Width of the trim and file options when they stand beside the video.
pub const OPTIONS_WIDTH: f32 = 320.0;
/// Gap between dashboard clips.
pub const CARD_GAP: f32 = 16.0;
/// Text below a dashboard clip.
const CARD_TEXT_HEIGHT: f32 = 46.0;
/// The play and trim controls need this much width to stay on one row.
const CONTROLS_WIDTH: f32 = 800.0;
/// Timeline, play controls, and the space around them.
const CONTROLS_HEIGHT: f32 = 144.0;
/// Options and file actions when they stand below the video.
const OPTIONS_HEIGHT: f32 = 158.0;
/// Dashboard without the memory strip and the clips.
const DASHBOARD_HEIGHT: f32 = 390.0;

/// Width of the clip list for a window width.
pub fn clip_list_width(window: f32) -> f32 {
    (window * 0.155).clamp(270.0, 380.0)
}

/// Whether the options go beside the video, which they do unless that makes the video clearly
/// smaller. `width` and `height` are the space next to the clip list, `aspect` is the video's width by its
/// height, and `padding` surrounds the content.
pub fn options_beside_video(width: f32, height: f32, aspect: f32, padding: f32) -> bool {
    let video_width = |width: f32, height: f32| width.min(height * aspect);
    let content = width - 2.0 * padding;
    let beside = content - OPTIONS_WIDTH;
    beside >= CONTROLS_WIDTH
        && video_width(beside, height - CONTROLS_HEIGHT)
            > 0.9 * video_width(content, height - CONTROLS_HEIGHT - OPTIONS_HEIGHT)
}

/// Height of the clip timeline, which takes some of the space that a video limited by its width
/// leaves in `height`.
pub fn timeline_height(height: f32, video_height: f32) -> f32 {
    (48.0 + height - CONTROLS_HEIGHT - video_height).clamp(48.0, 96.0)
}

/// The largest place with the proportions `aspect` in the middle of `bounds`.
pub fn contain(bounds: Bounds<Pixels>, aspect: f32) -> Bounds<Pixels> {
    let width = bounds.size.width.min(bounds.size.height * aspect);
    Bounds::centered_at(bounds.center(), size(width, width / aspect))
}

/// Height of the memory strip for a window height.
pub fn strip_height(window: f32) -> f32 {
    (window * 0.125).clamp(92.0, 190.0)
}

/// How many clips the dashboard shows, and how large.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipGrid {
    /// Clips in a row.
    pub columns: usize,
    /// Rows that fit without scrolling, at least one.
    pub rows: usize,
    /// Height of a 16:9 thumbnail as wide as its column.
    pub thumbnail_height: f32,
}

impl ClipGrid {
    /// Distance from one row to the next.
    pub fn row_height(&self) -> f32 {
        self.thumbnail_height + CARD_TEXT_HEIGHT + CARD_GAP
    }
}

/// Columns of clips in a window with `padding` around the content, and the width of one clip.
pub fn clip_columns(window_width: f32, padding: f32) -> (usize, f32) {
    let width = window_width - 2.0 * padding;
    let min_card = if window_width < 1500.0 { 220.0 } else { 280.0 };
    let columns = ((width + CARD_GAP) / (min_card + CARD_GAP)).floor();
    let columns = columns.clamp(2.0, 8.0);
    let card = (width - CARD_GAP * (columns - 1.0)) / columns;
    (columns as usize, card)
}

/// Fits the dashboard's clips into a window with `padding` around the content.
pub fn clip_grid(window_width: f32, window_height: f32, padding: f32) -> ClipGrid {
    let (columns, card) = clip_columns(window_width, padding);
    let thumbnail_height = (card * 9.0 / 16.0).round();
    let row = thumbnail_height + CARD_TEXT_HEIGHT + CARD_GAP;
    let height = window_height - DASHBOARD_HEIGHT - strip_height(window_height);
    ClipGrid {
        columns,
        rows: ((height + CARD_GAP) / row).floor().clamp(1.0, 4.0) as usize,
        thumbnail_height,
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{point, px};

    use super::*;

    const WIDE: f32 = 16.0 / 9.0;

    fn beside(window: (f32, f32), aspect: f32) -> bool {
        let width = window.0 - clip_list_width(window.0);
        options_beside_video(width, window.1 - NAV_HEIGHT, aspect, 18.0)
    }

    #[test]
    fn options_go_where_the_video_stays_larger() {
        assert!(!beside((920.0, 620.0), WIDE));
        assert!(!beside((1120.0, 740.0), WIDE));
        assert!(beside((1920.0, 1040.0), WIDE));
        assert!(beside((2560.0, 1400.0), WIDE));
        assert!(beside((3440.0, 1400.0), WIDE));
        // An ultrawide video is limited by the width, not the height.
        assert!(!beside((1920.0, 1040.0), 21.0 / 9.0));
        // An old game's 4:3 video is limited by the height.
        assert!(beside((1920.0, 1040.0), 4.0 / 3.0));
    }

    #[test]
    fn video_is_centered_in_its_space() {
        let space = Bounds::new(point(px(10.0), px(20.0)), size(px(400.0), px(100.0)));
        let video = contain(space, 2.0);
        assert_eq!(video.size, size(px(200.0), px(100.0)));
        assert_eq!(video.origin, point(px(110.0), px(20.0)));
        assert_eq!(contain(space, 8.0).size, size(px(400.0), px(50.0)));
    }

    #[test]
    fn larger_windows_show_more_clips() {
        let shown = |width, height| {
            let grid = clip_grid(width, height, 24.0);
            (grid.columns, grid.rows)
        };
        assert_eq!(shown(920.0, 620.0), (3, 1));
        assert_eq!(shown(1120.0, 740.0), (4, 1));
        assert_eq!(shown(1920.0, 1040.0), (6, 2));
        assert_eq!(shown(2560.0, 1400.0), (8, 3));
        assert_eq!(shown(3840.0, 2100.0), (8, 4));
    }
}
