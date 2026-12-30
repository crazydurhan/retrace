//! Decoupled UI view-model state, IPC event reducer, and formatting helpers.
//!
//! Keeping all dashboard and navigation state in plain Rust types allows headless unit and
//! integration testing via `cargo test -p retrace-ui` without requiring a GPU or display server.

use std::path::{Path, PathBuf};
use std::time::Instant;

use retrace_config::{AudioMode, MAX_MEMORY_MB_RANGE, RetraceConfig};
use retrace_core::{CaptureTarget, EncoderBackendKind, ReplayState, RetraceError, decimal, tr};
use retrace_gallery::{ClipRecord, GalleryFilter, GalleryStore};
use retrace_ipc::{EngineEvent, EngineTelemetry};

use crate::trouble::Problem;
use crate::updates::UpdateCheck;

/// Maximum number of recent clip thumbnail cards displayed on the Control Center dashboard.
pub const MAX_RECENT_CLIPS: usize = 32;

/// Preset replay lengths marked along the dashboard memory strip.
pub const QUICK_DURATIONS: [u32; 4] = [30, 60, 120, 300];

/// Top-level navigation tabs in the Retrace desktop window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppTab {
    /// Control Center: status, live telemetry, quick settings, recent clips.
    #[default]
    Dashboard,
    /// Clip Gallery, D3D11VA Player, and lossless trimmer (`Klipler`).
    Clips,
    /// Simple & Advanced settings panel.
    Settings,
}

impl AppTab {
    /// Name in the bar at the top.
    pub fn label(self) -> &'static str {
        match self {
            Self::Dashboard => tr("Dashboard", "Ana sayfa"),
            Self::Clips => tr("Clips", "Klipler"),
            Self::Settings => tr("Settings", "Ayarlar"),
        }
    }
}

/// Whether this window talks to `retrace-engine`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionStatus {
    /// The engine was just started or has not answered yet.
    #[default]
    Connecting,
    Connected,
    /// The engine is not running, or stopped answering.
    Off,
}

impl ConnectionStatus {
    /// Returns `true` when actively connected to `retrace-engine`.
    #[inline]
    pub const fn is_connected(self) -> bool {
        matches!(self, Self::Connected)
    }
}

/// A clip that was just saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedClip {
    pub path: PathBuf,
    pub app_name: String,
    pub duration_ms: u64,
    pub size_bytes: u64,
}

impl SavedClip {
    /// App, length, and size.
    pub fn describe(&self) -> String {
        let name = match self.app_name.trim() {
            "" => self.path.file_stem().and_then(|name| name.to_str()),
            name => Some(name),
        };
        format!(
            "{}, {}, {}",
            name.unwrap_or("Retrace"),
            format_duration_ms(self.duration_ms),
            format_bytes(self.size_bytes)
        )
    }
}

/// Reactive view-model state shared by the GPUI shell and headless tests.
#[derive(Debug, Clone)]
pub struct UiAppState {
    /// Currently selected top-level tab.
    pub active_tab: AppTab,
    /// Current IPC connection status with `retrace-engine`.
    pub connection_status: ConnectionStatus,
    /// Latest live telemetry snapshot reported by the engine.
    pub telemetry: EngineTelemetry,
    /// The saved settings.
    pub config: RetraceConfig,
    /// Whether [`Self::config`] is known, from the engine or from its file.
    pub config_loaded: bool,
    /// Whether [`Self::config`] came from the engine since it was last connected.
    pub config_synced: bool,
    /// Up to [`MAX_RECENT_CLIPS`] newest indexed clips for the dashboard grid.
    pub recent_clips: Vec<ClipRecord>,
    /// Clip selected from the dashboard (handed off to the Clips tab).
    pub selected_clip_id: Option<i64>,
    /// Active global hotkey conflict banner message, if any.
    pub hotkey_conflict: Option<String>,
    /// The encoder that is not available and the one that took its place.
    pub encoder_fallback: Option<(EncoderBackendKind, EncoderBackendKind)>,
    /// Optional diagnostic detail accompanying the latest recovery state change.
    pub last_recovery_detail: Option<String>,
    /// The clip saved last, until the user dismisses the notice about it.
    pub last_saved_clip: Option<SavedClip>,
    /// Newer version that can be downloaded, until the user dismisses it.
    pub available_update: Option<String>,
    /// What the last look for a newer version found.
    pub update_check: UpdateCheck,
    /// What the engine could not do for the user.
    pub problem: Option<Problem>,
    /// When the latest clip was saved, used to run the strip's flyback animation once.
    pub last_saved_at: Option<Instant>,
    /// Monotonic counter incremented on every [`EngineEvent::ClipSaved`] notification.
    pub last_saved_seq: u64,
    /// Whether a manual `SaveReplay` command is currently awaiting engine completion.
    pub save_in_flight: bool,
    /// Whether a `StartBuffer`/`StopBuffer` command is currently awaiting confirmation.
    pub buffer_toggle_in_flight: bool,
    /// Expected post-toggle [`ReplayState`] so stale pre-toggle ticks do not clear in-flight state.
    pub pending_buffer_target: Option<ReplayState>,
}

