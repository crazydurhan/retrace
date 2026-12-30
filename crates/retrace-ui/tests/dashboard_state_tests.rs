use std::path::PathBuf;

use retrace_config::{AudioMode, RetraceConfig};
use retrace_core::{EncoderBackendKind, ReplayState, VideoCodec};
use retrace_gallery::ClipRecord;
use retrace_ipc::{EngineEvent, EngineTelemetry};
use retrace_ui::state::{
    AppTab, ConnectionStatus, MAX_RECENT_CLIPS, UiAppState, clip_title, format_bytes,
    format_clip_subtitle, format_duration_ms, format_resolution, format_span, short_backend_label,
};

fn sample_rtx5060_telemetry(hdr_tonemap: bool, conflict_hotkey: Option<&str>) -> EngineTelemetry {
    EngineTelemetry {
        state: ReplayState::Buffering,
        active_gpu_name: Some("RTX 5060 Laptop".to_string()),
        active_backend: Some(EncoderBackendKind::NvencNative),
        active_codec: Some(VideoCodec::Av1),
        hdr_tonemap_active: hdr_tonemap,
        optimus_bridge_active: false,
        width: 1920,
        height: 1080,
        fps: 60,
        new_frames_per_sec: 0,
        buffered_secs: 60.0,
        target_secs: 60,
        buffer_ram_mb: 134.0,
        memory_limited: false,
        dropped_frames: 0,
        audio_mode: AudioMode::SingleMix,
        hotkey_conflict: conflict_hotkey.map(|hk| format!("{hk}: already registered")),
        mic_muted: false,
    }
}

fn sample_clip(id: i64, app_name: &str, duration_ms: u64, size_bytes: u64) -> ClipRecord {
    ClipRecord {
        id,
        file_path: PathBuf::from(format!("/clips/{id}_{app_name}.mp4")),
        file_name: format!("2026-12-26_12-00-0{id}_{app_name}.mp4"),
        app_name: app_name.to_string(),
        created_at_unix: 1_798_286_400 + id,
        duration_ms,
        size_bytes,
        width: 1920,
        height: 1080,
        fps: 60.0,
        codec: "av1".to_string(),
        audio_track_names: vec!["Track 1".to_string()],
        thumbnail_path: None,
        recorded: true,
        kept: false,
        named: false,
        auto_kills: None,
        full_match: false,
        kill_marks: Vec::new(),
        user_marks: Vec::new(),
    }
}

#[test]
fn dashboard_state_reflects_telemetry_fallback_and_hotkey_conflict() {
    let mut st = UiAppState::new();
    st.apply_event(EngineEvent::TelemetryTick(sample_rtx5060_telemetry(
        true,
        Some("Alt+F10"),
    )));
    assert!(st.show_hdr_tonemap_badge());
    assert!(st.hotkey_conflict_banner().is_some());
    assert_eq!(st.save_label(), "Save last 60 s");
}

#[test]
fn a_new_window_waits_for_the_engine() {
    let mut st = UiAppState::new();
    assert_eq!(st.active_tab, AppTab::Dashboard);
    assert_eq!(st.connection_status, ConnectionStatus::Connecting);
    assert_eq!(st.status_headline(), "Starting the engine");
    assert!(!st.config_loaded);
    assert!(!st.can_save_settings());
    assert!(!st.is_buffering());
    assert!(!st.show_hdr_tonemap_badge());
    assert!(!st.show_optimus_bridge_badge());
    assert!(st.hotkey_conflict_banner().is_none());
    assert!(st.encoder_fallback_banner().is_none());
    assert!(st.recent_clips.is_empty());

    st.set_active_tab(AppTab::Clips);
    assert_eq!(st.active_tab, AppTab::Clips);
    st.set_active_tab(AppTab::Settings);
    assert_eq!(st.active_tab, AppTab::Settings);
}

