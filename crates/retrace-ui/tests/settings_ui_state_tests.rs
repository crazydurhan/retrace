use retrace_config::{AudioMode, AudioSourceConfig, RetraceConfig, SettingsMode};
use retrace_core::{
    AudioDeviceInfo, EncoderBackendKind, EncoderCapability, GpuAdapterInfo, GpuVendor, MonitorInfo,
    VideoCodec,
};
use retrace_ui::settings::{
    HardwareInventory, PROCESS_LOOPBACK_MIN_OS_TOOLTIP, SettingsEditorState, SettingsSection,
};

#[test]
fn settings_editor_gates_process_loopback_and_blocks_invalid_config() {
    let mut editor = SettingsEditorState::new(RetraceConfig::default(), false /* old Win10 */);
    assert!(!editor.can_add_process_loopback());
    editor.draft.replay.duration_secs = 0;
    assert!(editor.validate_before_apply().is_err());
    assert!(editor.field_error("replay.duration_secs").is_some());
    assert_eq!(editor.section_error_count(SettingsSection::ReplayBuffer), 1);
}

#[test]
fn section_labels_match_retrace_turkish_spec() {
    let labels: Vec<&str> = SettingsSection::ALL.iter().map(|s| s.label()).collect();
    assert_eq!(
        labels,
        vec![
            "General",
            "Appearance",
            "Video",
            "Encoder",
            "Audio",
            "Replay Buffer",
            "Hotkeys",
            "Notifications",
        ]
    );
}

#[test]
fn simple_and_advanced_filtering_controls_visible_fields() {
    let mut editor = SettingsEditorState::new(RetraceConfig::default(), true);
    assert!(!editor.is_advanced());
    assert_eq!(editor.draft.settings_mode, SettingsMode::Simple);

    let simple_encoder = editor.visible_fields_for_section(SettingsSection::Encoder);
    assert!(simple_encoder.contains(&"codec"));
    assert!(simple_encoder.contains(&"preferred_adapter_luid"));
    assert!(!simple_encoder.contains(&"rate_control"));
    assert!(!simple_encoder.contains(&"nvenc.preset"));
    assert!(!simple_encoder.contains(&"backend"));

    let simple_video = editor.visible_fields_for_section(SettingsSection::Video);
    assert!(simple_video.contains(&"capture_target"));
    assert!(simple_video.contains(&"fps"));
    assert!(!simple_video.contains(&"scale_filter"));

    let simple_replay = editor.visible_fields_for_section(SettingsSection::ReplayBuffer);
    assert!(simple_replay.contains(&"duration_secs"));
    assert!(!simple_replay.contains(&"max_memory_mb"));
    assert!(!simple_replay.contains(&"filename_template"));

    let simple_hotkeys = editor.visible_fields_for_section(SettingsSection::Hotkeys);
    assert!(simple_hotkeys.contains(&"save_replay"));
    assert!(!simple_hotkeys.contains(&"toggle_buffer"));
    assert!(!simple_hotkeys.contains(&"use_raw_input_fallback"));

    // Audio defaults to SingleMix without the 6-track matrix in Simple mode.
    assert_eq!(editor.draft.audio.mode, AudioMode::SingleMix);
    assert!(!editor.show_audio_track_matrix());

    // Switching to MultiTrack immediately exposes the matrix even in Simple mode.
    editor.set_audio_mode(AudioMode::MultiTrack);
    assert!(editor.show_audio_track_matrix());
    assert!(editor.dirty);

    editor.set_settings_mode(SettingsMode::Advanced);
    assert!(editor.is_advanced());

    let adv_encoder = editor.visible_fields_for_section(SettingsSection::Encoder);
    assert!(adv_encoder.contains(&"backend"));
    assert!(adv_encoder.contains(&"rate_control"));
    assert!(adv_encoder.contains(&"nvenc.preset"));
    assert!(adv_encoder.contains(&"keyframe_interval_secs"));

    let adv_video = editor.visible_fields_for_section(SettingsSection::Video);
    assert!(adv_video.contains(&"scale_filter"));
    assert!(adv_video.contains(&"capture_cursor"));

    let adv_replay = editor.visible_fields_for_section(SettingsSection::ReplayBuffer);
    assert!(adv_replay.contains(&"max_memory_mb"));
    assert!(adv_replay.contains(&"filename_template"));

    let adv_hotkeys = editor.visible_fields_for_section(SettingsSection::Hotkeys);
    assert!(adv_hotkeys.contains(&"toggle_buffer"));
    assert!(adv_hotkeys.contains(&"toggle_mic_mute"));
    assert!(adv_hotkeys.contains(&"use_raw_input_fallback"));

    let adv_notif = editor.visible_fields_for_section(SettingsSection::Notifications);
    assert!(adv_notif.contains(&"duration_ms"));
    assert!(adv_notif.contains(&"chime_volume"));
    assert!(adv_notif.contains(&"windows_toast_fallback"));
}