/// See [`UiAppState::strip_position`]. `scale` is the length that fills the strip.
pub fn strip_share(secs: f32, scale: f32) -> f32 {
    (secs / scale).sqrt().clamp(0.0, 1.0)
}

impl UiAppState {
    /// State before the engine has answered.
    pub fn new() -> Self {
        Self {
            active_tab: AppTab::Dashboard,
            connection_status: ConnectionStatus::default(),
            telemetry: EngineTelemetry::default(),
            config: RetraceConfig::default(),
            config_loaded: false,
            config_synced: false,
            recent_clips: Vec::new(),
            selected_clip_id: None,
            hotkey_conflict: None,
            encoder_fallback: None,
            last_recovery_detail: None,
            last_saved_clip: None,
            available_update: None,
            update_check: UpdateCheck::default(),
            problem: None,
            last_saved_at: None,
            last_saved_seq: 0,
            save_in_flight: false,
            buffer_toggle_in_flight: false,
            pending_buffer_target: None,
        }
    }

    /// Reduces an asynchronous [`EngineEvent`] broadcast into the UI view-model.
    pub fn apply_event(&mut self, event: EngineEvent) {
        match event {
            EngineEvent::TelemetryTick(tel) => {
                self.hotkey_conflict = tel.hotkey_conflict.clone();
                if let Some(target) = self.pending_buffer_target
                    && (tel.state == target || tel.state == ReplayState::Error)
                {
                    self.finish_buffer_toggle();
                }
                self.telemetry = tel;
            }
            EngineEvent::ClipSaved {
                path,
                app_name,
                duration_ms,
                size_bytes,
            } => {
                self.last_saved_seq = self.last_saved_seq.wrapping_add(1);
                self.last_saved_at = Some(Instant::now());
                self.save_in_flight = false;
                self.last_saved_clip = Some(SavedClip {
                    path,
                    app_name,
                    duration_ms,
                    size_bytes,
                });
            }
            EngineEvent::HotkeyConflict { hotkey, reason } => {
                let message = format!("{hotkey}: {reason}");
                self.telemetry.hotkey_conflict = Some(message.clone());
                self.hotkey_conflict = Some(message);
            }
            EngineEvent::EncoderFallback {
                requested,
                active,
                reason,
            } => {
                tracing::warn!(?requested, ?active, reason, "encoder fallback");
                self.encoder_fallback = Some((requested, active));
            }
            EngineEvent::RecoveryStateChanged { state, detail } => {
                self.telemetry.state = state;
                self.last_recovery_detail = detail;
                if let Some(target) = self.pending_buffer_target {
                    if state == target || state == ReplayState::Error {
                        self.finish_buffer_toggle();
                    }
                } else if matches!(
                    state,
                    ReplayState::Buffering | ReplayState::Stopped | ReplayState::Error
                ) {
                    self.buffer_toggle_in_flight = false;
                }
            }
        }
    }

