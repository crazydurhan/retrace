use std::path::PathBuf;

use retrace_config::{
    AmfOptions, AmfQualityPreset, AmfUsage, AudioConfig, AudioMode, AudioSourceConfig,
    CURRENT_CONFIG_VERSION, ConfigError, ConfigLoadStatus, ConfigStore, EncoderConfig, HmftOptions,
    MAX_AUDIO_TRACKS, NotificationCorner, NvencMultipass, NvencOptions, NvencPreset, NvencTuning,
    OneVplOptions, OneVplRateControl, OneVplTargetUsage, RetraceConfig, SettingsMode, VideoProfile,
    default_config_path, default_output_dir, validate_config,
};
use retrace_core::{
    AudioCodec, CaptureTarget, ContainerFormat, EncoderBackendKind, RateControl, RetraceError,
    VideoCodec,
};

#[test]
fn default_config_matches_spec_and_validates() {
    let cfg = RetraceConfig::default();
    assert_eq!(cfg.version, CURRENT_CONFIG_VERSION);
    assert_eq!(cfg.version, 1);
    assert_eq!(cfg.settings_mode, SettingsMode::Simple);
    assert!(!cfg.general.start_with_windows);
    assert_eq!(cfg.video.fps, 60);
    assert_eq!(cfg.video.capture_target, CaptureTarget::PrimaryMonitor);
    assert_eq!(cfg.encoder.codec, VideoCodec::Hevc);
    assert_eq!(cfg.encoder.rate_control, RateControl::Cqp);
    assert_eq!(cfg.encoder.cqp, 20);
    assert_eq!(cfg.encoder.keyframe_interval_secs, 2);
    assert_eq!(cfg.audio.mode, AudioMode::SingleMix);
    assert_eq!(cfg.audio.codec, AudioCodec::Aac);
    assert_eq!(cfg.audio.sample_rate, 48_000);
    assert_eq!(cfg.audio.bitrate_kbps, 192);
    assert_eq!(cfg.audio.sources.len(), 2);
    assert_eq!(cfg.replay.duration_secs, 60);
    assert_eq!(cfg.replay.max_memory_mb, 1024);
    assert_eq!(cfg.replay.container, ContainerFormat::Fmp4);
    assert_eq!(cfg.hotkeys.save_replay, "Ctrl+Alt+R");
    assert_eq!(cfg.notifications.corner, NotificationCorner::TopRight);
    assert!(cfg.notifications.chime_enabled);
    assert!(validate_config(&cfg).is_ok());

    assert!(!default_output_dir().as_os_str().is_empty());
    assert!(default_config_path().ends_with("config.toml"));
}

#[test]
fn validate_rejects_zero_duration_low_ram_and_empty_hotkey() {
    let mut cfg = RetraceConfig::default();
    cfg.replay.duration_secs = 0;
    cfg.replay.max_memory_mb = 8;
    cfg.hotkeys.save_replay.clear();
    let errs = validate_config(&cfg).unwrap_err();
    assert!(errs.iter().any(|e| e.field == "replay.duration_secs"));
    assert!(errs.iter().any(|e| e.field == "replay.max_memory_mb"));
    assert!(errs.iter().any(|e| e.field == "hotkeys.save_replay"));
}

#[test]
fn corrupt_toml_creates_backup_and_returns_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let corrupt_contents = "not valid = [toml";
    std::fs::write(&path, corrupt_contents).unwrap();

    let (cfg, status) = ConfigStore::load_or_default(&path).unwrap();
    assert_eq!(status, ConfigLoadStatus::RecoveredFromCorrupt);
    let backup = dir.path().join("config.toml.bak");
    assert_eq!(backup, ConfigStore::backup_path_for(&path));
    assert!(backup.exists());
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), corrupt_contents);
    assert_eq!(cfg.replay.duration_secs, 60);

    // Subsequent load succeeds cleanly with restored defaults and keeps the original backup intact.
    let (reloaded, status2) = ConfigStore::load_or_default(&path).unwrap();
    assert_eq!(status2, ConfigLoadStatus::Loaded);
    assert_eq!(reloaded, cfg);
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), corrupt_contents);
}

