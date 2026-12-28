//! The language is one for the whole process, so these checks have a process of their own.

use std::path::PathBuf;

use retrace_config::RetraceConfig;
use retrace_core::{EncoderBackendKind, Language, ReplayState, set_language};
use retrace_ipc::{EngineEvent, EngineTelemetry};
use retrace_ui::settings::{SettingsEditorState, SettingsSection};
use retrace_ui::state::{
    AppTab, ConnectionStatus, UiAppState, format_bytes, format_span, track_label,
};
use retrace_ui::trouble::Remedy;

#[test]
fn the_window_speaks_turkish() {
    set_language(Language::Turkish);

    let tabs = [AppTab::Dashboard, AppTab::Clips, AppTab::Settings].map(AppTab::label);
    assert_eq!(tabs, ["Ana sayfa", "Klipler", "Ayarlar"]);
    let sections = SettingsSection::ALL.map(SettingsSection::label);
    assert_eq!(
        sections,
        [
            "Genel",
            "Görünüm",
            "Video",
            "Kodlayıcı",
            "Ses",
            "Klipler",
            "Otomatik klip",
            "Kısayollar",
            "Bildirimler",
            "Güncellemeler",
        ]
    );

    let mut state = UiAppState::new();
    assert_eq!(state.status_headline(), "Motor başlatılıyor");
    state.set_connection_status(ConnectionStatus::Off);
    assert_eq!(state.status_headline(), "Kayıt motoru kapalı");
    assert_eq!(Remedy::StartEngine.label(), "Motoru başlat");

    state.set_connection_status(ConnectionStatus::Connected);
    let mut telemetry = EngineTelemetry {
        state: ReplayState::Buffering,
        buffered_secs: 60.0,
        target_secs: 60,
        ..EngineTelemetry::default()
    };
    state.apply_event(EngineEvent::TelemetryTick(telemetry.clone()));
    assert_eq!(state.save_label(), "Son 60 sn'yi kaydet");
    telemetry.target_secs = 120;
    telemetry.buffered_secs = 120.0;
    state.apply_event(EngineEvent::TelemetryTick(telemetry));
    assert_eq!(state.save_label(), "Son 2 dk'yı kaydet");

    state.apply_event(EngineEvent::EncoderFallback {
        requested: EncoderBackendKind::NvencNative,
        active: EncoderBackendKind::MediaFoundationHmft,
        reason: String::new(),
    });
    let banner = state.encoder_fallback_banner().unwrap();
    assert!(banner.starts_with("NVENC kullanılamıyor"), "{banner}");
    state.apply_event(EngineEvent::ClipSaved {
        path: PathBuf::from("/clips/a.mp4"),
        app_name: "Valorant".to_string(),
        duration_ms: 60_000,
        size_bytes: 40_265_318,
    });
    let clip = state.last_saved_clip.unwrap();
    assert_eq!(clip.describe(), "Valorant, 01:00, 38,4 MB");

    assert_eq!(format_span(150), "2 dk 30 sn");
    assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2,0 GB");
    assert_eq!(track_label("Track 2"), "Parça 2");
    assert_eq!(track_label("Track Mania"), "Track Mania");

    let mut editor = SettingsEditorState::new(RetraceConfig::default(), true);
    editor.draft.replay.duration_secs = 5;
    editor.changed();
    assert_eq!(
        editor.field_error("replay.duration_secs").as_deref(),
        Some("15 ile 600 saniye arası yaz.")
    );
}