    /// Takes over the saved settings.
    pub fn apply_config(&mut self, cfg: RetraceConfig) {
        self.config = cfg;
        self.config_loaded = true;
    }

    /// Records that a buffer start/stop toggle targeting `target` is awaiting confirmation.
    pub fn begin_buffer_toggle(&mut self, target: ReplayState) {
        self.buffer_toggle_in_flight = true;
        self.pending_buffer_target = Some(target);
    }

    /// Clears the in-flight buffer toggle state and any pending target transition.
    pub fn finish_buffer_toggle(&mut self) {
        self.buffer_toggle_in_flight = false;
        self.pending_buffer_target = None;
    }

    /// Whether a changed setting can be saved right away.
    pub fn can_save_settings(&self) -> bool {
        match self.connection_status {
            ConnectionStatus::Connecting => false,
            ConnectionStatus::Connected => self.config_synced,
            // The engine reads them from their file when it starts.
            ConnectionStatus::Off => true,
        }
    }

    /// Updates the dashboard's recent clips list, capping it to [`MAX_RECENT_CLIPS`].
    pub fn set_recent_clips(&mut self, mut clips: Vec<ClipRecord>) {
        clips.truncate(MAX_RECENT_CLIPS);
        self.recent_clips = clips;
    }

    /// Switches the active top-level navigation tab.
    pub fn set_active_tab(&mut self, tab: AppTab) {
        self.active_tab = tab;
    }

    /// Selects a clip by database ID and navigates to [`AppTab::Clips`].
    pub fn select_clip_and_open_gallery(&mut self, clip_id: i64) {
        self.selected_clip_id = Some(clip_id);
        self.active_tab = AppTab::Clips;
    }

    /// Updates the IPC connection status. What waited for an engine that is gone is over.
    pub fn set_connection_status(&mut self, status: ConnectionStatus) {
        if !status.is_connected() {
            self.config_synced = false;
            self.save_in_flight = false;
            self.finish_buffer_toggle();
        }
        self.connection_status = status;
    }

    /// Dismisses the active encoder fallback banner.
    pub fn dismiss_encoder_fallback(&mut self) {
        self.encoder_fallback = None;
    }

    /// Dismisses the active error banner.
    pub fn dismiss_error(&mut self) {
        self.problem = None;
    }

    /// Dismisses the saved clip confirmation notice.
    pub fn dismiss_saved_notice(&mut self) {
        self.last_saved_clip = None;
    }

    /// Returns `true` when the HDR-to-SDR tone-mapping pass is active.
    #[inline]
    pub fn show_hdr_tonemap_badge(&self) -> bool {
        self.telemetry.hdr_tonemap_active
    }

    /// Returns `true` when the Optimus/hybrid-GPU cross-adapter bridge is active.
    #[inline]
    pub fn show_optimus_bridge_badge(&self) -> bool {
        self.telemetry.optimus_bridge_active
    }

    /// Which shortcut another program holds, if any, and what to do about it.
    pub fn hotkey_conflict_banner(&self) -> Option<String> {
        let conflict = self.hotkey_conflict.as_deref()?;
        let hotkey = conflict.split_once(':').map_or(conflict, |(key, _)| key);
        Some(tr!(
            "Another program uses {hotkey}, so it may not save clips. Choose another shortcut.",
            "{hotkey} başka bir programda da kullanılıyor, klip kaydetmeyebilir. Başka bir kısayol seç.",
        ))
    }

    /// Whether new clips lack the user's voice because of the mute shortcut, although the sound
    /// settings record it.
    pub fn is_mic_muted(&self) -> bool {
        self.connection_status.is_connected()
            && self.telemetry.mic_muted
            && self.config.audio.records_microphone()
    }

    /// Says that another encoder took over, if one did.
    pub fn encoder_fallback_banner(&self) -> Option<String> {
        let (requested, active) = self.encoder_fallback?;
        let (requested, active) = (short_backend_label(requested), short_backend_label(active));
        Some(tr!(
            "{requested} is not available, so {active} encodes the video. Clips are saved as usual.",
            "{requested} kullanılamıyor, videoyu {active} kodluyor. Klipler her zamanki gibi kaydedilir.",
        ))
    }