#[test]
fn validate_checks_all_exact_numeric_bounds() {
    let assert_field_err = |cfg: &RetraceConfig, field: &str| {
        let errs = validate_config(cfg).expect_err("expected validation failure");
        assert!(
            errs.iter().any(|e| e.field == field),
            "expected error on `{field}`, got: {errs:?}"
        );
    };

    // replay.duration_secs: 15..=600
    for valid in [15, 600] {
        let mut cfg = RetraceConfig::default();
        cfg.replay.duration_secs = valid;
        assert!(validate_config(&cfg).is_ok());
    }
    for invalid in [14, 601] {
        let mut cfg = RetraceConfig::default();
        cfg.replay.duration_secs = invalid;
        assert_field_err(&cfg, "replay.duration_secs");
    }

    // replay.max_memory_mb: 128..=8192
    for valid in [128, 8192] {
        let mut cfg = RetraceConfig::default();
        cfg.replay.max_memory_mb = valid;
        assert!(validate_config(&cfg).is_ok());
    }
    for invalid in [127, 8193] {
        let mut cfg = RetraceConfig::default();
        cfg.replay.max_memory_mb = invalid;
        assert_field_err(&cfg, "replay.max_memory_mb");
    }

    // video.fps: 15..=240
    for valid in [15, 240] {
        let mut cfg = RetraceConfig::default();
        cfg.video.fps = valid;
        assert!(validate_config(&cfg).is_ok());
    }
    for invalid in [14, 241] {
        let mut cfg = RetraceConfig::default();
        cfg.video.fps = invalid;
        assert_field_err(&cfg, "video.fps");
    }

    // encoder.keyframe_interval_secs: 1..=10
    for valid in [1, 10] {
        let mut cfg = RetraceConfig::default();
        cfg.encoder.keyframe_interval_secs = valid;
        assert!(validate_config(&cfg).is_ok());
    }
    for invalid in [0, 11] {
        let mut cfg = RetraceConfig::default();
        cfg.encoder.keyframe_interval_secs = invalid;
        assert_field_err(&cfg, "encoder.keyframe_interval_secs");
    }

    // encoder.cqp: 1..=51
    for valid in [1, 51] {
        let mut cfg = RetraceConfig::default();
        cfg.encoder.cqp = valid;
        assert!(validate_config(&cfg).is_ok());
    }
    for invalid in [0, 52] {
        let mut cfg = RetraceConfig::default();
        cfg.encoder.cqp = invalid;
        assert_field_err(&cfg, "encoder.cqp");
    }

    // encoder.bitrate_kbps: 1_000..=200_000
    for valid in [1_000, 200_000] {
        let mut cfg = RetraceConfig::default();
        cfg.encoder.bitrate_kbps = valid;
        assert!(validate_config(&cfg).is_ok());
    }
    for invalid in [999, 200_001] {
        let mut cfg = RetraceConfig::default();
        cfg.encoder.bitrate_kbps = invalid;
        assert_field_err(&cfg, "encoder.bitrate_kbps");
    }
}

#[test]
fn validate_enforces_at_most_one_desktop_loopback_exclusion_and_audio_rules() {
    let mut cfg = RetraceConfig::default();
    cfg.audio.mode = AudioMode::MultiTrack;
    cfg.audio.sources = vec![
        AudioSourceConfig::DesktopLoopback {
            device_id: None,
            exclude_process_name: Some("MusicApp.exe".to_string()),
            gain_db: -3.0,
            muted: false,
            tracks: [true, false, false, false, false, false],
        },
        AudioSourceConfig::Microphone {
            device_id: Some("mic-0".to_string()),
            noise_gate_db: Some(-42.0),
            gain_db: 2.5,
            muted: false,
            tracks: [false, true, false, false, false, false],
        },
        AudioSourceConfig::AppProcessInclude {
            process_name: "Valorant.exe".to_string(),
            gain_db: 0.0,
            muted: false,
            tracks: [false, false, true, false, false, false],
        },
        AudioSourceConfig::AppProcessInclude {
            process_name: "VoiceApp.exe".to_string(),
            gain_db: 1.0,
            muted: false,
            tracks: [false, false, false, true, false, false],
        },
    ];
    assert!(validate_config(&cfg).is_ok());

    // Adding a second DesktopLoopback with exclude_process_name violates Windows WASAPI rule.
    cfg.audio.sources.push(AudioSourceConfig::DesktopLoopback {
        device_id: None,
        exclude_process_name: Some("Chrome.exe".to_string()),
        gain_db: 0.0,
        muted: false,
        tracks: [false, false, false, false, true, false],
    });
    let errs = validate_config(&cfg).unwrap_err();
    assert!(errs.iter().any(|e| e.field == "audio.sources"));

    // Invalid gain, noise gate, blank process names, and unsupported audio rate/bitrate.
    let mut bad_audio = RetraceConfig::default();
    bad_audio.audio.sample_rate = 22_050;
    bad_audio.audio.bitrate_kbps = 32;
    bad_audio.audio.sources = vec![
        AudioSourceConfig::DesktopLoopback {
            device_id: None,
            exclude_process_name: Some("   ".to_string()),
            gain_db: f32::NAN,
            muted: false,
            tracks: [true; MAX_AUDIO_TRACKS],
        },
        AudioSourceConfig::Microphone {
            device_id: None,
            noise_gate_db: Some(5.0),
            gain_db: 30.0,
            muted: false,
            tracks: [true, false, false, false, false, false],
        },
        AudioSourceConfig::AppProcessInclude {
            process_name: "  ".to_string(),
            gain_db: -80.0,
            muted: false,
            tracks: [true, false, false, false, false, false],
        },
    ];
    let errs = validate_config(&bad_audio).unwrap_err();
    assert!(errs.iter().any(|e| e.field == "audio.sample_rate"));
    assert!(errs.iter().any(|e| e.field == "audio.bitrate_kbps"));
    assert!(
        errs.iter()
            .any(|e| e.field == "audio.sources[0].exclude_process_name")
    );
    assert!(errs.iter().any(|e| e.field == "audio.sources[0].gain_db"));
    assert!(
        errs.iter()
            .any(|e| e.field == "audio.sources[1].noise_gate_db")
    );
    assert!(errs.iter().any(|e| e.field == "audio.sources[1].gain_db"));
    assert!(
        errs.iter()
            .any(|e| e.field == "audio.sources[2].process_name")
    );
    assert!(errs.iter().any(|e| e.field == "audio.sources[2].gain_db"));
}

