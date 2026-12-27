//! Names that every file system accepts, strict enough for Windows.

/// Maximum length in Unicode scalar values for a single sanitized component.
const MAX_COMPONENT_CHARS: usize = 96;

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
    sanitize_file_name(raw, MAX_COMPONENT_CHARS)
}

/// [`sanitize_filename_component`] with another limit on the length.
pub fn sanitize_file_name(raw: &str, max_chars: usize) -> String {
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