    /// Returns `true` when connected and the background replay buffer is actively capturing.
    #[inline]
    pub fn is_buffering(&self) -> bool {
        self.connection_status.is_connected()
            && matches!(self.telemetry.state, ReplayState::Buffering)
    }

    /// What the engine is doing, as a heading.
    pub fn status_headline(&self) -> &'static str {
        match (self.connection_status, self.telemetry.state) {
            (ConnectionStatus::Connecting, _) => tr("Starting the engine", "Motor başlatılıyor"),
            (ConnectionStatus::Off, _) => tr("The engine is off", "Kayıt motoru kapalı"),
            (_, ReplayState::Buffering) => tr("Recording to memory", "Belleğe kaydediliyor"),
            (_, ReplayState::Recovering) => tr("Recording interrupted", "Kayıt kesildi"),
            (_, ReplayState::Error) => tr("Recording failed", "Kayıt başlatılamadı"),
            (_, ReplayState::Stopped) => tr("Recording is off", "Kayıt kapalı"),
        }
    }

    /// The same in a word or two, for the bar at the top.
    pub fn status_word(&self) -> &'static str {
        match (self.connection_status, self.telemetry.state) {
            (ConnectionStatus::Connecting, _) => tr("Starting", "Başlatılıyor"),
            (ConnectionStatus::Off, _) => tr("Engine off", "Motor kapalı"),
            (_, ReplayState::Buffering) => tr("Recording", "Kayıtta"),
            (_, ReplayState::Recovering) => tr("Interrupted", "Kesildi"),
            (_, ReplayState::Error) => tr("Recording failed", "Kayıt hatası"),
            (_, ReplayState::Stopped) => tr("Recording off", "Kayıt kapalı"),
        }
    }

    /// Returns the sentence shown under [`Self::status_headline`].
    pub fn status_detail(&self) -> String {
        match self.connection_status {
            ConnectionStatus::Connected => {}
            ConnectionStatus::Connecting => {
                return tr(
                    "It records in the background, also when this window is closed.",
                    "Bu pencere kapalıyken de arka planda kaydeder.",
                )
                .to_string();
            }
            ConnectionStatus::Off => {
                return tr(
                    "Nothing is recorded and the shortcuts do nothing until it runs.",
                    "Motor çalışmadan kayıt yapılmaz, kısayollar da işlemez.",
                )
                .to_string();
            }
        }
        let engine_says = |otherwise: &str| {
            let detail = self.last_recovery_detail.as_deref();
            detail.unwrap_or(otherwise).to_string()
        };
        match self.telemetry.state {
            ReplayState::Buffering => {}
            ReplayState::Recovering => {
                return engine_says(tr(
                    "The screen changed or was locked. Recording goes on by itself.",
                    "Ekran değişti ya da kilitlendi. Kayıt kendiliğinden sürecek.",
                ));
            }
            ReplayState::Error => {
                return engine_says(tr(
                    "Start recording to try again.",
                    "Yeniden denemek için kaydı başlat.",
                ));
            }
            ReplayState::Stopped if self.config.general.record_in_games => {
                return tr(
                    "Recording starts when a game opens.",
                    "Kayıt, bir oyun açılınca başlar.",
                )
                .to_string();
            }
            ReplayState::Stopped => {
                return tr(
                    "Start recording to save clips.",
                    "Klip kaydetmek için kaydı başlat.",
                )
                .to_string();
            }
        }
        let target = self.telemetry.target_secs;
        let held = self.buffered_secs();
        if self.telemetry.memory_limited {
            ready_to_save(held)
        } else if held < target {
            let held = format_duration_ms(u64::from(held) * 1000);
            let target = format_duration_ms(u64::from(target) * 1000);
            tr!(
                "Filling up, {held} of {target} held.",
                "Doluyor, {target} sürenin {held} kadarı hazır.",
            )
        } else {
            ready_to_save(target)
        }
    }

    /// Explains why less than the configured length is kept when the memory limit is in the way.
    pub fn memory_limit_notice(&self) -> Option<MemoryLimitNotice> {
        /// Room for scenes that need more data than what is buffered right now.
        const HEADROOM: f32 = 1.15;
        const STEP_MB: u32 = 256;

        let tel = &self.telemetry;
        if !self.is_buffering() || !self.config_loaded || !tel.memory_limited {
            return None;
        }
        let limit = self.config.replay.max_memory_mb;
        let highest = *MAX_MEMORY_MB_RANGE.end();
        let needed =
            tel.buffer_ram_mb * tel.target_secs as f32 / tel.buffered_secs.max(1.0) * HEADROOM;
        let suggested = (needed as u32)
            .max(limit.saturating_add(1))
            .div_ceil(STEP_MB)
            .saturating_mul(STEP_MB)
            .min(highest);

        let held = format_span(self.buffered_secs());
        let target = format_span(tel.target_secs);
        Some(MemoryLimitNotice {
            message: tr!(
                "The {limit} MB memory limit holds {held} of {target}.",
                "{limit} MB bellek sınırına {target} yerine {held} sığıyor.",
            ),
            suggested_mb: (limit < highest).then_some(suggested),
        })
    }

    /// Whole seconds of recording currently held in memory, capped at the target length.
    pub fn buffered_secs(&self) -> u32 {
        rounded_non_negative_u64(self.telemetry.buffered_secs)
            .min(u64::from(self.telemetry.target_secs)) as u32
    }

    /// Label of the save button, naming exactly how much will be saved.
    pub fn save_label(&self) -> String {
        let held = self.buffered_secs();
        if held == 0 {
            return tr("Save clip", "Klibi kaydet").to_string();
        }
        let span = format_span(held);
        // The ending agrees with the word that the unit is short for.
        let ending = if span.ends_with("dk") { "yı" } else { "yi" };
        tr!("Save last {span}", "Son {span}'{ending} kaydet")
    }

    /// Length in seconds covered by the full width of the memory strip.
    pub fn strip_scale_secs(&self) -> u32 {
        let [.., longest] = QUICK_DURATIONS;
        longest.max(self.config.replay.duration_secs)
    }

    /// Fraction of the memory strip, measured from "now", that `secs` occupies.
    ///
    /// Square-root spacing gives recent seconds more room, so 30 s and 60 s stay easy to tell
    /// apart next to 5 min.
    pub fn strip_position(&self, secs: u32) -> f32 {
        strip_share(secs as f32, self.strip_scale_secs() as f32)
    }

    /// Lengths marked along the memory strip: the presets plus a custom configured length.
    /// A preset too close to the custom length to be readable is left out.
    pub fn strip_stops(&self) -> Vec<(u32, String)> {
        const MIN_GAP: f32 = 0.05;
        let current = self.config.replay.duration_secs;
        let mut stops: Vec<u32> = QUICK_DURATIONS
            .into_iter()
            .filter(|&secs| {
                secs == current
                    || (self.strip_position(secs) - self.strip_position(current)).abs() >= MIN_GAP
            })
            .collect();
        if !stops.contains(&current) {
            stops.push(current);
            stops.sort_unstable();
        }
        stops
            .into_iter()
            .map(|secs| (secs, format_span(secs)))
            .collect()
    }

    /// Telemetry shown under the memory strip as `(value, description)` pairs.
    pub fn telemetry_facts(&self) -> Vec<(String, String)> {
        let tel = &self.telemetry;
        let mut facts = Vec::new();
        if let Some(codec) = tel.active_codec {
            let detail = if tel.width > 0 && tel.height > 0 && tel.fps > 0 {
                let resolution = format_resolution(tel.width, tel.height);
                let fps = tel.fps;
                tr!("{resolution} at {fps} fps", "{resolution}, {fps} fps")
            } else {
                "video".to_string()
            };
            facts.push((codec.to_string(), detail));
        }
        if let Some(gpu) = tel.active_gpu_name.as_deref() {
            let detail = tel.active_backend.map_or_else(String::new, |backend| {
                let backend = short_backend_label(backend);
                tr!("with {backend}", "{backend} ile")
            });
            facts.push((gpu.to_string(), detail));
        }
        if tel.new_frames_per_sec > 0 {
            facts.push((
                tel.new_frames_per_sec.to_string(),
                tr(
                    "different frames per second (best of the last minute)",
                    "farklı kare, saniyede (son 1 dakikanın en iyisi)",
                )
                .to_string(),
            ));
        }
        facts.push((
            format!("{} MB", rounded_non_negative_u64(tel.buffer_ram_mb)),
            tr("of memory", "bellek").to_string(),
        ));
        facts.push((
            tel.dropped_frames.to_string(),
            tr("dropped frames", "atlanan kare").to_string(),
        ));
        facts.push((
            self.audio_mode_label().to_string(),
            tr("audio", "ses").to_string(),
        ));
        facts.push((self.active_monitor_label(), String::new()));
        facts
    }

    /// Space that an hour of recording takes on the disk, measured from the replay. It needs a few
    /// seconds to say anything.
    pub fn gb_per_hour(&self) -> Option<u64> {
        let tel = &self.telemetry;
        if tel.buffered_secs.is_nan() || tel.buffered_secs < 10.0 {
            return None;
        }
        let gb = f64::from(tel.buffer_ram_mb / tel.buffered_secs) * 3_600.0 / 1_024.0;
        Some(rounded_non_negative_u64(gb as f32).max(1))
    }

    /// Returns the configured primary save-replay hotkey chord (e.g. `"Ctrl+Alt+R"`).
    #[inline]
    pub fn save_hotkey(&self) -> &str {
        self.config.hotkeys.save_replay.as_str()
    }

    /// Returns the label for the active audio track mode.
    #[inline]
    pub fn audio_mode_label(&self) -> &'static str {
        match self.telemetry.audio_mode {
            AudioMode::SingleMix => tr("Single track", "Tek parça"),
            AudioMode::MultiTrack => tr("Six-track", "Altı parça"),
        }
    }

    /// Returns a concise display label for the currently configured capture monitor.
    pub fn active_monitor_label(&self) -> String {
        match &self.config.video.capture_target {
            CaptureTarget::MonitorId(id) if !id.trim().is_empty() => id.clone(),
            _ => tr("Monitor 1", "Monitör 1").to_string(),
        }
    }
}