#[test]
fn validate_rejects_invalid_paths_templates_dimensions_hotkeys_and_encoder_knobs() {
    let dir = tempfile::tempdir().unwrap();
    let existing_file = dir.path().join("not_a_dir.txt");
    std::fs::write(&existing_file, b"hello").unwrap();

    let mut cfg = RetraceConfig {
        version: 0,
        ..RetraceConfig::default()
    };
    cfg.general.language = "   ".to_string();
    cfg.video.output_width = Some(1921);
    cfg.video.output_height = None;
    cfg.video.capture_target = CaptureTarget::MonitorId(" ".to_string());
    cfg.encoder.bitrate_kbps = 20_000;
    cfg.encoder.max_bitrate_kbps = Some(10_000);
    cfg.encoder.nvenc.b_frames = 5;
    cfg.encoder.amf.b_frames = 6;
    cfg.encoder.onevpl.b_frames = 5;
    cfg.encoder.onevpl.lookahead_depth = 120;
    cfg.encoder.hmft.b_frames = 5;
    cfg.encoder.hmft.quality_vs_speed = 101;
    cfg.replay.output_dir = existing_file;
    cfg.replay.filename_template = "../escape".to_string();
    cfg.hotkeys.toggle_buffer = Some("ctrl+alt+r".to_string());
    cfg.hotkeys.toggle_mic_mute = Some("  ".to_string());
    cfg.notifications.duration_ms = 100;
    cfg.notifications.chime_volume = 1.5;

    let errs = validate_config(&cfg).unwrap_err();
    for expected_field in [
        "version",
        "general.language",
        "video.output_width",
        "video.output_height",
        "video.capture_target",
        "encoder.max_bitrate_kbps",
        "encoder.nvenc.b_frames",
        "encoder.amf.b_frames",
        "encoder.onevpl.b_frames",
        "encoder.onevpl.lookahead_depth",
        "encoder.hmft.b_frames",
        "encoder.hmft.quality_vs_speed",
        "replay.output_dir",
        "replay.filename_template",
        "hotkeys.toggle_buffer",
        "hotkeys.toggle_mic_mute",
        "notifications.duration_ms",
        "notifications.chime_volume",
    ] {
        assert!(
            errs.iter().any(|e| e.field == expected_field),
            "missing validation error for `{expected_field}`; got: {errs:?}"
        );
    }

    // Also verify empty output_dir and empty filename_template are rejected.
    let mut empty_paths = RetraceConfig::default();
    empty_paths.replay.output_dir = PathBuf::new();
    empty_paths.replay.filename_template = "   ".to_string();
    let errs2 = validate_config(&empty_paths).unwrap_err();
    assert!(errs2.iter().any(|e| e.field == "replay.output_dir"));
    assert!(errs2.iter().any(|e| e.field == "replay.filename_template"));
}