#[test]
fn process_loopback_include_and_exclude_are_strictly_os_gated() {
    let mut old_win10 = SettingsEditorState::new(RetraceConfig::default(), false);
    assert!(!old_win10.can_add_process_loopback());
    let tooltip = old_win10
        .process_loopback_tooltip()
        .expect("old Win10 must report tooltip");
    assert!(tooltip.contains("20348"));
    assert_eq!(tooltip, PROCESS_LOOPBACK_MIN_OS_TOOLTIP);

    let err_inc = old_win10
        .add_app_process_include("VoiceApp.exe".to_string())
        .unwrap_err();
    assert!(err_inc.contains("20348"));
    assert_eq!(old_win10.draft.audio.sources.len(), 2);

    let err_exc = old_win10
        .set_desktop_exclude_process(Some("MusicApp.exe".to_string()))
        .unwrap_err();
    assert!(err_exc.contains("20348"));
    assert!(!old_win10.dirty);

    // Supported OS (Win10 21H2+ Build 20348 / Win11)
    let mut win11 = SettingsEditorState::new(RetraceConfig::default(), true);
    assert!(win11.can_add_process_loopback());
    assert!(win11.process_loopback_tooltip().is_none());

    assert!(win11.add_app_process_include("   ".to_string()).is_err());
    win11
        .add_app_process_include("VoiceApp.exe".to_string())
        .expect("Win11 should allow adding process loopback source");
    assert!(win11.dirty);
    assert_eq!(win11.draft.audio.sources.len(), 3);
    assert!(
        win11
            .add_app_process_include("voiceapp.exe".to_string())
            .is_err()
    );

    win11
        .set_desktop_exclude_process(Some("MusicApp.exe".to_string()))
        .expect("Win11 should allow excluding 1 process tree");
    match &win11.draft.audio.sources[0] {
        AudioSourceConfig::DesktopLoopback {
            exclude_process_name,
            ..
        } => assert_eq!(exclude_process_name.as_deref(), Some("MusicApp.exe")),
        other => panic!("expected DesktopLoopback at index 0, got {other:?}"),
    }

    // Primary sources cannot be removed, app include sources can.
    assert!(win11.remove_app_process_include(0).is_err());
    assert!(win11.remove_app_process_include(1).is_err());
    win11
        .remove_app_process_include(2)
        .expect("app process include should be removable");
    assert_eq!(win11.draft.audio.sources.len(), 2);

    // Hardware inventory update refreshes OS support flag cleanly.
    old_win10.apply_hardware(HardwareInventory::from_ipc(
        vec![],
        vec![],
        vec![],
        vec![],
        true,
    ));
    assert!(old_win10.can_add_process_loopback());
}

#[test]
fn desktop_exclude_can_be_cleared_on_old_os_for_imported_configs() {
    let mut cfg = RetraceConfig::default();
    if let AudioSourceConfig::DesktopLoopback {
        exclude_process_name,
        ..
    } = &mut cfg.audio.sources[0]
    {
        *exclude_process_name = Some("MusicApp.exe".to_string());
    }
    let mut editor = SettingsEditorState::new(cfg, false);
    assert!(
        editor
            .set_desktop_exclude_process(Some("Music.exe".to_string()))
            .is_err()
    );
    editor
        .set_desktop_exclude_process(None)
        .expect("clearing stale excluded process must succeed");
    assert!(editor.dirty);
}