#[test]
fn encoder_fallback_and_optimus_badge_and_dismiss() {
    let mut st = UiAppState::new();
    let mut tel = sample_rtx5060_telemetry(false, None);
    tel.optimus_bridge_active = true;
    st.apply_event(EngineEvent::TelemetryTick(tel));
    assert!(!st.show_hdr_tonemap_badge());
    assert!(st.show_optimus_bridge_badge());

    st.apply_event(EngineEvent::EncoderFallback {
        requested: EncoderBackendKind::NvencNative,
        active: EncoderBackendKind::MediaFoundationHmft,
        reason: "nvEncodeAPI64.dll unavailable".to_string(),
    });
    let banner = st
        .encoder_fallback_banner()
        .expect("fallback banner should be visible");
    assert!(banner.starts_with("NVENC is not available, so HMFT encodes the video."));

    st.dismiss_encoder_fallback();
    assert!(st.encoder_fallback_banner().is_none());
}

#[test]
fn hotkey_conflict_event_and_telemetry_clearing() {
    let mut st = UiAppState::new();
    st.apply_event(EngineEvent::HotkeyConflict {
        hotkey: "Alt+F10".to_string(),
        reason: "held by NVIDIA App".to_string(),
    });
    let banner = st
        .hotkey_conflict_banner()
        .expect("conflict banner should be set");
    assert!(banner.contains("Alt+F10"));
    assert!(banner.contains("Choose another shortcut."));

    st.apply_event(EngineEvent::TelemetryTick(sample_rtx5060_telemetry(
        false, None,
    )));
    assert!(st.hotkey_conflict_banner().is_none());
}

#[test]
fn recovery_state_changed_updates_headline_and_clears_toggle_flag() {
    let mut st = UiAppState::new();
    st.set_connection_status(ConnectionStatus::Connected);
    st.begin_buffer_toggle(ReplayState::Buffering);
    st.apply_event(EngineEvent::RecoveryStateChanged {
        state: ReplayState::Recovering,
        detail: Some("DXGI_ERROR_ACCESS_LOST".to_string()),
    });
    assert_eq!(st.status_headline(), "Recording interrupted");
    assert!(st.buffer_toggle_in_flight);
    assert_eq!(
        st.last_recovery_detail.as_deref(),
        Some("DXGI_ERROR_ACCESS_LOST")
    );

    st.apply_event(EngineEvent::RecoveryStateChanged {
        state: ReplayState::Buffering,
        detail: None,
    });
    assert_eq!(st.status_headline(), "Recording to memory");
    assert!(!st.buffer_toggle_in_flight);
    assert!(st.last_recovery_detail.is_none());

    st.apply_event(EngineEvent::RecoveryStateChanged {
        state: ReplayState::Error,
        detail: Some("encoder lost".to_string()),
    });
    assert_eq!(st.status_headline(), "Recording failed");
}

#[test]
fn settings_can_be_saved_with_a_known_engine_or_without_one() {
    let mut st = UiAppState::new();

    // Known from its file, but the engine may have another one.
    st.apply_config(RetraceConfig::default());
    assert!(st.config_loaded);
    assert!(!st.can_save_settings());
    st.set_connection_status(ConnectionStatus::Connected);
    assert!(!st.can_save_settings());

    st.config_synced = true;
    assert!(st.can_save_settings());

    // Without the engine, they go to the file it reads when it starts.
    st.set_connection_status(ConnectionStatus::Off);
    assert!(st.can_save_settings());
    st.set_connection_status(ConnectionStatus::Connected);
    assert!(!st.can_save_settings(), "the engine has not sent them yet");
}

#[test]
fn an_engine_that_is_gone_neither_records_nor_answers() {
    let mut st = UiAppState::new();
    st.set_connection_status(ConnectionStatus::Connected);
    st.apply_event(EngineEvent::TelemetryTick(sample_rtx5060_telemetry(
        false, None,
    )));
    st.save_in_flight = true;
    st.begin_buffer_toggle(ReplayState::Stopped);
    assert!(st.is_buffering());
    assert_eq!(st.status_headline(), "Recording to memory");
    assert_eq!(st.status_word(), "Recording");

    st.set_connection_status(ConnectionStatus::Off);
    assert!(!st.is_buffering());
    assert!(!st.save_in_flight);
    assert!(!st.buffer_toggle_in_flight);
    assert_eq!(st.status_headline(), "The engine is off");
    assert_eq!(st.status_word(), "Engine off");

    st.set_connection_status(ConnectionStatus::Connecting);
    assert!(!st.is_buffering());
    assert_eq!(st.status_headline(), "Starting the engine");
}