#[test]
fn full_advanced_obs_config_roundtrips_through_toml_and_json() {
    let mut cfg = RetraceConfig {
        settings_mode: SettingsMode::Advanced,
        ..RetraceConfig::default()
    };
    cfg.general.start_with_windows = true;
    cfg.general.auto_start_buffer = false;
    cfg.general.start_minimized = false;
    cfg.general.language = "tr".to_string();

    cfg.video.fps = 120;
    cfg.video.output_width = Some(2560);
    cfg.video.output_height = Some(1440);
    cfg.video.capture_cursor = false;
    cfg.video.capture_target = CaptureTarget::MonitorId(r"\\.\DISPLAY2".to_string());

    cfg.encoder = EncoderConfig {
        backend: Some(EncoderBackendKind::NvencNative),
        codec: VideoCodec::Av1,
        rate_control: RateControl::Vbr,
        cqp: 18,
        bitrate_kbps: 35_000,
        max_bitrate_kbps: Some(50_000),
        keyframe_interval_secs: 2,
        preferred_adapter_luid: Some(u64::MAX),
        nvenc: NvencOptions {
            preset: NvencPreset::P7,
            tuning: NvencTuning::UltraLowLatency,
            multipass: NvencMultipass::FullResolution,
            lookahead: true,
            psycho_visual_aq: true,
            b_frames: 2,
        },
        amf: AmfOptions {
            quality_preset: AmfQualityPreset::HighQuality,
            usage: AmfUsage::LowLatency,
            pre_analysis: true,
            vbaq: true,
            b_frames: 1,
        },
        onevpl: OneVplOptions {
            target_usage: OneVplTargetUsage::Tu1,
            rate_control_override: Some(OneVplRateControl::LaIcq),
            lookahead_depth: 30,
            b_frames: 2,
        },
        hmft: HmftOptions {
            quality_vs_speed: 80,
            low_latency: true,
            b_frames: 0,
            profile: VideoProfile::High,
        },
    };

    cfg.audio = AudioConfig {
        mode: AudioMode::MultiTrack,
        codec: AudioCodec::Aac,
        sample_rate: 48_000,
        bitrate_kbps: 256,
        track_names: [
            "Game".into(),
            "Mic".into(),
            "VoiceApp".into(),
            "Music".into(),
            "Aux 1".into(),
            "Aux 2".into(),
        ],
        sources: vec![
            AudioSourceConfig::DesktopLoopback {
                device_id: Some("render-1".into()),
                exclude_process_name: Some("MusicApp.exe".into()),
                gain_db: -1.5,
                muted: false,
                tracks: [true, false, false, false, false, false],
            },
            AudioSourceConfig::Microphone {
                device_id: Some("capture-1".into()),
                noise_gate_db: Some(-48.0),
                gain_db: 3.0,
                muted: true,
                tracks: [false, true, false, false, false, false],
            },
            AudioSourceConfig::AppProcessInclude {
                process_name: "VoiceApp.exe".into(),
                gain_db: 0.0,
                muted: false,
                tracks: [false, false, true, false, false, false],
            },
        ],
    };

    cfg.replay.duration_secs = 180;
    cfg.replay.max_memory_mb = 4096;
    cfg.replay.container = ContainerFormat::Mkv;
    cfg.replay.output_dir = PathBuf::from("/clips/retrace");
    cfg.replay.filename_template = "{date}_{time}_{app}_clip".to_string();

    cfg.hotkeys.save_replay = "Ctrl+Alt+F10".to_string();
    cfg.hotkeys.toggle_buffer = Some("Ctrl+Alt+F9".to_string());
    cfg.hotkeys.toggle_mic_mute = Some("Ctrl+Alt+M".to_string());
    cfg.hotkeys.use_raw_input_fallback = false;

    cfg.notifications.overlay_enabled = true;
    cfg.notifications.corner = NotificationCorner::BottomLeft;
    cfg.notifications.duration_ms = 3500;
    cfg.notifications.chime_enabled = false;
    cfg.notifications.chime_volume = 0.25;

    assert!(validate_config(&cfg).is_ok());

    let toml_str = toml::to_string_pretty(&cfg).expect("serialize full config to TOML");
    let from_toml: RetraceConfig = toml::from_str(&toml_str).expect("parse full config from TOML");
    assert_eq!(from_toml, cfg);

    let json_str = serde_json::to_string(&cfg).expect("serialize full config to JSON");
    let from_json: RetraceConfig = serde_json::from_str(&json_str).expect("parse config from JSON");
    assert_eq!(from_json, cfg);
}

#[test]
fn partial_toml_fills_omitted_fields_with_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        r#"
[replay]
duration_secs = 120
"#,
    )
    .unwrap();

    let (cfg, status) = ConfigStore::load_or_default(&path).unwrap();
    assert_eq!(status, ConfigLoadStatus::Loaded);
    assert_eq!(cfg.replay.duration_secs, 120);
    assert_eq!(cfg.replay.max_memory_mb, 1024);
    assert_eq!(cfg.hotkeys.save_replay, "Ctrl+Alt+R");
    assert_eq!(cfg.encoder.codec, VideoCodec::Hevc);
}

#[test]
fn load_or_default_missing_file_in_nonexistent_dir_returns_defaulted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join("missing")
        .join("nested")
        .join("config.toml");

    let (cfg, status) = ConfigStore::load_or_default(&path).unwrap();
    assert_eq!(status, ConfigLoadStatus::Defaulted);
    assert_eq!(cfg, RetraceConfig::default());
    assert!(!path.exists());
}

#[test]
fn load_or_default_invalid_utf8_backs_up_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let raw_bytes = vec![0xFF, 0xFE, 0x00, 0x80, b'b', b'a', b'd'];
    std::fs::write(&path, &raw_bytes).unwrap();

    let (cfg, status) = ConfigStore::load_or_default(&path).unwrap();
    assert_eq!(status, ConfigLoadStatus::RecoveredFromCorrupt);
    assert_eq!(cfg, RetraceConfig::default());
    let backup = dir.path().join("config.toml.bak");
    assert!(backup.exists());
    assert_eq!(std::fs::read(&backup).unwrap(), raw_bytes);
}

#[test]
fn load_or_default_valid_toml_failing_validation_returns_error_without_wiping_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let user_toml = r#"
[replay]
duration_secs = 0
max_memory_mb = 8
"#;
    std::fs::write(&path, user_toml).unwrap();

    let err = ConfigStore::load_or_default(&path).unwrap_err();
    match err {
        ConfigError::Validation(errs) => {
            assert!(errs.iter().any(|e| e.field == "replay.duration_secs"));
            assert!(errs.iter().any(|e| e.field == "replay.max_memory_mb"));
        }
        other => panic!("expected ConfigError::Validation, got: {other:?}"),
    }

    // User's original file must remain untouched and no corrupt backup created.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), user_toml);
    assert!(!dir.path().join("config.toml.bak").exists());
}