#[test]
fn encoder_backend_labels_show_v1_1_roadmap_for_amd_and_intel() {
    assert_eq!(
        SettingsEditorState::encoder_backend_label(EncoderBackendKind::AmfNative, GpuVendor::Amd),
        "AMD AMF — coming in V1.1 (HMFT active)"
    );
    assert_eq!(
        SettingsEditorState::encoder_backend_label(
            EncoderBackendKind::OneVplNative,
            GpuVendor::Intel
        ),
        "Intel oneVPL — coming in V1.1 (HMFT active)"
    );
    assert_eq!(
        SettingsEditorState::encoder_backend_label(
            EncoderBackendKind::NvencNative,
            GpuVendor::Nvidia
        ),
        "NVENC (Native)"
    );
    assert!(
        SettingsEditorState::encoder_backend_label(
            EncoderBackendKind::MediaFoundationHmft,
            GpuVendor::Amd
        )
        .contains("HMFT")
    );

    assert!(SettingsEditorState::is_backend_selectable_v1(
        EncoderBackendKind::NvencNative
    ));
    assert!(SettingsEditorState::is_backend_selectable_v1(
        EncoderBackendKind::MediaFoundationHmft
    ));
    assert!(!SettingsEditorState::is_backend_selectable_v1(
        EncoderBackendKind::AmfNative
    ));
    assert!(!SettingsEditorState::is_backend_selectable_v1(
        EncoderBackendKind::OneVplNative
    ));
}

#[test]
fn hardware_inventory_filters_devices_backends_and_codecs() {
    let hw = HardwareInventory::from_ipc(
        vec![
            GpuAdapterInfo {
                luid: 0x101,
                name: "RTX 5060 Laptop".to_string(),
                vendor: GpuVendor::Nvidia,
                dedicated_vram_mb: 8192,
            },
            GpuAdapterInfo {
                luid: 0x202,
                name: "Radeon 780M".to_string(),
                vendor: GpuVendor::Amd,
                dedicated_vram_mb: 512,
            },
            GpuAdapterInfo {
                luid: 0x303,
                name: "Intel Iris Xe".to_string(),
                vendor: GpuVendor::Intel,
                dedicated_vram_mb: 128,
            },
        ],
        vec![
            EncoderCapability {
                adapter_luid: 0x101,
                backend: EncoderBackendKind::NvencNative,
                codec: VideoCodec::Av1,
                max_width: 7680,
                max_height: 4320,
                supports_b_frames: true,
                supports_lookahead: true,
            },
            EncoderCapability {
                adapter_luid: 0x101,
                backend: EncoderBackendKind::NvencNative,
                codec: VideoCodec::Hevc,
                max_width: 7680,
                max_height: 4320,
                supports_b_frames: true,
                supports_lookahead: true,
            },
            EncoderCapability {
                adapter_luid: 0x202,
                backend: EncoderBackendKind::MediaFoundationHmft,
                codec: VideoCodec::H264,
                max_width: 3840,
                max_height: 2160,
                supports_b_frames: false,
                supports_lookahead: false,
            },
        ],
        vec![MonitorInfo {
            id: "mon-1".to_string(),
            name: "Dahili Ekran".to_string(),
            adapter_luid: 0x202,
            width: 2560,
            height: 1600,
            refresh_hz: 240,
            is_primary: true,
            is_hdr: true,
        }],
        vec![
            AudioDeviceInfo {
                id: "out-1".to_string(),
                name: "Speakers".to_string(),
                is_input: false,
                is_default: true,
            },
            AudioDeviceInfo {
                id: "in-1".to_string(),
                name: "Microphone".to_string(),
                is_input: true,
                is_default: true,
            },
        ],
        true,
    );

    assert_eq!(hw.output_devices().count(), 1);
    assert_eq!(hw.input_devices().count(), 1);
    assert!(hw.has_vendor(GpuVendor::Amd));
    assert!(hw.has_vendor(GpuVendor::Intel));
    assert!(hw.has_vendor(GpuVendor::Nvidia));

    let nv_codecs = hw.codecs_for_backend(Some(0x101), Some(EncoderBackendKind::NvencNative));
    assert_eq!(nv_codecs, vec![VideoCodec::Hevc, VideoCodec::Av1]);

    let amd_backends = hw.available_backends_for_adapter(Some(0x202));
    assert!(
        amd_backends
            .iter()
            .any(|(b, v)| *b == EncoderBackendKind::MediaFoundationHmft && *v == GpuVendor::Amd)
    );
    assert!(
        amd_backends
            .iter()
            .any(|(b, v)| *b == EncoderBackendKind::AmfNative && *v == GpuVendor::Amd)
    );

    let intel_backends = hw.available_backends_for_adapter(Some(0x303));
    assert!(
        intel_backends
            .iter()
            .any(|(b, v)| *b == EncoderBackendKind::OneVplNative && *v == GpuVendor::Intel)
    );
}

