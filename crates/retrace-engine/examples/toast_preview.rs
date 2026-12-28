//! Writes the corner notification to stdout as raw BGRA video on a flat background, 60 frames per
//! second. The size is printed to stderr. Arguments: display scale, title, detail (empty for the
//! small notification), accent (`saved`, `warning`, or `error`).

use std::io::Write;

use retrace_engine::toast_art::{ENTER_MS, EXIT_MS, Motion, ToastArt};
use retrace_engine::toast_pill::PillAccent;

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize, default: &'static str| args.get(i).map_or(default, String::as_str);
    let accent = match arg(3, "saved") {
        "warning" => PillAccent::Warning,
        "error" => PillAccent::Error,
        _ => PillAccent::Success,
    };
    let scale = arg(0, "1").parse().unwrap_or(1.0);
    let title = arg(1, "Saved the last 60 s");
    let art = match arg(2, "Hades II, 38.4 MB") {
        "" => ToastArt::small(title, accent.rgb(), scale),
        detail => ToastArt::new(title, detail, accent.rgb(), scale),
    };
    eprintln!("{}x{}", art.width(), art.height());

    const HOLD_MS: f32 = 1_800.0;
    let leave = ENTER_MS + HOLD_MS;
    let mut frame = vec![0; (art.width() * art.height() * 4) as usize];
    let mut out = std::io::stdout().lock();
    for i in 0..((leave + EXIT_MS) * 0.06) as u32 + 2 {
        let ms = i as f32 / 0.06;
        let motion = if ms < leave {
            Motion::enter(ms, false)
        } else {
            Motion::exit(ms - leave, false)
        };
        art.draw(motion, &mut frame);
        out.write_all(&frame)?;
    }
    Ok(())
}
