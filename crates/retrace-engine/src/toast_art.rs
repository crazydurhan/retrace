//! Draws the corner notification: its text, layout, and motion. Platform independent, so the exact
//! pixels can be tested and previewed anywhere.
//!
//! The motion is the flyback the product is named after. A beam runs from right to left and leaves
//! the notification behind it, then writes the mark, which ends in the status color.

use retrace_core::{file_size, kills, tr};
use rustybuzz::{Face, UnicodeBuffer, ttf_parser};
use tiny_skia::{FillRule, Mask, Path, PathBuilder, Transform};

use crate::brand;

const TITLE_FONT: &[u8] = include_bytes!("../../retrace-ui/assets/fonts/Barlow-SemiBold.ttf");
const DETAIL_FONT: &[u8] = include_bytes!("../../retrace-ui/assets/fonts/Barlow-Medium.ttf");

// Layout in pixels at 100 % display scale.
/// What differs between the two sizes of the notification.
#[derive(Clone, Copy)]
struct Layout {
    cell: f32,
    mark: f32,
    text_left: f32,
    text_right: f32,
    text_min: f32,
}

/// A title over details.
const LARGE: Layout = Layout {
    cell: 62.0,
    mark: 32.0,
    text_left: 78.0,
    text_right: 22.0,
    text_min: 170.0,
};
/// One line.
const SMALL: Layout = Layout {
    cell: 38.0,
    mark: 20.0,
    text_left: 49.0,
    text_right: 14.0,
    text_min: 0.0,
};
const SMALL_HEIGHT: f32 = 36.0;
const SMALL_SIZE: f32 = 14.0;
const SMALL_BASELINE: f32 = 22.0;

const TEXT_MAX: f32 = 340.0;
const TITLE_SIZE: f32 = 16.0;
const DETAIL_SIZE: f32 = 13.5;
const FIRST_BASELINE: f32 = 28.0;
const DETAIL_GAP: f32 = 20.0;
const LINE_HEIGHT: f32 = 18.0;
const BOTTOM: f32 = 18.0;
const RADIUS: f32 = 4.0;
const LOWER_EDGE: f32 = 2.0;
const BEAM_WIDTH: f32 = 2.0;
const BEAM_TRAIL: f32 = 26.0;
/// Longest detail text before it is cut.
const MAX_DETAIL_LINES: usize = 3;

const PLATE: (u8, u8, u8) = (0x2a, 0x33, 0x32);
const CELL: (u8, u8, u8) = (0x15, 0x1a, 0x19);
const EDGE: (u8, u8, u8) = (0x10, 0x14, 0x13);
const TEXT: (u8, u8, u8) = brand::BAR_RGB;
const DETAIL: (u8, u8, u8) = (0xa3, 0xae, 0xa7);
const BEAM: (u8, u8, u8) = (0xff, 0xff, 0xff);

const SWEEP_MS: f32 = 300.0;
const MARK_START_MS: f32 = 190.0;
const MARK_MS: f32 = 330.0;
/// How long the notification takes to appear.
pub const ENTER_MS: f32 = MARK_START_MS + MARK_MS;
/// How long the notification takes to leave.
pub const EXIT_MS: f32 = 200.0;
const FADE_MS: f32 = 140.0;

/// One moment of the notification's motion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    /// Share of the width that is visible, measured from the right edge.
    pub reveal: f32,
    /// Share of the mark that is drawn.
    pub mark: f32,
    /// Opacity of the whole notification.
    pub alpha: f32,
}

impl Motion {
    /// Fully visible and at rest.
    pub const REST: Self = Self {
        reveal: 1.0,
        mark: 1.0,
        alpha: 1.0,
    };

    /// State `ms` after the notification was shown. `reduced` replaces the sweep with a fade.
    pub fn enter(ms: f32, reduced: bool) -> Self {
        if reduced {
            return Self {
                alpha: unit(ms / FADE_MS),
                ..Self::REST
            };
        }
        Self {
            reveal: 1.0 - (1.0 - unit(ms / SWEEP_MS)).powi(3),
            mark: unit((ms - MARK_START_MS) / MARK_MS),
            alpha: 1.0,
        }
    }

    /// State `ms` after the notification started to leave.
    pub fn exit(ms: f32, reduced: bool) -> Self {
        if reduced {
            return Self {
                alpha: 1.0 - unit(ms / FADE_MS),
                ..Self::REST
            };
        }
        Self {
            reveal: 1.0 - unit(ms / EXIT_MS).powi(2),
            ..Self::REST
        }
    }
}

