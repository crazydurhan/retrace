//! Retrace configuration schema, validation, and atomic TOML persistence.

pub mod schema;
pub mod store;
pub mod validate;

pub use schema::{
    AccentColor, AmfOptions, AmfQualityPreset, AmfUsage, AudioConfig, AudioMode, AudioSourceConfig,
    AutoClipsConfig, CURRENT_CONFIG_VERSION, ClipsLayout, CornerRadiusStyle, EncoderConfig,
    GeneralConfig, HmftOptions, HotkeyConfig, InstallUpdates, MAX_AUDIO_TRACKS,
    MatchRecordingConfig, NotificationConfig, NotificationCorner, NvencMultipass, NvencOptions,
    NvencPreset, NvencTuning, OneVplOptions, OneVplRateControl, OneVplTargetUsage, ReplayConfig,
    RetraceConfig, SaveLastHotkey, SettingsMode, SharingConfig, ThemePreset, UiConfig, UiDensity,
    VideoConfig, VideoProfile, default_config_path, default_output_dir, fallback_output_dirs,
};
pub use store::{ConfigError, ConfigLoadStatus, ConfigStore};
pub use validate::{
    AUDIO_BITRATE_KBPS_RANGE, AUDIO_GAIN_DB_RANGE, BITRATE_KBPS_RANGE, CHIME_VOLUME_RANGE,
    CQP_RANGE, ConfigValidationError, DURATION_SECS_RANGE, FPS_RANGE, KEYFRAME_INTERVAL_SECS_RANGE,
    MAX_B_FRAMES, MAX_CLIPS_GB_RANGE, MAX_HMFT_QUALITY_VS_SPEED, MAX_MEMORY_MB_RANGE,
    MAX_ONEVPL_LOOKAHEAD_DEPTH, MAX_SAVE_LAST_HOTKEYS, MAX_SHARED_MB_RANGE, MIN_KILLS_RANGE,
    NOISE_GATE_DB_RANGE, NOTIFICATION_DURATION_MS_RANGE, OUTPUT_HEIGHT_RANGE, OUTPUT_WIDTH_RANGE,
    SAVE_LAST_SECS_RANGE, validate_config,
};
