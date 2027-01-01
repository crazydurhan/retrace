use std::fmt;
use std::ops::RangeInclusive;

use retrace_core::{AudioCodec, CaptureTarget};
use serde::{Deserialize, Serialize};

use crate::schema::{
    AudioSourceConfig, CURRENT_CONFIG_VERSION, DEFAULT_MARK_HOTKEY, HotkeyConfig, RetraceConfig,
};

/// Permitted replay ring buffer duration in seconds.
pub const DURATION_SECS_RANGE: RangeInclusive<u32> = 15..=600;
/// Permitted replay ring buffer RAM ceiling in MiB.
pub const MAX_MEMORY_MB_RANGE: RangeInclusive<u32> = 128..=8192;
/// Permitted length of a [`crate::SaveLastHotkey`] in seconds.
pub const SAVE_LAST_SECS_RANGE: RangeInclusive<u32> = 5..=600;
/// Maximum number of [`crate::SaveLastHotkey`] entries.
pub const MAX_SAVE_LAST_HOTKEYS: usize = 8;
/// Permitted space for recorded clips in GiB.
pub const MAX_CLIPS_GB_RANGE: RangeInclusive<u32> = 1..=100_000;
/// Permitted size limits of a shared copy in MB, besides `0` for none.
pub const MAX_SHARED_MB_RANGE: std::ops::RangeInclusive<u32> = 5..=10_000;
/// Permitted capture frame rate range in FPS.
pub const FPS_RANGE: RangeInclusive<u32> = 15..=240;
/// Permitted IDR keyframe interval in seconds.
pub const KEYFRAME_INTERVAL_SECS_RANGE: RangeInclusive<u32> = 1..=10;
/// Permitted Constant Quantization Parameter (CQP) range.
pub const CQP_RANGE: RangeInclusive<u8> = 1..=51;
/// Permitted video encoder bitrate range in kbps.
pub const BITRATE_KBPS_RANGE: RangeInclusive<u32> = 1_000..=200_000;
/// Permitted audio encoder bitrate range in kbps.
pub const AUDIO_BITRATE_KBPS_RANGE: RangeInclusive<u32> = 64..=512;
/// Permitted per-source audio gain adjustment in dB.
pub const AUDIO_GAIN_DB_RANGE: RangeInclusive<f32> = -60.0..=24.0;
/// Permitted microphone noise gate threshold range in dBFS.
pub const NOISE_GATE_DB_RANGE: RangeInclusive<f32> = -96.0..=0.0;
/// Maximum number of consecutive B-frames across hardware encoders.
pub const MAX_B_FRAMES: u8 = 4;
/// Maximum Intel oneVPL lookahead depth.
pub const MAX_ONEVPL_LOOKAHEAD_DEPTH: u8 = 100;
/// Maximum HMFT quality-vs-speed slider value.
pub const MAX_HMFT_QUALITY_VS_SPEED: u8 = 100;
/// Permitted scaled output width in pixels (must be even for NV12).
pub const OUTPUT_WIDTH_RANGE: RangeInclusive<u32> = 320..=7680;
/// Permitted scaled output height in pixels (must be even for NV12).
pub const OUTPUT_HEIGHT_RANGE: RangeInclusive<u32> = 240..=4320;
/// Permitted notification pill display duration in milliseconds.
pub const NOTIFICATION_DURATION_MS_RANGE: RangeInclusive<u32> = 500..=10_000;
/// Permitted confirmation chime volume range.
pub const CHIME_VOLUME_RANGE: RangeInclusive<f32> = 0.0..=1.0;

/// Permitted kills in one round for an automatic clip.
pub const MIN_KILLS_RANGE: RangeInclusive<u32> = 1..=5;

const SUPPORTED_AUDIO_SAMPLE_RATES: [u32; 2] = [44_100, 48_000];
const FORBIDDEN_TEMPLATE_CHARS: [char; 10] = ['/', '\\', '<', '>', ':', '"', '|', '?', '*', '\0'];

/// Field-level validation error reported by [`validate_config`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigValidationError {
    /// Dot-separated configuration field path (e.g. `"replay.duration_secs"`).
    pub field: String,
    /// Human-readable description of the constraint violation.
    pub message: String,
}

impl ConfigValidationError {
    /// Constructs a new validation error for `field`.
    pub fn new(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for ConfigValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.message)
    }
}

impl std::error::Error for ConfigValidationError {}