impl Default for UiAppState {
    fn default() -> Self {
        Self::new()
    }
}

fn ready_to_save(secs: u32) -> String {
    let span = format_span(secs);
    tr!(
        "The last {span} are ready to save.",
        "Son {span} kaydedilmeye hazır.",
    )
}

/// Converts a non-negative floating-point reading to a rounded integer, guarding against `NaN`/`Inf`.
#[inline]
fn rounded_non_negative_u64(value: f32) -> u64 {
    if value.is_finite() {
        value.max(0.0).round() as u64
    } else {
        0
    }
}

/// Formats a replay length for labels: `45 s`, `60 s`, `2 min`, or `2 min 30 s`.
pub fn format_span(secs: u32) -> String {
    match (secs / 60, secs % 60) {
        (0 | 1, _) if secs <= 90 => tr!("{secs} s", "{secs} sn"),
        (mins, 0) => tr!("{mins} min", "{mins} dk"),
        (mins, rest) => tr!("{mins} min {rest} s", "{mins} dk {rest} sn"),
    }
}

/// Shown on the dashboard while the memory limit keeps the replay shorter than configured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryLimitNotice {
    /// Sentence naming the limit and how much replay fits.
    pub message: String,
    /// Limit in MB expected to fit the configured length, unless it is already at its maximum.
    pub suggested_mb: Option<u32>,
}