fn unit(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

/// Title and detail for a saved clip, e.g. `"Saved the last 60 s"` and `"Hades II, 38.4 MB"`.
pub fn saved_clip_text(app_name: &str, duration_ms: u64, size_bytes: u64) -> (String, String) {
    let secs = (duration_ms.saturating_add(500) / 1_000).max(1);
    let size = file_size(size_bytes);
    let app_name = app_name.trim();
    let detail = if app_name.is_empty() || !can_draw(app_name) {
        size
    } else {
        format!("{app_name}, {size}")
    };
    let title = tr!("Saved the last {secs} s", "Son {secs} sn kaydedildi");
    (title, detail)
}

/// The line for a clip that was saved without a key press, e.g. `"4 kills saved"`.
pub fn automatic_clip_text(count: u32) -> String {
    let kills = kills(count);
    tr!("{kills} saved", "{kills} kaydedildi")
}

/// Whether the interface font has every character of `text`.
fn can_draw(text: &str) -> bool {
    Face::from_slice(DETAIL_FONT, 0)
        .is_some_and(|face| text.chars().all(|c| face.glyph_index(c).is_some()))
}

/// A notification laid out and drawn for one display scale. Only the beam and the mark are drawn
/// again for each frame.
pub struct ToastArt {
    width: u32,
    height: u32,
    scale: f32,
    layout: Layout,
    accent: (u8, u8, u8),
    /// Plate and text as straight color with coverage, four values per pixel.
    still: Vec<[f32; 4]>,
}

impl ToastArt {
    /// Lays out `title` over `detail`. `scale` is the display scale, `1.0` for 100 %.
    pub fn new(title: &str, detail: &str, accent: (u8, u8, u8), scale: f32) -> Self {
        let title_line = fit(TITLE_FONT, title, TITLE_SIZE);
        let detail_lines = wrap(DETAIL_FONT, detail, DETAIL_SIZE);
        let text_width = detail_lines
            .iter()
            .map(|line| text_width(DETAIL_FONT, line, DETAIL_SIZE))
            .fold(text_width(TITLE_FONT, &title_line, TITLE_SIZE), f32::max)
            .min(TEXT_MAX);
        let extra_lines = detail_lines.len().saturating_sub(1) as f32;
        let logical_height = FIRST_BASELINE + DETAIL_GAP + extra_lines * LINE_HEIGHT + BOTTOM;
        let mut art = Self::plate(LARGE, text_width, logical_height, accent, scale);
        art.draw_text(TITLE_FONT, &title_line, TITLE_SIZE, FIRST_BASELINE, TEXT);
        for (i, line) in detail_lines.iter().enumerate() {
            let baseline = FIRST_BASELINE + DETAIL_GAP + i as f32 * LINE_HEIGHT;
            art.draw_text(DETAIL_FONT, line, DETAIL_SIZE, baseline, DETAIL);
        }
        art
    }

    /// Lays out a single line on a plate that covers little of a game.
    pub fn small(text: &str, accent: (u8, u8, u8), scale: f32) -> Self {
        let line = fit(TITLE_FONT, text, SMALL_SIZE);
        let text_width = text_width(TITLE_FONT, &line, SMALL_SIZE);
        let mut art = Self::plate(SMALL, text_width, SMALL_HEIGHT, accent, scale);
        art.draw_text(TITLE_FONT, &line, SMALL_SIZE, SMALL_BASELINE, TEXT);
        art
    }

    /// An empty notification with space for text of `text_width`.
    fn plate(
        layout: Layout,
        text_width: f32,
        height: f32,
        accent: (u8, u8, u8),
        scale: f32,
    ) -> Self {
        let scale = if scale.is_finite() {
            scale.clamp(1.0, 4.0)
        } else {
            1.0
        };
        let width = layout.text_left + text_width.max(layout.text_min) + layout.text_right;
        let mut art = Self {
            width: (width * scale).ceil() as u32,
            height: (height * scale).round() as u32,
            scale,
            layout,
            accent,
            still: Vec::new(),
        };
        art.still = art.draw_plate();
        art
    }

    /// Width in physical pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in physical pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    fn draw_plate(&self) -> Vec<[f32; 4]> {
        let (w, h) = (self.width as f32, self.height as f32);
        let cell_right = (self.layout.cell * self.scale).round();
        let edge_top = h - (LOWER_EDGE * self.scale).round();
        let mut pixels = Vec::with_capacity((self.width * self.height) as usize);
        for y in 0..self.height {
            for x in 0..self.width {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let color = if fy > edge_top {
                    EDGE
                } else if fx < cell_right {
                    CELL
                } else {
                    PLATE
                };
                let [r, g, b] = brand::channels(color);
                let coverage = brand::plate_coverage(fx, fy, w, h, RADIUS * self.scale);
                pixels.push([r, g, b, coverage]);
            }
        }
        pixels
    }

    fn draw_text(
        &mut self,
        font: &[u8],
        text: &str,
        size: f32,
        baseline: f32,
        color: (u8, u8, u8),
    ) {
        /// Glyph edges are averaged from this many samples per axis.
        const FINE: u32 = 4;
        let left = (self.layout.text_left * self.scale).round();
        let baseline = (baseline * self.scale).round();
        let Some(path) = text_path(font, text, size * self.scale) else {
            return;
        };
        let fine = FINE as f32;
        let place = Transform::from_translate(left, baseline).post_scale(fine, fine);
        let Some(mut mask) = Mask::new(self.width * FINE, self.height * FINE) else {
            return;
        };
        mask.fill_path(&path, FillRule::Winding, true, place);

        let samples = mask.data();
        let stride = (self.width * FINE) as usize;
        for y in 0..self.height as usize {
            for x in 0..self.width as usize {
                let sum: u32 = (0..FINE as usize)
                    .flat_map(|sy| {
                        let start = (y * FINE as usize + sy) * stride + x * FINE as usize;
                        &samples[start..start + FINE as usize]
                    })
                    .map(|&v| u32::from(v))
                    .sum();
                if sum == 0 {
                    continue;
                }
                let coverage = sum as f32 / (FINE * FINE * 255) as f32;
                let pixel = &mut self.still[y * self.width as usize + x];
                let [r, g, b] = brand::blend([pixel[0], pixel[1], pixel[2]], color, coverage);
                *pixel = [r, g, b, pixel[3]];
            }
        }
    }

    /// Draws one moment as top-down premultiplied BGRA, ready for `UpdateLayeredWindow`. `out`
    /// must hold `width * height * 4` bytes.
    pub fn draw(&self, motion: Motion, out: &mut [u8]) {
        let (w, h) = (self.width as usize, self.height as usize);
        assert_eq!(out.len(), w * h * 4, "frame buffer size");
        let mark_size = self.layout.mark * self.scale;
        let mark_left = ((self.layout.cell * self.scale - mark_size) * 0.5).round();
        let mark_top = ((h as f32 - LOWER_EDGE * self.scale - mark_size) * 0.5).round();
        let beam_width = BEAM_WIDTH * self.scale;
        let trail = BEAM_TRAIL * self.scale;
        let front = w as f32 * (1.0 - unit(motion.reveal));
        let moving = motion.reveal < 1.0;
        let alpha = unit(motion.alpha);

        for y in 0..h {
            for x in 0..w {
                let fx = x as f32;
                let visible = unit(fx + 1.0 - front) * alpha;
                let [r, g, b, coverage] = self.still[y * w + x];
                let out = &mut out[(y * w + x) * 4..][..4];
                let a = coverage * visible;
                if a <= 0.0 {
                    out.fill(0);
                    continue;
                }
                let mut color = [r, g, b];
                let (mx, my) = (fx - mark_left, y as f32 - mark_top);
                if motion.mark > 0.0 && mx < mark_size && my < mark_size && mx >= 0.0 && my >= 0.0 {
                    let mark = brand::mark_coverage(mx, my, mark_size, motion.mark);
                    color = brand::blend(color, brand::BAR_RGB, mark.bars);
                    color = brand::blend(color, self.accent, mark.end);
                }
                if moving {
                    let behind = fx - front;
                    let glow = if behind < beam_width {
                        1.0
                    } else {
                        0.35 * unit(1.0 - (behind - beam_width) / trail).powi(2)
                    };
                    color = brand::blend(color, BEAM, glow);
                }
                for (byte, value) in out.iter_mut().zip([color[2], color[1], color[0], 255.0]) {
                    *byte = (value * a).round() as u8;
                }
            }
        }
    }
}