/// Validates every section of `cfg`, returning all discovered constraint violations.
pub fn validate_config(cfg: &RetraceConfig) -> Result<(), Vec<ConfigValidationError>> {
    let mut errors = Vec::new();

    if cfg.version == 0 || cfg.version > CURRENT_CONFIG_VERSION {
        errors.push(ConfigValidationError::new(
            "version",
            format!(
                "unsupported config version {} (supported: 1..={CURRENT_CONFIG_VERSION})",
                cfg.version
            ),
        ));
    }

    validate_general(cfg, &mut errors);
    validate_video(cfg, &mut errors);
    validate_encoder(cfg, &mut errors);
    validate_audio(cfg, &mut errors);
    validate_replay(cfg, &mut errors);
    validate_hotkeys(cfg, &mut errors);
    validate_notifications(cfg, &mut errors);
    validate_auto_clips(cfg, &mut errors);
    validate_space_limits(cfg, &mut errors);

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn validate_auto_clips(cfg: &RetraceConfig, errors: &mut Vec<ConfigValidationError>) {
    let clips = &cfg.auto_clips;
    for (field, kills) in [
        ("auto_clips.cs2_min_kills", clips.cs2_min_kills),
        ("auto_clips.dota2_min_kills", clips.dota2_min_kills),
        ("auto_clips.lol_min_kills", clips.lol_min_kills),
    ] {
        if MIN_KILLS_RANGE.contains(&kills) {
            continue;
        }
        errors.push(ConfigValidationError::new(
            field,
            format!(
                "{kills} kills must be within {}..={}",
                MIN_KILLS_RANGE.start(),
                MIN_KILLS_RANGE.end()
            ),
        ));
    }
}

/// Checks the limits for which `0` is no limit.
fn validate_space_limits(cfg: &RetraceConfig, errors: &mut Vec<ConfigValidationError>) {
    let most = *MAX_CLIPS_GB_RANGE.end();
    for (field, gb) in [
        ("auto_clips.max_gb", cfg.auto_clips.max_gb),
        ("match_recording.max_gb", cfg.match_recording.max_gb),
    ] {
        if gb > most {
            errors.push(ConfigValidationError::new(
                field,
                format!("max_gb {gb} must be within 0..={most}"),
            ));
        }
    }
    let mb = cfg.sharing.max_mb;
    if mb != 0 && !MAX_SHARED_MB_RANGE.contains(&mb) {
        errors.push(ConfigValidationError::new(
            "sharing.max_mb",
            format!("max_mb {mb} must be 0 or within {MAX_SHARED_MB_RANGE:?}"),
        ));
    }
}

fn validate_general(cfg: &RetraceConfig, errors: &mut Vec<ConfigValidationError>) {
    if cfg.general.language.trim().is_empty() {
        errors.push(ConfigValidationError::new(
            "general.language",
            "language code must not be empty",
        ));
    }
}

fn validate_video(cfg: &RetraceConfig, errors: &mut Vec<ConfigValidationError>) {
    if !FPS_RANGE.contains(&cfg.video.fps) {
        errors.push(ConfigValidationError::new(
            "video.fps",
            format!(
                "fps {} must be within {}..={}",
                cfg.video.fps,
                FPS_RANGE.start(),
                FPS_RANGE.end()
            ),
        ));
    }

    match (cfg.video.output_width, cfg.video.output_height) {
        (Some(_), None) => errors.push(ConfigValidationError::new(
            "video.output_height",
            "output_height must be set when output_width is specified",
        )),
        (None, Some(_)) => errors.push(ConfigValidationError::new(
            "video.output_width",
            "output_width must be set when output_height is specified",
        )),
        _ => {}
    }

    if let Some(w) = cfg.video.output_width
        && (!OUTPUT_WIDTH_RANGE.contains(&w) || !w.is_multiple_of(2))
    {
        errors.push(ConfigValidationError::new(
            "video.output_width",
            format!(
                "output_width {w} must be an even integer within {}..={}",
                OUTPUT_WIDTH_RANGE.start(),
                OUTPUT_WIDTH_RANGE.end()
            ),
        ));
    }

    if let Some(h) = cfg.video.output_height
        && (!OUTPUT_HEIGHT_RANGE.contains(&h) || !h.is_multiple_of(2))
    {
        errors.push(ConfigValidationError::new(
            "video.output_height",
            format!(
                "output_height {h} must be an even integer within {}..={}",
                OUTPUT_HEIGHT_RANGE.start(),
                OUTPUT_HEIGHT_RANGE.end()
            ),
        ));
    }

    if let CaptureTarget::MonitorId(ref id) = cfg.video.capture_target
        && id.trim().is_empty()
    {
        errors.push(ConfigValidationError::new(
            "video.capture_target",
            "monitor ID must not be empty",
        ));
    }
}

fn validate_encoder(cfg: &RetraceConfig, errors: &mut Vec<ConfigValidationError>) {
    if !KEYFRAME_INTERVAL_SECS_RANGE.contains(&cfg.encoder.keyframe_interval_secs) {
        errors.push(ConfigValidationError::new(
            "encoder.keyframe_interval_secs",
            format!(
                "keyframe_interval_secs {} must be within {}..={}",
                cfg.encoder.keyframe_interval_secs,
                KEYFRAME_INTERVAL_SECS_RANGE.start(),
                KEYFRAME_INTERVAL_SECS_RANGE.end()
            ),
        ));
    }

    if !CQP_RANGE.contains(&cfg.encoder.cqp) {
        errors.push(ConfigValidationError::new(
            "encoder.cqp",
            format!(
                "cqp {} must be within {}..={}",
                cfg.encoder.cqp,
                CQP_RANGE.start(),
                CQP_RANGE.end()
            ),
        ));
    }

    if !BITRATE_KBPS_RANGE.contains(&cfg.encoder.bitrate_kbps) {
        errors.push(ConfigValidationError::new(
            "encoder.bitrate_kbps",
            format!(
                "bitrate_kbps {} must be within {}..={}",
                cfg.encoder.bitrate_kbps,
                BITRATE_KBPS_RANGE.start(),
                BITRATE_KBPS_RANGE.end()
            ),
        ));
    }

    if let Some(max_bitrate) = cfg.encoder.max_bitrate_kbps {
        if !BITRATE_KBPS_RANGE.contains(&max_bitrate) {
            errors.push(ConfigValidationError::new(
                "encoder.max_bitrate_kbps",
                format!(
                    "max_bitrate_kbps {max_bitrate} must be within {}..={}",
                    BITRATE_KBPS_RANGE.start(),
                    BITRATE_KBPS_RANGE.end()
                ),
            ));
        } else if max_bitrate < cfg.encoder.bitrate_kbps {
            errors.push(ConfigValidationError::new(
                "encoder.max_bitrate_kbps",
                format!(
                    "max_bitrate_kbps ({max_bitrate}) must be >= bitrate_kbps ({})",
                    cfg.encoder.bitrate_kbps
                ),
            ));
        }
    }

    if cfg.encoder.nvenc.b_frames > MAX_B_FRAMES {
        errors.push(ConfigValidationError::new(
            "encoder.nvenc.b_frames",
            format!(
                "b_frames {} must be <= {MAX_B_FRAMES}",
                cfg.encoder.nvenc.b_frames
            ),
        ));
    }

    if cfg.encoder.amf.b_frames > MAX_B_FRAMES {
        errors.push(ConfigValidationError::new(
            "encoder.amf.b_frames",
            format!(
                "b_frames {} must be <= {MAX_B_FRAMES}",
                cfg.encoder.amf.b_frames
            ),
        ));
    }

    if cfg.encoder.onevpl.b_frames > MAX_B_FRAMES {
        errors.push(ConfigValidationError::new(
            "encoder.onevpl.b_frames",
            format!(
                "b_frames {} must be <= {MAX_B_FRAMES}",
                cfg.encoder.onevpl.b_frames
            ),
        ));
    }

    if cfg.encoder.onevpl.lookahead_depth > MAX_ONEVPL_LOOKAHEAD_DEPTH {
        errors.push(ConfigValidationError::new(
            "encoder.onevpl.lookahead_depth",
            format!(
                "lookahead_depth {} must be <= {MAX_ONEVPL_LOOKAHEAD_DEPTH}",
                cfg.encoder.onevpl.lookahead_depth
            ),
        ));
    }

    if cfg.encoder.hmft.b_frames > MAX_B_FRAMES {
        errors.push(ConfigValidationError::new(
            "encoder.hmft.b_frames",
            format!(
                "b_frames {} must be <= {MAX_B_FRAMES}",
                cfg.encoder.hmft.b_frames
            ),
        ));
    }

    if cfg.encoder.hmft.quality_vs_speed > MAX_HMFT_QUALITY_VS_SPEED {
        errors.push(ConfigValidationError::new(
            "encoder.hmft.quality_vs_speed",
            format!(
                "quality_vs_speed {} must be <= {MAX_HMFT_QUALITY_VS_SPEED}",
                cfg.encoder.hmft.quality_vs_speed
            ),
        ));
    }
}

fn validate_audio(cfg: &RetraceConfig, errors: &mut Vec<ConfigValidationError>) {
    if cfg.audio.codec != AudioCodec::Aac {
        errors.push(ConfigValidationError::new(
            "audio.codec",
            format!(
                "unsupported audio codec {:?}: V1 supports AAC-LC only (Opus is planned for V1.1)",
                cfg.audio.codec
            ),
        ));
    }

    if !SUPPORTED_AUDIO_SAMPLE_RATES.contains(&cfg.audio.sample_rate) {
        errors.push(ConfigValidationError::new(
            "audio.sample_rate",
            format!(
                "sample_rate {} must be one of {:?}",
                cfg.audio.sample_rate, SUPPORTED_AUDIO_SAMPLE_RATES
            ),
        ));
    }

    if !AUDIO_BITRATE_KBPS_RANGE.contains(&cfg.audio.bitrate_kbps) {
        errors.push(ConfigValidationError::new(
            "audio.bitrate_kbps",
            format!(
                "bitrate_kbps {} must be within {}..={}",
                cfg.audio.bitrate_kbps,
                AUDIO_BITRATE_KBPS_RANGE.start(),
                AUDIO_BITRATE_KBPS_RANGE.end()
            ),
        ));
    }

    let mut excluded_desktop_loopback_count = 0usize;

    for (idx, source) in cfg.audio.sources.iter().enumerate() {
        let gain_db = source.gain_db();
        if !gain_db.is_finite() || !AUDIO_GAIN_DB_RANGE.contains(&gain_db) {
            errors.push(ConfigValidationError::new(
                format!("audio.sources[{idx}].gain_db"),
                format!(
                    "gain_db {gain_db} must be a finite value within {}..={}",
                    AUDIO_GAIN_DB_RANGE.start(),
                    AUDIO_GAIN_DB_RANGE.end()
                ),
            ));
        }

        match source {
            AudioSourceConfig::DesktopLoopback {
                exclude_process_name,
                ..
            } => {
                if let Some(proc_name) = exclude_process_name {
                    if proc_name.trim().is_empty() {
                        errors.push(ConfigValidationError::new(
                            format!("audio.sources[{idx}].exclude_process_name"),
                            "exclude_process_name must not be blank when present",
                        ));
                    } else {
                        excluded_desktop_loopback_count += 1;
                    }
                }
            }
            AudioSourceConfig::Microphone { noise_gate_db, .. } => {
                if let Some(gate_db) = noise_gate_db
                    && (!gate_db.is_finite() || !NOISE_GATE_DB_RANGE.contains(gate_db))
                {
                    errors.push(ConfigValidationError::new(
                        format!("audio.sources[{idx}].noise_gate_db"),
                        format!(
                            "noise_gate_db {gate_db} must be a finite value within {}..={}",
                            NOISE_GATE_DB_RANGE.start(),
                            NOISE_GATE_DB_RANGE.end()
                        ),
                    ));
                }
            }
            AudioSourceConfig::AppProcessInclude { process_name, .. } => {
                if process_name.trim().is_empty() {
                    errors.push(ConfigValidationError::new(
                        format!("audio.sources[{idx}].process_name"),
                        "process_name must not be empty",
                    ));
                }
            }
        }
    }

    if excluded_desktop_loopback_count > 1 {
        errors.push(ConfigValidationError::new(
            "audio.sources",
            format!(
                "at most 1 DesktopLoopback source may specify exclude_process_name \
                 (found {excluded_desktop_loopback_count})"
            ),
        ));
    }
}

fn validate_replay(cfg: &RetraceConfig, errors: &mut Vec<ConfigValidationError>) {
    if !DURATION_SECS_RANGE.contains(&cfg.replay.duration_secs) {
        errors.push(ConfigValidationError::new(
            "replay.duration_secs",
            format!(
                "duration_secs {} must be within {}..={}",
                cfg.replay.duration_secs,
                DURATION_SECS_RANGE.start(),
                DURATION_SECS_RANGE.end()
            ),
        ));
    }

    if !MAX_MEMORY_MB_RANGE.contains(&cfg.replay.max_memory_mb) {
        errors.push(ConfigValidationError::new(
            "replay.max_memory_mb",
            format!(
                "max_memory_mb {} must be within {}..={}",
                cfg.replay.max_memory_mb,
                MAX_MEMORY_MB_RANGE.start(),
                MAX_MEMORY_MB_RANGE.end()
            ),
        ));
    }

    if let Some(gb) = cfg.replay.max_clips_gb
        && !MAX_CLIPS_GB_RANGE.contains(&gb)
    {
        errors.push(ConfigValidationError::new(
            "replay.max_clips_gb",
            format!(
                "max_clips_gb {gb} must be within {}..={}",
                MAX_CLIPS_GB_RANGE.start(),
                MAX_CLIPS_GB_RANGE.end()
            ),
        ));
    }

    let output_dir_str = cfg.replay.output_dir.to_string_lossy();
    if cfg.replay.output_dir.as_os_str().is_empty()
        || output_dir_str.trim().is_empty()
        || output_dir_str.contains('\0')
    {
        errors.push(ConfigValidationError::new(
            "replay.output_dir",
            "output_dir must be a non-empty valid directory path",
        ));
    } else if cfg.replay.output_dir.exists() && !cfg.replay.output_dir.is_dir() {
        errors.push(ConfigValidationError::new(
            "replay.output_dir",
            format!(
                "output_dir '{}' exists and is not a directory",
                cfg.replay.output_dir.display()
            ),
        ));
    }

    let template = cfg.replay.filename_template.trim();
    if template.is_empty() {
        errors.push(ConfigValidationError::new(
            "replay.filename_template",
            "filename_template must not be empty",
        ));
    } else if template.contains("..")
        || template
            .chars()
            .any(|c| FORBIDDEN_TEMPLATE_CHARS.contains(&c))
    {
        errors.push(ConfigValidationError::new(
            "replay.filename_template",
            "filename_template must not contain path separators, '..', or forbidden filename characters",
        ));
    }
}

fn validate_hotkeys(cfg: &RetraceConfig, errors: &mut Vec<ConfigValidationError>) {
    let save_norm = match parse_and_canonicalize_hotkey(&cfg.hotkeys.save_replay) {
        Ok(norm) => Some(norm),
        Err(msg) => {
            errors.push(ConfigValidationError::new("hotkeys.save_replay", msg));
            None
        }
    };

    let mut toggle_buf_norm = None;
    if let Some(ref toggle) = cfg.hotkeys.toggle_buffer {
        match parse_and_canonicalize_hotkey(toggle) {
            Ok(norm) => {
                if save_norm.as_deref() == Some(norm.as_str()) {
                    errors.push(ConfigValidationError::new(
                        "hotkeys.toggle_buffer",
                        "toggle_buffer hotkey conflicts with hotkeys.save_replay",
                    ));
                } else {
                    toggle_buf_norm = Some(norm);
                }
            }
            Err(msg) => {
                errors.push(ConfigValidationError::new("hotkeys.toggle_buffer", msg));
            }
        }
    }

    let mut mute_norm = None;
    if let Some(ref mute) = cfg.hotkeys.toggle_mic_mute {
        match parse_and_canonicalize_hotkey(mute) {
            Ok(norm) => {
                if save_norm.as_deref() == Some(norm.as_str())
                    || toggle_buf_norm.as_deref() == Some(norm.as_str())
                {
                    errors.push(ConfigValidationError::new(
                        "hotkeys.toggle_mic_mute",
                        "toggle_mic_mute hotkey conflicts with another bound hotkey",
                    ));
                } else {
                    mute_norm = Some(norm);
                }
            }
            Err(msg) => {
                errors.push(ConfigValidationError::new("hotkeys.toggle_mic_mute", msg));
            }
        }
    }

    if cfg.hotkeys.save_last.len() > MAX_SAVE_LAST_HOTKEYS {
        errors.push(ConfigValidationError::new(
            "hotkeys.save_last",
            format!("at most {MAX_SAVE_LAST_HOTKEYS} save_last hotkeys are supported"),
        ));
    }
    let mut taken: Vec<String> = [save_norm, toggle_buf_norm, mute_norm]
        .into_iter()
        .flatten()
        .collect();
    let mut lengths = Vec::new();
    for entry in &cfg.hotkeys.save_last {
        let field = format!("hotkeys.save_last.{}", entry.secs);
        if !SAVE_LAST_SECS_RANGE.contains(&entry.secs) {
            errors.push(ConfigValidationError::new(
                field.as_str(),
                format!(
                    "{} seconds must be within {}..={}",
                    entry.secs,
                    SAVE_LAST_SECS_RANGE.start(),
                    SAVE_LAST_SECS_RANGE.end()
                ),
            ));
        }
        if lengths.contains(&entry.secs) {
            errors.push(ConfigValidationError::new(
                field.as_str(),
                format!("{} seconds has more than one hotkey", entry.secs),
            ));
        }
        lengths.push(entry.secs);
        match parse_and_canonicalize_hotkey(&entry.hotkey) {
            Ok(norm) if taken.contains(&norm) => errors.push(ConfigValidationError::new(
                field,
                format!("{} is already used by another hotkey", entry.hotkey.trim()),
            )),
            Ok(norm) => taken.push(norm),
            Err(msg) => errors.push(ConfigValidationError::new(field, msg)),
        }
    }
    validate_mark_hotkey(&cfg.hotkeys, errors);
}

fn validate_notifications(cfg: &RetraceConfig, errors: &mut Vec<ConfigValidationError>) {
    if !NOTIFICATION_DURATION_MS_RANGE.contains(&cfg.notifications.duration_ms) {
        errors.push(ConfigValidationError::new(
            "notifications.duration_ms",
            format!(
                "duration_ms {} must be within {}..={}",
                cfg.notifications.duration_ms,
                NOTIFICATION_DURATION_MS_RANGE.start(),
                NOTIFICATION_DURATION_MS_RANGE.end()
            ),
        ));
    }

    let vol = cfg.notifications.chime_volume;
    if !vol.is_finite() || !CHIME_VOLUME_RANGE.contains(&vol) {
        errors.push(ConfigValidationError::new(
            "notifications.chime_volume",
            format!(
                "chime_volume {vol} must be a finite value within {}..={}",
                CHIME_VOLUME_RANGE.start(),
                CHIME_VOLUME_RANGE.end()
            ),
        ));
    }
}

fn validate_mark_hotkey(hotkeys: &HotkeyConfig, errors: &mut Vec<ConfigValidationError>) {
    let mark = hotkeys.mark_moment.trim();
    if mark.is_empty() {
        return;
    }
    if let Err(msg) = parse_and_canonicalize_hotkey(mark) {
        errors.push(ConfigValidationError::new("hotkeys.mark_moment", msg));
    } else if mark != DEFAULT_MARK_HOTKEY && is_mark_hotkey_taken(hotkeys) {
        errors.push(ConfigValidationError::new(
            "hotkeys.mark_moment",
            format!("{mark} is already used by another hotkey"),
        ));
    }
}

/// Whether another hotkey has the same keys as the one for marking a moment.
pub(crate) fn is_mark_hotkey_taken(hotkeys: &HotkeyConfig) -> bool {
    let Ok(mark) = parse_and_canonicalize_hotkey(&hotkeys.mark_moment) else {
        return false;
    };
    let others = [&hotkeys.toggle_buffer, &hotkeys.toggle_mic_mute];
    others
        .into_iter()
        .flatten()
        .chain([&hotkeys.save_replay])
        .chain(hotkeys.save_last.iter().map(|entry| &entry.hotkey))
        .any(|other| parse_and_canonicalize_hotkey(other).is_ok_and(|other| other == mark))
}

/// Validates hotkey chord syntax using the exact rules enforced by `retrace-engine`'s
/// `parse_hotkey_chord`, and returns a canonical string with sorted modifier tokens so
/// reordered chords (e.g. `"Shift+Ctrl+F10"` vs `"Ctrl+Shift+F10"`) and aliases compare equal.
fn parse_and_canonicalize_hotkey(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("hotkey chord must not be empty".to_string());
    }

    let mut modifiers: Vec<&'static str> = Vec::with_capacity(4);
    let mut primary: Option<String> = None;

    for raw_token in trimmed.split('+') {
        let token = raw_token.trim();
        if token.is_empty() {
            return Err(format!("hotkey chord '{raw}' contains an empty token"));
        }

        let upper = token.to_ascii_uppercase();
        match upper.as_str() {
            "ALT" => {
                if !modifiers.contains(&"alt") {
                    modifiers.push("alt");
                }
            }
            "CTRL" | "CONTROL" => {
                if !modifiers.contains(&"ctrl") {
                    modifiers.push("ctrl");
                }
            }
            "SHIFT" => {
                if !modifiers.contains(&"shift") {
                    modifiers.push("shift");
                }
            }
            "WIN" | "SUPER" | "META" => {
                if !modifiers.contains(&"win") {
                    modifiers.push("win");
                }
            }
            _ => {
                if primary.is_some() {
                    return Err(format!(
                        "hotkey chord '{raw}' specifies more than one primary key"
                    ));
                }
                primary = Some(canonical_primary_key(&upper, raw)?);
            }
        }
    }

    let Some(primary_key) = primary else {
        return Err(format!(
            "hotkey chord '{raw}' must include a non-modifier primary key"
        ));
    };

    modifiers.sort_unstable();
    let mut parts = Vec::with_capacity(modifiers.len() + 1);
    parts.extend(modifiers.into_iter().map(str::to_string));
    parts.push(primary_key);
    Ok(parts.join("+"))
}