#[test]
fn six_track_routing_matrix_toggles_and_bounds_checks() {
    let mut editor = SettingsEditorState::new(RetraceConfig::default(), true);
    assert!(editor.draft.audio.sources[0].tracks()[0]);
    assert!(!editor.draft.audio.sources[0].tracks()[2]);

    editor.toggle_source_track(0, 2);
    assert!(editor.draft.audio.sources[0].tracks()[2]);
    assert!(editor.dirty);

    editor.toggle_source_track(0, 0);
    assert!(!editor.draft.audio.sources[0].tracks()[0]);

    // Out-of-bounds indices must safely no-op.
    editor.toggle_source_track(99, 0);
    editor.toggle_source_track(0, 6);
    assert!(!editor.draft.audio.sources[0].tracks()[0]);
    assert!(editor.draft.audio.sources[0].tracks()[2]);
}

#[test]
fn dirty_tracking_reset_hydration_and_connection_gate() {
    let mut saved = RetraceConfig::default();
    saved.replay.duration_secs = 60;
    let mut editor = SettingsEditorState::new(saved.clone(), true);

    assert!(!editor.dirty);
    // Save button must be gated on connected && config_loaded (never overwrite defaults!).
    assert!(!editor.can_save_to_engine(false, false));
    assert!(!editor.can_save_to_engine(true, false));
    assert!(!editor.can_save_to_engine(false, true));
    assert!(editor.can_save_to_engine(true, true));
    assert!(!editor.can_apply(true, true)); // clean draft has nothing to apply

    editor.draft.replay.duration_secs = 120;
    editor.refresh_validation();
    assert!(editor.dirty);
    assert!(!editor.can_apply(false, true));
    assert!(!editor.can_apply(true, false));
    assert!(editor.can_apply(true, true));

    // Background config tick must NOT clobber user's dirty draft.
    let mut bg = saved.clone();
    bg.replay.duration_secs = 90;
    editor.hydrate_from_engine(bg.clone());
    assert_eq!(editor.saved.replay.duration_secs, 90);
    assert_eq!(editor.draft.replay.duration_secs, 120);
    assert!(editor.dirty);

    // Reverting restores the latest saved snapshot.
    editor.reset_draft();
    assert_eq!(editor.draft.replay.duration_secs, 90);
    assert!(!editor.dirty);

    // When clean, hydration updates both saved and draft.
    let mut next_bg = bg;
    next_bg.replay.duration_secs = 30;
    editor.hydrate_from_engine(next_bg.clone());
    assert_eq!(editor.draft.replay.duration_secs, 30);
    assert_eq!(editor.saved.replay.duration_secs, 30);
    assert!(!editor.dirty);

    // Save completion clears dirty when draft matches sent config, keeps dirty on mid-flight edit.
    editor.draft.replay.duration_secs = 180;
    editor.sync_dirty();
    let sent = editor.draft.clone();
    editor.save_in_flight = true;
    editor.mark_saved(sent);
    assert!(!editor.save_in_flight);
    assert!(!editor.dirty);

    editor.draft.replay.duration_secs = 240;
    editor.sync_dirty();
    let sent2 = editor.draft.clone();
    editor.save_in_flight = true;
    editor.draft.video.fps = 120;
    editor.sync_dirty();
    editor.mark_saved(sent2);
    assert!(!editor.save_in_flight);
    assert!(editor.dirty);
    assert_eq!(editor.saved.replay.duration_secs, 240);
    assert_eq!(editor.draft.video.fps, 120);
}

