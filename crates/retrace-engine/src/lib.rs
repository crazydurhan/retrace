//! Background replay orchestrator, global hotkey service, anti-cheat-safe toast pill overlay,
//! WASAPI chime player, and system tray daemon for Retrace.

pub mod auto_clip;
pub mod autostart;
mod brand;
pub mod chime;
pub mod crash_restart;
pub mod filename;
pub mod game_watch;
pub mod hotkey;
mod match_recorder;
pub mod mic_mute;
pub mod orchestrator;
pub mod pipeline_health;
pub mod sound_keeper;
pub mod startup_settings;
pub mod toast_art;
pub mod toast_pill;
pub mod tray;

pub use chime::{
    EMBEDDED_CHIME_WAV, ParsedWavPcm, parse_pcm16_wav, pcm16_to_le_bytes, scale_pcm16_volume,
};
pub use filename::{FALLBACK_APP_NAME, render_clip_filename, render_clip_stem, unique_clip_path};
pub use hotkey::{
    HotkeyAction, HotkeyChord, HotkeyEvent, HotkeyKey, HotkeyModifiers, parse_hotkey_chord,
};
pub use orchestrator::{
    EngineHandle, EngineHardwareProvider, EngineOrchestrator, EngineOrchestratorOptions,
    HardwareInventory, NullHardwareProvider, SavedReplayInfo,
};
pub use retrace_gallery::MATCHES_FOLDER;
pub use toast_pill::{PillAccent, compute_pill_origin};
pub use tray::{TrayAction, TrayStatus, format_tray_tooltip, generate_status_icon_rgba};

#[cfg(windows)]
pub use chime::ChimePlayer;
#[cfg(windows)]
pub use hotkey::GlobalHotkeyService;
#[cfg(windows)]
pub use toast_pill::ToastPillOverlay;
#[cfg(windows)]
pub use tray::{TrayController, open_clips_folder, spawn_retrace_ui};