/// Outline of `text` with its origin at the start of the baseline.
fn text_path(font: &[u8], text: &str, size: f32) -> Option<Path> {
    struct Pen {
        path: PathBuilder,
        scale: f32,
        x: f32,
        y: f32,
    }
    impl Pen {
        fn at(&self, x: f32, y: f32) -> (f32, f32) {
            (self.x + x * self.scale, self.y - y * self.scale)
        }
    }
    impl ttf_parser::OutlineBuilder for Pen {
        fn move_to(&mut self, x: f32, y: f32) {
            let (x, y) = self.at(x, y);
            self.path.move_to(x, y);
        }
        fn line_to(&mut self, x: f32, y: f32) {
            let (x, y) = self.at(x, y);
            self.path.line_to(x, y);
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            let ((x1, y1), (x, y)) = (self.at(x1, y1), self.at(x, y));
            self.path.quad_to(x1, y1, x, y);
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            let ((x1, y1), (x2, y2)) = (self.at(x1, y1), self.at(x2, y2));
            let (x, y) = self.at(x, y);
            self.path.cubic_to(x1, y1, x2, y2, x, y);
        }
        fn close(&mut self) {
            self.path.close();
        }
    }

    let face = Face::from_slice(font, 0)?;
    let scale = size / face.units_per_em() as f32;
    let mut pen = Pen {
        path: PathBuilder::new(),
        scale,
        x: 0.0,
        y: 0.0,
    };
    let shaped = shape(&face, text);
    let mut x = 0.0;
    for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
        pen.x = x + pos.x_offset as f32 * scale;
        pen.y = -pos.y_offset as f32 * scale;
        let _ = face.outline_glyph(ttf_parser::GlyphId(info.glyph_id as u16), &mut pen);
        x += pos.x_advance as f32 * scale;
    }
    pen.path.finish()
}