#[test]
fn validation_reports_multiple_section_errors_and_exact_field_boundaries() {
    let mut editor = SettingsEditorState::new(RetraceConfig::default(), true);
    editor.draft.video.output_width = Some(1921); // odd width invalid
    editor.draft.encoder.cqp = 0;
    editor.draft.hotkeys.save_replay = "Alt+F10".to_string();
    editor.draft.hotkeys.toggle_buffer = Some("alt + f10".to_string());
    editor.draft.notifications.chime_volume = 1.5;

    let errs = editor
        .validate_before_apply()
        .expect_err("multiple invalid fields should fail validation");
    assert!(errs.len() >= 4);
    assert!(editor.field_error("video.output_width").is_some());
    assert!(editor.field_error("video.output").is_none()); // boundary safe
    assert!(editor.field_error("encoder.cqp").is_some());
    assert!(editor.field_error("hotkeys.toggle_buffer").is_some());
    assert!(editor.field_error("notifications.chime_volume").is_some());
    assert_eq!(editor.section_error_count(SettingsSection::Video), 2); // odd width + missing height
    assert_eq!(editor.section_error_count(SettingsSection::Encoder), 1);
    assert_eq!(editor.section_error_count(SettingsSection::Hotkeys), 1);
    assert_eq!(
        editor.section_error_count(SettingsSection::Notifications),
        1
    );
}

#[test]
fn format_keystroke_chord_handles_modifiers_cancel_clear_and_validation() {
    use retrace_ui::settings::{HotkeyCaptureOutcome, format_keystroke_chord};

    // Bare modifier keys keep listening.
    for mod_key in ["control", "alt", "shift", "platform", "super", "capslock"] {
        assert_eq!(
            format_keystroke_chord(mod_key, true, false, false, false),
            HotkeyCaptureOutcome::IgnoreModifierOnly
        );
    }

    // Bare Escape cancels; modified Escape binds.
    assert_eq!(
        format_keystroke_chord("escape", false, false, false, false),
        HotkeyCaptureOutcome::Cancel
    );
    assert_eq!(
        format_keystroke_chord("escape", true, false, false, false),
        HotkeyCaptureOutcome::Captured("Ctrl+Escape".to_string())
    );

    // Bare Backspace/Delete clears; modified binds.
    assert_eq!(
        format_keystroke_chord("backspace", false, false, false, false),
        HotkeyCaptureOutcome::Clear
    );
    assert_eq!(
        format_keystroke_chord("delete", false, false, false, false),
        HotkeyCaptureOutcome::Clear
    );

    // Canonical modifier sorting (Ctrl+Alt+Shift+Win) and key capitalization.
    assert_eq!(
        format_keystroke_chord("r", true, true, false, false),
        HotkeyCaptureOutcome::Captured("Ctrl+Alt+R".to_string())
    );
    assert_eq!(
        format_keystroke_chord("f9", false, false, false, false),
        HotkeyCaptureOutcome::Captured("F9".to_string())
    );
    assert_eq!(
        format_keystroke_chord("s", true, false, true, false),
        HotkeyCaptureOutcome::Captured("Ctrl+Shift+S".to_string())
    );
    assert_eq!(
        format_keystroke_chord("printscreen", false, true, false, true),
        HotkeyCaptureOutcome::Captured("Alt+Win+PrintScreen".to_string())
    );
    assert_eq!(
        format_keystroke_chord("-", true, true, false, false),
        HotkeyCaptureOutcome::Captured("Ctrl+Alt+Minus".to_string())
    );

    // Captured chord must always pass retrace-config validation.
    let mut cfg = RetraceConfig::default();
    if let HotkeyCaptureOutcome::Captured(chord) =
        format_keystroke_chord("r", true, true, false, false)
    {
        cfg.hotkeys.save_replay = chord;
    } else {
        panic!("expected captured chord");
    }
    assert!(retrace_config::validate_config(&cfg).is_ok());

    // Unsupported keys report Unrecognized.
    assert!(matches!(
        format_keystroke_chord("unknownkey99", false, false, false, false),
        HotkeyCaptureOutcome::Unrecognized(_)
    ));
}

#[test]
fn theme_palette_adapts_to_ui_config_presets() {
    use retrace_config::{AccentColor, CornerRadiusStyle, ThemePreset, UiConfig, UiDensity};
    use retrace_ui::theme::ThemePalette;

    let def = ThemePalette::from_ui_config(&UiConfig::default());
    let oled = ThemePalette::from_ui_config(&UiConfig {
        theme_preset: ThemePreset::MidnightOled,
        accent_color: AccentColor::Emerald,
        density: UiDensity::Compact,
        corner_radius: CornerRadiusStyle::Rounded,
        show_telemetry_badges: false,
        show_recent_clips: false,
    });

    assert_ne!(def.bg_window, oled.bg_window);
    assert_ne!(def.accent_brand, oled.accent_brand);
    assert!(oled.space_scale < def.space_scale);
    assert!(oled.radius_md > def.radius_md);
}