/// The name of an audio track as shown. The names that Retrace gives are in the file in English.
pub fn track_label(name: &str) -> String {
    match name.strip_prefix("Track ").map(str::parse::<usize>) {
        Some(Ok(number)) => tr!("Track {number}", "Parça {number}"),
        _ => name.to_string(),
    }
}

/// Formats a millisecond duration as `MM:SS` or `HH:MM:SS` when at least one hour long.
pub fn format_duration_ms(duration_ms: u64) -> String {
    let total_secs = duration_ms / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

/// Formats a byte count into a human-readable unit (`B`, `KB`, `MB`, or `GB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.0} KB", b / KB)
    } else if bytes < 1024 * 1024 * 1024 {
        let mb = b / MB;
        if (mb - mb.round()).abs() < 0.05 {
            format!("{:.0} MB", mb.round())
        } else {
            format!("{} MB", decimal(mb, 1))
        }
    } else {
        format!("{} GB", decimal(b / GB, 1))
    }
}

/// Formats video pixel dimensions into standard shorthand (`720p`, `1080p`, `1440p`, `2160p`) or `W×H`.
pub fn format_resolution(width: u32, height: u32) -> String {
    match (width, height) {
        (0, _) | (_, 0) => tr("Unknown", "Bilinmiyor").to_string(),
        (1280, 720) => "720p".to_string(),
        (1920, 1080) => "1080p".to_string(),
        (2560, 1440) => "1440p".to_string(),
        (3840, 2160) => "2160p".to_string(),
        (w, h) => format!("{w}×{h}"),
    }
}