#[test]
fn save_atomic_creates_parent_dirs_persists_cleanly_and_leaves_no_tmp_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested").join("dir").join("config.toml");

    let mut cfg = RetraceConfig::default();
    cfg.replay.duration_secs = 90;
    cfg.encoder.cqp = 18;
    ConfigStore::save_atomic(&path, &cfg).unwrap();

    let (loaded, status) = ConfigStore::load_or_default(&path).unwrap();
    assert_eq!(status, ConfigLoadStatus::Loaded);
    assert_eq!(loaded, cfg);

    // Invalid config must fail BEFORE touching the existing valid config on disk.
    let mut bad = cfg.clone();
    bad.replay.duration_secs = 0;
    let err = ConfigStore::save_atomic(&path, &bad).unwrap_err();
    assert!(matches!(err, ConfigError::Validation(_)));

    let (still_valid, status2) = ConfigStore::load_or_default(&path).unwrap();
    assert_eq!(status2, ConfigLoadStatus::Loaded);
    assert_eq!(still_valid, cfg);

    // Verify no leftover `.retrace.tmp` files in the config directory.
    let parent = path.parent().unwrap();
    let entries: Vec<_> = std::fs::read_dir(parent)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["config.toml".to_string()]);
}

#[test]
fn config_error_converts_to_retrace_error() {
    let mut cfg = RetraceConfig::default();
    cfg.replay.duration_secs = 0;
    let errs = validate_config(&cfg).unwrap_err();
    let cfg_err = ConfigError::Validation(errs);
    let retrace_err: RetraceError = cfg_err.into();
    assert!(matches!(retrace_err, RetraceError::Config(_)));
    assert!(retrace_err.to_string().contains("replay.duration_secs"));
}

#[test]
fn preferred_adapter_luid_accepts_integer_hex_decimal_and_null() {
    let from_int: RetraceConfig = toml::from_str(
        r#"
[encoder]
preferred_adapter_luid = 65537
"#,
    )
    .unwrap();
    assert_eq!(from_int.encoder.preferred_adapter_luid, Some(0x1_0001));

    let from_hex: RetraceConfig = toml::from_str(
        r#"
[encoder]
preferred_adapter_luid = "0xffffffffffffffff"
"#,
    )
    .unwrap();
    assert_eq!(from_hex.encoder.preferred_adapter_luid, Some(u64::MAX));

    let from_dec_str: RetraceConfig = toml::from_str(
        r#"
[encoder]
preferred_adapter_luid = "42"
"#,
    )
    .unwrap();
    assert_eq!(from_dec_str.encoder.preferred_adapter_luid, Some(42));

    // Negative integer LUID must fail parsing rather than wrapping.
    let neg_err = toml::from_str::<RetraceConfig>(
        r#"
[encoder]
preferred_adapter_luid = -1
"#,
    );
    assert!(neg_err.is_err());

    // JSON null and integer forms also work cleanly for IPC.
    let json_null: RetraceConfig =
        serde_json::from_str(r#"{"encoder":{"preferred_adapter_luid":null}}"#).unwrap();
    assert_eq!(json_null.encoder.preferred_adapter_luid, None);

    let json_int: RetraceConfig =
        serde_json::from_str(r#"{"encoder":{"preferred_adapter_luid":123456}}"#).unwrap();
    assert_eq!(json_int.encoder.preferred_adapter_luid, Some(123456));
}

#[test]
fn audio_source_accessors_reflect_variant_fields() {
    let mut src = AudioSourceConfig::AppProcessInclude {
        process_name: "VoiceApp.exe".to_string(),
        gain_db: -4.5,
        muted: true,
        tracks: [false, true, false, false, false, false],
    };
    assert_eq!(src.gain_db(), -4.5);
    assert!(src.muted());
    assert_eq!(src.tracks(), &[false, true, false, false, false, false]);
    src.tracks_mut()[2] = true;
    assert!(src.tracks()[2]);
}

#[test]
fn repeated_corrupt_recovery_overwrites_previous_backup_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");

    std::fs::write(&path, "first = [broken").unwrap();
    let (_, status1) = ConfigStore::load_or_default(&path).unwrap();
    assert_eq!(status1, ConfigLoadStatus::RecoveredFromCorrupt);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("config.toml.bak")).unwrap(),
        "first = [broken"
    );

    std::fs::write(&path, "second = [broken").unwrap();
    let (_, status2) = ConfigStore::load_or_default(&path).unwrap();
    assert_eq!(status2, ConfigLoadStatus::RecoveredFromCorrupt);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("config.toml.bak")).unwrap(),
        "second = [broken"
    );
}