fn shape(face: &Face, text: &str) -> rustybuzz::GlyphBuffer {
    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(text);
    rustybuzz::shape(face, &[], buffer)
}

fn text_width(font: &[u8], text: &str, size: f32) -> f32 {
    let Some(face) = Face::from_slice(font, 0) else {
        return 0.0;
    };
    let units: i32 = shape(&face, text)
        .glyph_positions()
        .iter()
        .map(|pos| pos.x_advance)
        .sum();
    units as f32 * size / face.units_per_em() as f32
}

/// Cuts `text` with an ellipsis if it is wider than the notification allows.
fn fit(font: &[u8], text: &str, size: f32) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text_width(font, &text, size) <= TEXT_MAX {
        return text;
    }
    let chars: Vec<char> = text.chars().collect();
    let cut = |len: usize| {
        let kept: String = chars[..len].iter().collect();
        format!("{}…", kept.trim_end())
    };
    // The longest start that fits. Text gets wider with every character.
    let (mut fits, mut too_long) = (0, chars.len());
    while too_long - fits > 1 {
        let middle = fits + (too_long - fits) / 2;
        if text_width(font, &cut(middle), size) <= TEXT_MAX {
            fits = middle;
        } else {
            too_long = middle;
        }
    }
    cut(fits)
}