fn canonical_primary_key(upper: &str, original: &str) -> Result<String, String> {
    // Function keys F1..=F24.
    if let Some(num_str) = upper.strip_prefix('F')
        && !num_str.is_empty()
        && num_str.bytes().all(|b| b.is_ascii_digit())
    {
        let num = num_str
            .parse::<u8>()
            .map_err(|_| format!("invalid function key '{upper}' in hotkey '{original}'"))?;
        if (1..=24).contains(&num) {
            return Ok(format!("f{num}"));
        }
        return Err(format!(
            "function key '{upper}' out of supported range F1..=F24 in hotkey '{original}'"
        ));
    }

    // Numpad digits NUM0..=NUM9 or NUMPAD0..=NUMPAD9.
    if let Some(num_str) = upper
        .strip_prefix("NUMPAD")
        .or_else(|| upper.strip_prefix("NUM"))
        && num_str.len() == 1
        && let Some(d) = num_str.chars().next().and_then(|c| c.to_digit(10))
    {
        return Ok(format!("numpad{d}"));
    }

    // Single ASCII letter or digit.
    if upper.len() == 1 {
        let ch = upper.chars().next().expect("len == 1");
        if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
            return Ok(ch.to_ascii_lowercase().to_string());
        }
    }

    let named = match upper {
        "SPACE" => "space",
        "ENTER" | "RETURN" => "enter",
        "TAB" => "tab",
        "ESC" | "ESCAPE" => "escape",
        "BACKSPACE" | "BKSP" => "backspace",
        "INSERT" | "INS" => "insert",
        "DELETE" | "DEL" => "delete",
        "HOME" => "home",
        "END" => "end",
        "PAGEUP" | "PGUP" => "pageup",
        "PAGEDOWN" | "PGDN" => "pagedown",
        "UP" => "up",
        "DOWN" => "down",
        "LEFT" => "left",
        "RIGHT" => "right",
        "PRINTSCREEN" | "PRTSC" | "SNAPSHOT" => "printscreen",
        "SCROLLLOCK" | "SCRLK" => "scrolllock",
        "PAUSE" => "pause",
        "MINUS" | "-" => "minus",
        "EQUAL" | "EQUALS" | "=" => "equal",
        "BRACKETLEFT" | "[" => "bracketleft",
        "BRACKETRIGHT" | "]" => "bracketright",
        "BACKSLASH" | "\\" => "backslash",
        "SEMICOLON" | ";" => "semicolon",
        "QUOTE" | "APOSTROPHE" | "'" => "quote",
        "COMMA" | "," => "comma",
        "PERIOD" | "." => "period",
        "SLASH" | "/" => "slash",
        "GRAVE" | "BACKQUOTE" | "`" | "~" => "grave",
        "NUMPADADD" | "ADD" => "numpadadd",
        "NUMPADSUBTRACT" | "SUBTRACT" => "numpadsubtract",
        "NUMPADMULTIPLY" | "MULTIPLY" => "numpadmultiply",
        "NUMPADDIVIDE" | "DIVIDE" => "numpaddivide",
        "NUMPADDECIMAL" | "DECIMAL" => "numpaddecimal",
        _ => {
            return Err(format!("unrecognized key '{upper}' in hotkey '{original}'"));
        }
    };

    Ok(named.to_string())
}