#[test]
fn validate_rejects_opus_audio_codec_in_v1_while_preserving_serde_roundtrip() {
    let mut cfg = RetraceConfig::default();
    cfg.audio.codec = AudioCodec::Opus;

    let errs = validate_config(&cfg).expect_err("Opus must be rejected in V1 validation");
    let err = errs
        .iter()
        .find(|e| e.field == "audio.codec")
        .expect("expected audio.codec validation error");
    assert!(
        err.message.contains("AAC-LC") && err.message.contains("V1.1"),
        "unexpected error message: {}",
        err.message
    );

    // Serde roundtrip stays intact for V1.1 forward/backward compatibility.
    let toml_str = toml::to_string_pretty(&cfg).expect("serialize Opus config to TOML");
    let from_toml: RetraceConfig = toml::from_str(&toml_str).expect("deserialize Opus TOML");
    assert_eq!(from_toml.audio.codec, AudioCodec::Opus);

    let json_str = serde_json::to_string(&cfg).expect("serialize Opus config to JSON");
    let from_json: RetraceConfig = serde_json::from_str(&json_str).expect("deserialize Opus JSON");
    assert_eq!(from_json.audio.codec, AudioCodec::Opus);
}

#[test]
fn validate_rejects_malformed_and_reordered_duplicate_hotkeys() {
    for bad in [
        "Alt++F10",
        "Ctrl+",
        "+F10",
        "Ctrl+Alt",
        "Alt+Banana",
        "Alt+F10+F11",
        "Alt+F25",
        "Alt+F0",
    ] {
        let mut cfg = RetraceConfig::default();
        cfg.hotkeys.save_replay = bad.to_string();
        let errs =
            validate_config(&cfg).expect_err(&format!("expected hotkey `{bad}` to be rejected"));
        assert!(
            errs.iter().any(|e| e.field == "hotkeys.save_replay"),
            "expected hotkeys.save_replay error for `{bad}`, got: {errs:?}"
        );
    }

    // Reordered modifier duplicate conflict: Shift+Ctrl+F10 vs Ctrl+Shift+F10.
    let mut dup_reordered = RetraceConfig::default();
    dup_reordered.hotkeys.save_replay = "Ctrl+Shift+F10".to_string();
    dup_reordered.hotkeys.toggle_buffer = Some("Shift+Ctrl+F10".to_string());
    let errs = validate_config(&dup_reordered).expect_err("reordered modifiers must conflict");
    assert!(
        errs.iter().any(|e| e.field == "hotkeys.toggle_buffer"),
        "expected hotkeys.toggle_buffer conflict, got: {errs:?}"
    );

    // Modifier and key alias conflict: Control+Num0 vs Ctrl+Numpad0.
    let mut dup_alias = RetraceConfig::default();
    dup_alias.hotkeys.save_replay = "Control+Num0".to_string();
    dup_alias.hotkeys.toggle_mic_mute = Some("Ctrl+Numpad0".to_string());
    let errs = validate_config(&dup_alias).expect_err("alias duplicates must conflict");
    assert!(
        errs.iter().any(|e| e.field == "hotkeys.toggle_mic_mute"),
        "expected hotkeys.toggle_mic_mute conflict, got: {errs:?}"
    );

    // Valid chords still pass.
    let mut valid = RetraceConfig::default();
    valid.hotkeys.save_replay = "Ctrl+Shift+Num0".to_string();
    valid.hotkeys.toggle_buffer = Some("Win+Alt+PrintScreen".to_string());
    valid.hotkeys.toggle_mic_mute = Some("Alt+M".to_string());
    assert!(validate_config(&valid).is_ok());
}

#[test]
fn ui_config_roundtrips_and_defaults_on_legacy_toml() {
    use retrace_config::{AccentColor, ClipsLayout, CornerRadiusStyle, ThemePreset, UiDensity};

    let mut cfg = RetraceConfig::default();
    assert_eq!(cfg.ui.theme_preset, ThemePreset::Obsidian);
    assert_eq!(cfg.ui.accent_color, AccentColor::Signal);
    assert_eq!(cfg.ui.density, UiDensity::Comfortable);
    assert_eq!(cfg.ui.corner_radius, CornerRadiusStyle::Standard);
    assert!(cfg.ui.show_telemetry_badges);
    assert!(cfg.ui.show_recent_clips);
    assert_eq!(cfg.ui.clips_layout, ClipsLayout::Grid);

    cfg.ui.theme_preset = ThemePreset::MidnightOled;
    cfg.ui.accent_color = AccentColor::Emerald;
    cfg.ui.density = UiDensity::Compact;
    cfg.ui.corner_radius = CornerRadiusStyle::Rounded;
    cfg.ui.show_telemetry_badges = false;
    cfg.ui.show_recent_clips = false;
    cfg.ui.clips_layout = ClipsLayout::List;

    let toml_text = toml::to_string_pretty(&cfg).expect("serialize RetraceConfig with [ui]");
    let parsed: RetraceConfig = toml::from_str(&toml_text).expect("deserialize RetraceConfig");
    assert_eq!(parsed.ui, cfg.ui);

    // Legacy config files without `[ui]` must still deserialize seamlessly with defaults.
    let legacy: RetraceConfig =
        toml::from_str("version = 1\nsettings_mode = \"simple\"\n").expect("deserialize legacy");
    assert_eq!(legacy.ui, retrace_config::UiConfig::default());
}