#[test]
fn stale_telemetry_tick_preserves_buffer_toggle_in_flight() {
    let mut st = UiAppState::new();
    st.set_connection_status(ConnectionStatus::Connected);

    // StopBuffer requested while Buffering: stale Buffering tick must keep flag set.
    let buffering_tel = sample_rtx5060_telemetry(false, None);
    st.apply_event(EngineEvent::TelemetryTick(buffering_tel.clone()));
    st.begin_buffer_toggle(ReplayState::Stopped);
    st.apply_event(EngineEvent::TelemetryTick(buffering_tel));
    assert!(st.buffer_toggle_in_flight);

    // Matching Stopped tick clears the flag.
    let mut stopped_tel = sample_rtx5060_telemetry(false, None);
    stopped_tel.state = ReplayState::Stopped;
    st.apply_event(EngineEvent::TelemetryTick(stopped_tel.clone()));
    assert!(!st.buffer_toggle_in_flight);
    assert_eq!(st.status_headline(), "Recording is off");

    // StartBuffer requested while Stopped: stale Stopped tick must keep flag set.
    st.begin_buffer_toggle(ReplayState::Buffering);
    st.apply_event(EngineEvent::TelemetryTick(stopped_tel));
    assert!(st.buffer_toggle_in_flight);

    // Explicit finish clears even before the next tick.
    st.finish_buffer_toggle();
    assert!(!st.buffer_toggle_in_flight);
    assert_eq!(st.pending_buffer_target, None);
}

#[test]
fn recent_clips_are_capped_and_selection_opens_clips_tab() {
    let mut st = UiAppState::new();
    let mut clips = vec![
        sample_clip(1, "Valorant", 60_000, 42 * 1024 * 1024),
        sample_clip(2, "CS2", 60_000, 39 * 1024 * 1024),
        sample_clip(3, "Desktop", 45_000, 18 * 1024 * 1024),
        sample_clip(4, "Elden Ring", 60_000, 51 * 1024 * 1024),
        sample_clip(5, "Extra1", 30_000, 10 * 1024 * 1024),
        sample_clip(6, "Extra2", 30_000, 10 * 1024 * 1024),
    ];
    clips.extend((7..100).map(|id| sample_clip(id, "Extra", 30_000, 10 * 1024 * 1024)));
    st.set_recent_clips(clips);
    assert_eq!(st.recent_clips.len(), MAX_RECENT_CLIPS);
    assert_eq!(st.recent_clips[0].app_name, "Valorant");
    assert_eq!(st.recent_clips[3].app_name, "Elden Ring");

    st.select_clip_and_open_gallery(3);
    assert_eq!(st.selected_clip_id, Some(3));
    assert_eq!(st.active_tab, AppTab::Clips);
}

#[test]
fn clip_saved_event_increments_seq_and_sets_notice() {
    let mut st = UiAppState::new();
    st.save_in_flight = true;
    assert_eq!(st.last_saved_seq, 0);

    st.apply_event(EngineEvent::ClipSaved {
        path: PathBuf::from("/clips/2026-12-26_12-00-00_Valorant.mp4"),
        app_name: "Valorant".to_string(),
        duration_ms: 60_000,
        size_bytes: 40_265_318,
    });
    assert_eq!(st.last_saved_seq, 1);
    assert!(!st.save_in_flight);
    let clip = st.last_saved_clip.expect("the clip is kept for a notice");
    assert_eq!(clip.describe(), "Valorant, 01:00, 38.4 MB");
}

