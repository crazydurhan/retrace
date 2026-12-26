//! Cross-platform clip filename rendering, strict Windows NTFS sanitization, and atomic
//! deduplication (`_2`, `_3`, ...).

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use chrono::NaiveDateTime;
use retrace_core::ContainerFormat;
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

/// Maximum length in Unicode scalar values for a single sanitized component.
const MAX_COMPONENT_CHARS: usize = 96;

/// Maximum length in Unicode scalar values for a complete filename stem (excluding extension).
const MAX_STEM_CHARS: usize = 180;

/// Characters forbidden in filenames on Windows NTFS/FAT filesystems.
const WINDOWS_FORBIDDEN_CHARS: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

/// Case-insensitive Windows DOS reserved device names (disallowed even with extensions).
const WINDOWS_RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Sanitizes an arbitrary string (such as an active application name or rendered template stem)
/// so it is safe on Windows NTFS, macOS, and Linux filesystems.
///
/// - Strips Windows forbidden characters (`<>:"/\|?*`) and all control characters (`0x00..=0x1F`,
///   `0x7F`, and Unicode control characters).
/// - Collapses repeated ASCII whitespace into single spaces and trims leading/trailing whitespace
///   and trailing dots (`.`).
/// - Neutralizes Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1..=9`,
///   `LPT1..=9`, including forms with dot-separated suffixes like `NUL.txt`) by prefixing `_`.
/// - Caps length to 96 Unicode scalar values.
pub fn sanitize_filename_component(raw: &str) -> String {
    sanitize_with_limit(raw, MAX_COMPONENT_CHARS)
}

fn sanitize_with_limit(raw: &str, max_chars: usize) -> String {
    let mut cleaned = String::with_capacity(raw.len().min(max_chars));
    let mut prev_was_space = false;

    for ch in raw.chars() {
        if ch.is_control() || WINDOWS_FORBIDDEN_CHARS.contains(&ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_was_space && !cleaned.is_empty() {
                cleaned.push(' ');
                prev_was_space = true;
            }
            continue;
        }
        prev_was_space = false;
        cleaned.push(ch);
    }

    // Remove any path traversal sequences (`..`) that could remain after stripping separators.
    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", ".");
    }

    // Truncate cleanly on a UTF-8 char boundary.
    if cleaned.chars().count() > max_chars {
        cleaned = cleaned.chars().take(max_chars).collect();
    }

    // Trim leading whitespace/dots and trailing whitespace/dots (Windows forbids trailing `.` or ` `).
    let trimmed = cleaned
        .trim_start_matches([' ', '.'])
        .trim_end_matches([' ', '.'])
        .to_string();

    if trimmed.is_empty() {
        return String::new();
    }

    if is_windows_reserved_name(&trimmed) {
        format!("_{trimmed}")
    } else {
        trimmed
    }
}

/// Returns `true` if `name` (or its stem before the first `.`) matches a Windows reserved
/// DOS device name (case-insensitive).
pub fn is_windows_reserved_name(name: &str) -> bool {
    let base = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    WINDOWS_RESERVED_NAMES.contains(&base.as_str())
}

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

    let stem = sanitize_with_limit(&rendered, MAX_STEM_CHARS);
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
    let empty = HashSet::new();
    unique_clip_path_avoiding(output_dir, template, app_name, container, timestamp, &empty)
}

/// Same as [`unique_clip_path`], additionally avoiding any in-flight paths present in `reserved`.
pub fn unique_clip_path_avoiding(
    output_dir: &Path,
    template: &str,
    app_name: &str,
    container: ContainerFormat,
    timestamp: NaiveDateTime,
    reserved: &HashSet<PathBuf>,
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

        if !candidate.exists() && !tmp_candidate.exists() && !reserved.contains(&candidate) {
            return candidate;
        }
        suffix = suffix.saturating_add(1);
    }
}
