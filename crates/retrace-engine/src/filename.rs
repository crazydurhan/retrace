//! Clip filename rendering and
//! deduplication (`_2`, `_3`, ...).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use chrono::NaiveDateTime;
use retrace_core::{ContainerFormat, sanitize_file_name, sanitize_filename_component};
use retrace_media::TEMP_FILE_SUFFIX;

/// Fallback application label when the foreground process name is unavailable or blank after
/// sanitization.
pub const FALLBACK_APP_NAME: &str = "Desktop";

/// Returns `true` when `process_name` (without extension) is one of Retrace's own executables.
pub fn is_retrace_process(process_name: &str) -> bool {
    ["retrace-ui", "retrace-engine"]
        .iter()
        .any(|own| process_name.eq_ignore_ascii_case(own))
}

/// Fallback filename stem when an entire rendered template becomes empty after sanitization.
const FALLBACK_CLIP_STEM: &str = "retrace_clip";

/// Maximum length in Unicode scalar values for a complete filename stem (excluding extension).
const MAX_STEM_CHARS: usize = 180;

/// Renders a sanitized clip filename (including container extension) from `template`, `app_name`,
/// `container`, and `timestamp`.
///
/// Supported placeholders in `template`:
/// - `{date}` -> `YYYY-MM-DD`
/// - `{time}` -> `HH-MM-SS`
/// - `{app}` -> sanitized active application name (or [`FALLBACK_APP_NAME`] if empty)
pub fn render_clip_filename(
    template: &str,
    app_name: &str,
    container: ContainerFormat,
    timestamp: NaiveDateTime,
) -> String {
    let stem = render_clip_stem(template, app_name, timestamp);
    format!("{stem}.{}", container.extension())
}

/// Renders only the sanitized filename stem (without `.mp4`/`.mkv` extension).
pub fn render_clip_stem(template: &str, app_name: &str, timestamp: NaiveDateTime) -> String {
    let date_str = timestamp.format("%Y-%m-%d").to_string();
    let time_str = timestamp.format("%H-%M-%S").to_string();

    let clean_app = sanitize_filename_component(app_name);
    let app_label = if clean_app.is_empty() {
        FALLBACK_APP_NAME
    } else {
        clean_app.as_str()
    };

    let effective_template = if template.trim().is_empty() {
        "{date}_{time}_{app}"
    } else {
        template
    };

    let rendered = effective_template
        .replace("{date}", &date_str)
        .replace("{time}", &time_str)
        .replace("{app}", app_label);

    let stem = sanitize_file_name(&rendered, MAX_STEM_CHARS);
    if stem.is_empty() {
        format!("{date_str}_{time_str}_{FALLBACK_CLIP_STEM}")
    } else {
        stem
    }
}

/// Computes a non-colliding destination clip path inside `output_dir`, appending `_2`, `_3`, ...
/// whenever a file (or active `.retrace.tmp` staging file) already exists at that path.
pub fn unique_clip_path(
    output_dir: &Path,
    template: &str,
    app_name: &str,
    container: ContainerFormat,
    timestamp: NaiveDateTime,
) -> PathBuf {
    let base_stem = render_clip_stem(template, app_name, timestamp);
    let ext = container.extension();

    let mut suffix: u32 = 1;
    loop {
        let candidate_name = if suffix == 1 {
            format!("{base_stem}.{ext}")
        } else {
            format!("{base_stem}_{suffix}.{ext}")
        };
        let candidate = output_dir.join(&candidate_name);

        let mut tmp_name = OsString::from(&candidate_name);
        tmp_name.push(TEMP_FILE_SUFFIX);
        let tmp_candidate = output_dir.join(tmp_name);

        if !candidate.exists() && !tmp_candidate.exists() {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}
