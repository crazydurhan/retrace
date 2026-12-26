//! Rasterizes the Retrace mark for the tray icon and the corner notification.
//!
//! The geometry matches `crates/retrace-ui/assets/mark.svg`, drawn on a 64×64 grid: three scan
//! bars joined by return strokes, with a colored end on the last bar that carries the status.

/// Window color of the interface, used behind the mark.
pub(crate) const PLATE_RGB: (u8, u8, u8) = (0x1f, 0x26, 0x25);
/// Color of the bars.
pub(crate) const BAR_RGB: (u8, u8, u8) = (0xe6, 0xe9, 0xe1);
/// Recording held in memory.
pub(crate) const SIGNAL_RGB: (u8, u8, u8) = (0xf2, 0xc2, 0x30);
/// Something needs attention.
pub(crate) const WARNING_RGB: (u8, u8, u8) = (0xe8, 0x6e, 0x3c);
/// Something failed.
pub(crate) const ERROR_RGB: (u8, u8, u8) = (0xe0, 0x54, 0x48);
/// Recording is off.
pub(crate) const IDLE_RGB: (u8, u8, u8) = (0x7d, 0x87, 0x81);

/// Side of the grid the mark is drawn on.
const GRID: f32 = 64.0;
/// Samples per pixel along each axis.
const SAMPLES: usize = 4;

/// How much of one pixel the mark covers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MarkCoverage {
    /// Share covered by the bars and return strokes.
    pub bars: f32,
    /// Share covered by the colored end.
    pub end: f32,
}

/// Coverage of the pixel at `(x, y)` when the mark is drawn `size` pixels square at the origin.
pub(crate) fn mark_coverage(x: f32, y: f32, size: f32) -> MarkCoverage {
    let mut bars = 0u32;
    let mut end = 0u32;
    for sy in 0..SAMPLES {
        for sx in 0..SAMPLES {
            let offset = |s: usize| (s as f32 + 0.5) / SAMPLES as f32;
            let gx = (x + offset(sx)) * GRID / size;
            let gy = (y + offset(sy)) * GRID / size;
            if is_end(gx, gy) {
                end += 1;
            } else if is_bar(gx, gy) {
                bars += 1;
            }
        }
    }
    let total = (SAMPLES * SAMPLES) as f32;
    MarkCoverage {
        bars: bars as f32 / total,
        end: end as f32 / total,
    }
}

fn is_end(x: f32, y: f32) -> bool {
    (28.0..39.0).contains(&x) && (46.5..55.5).contains(&y)
}

fn is_bar(x: f32, y: f32) -> bool {
    let full_bar =
        (6.0..58.0).contains(&x) && ((8.5..17.5).contains(&y) || (27.5..36.5).contains(&y));
    let last_bar = (6.0..28.0).contains(&x) && (46.5..55.5).contains(&y);
    let stroke = [17.5, 36.5].iter().any(|top| {
        let t = (y - top) / 10.0;
        (0.0..1.0).contains(&t) && (50.0 - 44.0 * t..58.0 - 44.0 * t).contains(&x)
    });
    full_bar || last_bar || stroke
}

/// Blends `over` onto `base` by `amount` (`0.0..=1.0`).
pub(crate) fn blend(base: [f32; 3], over: (u8, u8, u8), amount: f32) -> [f32; 3] {
    let over = [f32::from(over.0), f32::from(over.1), f32::from(over.2)];
    std::array::from_fn(|i| base[i] + (over[i] - base[i]) * amount)
}

/// Color tuple as blendable channels.
pub(crate) fn channels(rgb: (u8, u8, u8)) -> [f32; 3] {
    [f32::from(rgb.0), f32::from(rgb.1), f32::from(rgb.2)]
}

/// Coverage of the pixel centered on `(px, py)` by a `w`×`h` plate with rounded corners.
pub(crate) fn plate_coverage(px: f32, py: f32, w: f32, h: f32, radius: f32) -> f32 {
    let dx = (px - w * 0.5).abs() - (w * 0.5 - radius);
    let dy = (py - h * 0.5).abs() - (h * 0.5 - radius);
    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
    (0.5 - (outside + dx.max(dy).min(0.0) - radius)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_places_bars_end_and_gaps() {
        let at = |x: f32, y: f32| mark_coverage(x, y, GRID);
        assert_eq!(
            at(30.0, 12.0),
            MarkCoverage {
                bars: 1.0,
                end: 0.0
            }
        );
        assert_eq!(
            at(33.0, 50.0),
            MarkCoverage {
                bars: 0.0,
                end: 1.0
            }
        );
        assert_eq!(
            at(50.0, 50.0),
            MarkCoverage {
                bars: 0.0,
                end: 0.0
            }
        );
        assert_eq!(at(32.0, 22.0).bars, 1.0, "return stroke crosses the middle");
        assert_eq!(
            at(0.0, 0.0),
            MarkCoverage {
                bars: 0.0,
                end: 0.0
            }
        );
    }
}