#[test]
fn telemetry_facts_and_held_length_tolerate_bad_readings() {
    let mut st = UiAppState::new();
    assert_eq!(st.buffered_secs(), 0);
    assert_eq!(st.save_label(), "Save clip");

    let mut tel = sample_rtx5060_telemetry(true, None);
    tel.buffered_secs = 60.4;
    tel.buffer_ram_mb = 133.6;
    st.apply_event(EngineEvent::TelemetryTick(tel));
    let facts: Vec<String> = st
        .telemetry_facts()
        .into_iter()
        .map(|(value, detail)| format!("{value} {detail}").trim().to_string())
        .collect();
    assert_eq!(
        facts,
        [
            "AV1 1080p at 60 fps",
            "RTX 5060 Laptop with NVENC",
            "134 MB of memory",
            "0 dropped frames",
            "Single track audio",
            "Monitor 1",
        ]
    );

    let mut in_game = sample_rtx5060_telemetry(false, None);
    in_game.new_frames_per_sec = 57;
    st.apply_event(EngineEvent::TelemetryTick(in_game));
    let (count, detail) = &st.telemetry_facts()[2];
    assert_eq!(count, "57");
    assert!(detail.starts_with("different frames per second"));

    let mut over = sample_rtx5060_telemetry(false, None);
    over.audio_mode = AudioMode::MultiTrack;
    over.buffered_secs = 90.0;
    st.apply_event(EngineEvent::TelemetryTick(over));
    assert_eq!(st.audio_mode_label(), "Six-track");
    assert_eq!(
        st.buffered_secs(),
        60,
        "held length is capped at the target"
    );

    let mut nan_tel = sample_rtx5060_telemetry(false, None);
    nan_tel.buffered_secs = f32::NAN;
    nan_tel.buffer_ram_mb = f32::INFINITY;
    st.apply_event(EngineEvent::TelemetryTick(nan_tel));
    assert_eq!(st.buffered_secs(), 0);
    assert!(
        st.telemetry_facts()
            .iter()
            .any(|(value, _)| value == "0 MB")
    );
}

#[test]
fn status_detail_describes_filling_ready_and_stopped() {
    let mut st = UiAppState::new();
    st.set_connection_status(ConnectionStatus::Off);
    assert!(st.status_detail().contains("until it runs"));
    st.set_connection_status(ConnectionStatus::Connected);
    assert_eq!(st.status_detail(), "Start recording to save clips.");
    st.config.general.record_in_games = true;
    assert_eq!(st.status_detail(), "Recording starts when a game opens.");

    let mut tel = sample_rtx5060_telemetry(false, None);
    tel.buffered_secs = 12.0;
    st.apply_event(EngineEvent::TelemetryTick(tel));
    assert_eq!(st.status_detail(), "Filling up, 00:12 of 01:00 held.");
    assert_eq!(st.save_label(), "Save last 12 s");

    st.apply_event(EngineEvent::TelemetryTick(sample_rtx5060_telemetry(
        false, None,
    )));
    assert_eq!(st.status_detail(), "The last 60 s are ready to save.");
}

#[test]
fn memory_strip_stops_follow_the_configured_length() {
    let mut st = UiAppState::new();
    let stops = |st: &UiAppState| -> Vec<u32> {
        st.strip_stops().into_iter().map(|(secs, _)| secs).collect()
    };
    assert_eq!(stops(&st), [30, 60, 120, 300]);
    assert_eq!(st.strip_position(300), 1.0);
    assert!(st.strip_position(30) > 0.3);

    // A custom length gets its own mark.
    st.config.replay.duration_secs = 200;
    assert_eq!(stops(&st), [30, 60, 120, 200, 300]);

    // A preset that would collide with the custom length gives way to it.
    st.config.replay.duration_secs = 290;
    assert_eq!(stops(&st), [30, 60, 120, 290]);

    // Lengths beyond the presets stretch the strip.
    st.config.replay.duration_secs = 600;
    assert_eq!(st.strip_scale_secs(), 600);
    assert_eq!(st.strip_position(600), 1.0);
    assert_eq!(stops(&st).last(), Some(&600));

    assert_eq!(format_span(45), "45 s");
    assert_eq!(format_span(60), "60 s");
    assert_eq!(format_span(120), "2 min");
    assert_eq!(format_span(150), "2 min 30 s");
}

