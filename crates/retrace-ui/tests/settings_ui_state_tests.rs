use std::time::{Duration, Instant};

use retrace_config::{AudioMode, AudioSourceConfig, RetraceConfig, SettingsMode};
use retrace_core::{
    AudioDeviceInfo, CaptureTarget, EncoderBackendKind, EncoderCapability, GpuAdapterInfo,
    GpuVendor, MonitorInfo, VideoCodec,
};
use retrace_ui::settings::{
    HardwareInventory, SettingsEditorState, SettingsSection, process_loopback_needs,
};
use retrace_ui::trouble::Problem;

#[test]
fn settings_editor_gates_process_loopback_and_blocks_invalid_config() {
    let mut editor = SettingsEditorState::new(RetraceConfig::default(), false /* old Win10 */);
    assert!(!editor.can_add_process_loopback());
    editor.draft.replay.duration_secs = 0;
    editor.changed();
    assert_eq!(
        editor.field_error("replay.duration_secs").as_deref(),
        Some("Enter 15 to 600 seconds.")
    );
    assert_eq!(editor.section_error_count(SettingsSection::ReplayBuffer), 1);
}

#[test]
fn only_a_change_to_the_picture_starts_the_recording_anew() {
    let note = |section: SettingsSection| section.change_note().unwrap_or_default();
    assert!(note(SettingsSection::Video).contains("recording in memory"));
    assert!(note(SettingsSection::Encoder).contains("recording in memory"));
    assert!(note(SettingsSection::Audio).contains("sound in memory"));
    assert_eq!(note(SettingsSection::Hotkeys), "");
}