/// Breaks `text` between words. The last allowed line is cut if there is more.
fn wrap(font: &[u8], text: &str, size: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut words = text.split_whitespace().peekable();
    while let Some(word) = words.peek() {
        let longer = if line.is_empty() {
            (*word).to_string()
        } else {
            format!("{line} {word}")
        };
        if line.is_empty() || text_width(font, &longer, size) <= TEXT_MAX {
            line = longer;
            words.next();
        } else if lines.len() + 1 < MAX_DETAIL_LINES {
            lines.push(fit(font, &std::mem::take(&mut line), size));
        } else {
            line = format!("{line} {}", words.collect::<Vec<_>>().join(" "));
            break;
        }
    }
    lines.push(fit(font, &line, size));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(art: &ToastArt, motion: Motion) -> Vec<u8> {
        let mut out = vec![0; (art.width() * art.height() * 4) as usize];
        art.draw(motion, &mut out);
        out
    }

    #[test]
    fn saved_clip_names_the_game_when_the_font_can_draw_it() {
        let (title, detail) = saved_clip_text("Hades II", 60_000, 40_265_318);
        assert_eq!(title, "Saved the last 60 s");
        assert_eq!(detail, "Hades II, 38.4 MB");
        assert_eq!(
            saved_clip_text("Işığın Çağrısı", 1, 0).1,
            "Işığın Çağrısı, 0.0 MB"
        );
        assert_eq!(saved_clip_text("原神", 1, 1_048_576).1, "1.0 MB");
        assert_eq!(saved_clip_text(" ", 0, 1_048_576).0, "Saved the last 1 s");
    }

    #[test]
    fn a_clip_that_saved_itself_gets_one_small_line() {
        assert_eq!(automatic_clip_text(1), "1 kill saved");
        assert_eq!(automatic_clip_text(4), "4 kills saved");
        let large = ToastArt::new("4 kills saved", "cs2, 38.4 MB", brand::SIGNAL_RGB, 1.0);
        let small = ToastArt::small("4 kills saved", brand::SIGNAL_RGB, 1.0);
        let area = |art: &ToastArt| art.width() * art.height();
        assert!(area(&small) * 5 < area(&large) * 2);

        let pixels = frame(&small, Motion::REST);
        let has = |(r, g, b): (u8, u8, u8)| pixels.as_chunks::<4>().0.contains(&[b, g, r, 255]);
        assert!(
            has(brand::SIGNAL_RGB) && has(TEXT),
            "the mark and the text fit"
        );
    }

    #[test]
    fn size_follows_the_display_scale_and_long_text_is_wrapped_and_cut() {
        let one = ToastArt::new("Title", "Detail", brand::SIGNAL_RGB, 1.0);
        let two = ToastArt::new("Title", "Detail", brand::SIGNAL_RGB, 2.0);
        assert_eq!(two.height(), one.height() * 2);
        assert!(two.width().abs_diff(one.width() * 2) <= 1);

        let long = "word ".repeat(200);
        let art = ToastArt::new(&long, &long, brand::ERROR_RGB, 1.0);
        assert!(art.width() as f32 <= LARGE.text_left + TEXT_MAX + LARGE.text_right + 1.0);
        assert_eq!(art.height(), one.height() + 2 * LINE_HEIGHT as u32);
        let lines = wrap(DETAIL_FONT, &long, DETAIL_SIZE);
        assert_eq!(lines.len(), MAX_DETAIL_LINES);
        assert!(!lines[1].ends_with('…') && lines[2].ends_with('…'));
        assert!(fit(DETAIL_FONT, &"x".repeat(400), DETAIL_SIZE).ends_with('…'));
        assert_eq!(wrap(DETAIL_FONT, "", DETAIL_SIZE), [""]);
    }

    #[test]
    fn beam_uncovers_the_plate_from_the_right_and_ends_at_rest() {
        let art = ToastArt::new("Title", "Detail", brand::SIGNAL_RGB, 1.0);
        let (w, middle) = (art.width() as usize, art.height() as usize / 2);
        let alpha = |pixels: &[u8], x: usize| pixels[(middle * w + x) * 4 + 3];

        assert!(
            frame(&art, Motion::enter(0.0, false))
                .iter()
                .all(|&v| v == 0)
        );
        let half = Motion {
            reveal: 0.5,
            mark: 0.0,
            alpha: 1.0,
        };
        let half = frame(&art, half);
        assert_eq!(alpha(&half, w / 2 - 4), 0);
        assert_eq!(alpha(&half, w / 2 + 4), 255);

        let rest = frame(&art, Motion::REST);
        assert_eq!(rest[3], 0, "the corner is rounded");
        assert_eq!(frame(&art, Motion::enter(ENTER_MS, false)), rest);
        assert_eq!(frame(&art, Motion::exit(0.0, false)), rest);
        assert!(
            frame(&art, Motion::exit(EXIT_MS, false))
                .iter()
                .all(|&v| v == 0)
        );
    }

    #[test]
    fn reduced_motion_only_fades() {
        let halfway = Motion::enter(FADE_MS / 2.0, true);
        assert_eq!(
            (halfway.reveal, halfway.mark, halfway.alpha),
            (1.0, 1.0, 0.5)
        );
        assert_eq!(Motion::enter(ENTER_MS, true), Motion::REST);
        assert_eq!(Motion::exit(EXIT_MS, true).alpha, 0.0);
    }

    #[test]
    fn colors_stay_premultiplied() {
        let art = ToastArt::new("Title", "Detail", brand::SIGNAL_RGB, 1.5);
        for ms in [0.0, 60.0, 150.0, 260.0, 400.0] {
            for px in frame(&art, Motion::enter(ms, false)).as_chunks::<4>().0 {
                assert!(px[..3].iter().all(|&c| c <= px[3]), "{px:?} at {ms} ms");
            }
        }
    }
}