#[test]
fn config_and_formatting_helpers() {
    let mut st = UiAppState::new();
    let mut cfg = RetraceConfig::default();
    cfg.hotkeys.save_replay = "Ctrl+Shift+R".to_string();
    cfg.replay.duration_secs = 120;
    st.apply_config(cfg);
    assert_eq!(st.config.hotkeys.save_replay, "Ctrl+Shift+R");
    assert_eq!(st.config.replay.duration_secs, 120);

    assert_eq!(format_duration_ms(45_000), "00:45");
    assert_eq!(format_duration_ms(60_000), "01:00");
    assert_eq!(format_duration_ms(3_723_000), "01:02:03");

    assert_eq!(format_bytes(512 * 1024), "512 KB");
    assert_eq!(format_bytes(42 * 1024 * 1024), "42 MB");
    assert_eq!(format_bytes(40_265_318), "38.4 MB");
    assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.0 GB");

    assert_eq!(format_resolution(1280, 720), "720p");
    assert_eq!(format_resolution(1920, 1080), "1080p");
    assert_eq!(format_resolution(2560, 1440), "1440p");
    assert_eq!(format_resolution(3840, 2160), "2160p");
    assert_eq!(format_resolution(3440, 1440), "3440×1440");

    assert_eq!(
        short_backend_label(EncoderBackendKind::NvencNative),
        "NVENC"
    );
    assert_eq!(short_backend_label(EncoderBackendKind::AmfNative), "AMF");
    assert_eq!(
        short_backend_label(EncoderBackendKind::OneVplNative),
        "oneVPL"
    );
    assert_eq!(
        short_backend_label(EncoderBackendKind::MediaFoundationHmft),
        "HMFT"
    );

    let clip = sample_clip(1, "Valorant", 60_000, 42 * 1024 * 1024);
    assert_eq!(clip_title(&clip), "Valorant");
    assert_eq!(format_clip_subtitle(&clip), "01:00, 42 MB");

    let named = ClipRecord {
        named: true,
        file_name: "Son ace.mp4".to_string(),
        ..clip
    };
    assert_eq!(clip_title(&named), "Son ace");
    assert_eq!(format_clip_subtitle(&named), "Valorant, 01:00, 42 MB");
}

#[test]
fn memory_limit_notice_suggests_enough_memory_for_the_target() {
    let mut st = UiAppState::new();
    st.set_connection_status(ConnectionStatus::Connected);
    let mut cfg = RetraceConfig::default();
    cfg.replay.duration_secs = 600;
    cfg.replay.max_memory_mb = 1024;
    st.apply_config(cfg.clone());

    let mut tel = sample_rtx5060_telemetry(false, None);
    tel.target_secs = 600;
    tel.buffered_secs = 300.0;
    tel.buffer_ram_mb = 1020.0;
    st.apply_event(EngineEvent::TelemetryTick(tel.clone()));
    assert!(st.memory_limit_notice().is_none(), "still filling up");

    tel.memory_limited = true;
    st.apply_event(EngineEvent::TelemetryTick(tel.clone()));
    let notice = st.memory_limit_notice().expect("limit reached");
    assert!(
        notice.message.contains("5 min of 10 min"),
        "{}",
        notice.message
    );
    // Twice the footage needs about 2040 MB, plus headroom, in steps of 256 MB.
    assert_eq!(notice.suggested_mb, Some(2560));
    assert!(!st.status_detail().contains("Filling up"));

    // Nothing to suggest once the limit is at its maximum.
    cfg.replay.max_memory_mb = 8192;
    st.apply_config(cfg);
    assert_eq!(st.memory_limit_notice().unwrap().suggested_mb, None);

    tel.state = ReplayState::Stopped;
    st.apply_event(EngineEvent::TelemetryTick(tel));
    assert!(st.memory_limit_notice().is_none());
}

#[test]
fn a_muted_microphone_is_shown_only_if_it_would_be_recorded() {
    let mut state = UiAppState::new();
    state.set_connection_status(ConnectionStatus::Connected);
    assert!(!state.is_mic_muted());
    state.apply_event(EngineEvent::TelemetryTick(EngineTelemetry {
        mic_muted: true,
        ..EngineTelemetry::default()
    }));
    assert!(state.is_mic_muted());
    state.config.audio.sources.clear();
    assert!(!state.is_mic_muted());
}

#[test]
fn an_hour_on_the_disk_is_measured_from_the_replay() {
    let mut state = UiAppState::default();
    state.telemetry.buffered_secs = 5.0;
    state.telemetry.buffer_ram_mb = 50.0;
    assert_eq!(state.gb_per_hour(), None, "too short to say");
    state.telemetry.buffered_secs = 60.0;
    state.telemetry.buffer_ram_mb = 900.0;
    assert_eq!(state.gb_per_hour(), Some(53));
    state.telemetry.buffer_ram_mb = 1.0;
    assert_eq!(state.gb_per_hour(), Some(1));
}