#[test]
fn sections_have_their_labels() {
    let labels: Vec<&str> = SettingsSection::ALL.iter().map(|s| s.label()).collect();
    assert_eq!(
        labels,
        vec![
            "General",
            "Appearance",
            "Video",
            "Encoder",
            "Audio",
            "Clips",
            "Automatic clips",
            "Shortcuts",
            "Notifications",
            "Updates",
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

    let simple_replay = editor.visible_fields_for_section(SettingsSection::ReplayBuffer);
    assert!(simple_replay.contains(&"duration_secs"));
    assert!(!simple_replay.contains(&"max_memory_mb"));
    assert!(!simple_replay.contains(&"filename_template"));
    assert!(simple_replay.contains(&"match_recording.enabled"));
    assert!(!simple_replay.contains(&"match_recording.max_gb"));
    editor.draft.match_recording.enabled = true;
    let with_matches = editor.visible_fields_for_section(SettingsSection::ReplayBuffer);
    assert!(with_matches.contains(&"match_recording.max_gb"));
    assert!(with_matches.contains(&"match_recording.kill_marks"));
    assert!(with_matches.contains(&"hotkeys.mark_moment"));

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
}

#[test]
fn process_loopback_include_and_exclude_are_strictly_os_gated() {
    let mut old_win10 = SettingsEditorState::new(RetraceConfig::default(), false);
    assert!(!old_win10.can_add_process_loopback());
    let tooltip = old_win10
        .process_loopback_tooltip()
        .expect("old Win10 must report tooltip");
    assert!(tooltip.contains("20348"));
    assert_eq!(tooltip, process_loopback_needs());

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
        "AMD AMF, planned"
    );
    assert_eq!(
        SettingsEditorState::encoder_backend_label(
            EncoderBackendKind::OneVplNative,
            GpuVendor::Intel
        ),
        "Intel oneVPL, planned"
    );
    assert_eq!(
        SettingsEditorState::encoder_backend_label(
            EncoderBackendKind::NvencNative,
            GpuVendor::Nvidia
        ),
        "NVENC"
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

    let chosen = |id: &str| CaptureTarget::MonitorId(id.to_string());
    assert_eq!(hw.missing_monitor(&chosen("mon-2")), Some("mon-2"));
    assert_eq!(hw.missing_monitor(&chosen("mon-1")), None);
    assert_eq!(hw.missing_monitor(&CaptureTarget::PrimaryMonitor), None);
    let not_loaded = HardwareInventory::default();
    assert_eq!(not_loaded.missing_monitor(&chosen("mon-2")), None);

    let above = |target: &CaptureTarget, fps| hw.refresh_rate_below(target, fps);
    assert_eq!(above(&CaptureTarget::PrimaryMonitor, 240), None);
    assert_eq!(above(&CaptureTarget::PrimaryMonitor, 241), None);
    assert_eq!(above(&CaptureTarget::PrimaryMonitor, 242), Some(240));
    assert_eq!(above(&chosen("mon-1"), 300), Some(240));
    // The primary monitor is recorded while the chosen one is not connected.
    assert_eq!(above(&chosen("mon-2"), 300), Some(240));
    assert_eq!(
        not_loaded.refresh_rate_below(&CaptureTarget::PrimaryMonitor, 240),
        None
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

/// What is saved once the user has stopped changing things.
fn saved_later(editor: &mut SettingsEditorState) -> Option<RetraceConfig> {
    editor.due(Instant::now() + Duration::from_secs(10))
}

#[test]
fn changes_are_saved_without_a_button() {
    let mut editor = SettingsEditorState::new(RetraceConfig::default(), true);
    assert_eq!(saved_later(&mut editor), None, "nothing has changed yet");

    editor.draft.video.fps = 120;
    editor.changed();
    assert_eq!(editor.due(Instant::now()), None, "more may follow");
    let sent = saved_later(&mut editor).expect("the change is due");
    assert_eq!(sent.video.fps, 120);

    // One request at a time, with what the user changes meanwhile in the next one.
    editor.save_in_flight = true;
    editor.draft.video.fps = 144;
    editor.changed();
    editor.save_now();
    assert_eq!(editor.due(Instant::now()), None);
    let before = editor.mark_saved(sent);
    assert_eq!(before, RetraceConfig::default());
    assert!(editor.dirty);
    let sent = editor.due(Instant::now()).expect("the newer change is due");
    assert_eq!(sent.video.fps, 144);
    editor.mark_saved(sent);
    assert!(!editor.dirty);
    assert_eq!(saved_later(&mut editor), None);

    // Typing takes longer than a click.
    editor.draft.replay.duration_secs = 45;
    editor.typed();
    assert_eq!(editor.due(Instant::now() + Duration::from_secs(1)), None);
    assert!(saved_later(&mut editor).is_some());
}

#[test]
fn values_that_are_not_valid_yet_keep_nothing_else_from_being_saved() {
    let mut editor = SettingsEditorState::new(RetraceConfig::default(), true);
    editor.draft.replay.duration_secs = 5;
    editor.draft.video.output_width = Some(1920);
    editor.draft.video.fps = 120;
    editor.typed();

    let sent = saved_later(&mut editor).expect("the frame rate is valid");
    let default = RetraceConfig::default();
    assert_eq!(sent.video.fps, 120);
    assert_eq!(sent.replay.duration_secs, default.replay.duration_secs);
    assert_eq!(sent.video.output_width, None, "it has no height yet");
    editor.mark_saved(sent);

    // The user still sees what they typed, and what is wrong with it.
    assert_eq!(editor.draft.replay.duration_secs, 5);
    assert!(editor.field_error("replay.duration_secs").is_some());
    editor.changed();
    assert_eq!(saved_later(&mut editor), None);

    editor.drop_invalid();
    assert!(!editor.dirty);
    assert!(editor.validation_errors.is_empty());

    // Values that are only wrong together.
    editor.draft.hotkeys.toggle_buffer = Some(editor.saved.hotkeys.save_replay.clone());
    editor.draft.encoder.max_bitrate_kbps = Some(20_000);
    editor.draft.encoder.bitrate_kbps = 30_000;
    editor.draft.video.fps = 30;
    editor.changed();
    let sent = saved_later(&mut editor).expect("the frame rate is valid");
    assert_eq!(sent.video.fps, 30);
    assert_eq!(sent.encoder, editor.saved.encoder);
    assert_eq!(sent.hotkeys, editor.saved.hotkeys);
}

#[test]
fn settings_that_were_not_taken_are_not_sent_again() {
    let mut editor = SettingsEditorState::new(RetraceConfig::default(), true);
    editor.draft.video.fps = 120;
    editor.changed();
    let sent = saved_later(&mut editor).expect("the change is due");
    editor.save_in_flight = true;
    editor.mark_save_rejected(sent, Problem::new("The disk is full."));
    assert!(editor.dirty);
    assert_eq!(
        editor.problem.as_ref().map(|problem| problem.text.as_str()),
        Some("The disk is full.")
    );
    editor.save_now();
    assert_eq!(saved_later(&mut editor), None);

    // The next change tries again and takes the message away.
    editor.draft.video.fps = 144;
    editor.changed();
    assert_eq!(editor.problem, None);
    assert!(saved_later(&mut editor).is_some());

    // Nobody knows whether these arrived.
    editor.save_in_flight = true;
    editor.mark_save_lost();
    assert!(editor.due(Instant::now()).is_some());
}

#[test]
fn settings_from_the_engine_keep_what_the_user_changed_since() {
    let mut editor = SettingsEditorState::new(RetraceConfig::default(), true);
    editor.draft.replay.duration_secs = 120;
    editor.changed();

    let mut engine = RetraceConfig::default();
    engine.replay.duration_secs = 90;
    engine.general.record_in_games = !engine.general.record_in_games;
    editor.hydrate_from_engine(engine.clone());
    assert_eq!(editor.saved, engine);
    assert_eq!(editor.draft.replay.duration_secs, 120);
    assert_eq!(
        editor.draft.general.record_in_games, engine.general.record_in_games,
        "settings that the user left alone come from the engine"
    );
    assert!(editor.dirty);

    editor.draft = engine.clone();
    editor.refresh_validation();
    engine.replay.duration_secs = 30;
    editor.hydrate_from_engine(engine);
    assert_eq!(editor.draft.replay.duration_secs, 30);
    assert!(!editor.dirty);
}

#[test]
fn undoing_a_change_keeps_newer_ones() {
    let mut editor = SettingsEditorState::new(RetraceConfig::default(), true);
    editor.draft.video.fps = 144;
    editor.changed();
    let sent = saved_later(&mut editor).expect("the change is due");
    let before = editor.mark_saved(sent);

    editor.draft.notifications.chime_volume = 0.25;
    editor.typed();
    editor.restore(before.clone());
    let sent = editor
        .due(Instant::now())
        .expect("an undo is saved at once");
    assert_eq!(sent.video.fps, before.video.fps);
    assert_eq!(sent.notifications.chime_volume, 0.25);
}

#[test]
fn validation_reports_multiple_section_errors_and_exact_field_boundaries() {
    let mut editor = SettingsEditorState::new(RetraceConfig::default(), true);
    editor.draft.video.output_width = Some(1921); // odd width invalid
    editor.draft.encoder.cqp = 0;
    editor.draft.hotkeys.save_replay = "Alt+F10".to_string();
    editor.draft.hotkeys.toggle_buffer = Some("alt + f10".to_string());
    editor.draft.notifications.chime_volume = 1.5;

    editor.refresh_validation();
    assert!(editor.validation_errors.len() >= 4);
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
        ..UiConfig::default()
    });

    assert_ne!(def.bg_window, oled.bg_window);
    assert_ne!(def.signal, oled.signal);
    assert!(oled.space_scale < def.space_scale);
    assert!(oled.radius > def.radius);
}