#[test]
fn reading_settings_changes_nothing_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    assert_eq!(ConfigStore::read(&path), None);
    assert!(!path.exists());

    let mut config = RetraceConfig::default();
    config.replay.duration_secs = 90;
    ConfigStore::save_atomic(&path, &config).unwrap();
    assert_eq!(ConfigStore::read(&path), Some(config));

    for broken in ["[replay", "[replay]\nduration_secs = 1\n"] {
        std::fs::write(&path, broken).unwrap();
        assert_eq!(ConfigStore::read(&path), None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

#[test]
fn only_a_new_installation_needs_the_first_setup() {
    assert!(!RetraceConfig::default().general.setup_done);
    let written = toml::to_string_pretty(&RetraceConfig::default()).unwrap();
    let parsed: RetraceConfig = toml::from_str(&written).unwrap();
    assert!(!parsed.general.setup_done);

    // Versions without a setup did not write the value.
    let older = "[general]\nstart_minimized = false\n";
    let parsed: RetraceConfig = toml::from_str(older).unwrap();
    assert!(parsed.general.setup_done);
}

#[test]
fn retired_accent_colors_load_as_signal() {
    use retrace_config::AccentColor;

    for retired in ["indigo", "violet"] {
        let cfg: RetraceConfig = toml::from_str(&format!(
            "version = 1\n[ui]\naccent_color = \"{retired}\"\n"
        ))
        .expect("config with a retired accent must still load");
        assert_eq!(cfg.ui.accent_color, AccentColor::Signal);
    }
    let cfg: RetraceConfig = toml::from_str("version = 1\n[ui]\naccent_color = \"sky\"\n")
        .expect("config with a kept accent must load");
    assert_eq!(cfg.ui.accent_color, AccentColor::Sky);
}

#[test]
fn settings_removed_in_later_versions_do_not_break_old_files() {
    let cfg: RetraceConfig = toml::from_str(
        "[video]\nfps = 120\nhdr_to_sdr_tonemap = false\nscale_filter = \"lanczos\"\n\
         [notifications]\nchime_enabled = false\nwindows_toast_fallback = true\n",
    )
    .expect("old config still loads");
    assert_eq!(cfg.video.fps, 120);
    assert!(!cfg.notifications.chime_enabled);
}

#[test]
fn save_last_hotkeys_roundtrip_and_reject_duplicates() {
    let mut cfg = RetraceConfig::default();
    cfg.hotkeys
        .set_save_last_hotkey(300, Some("Ctrl+Alt+3".to_string()));
    cfg.hotkeys
        .set_save_last_hotkey(30, Some("Ctrl+Alt+9".to_string()));
    cfg.hotkeys
        .set_save_last_hotkey(30, Some("Ctrl+Alt+1".to_string()));
    let lengths: Vec<_> = cfg.hotkeys.save_last.iter().map(|e| e.secs).collect();
    assert_eq!(lengths, [30, 300]);
    assert_eq!(cfg.hotkeys.save_last_hotkey(30), Some("Ctrl+Alt+1"));
    assert!(validate_config(&cfg).is_ok());

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    ConfigStore::save_atomic(&path, &cfg).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(toml::from_str::<RetraceConfig>(&text).unwrap(), cfg);

    // The same keys as the main hotkey, and as another length.
    for (secs, hotkey) in [(300, "Alt+Ctrl+R"), (300, "Alt+Ctrl+1")] {
        let mut bad = cfg.clone();
        bad.hotkeys
            .set_save_last_hotkey(secs, Some(hotkey.to_string()));
        let errs = validate_config(&bad).unwrap_err();
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert_eq!(errs[0].field, "hotkeys.save_last.300");
    }
    let mut bad = cfg.clone();
    bad.hotkeys
        .set_save_last_hotkey(4, Some("Ctrl+Alt+4".to_string()));
    assert!(validate_config(&bad).is_err());

    cfg.hotkeys.set_save_last_hotkey(30, None);
    assert_eq!(cfg.hotkeys.save_last_hotkey(30), None);
}

#[test]
fn a_shared_copy_has_a_sensible_size_or_no_limit() {
    let mut cfg: RetraceConfig = toml::from_str("version = 1").unwrap();
    assert_eq!(cfg.sharing.max_mb, 80);
    for (mb, valid) in [(0, true), (1, false), (20, true), (10_001, false)] {
        cfg.sharing.max_mb = mb;
        assert_eq!(validate_config(&cfg).is_ok(), valid, "{mb} MB");
    }
}

#[test]
fn clip_space_limit_must_not_be_zero() {
    let mut cfg = RetraceConfig::default();
    assert_eq!(cfg.replay.max_clips_gb, None);
    cfg.replay.max_clips_gb = Some(50);
    assert!(validate_config(&cfg).is_ok());
    cfg.replay.max_clips_gb = Some(0);
    let errs = validate_config(&cfg).unwrap_err();
    assert_eq!(errs[0].field, "replay.max_clips_gb");
}

#[test]
fn automatic_clips_are_off_until_wanted_and_need_a_sensible_number_of_kills() {
    let mut cfg: RetraceConfig = toml::from_str("version = 1").unwrap();
    assert!(!cfg.auto_clips.cs2);
    assert_eq!(cfg.auto_clips.cs2_min_kills, 3);
    assert!(!cfg.auto_clips.dota2);
    assert_eq!(cfg.auto_clips.dota2_min_kills, 3);
    cfg.auto_clips.dota2_min_kills = 6;
    let errors = validate_config(&cfg).unwrap_err();
    assert_eq!(errors[0].field, "auto_clips.dota2_min_kills");
    cfg.auto_clips.dota2_min_kills = 1;
    assert!(!cfg.auto_clips.lol);
    assert_eq!(cfg.auto_clips.lol_min_kills, 3);
    cfg.auto_clips.lol_min_kills = 0;
    let errors = validate_config(&cfg).unwrap_err();
    assert_eq!(errors[0].field, "auto_clips.lol_min_kills");
    cfg.auto_clips.lol_min_kills = 5;
    for (kills, valid) in [(0, false), (1, true), (5, true), (6, false)] {
        cfg.auto_clips.cs2_min_kills = kills;
        let errors = validate_config(&cfg).err().unwrap_or_default();
        assert_eq!(errors.is_empty(), valid, "{kills}");
        assert!(errors.iter().all(|e| e.field == "auto_clips.cs2_min_kills"));
    }
}

#[test]
fn automatic_clips_may_take_10_gb_until_the_user_says_otherwise() {
    let mut cfg: RetraceConfig = toml::from_str("version = 1").unwrap();
    assert_eq!(cfg.auto_clips.max_gb, 10);
    // Without a limit. It has to survive being written to the file.
    cfg.auto_clips.max_gb = 0;
    assert!(validate_config(&cfg).is_ok());
    let text = toml::to_string(&cfg).unwrap();
    let read: RetraceConfig = toml::from_str(&text).unwrap();
    assert_eq!(read.auto_clips.max_gb, 0);
    cfg.auto_clips.max_gb = 100_001;
    let errors = validate_config(&cfg).unwrap_err();
    assert_eq!(errors[0].field, "auto_clips.max_gb");
}

#[test]
fn whole_matches_are_recorded_only_when_wanted_and_may_take_50_gb() {
    let mut cfg: RetraceConfig = toml::from_str("version = 1").unwrap();
    assert!(!cfg.match_recording.enabled);
    assert_eq!(cfg.match_recording.max_gb, 50);
    assert!(cfg.match_recording.kill_marks);
    // Without a limit. It has to survive being written to the file.
    cfg.match_recording.max_gb = 0;
    assert!(validate_config(&cfg).is_ok());
    let text = toml::to_string(&cfg).unwrap();
    let read: RetraceConfig = toml::from_str(&text).unwrap();
    assert_eq!(read.match_recording.max_gb, 0);
    cfg.match_recording.max_gb = 100_001;
    let errors = validate_config(&cfg).unwrap_err();
    assert_eq!(errors[0].field, "match_recording.max_gb");
}

#[test]
fn the_key_for_marking_is_taken_only_while_matches_are_recorded() {
    let mut cfg: RetraceConfig = toml::from_str("version = 1").unwrap();
    assert_eq!(cfg.active_hotkeys().mark_moment, "");
    cfg.match_recording.enabled = true;
    assert_eq!(cfg.active_hotkeys().mark_moment, "Ctrl+Alt+K");
    assert_eq!(cfg.active_hotkeys().save_replay, cfg.hotkeys.save_replay);

    // Without a key. It has to survive being written to the file.
    cfg.hotkeys.mark_moment = String::new();
    assert!(validate_config(&cfg).is_ok());
    let read: RetraceConfig = toml::from_str(&toml::to_string(&cfg).unwrap()).unwrap();
    assert_eq!(read.active_hotkeys().mark_moment, "");
}

#[test]
fn a_key_of_the_user_wins_over_the_default_one_for_marking() {
    let mut cfg = RetraceConfig::default();
    cfg.match_recording.enabled = true;
    cfg.hotkeys.toggle_mic_mute = Some("Alt+Ctrl+K".to_string());
    assert!(validate_config(&cfg).is_ok(), "nobody chose the other one");
    assert_eq!(cfg.active_hotkeys().mark_moment, "");

    cfg.hotkeys.toggle_mic_mute = None;
    cfg.hotkeys.mark_moment = "Alt+Ctrl+R".to_string();
    let errors = validate_config(&cfg).unwrap_err();
    assert_eq!(errors[0].field, "hotkeys.mark_moment");
    cfg.hotkeys.mark_moment = "Ctrl".to_string();
    let errors = validate_config(&cfg).unwrap_err();
    assert_eq!(errors[0].field, "hotkeys.mark_moment");
}