/// Returns the compact hardware encoder backend tag used in telemetry strips and banners.
#[inline]
pub const fn short_backend_label(backend: EncoderBackendKind) -> &'static str {
    match backend {
        EncoderBackendKind::NvencNative => "NVENC",
        EncoderBackendKind::AmfNative => "AMF",
        EncoderBackendKind::OneVplNative => "oneVPL",
        EncoderBackendKind::MediaFoundationHmft => "HMFT",
    }
}

/// The name that the user gave a clip.
pub fn clip_name(clip: &ClipRecord) -> Option<&str> {
    let stem = Path::new(&clip.file_name).file_stem()?.to_str()?;
    clip.named.then_some(stem)
}

/// What a clip is called in the app: its name, or else the app it shows.
pub fn clip_title(clip: &ClipRecord) -> &str {
    clip_name(clip).unwrap_or(&clip.app_name)
}

/// Formats a clip card's duration and size subtitle (e.g. `"01:00, 42 MB"`). The app is part of it
/// if the title is a name.
pub fn format_clip_subtitle(clip: &ClipRecord) -> String {
    let app = clip_name(clip).map(|_| format!("{}, ", clip.app_name));
    format!(
        "{}{}, {}{}",
        app.unwrap_or_default(),
        format_duration_ms(clip.duration_ms),
        format_bytes(clip.size_bytes),
        if clip.kept {
            tr(", kept", ", korunuyor")
        } else {
            ""
        }
    )
}

/// Returns the platform data directory shared with `retrace-engine` (`gallery.db`, `thumbs/`).
pub fn default_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA")
            && !appdata.is_empty()
        {
            return PathBuf::from(appdata).join("Retrace");
        }
        PathBuf::from("Retrace")
    }

    #[cfg(not(windows))]
    {
        if let Some(xdg_data) = std::env::var_os("XDG_DATA_HOME")
            && !xdg_data.is_empty()
        {
            return PathBuf::from(xdg_data).join("retrace");
        }
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("retrace");
        }
        PathBuf::from(".retrace")
    }
}

/// Queries the newest [`MAX_RECENT_CLIPS`] clips from the shared SQLite gallery store.
///
/// Opens `data_dir/gallery.db` in WAL mode without scanning the clips directory on disk so
/// dashboard refreshes remain instantaneous.
pub fn load_recent_clips_from_store(data_dir: &Path) -> Result<Vec<ClipRecord>, RetraceError> {
    let db_path = data_dir.join("gallery.db");
    let thumb_dir = data_dir.join("thumbs");
    let store = GalleryStore::open(&db_path, &thumb_dir)?;
    let filter = GalleryFilter {
        limit: MAX_RECENT_CLIPS,
        ..Default::default()
    };
    store.query(&filter)
}
