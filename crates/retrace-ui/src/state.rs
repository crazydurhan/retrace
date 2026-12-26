//! Decoupled UI view-model state, IPC event reducer, and formatting helpers.
//!
//! Keeping all dashboard and navigation state in plain Rust types allows headless unit and
//! integration testing via `cargo test -p retrace-ui` without requiring a GPU or display server.

use std::path::{Path, PathBuf};

use retrace_config::{AudioMode, RetraceConfig};
use retrace_core::{CaptureTarget, EncoderBackendKind, ReplayState, RetraceError};
use retrace_gallery::{ClipRecord, GalleryFilter, GalleryStore};
use retrace_ipc::{EngineEvent, EngineTelemetry};

/// Maximum number of recent clip thumbnail cards displayed on the Control Center dashboard.
pub const MAX_RECENT_CLIPS: usize = 4;

/// Preset replay buffer durations offered as quick-select chips on the dashboard.
const QUICK_DURATION_CHIPS: &[(u32, &str)] =
    &[(30, "30 sn"), (60, "60 sn"), (120, "2 dk"), (300, "5 dk")];

/// Top-level navigation tabs in the Retrace desktop window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppTab {
    /// Control Center (`Kontrol`): status, live telemetry, quick settings, recent clips.
    #[default]
    Dashboard,
    /// Clip Gallery, D3D11VA Player, and lossless trimmer (`Klipler`).
    Clips,
    /// Simple & Advanced OBS-grade settings panel (`Ayarlar`).
    Settings,
}

impl AppTab {
    /// Localized Turkish navigation label displayed in the top bar.
    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dashboard => "Kontrol",
            Self::Clips => "Klipler",
            Self::Settings => "Ayarlar",
        }
    }
}

/// Live IPC transport connectivity status between `retrace-ui` and `retrace-engine`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    /// Not currently connected to `retrace-engine`.
    #[default]
    Disconnected,
    /// Attempting to connect or reconnect to the local IPC endpoint.
    Connecting,
    /// Active full-duplex IPC session established.
    Connected,
    /// Last connection attempt failed with a diagnostic message.
    Error(String),
}

impl ConnectionStatus {
    /// Returns `true` when actively connected to `retrace-engine`.
    #[inline]
    pub const fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }

    /// Returns a concise Turkish status label for the top bar indicator.
    pub fn label(&self) -> &str {
        match self {
            Self::Disconnected => "Bağlantı Yok",
            Self::Connecting => "Bağlanıyor…",
            Self::Connected => "Bağlı",
            Self::Error(_) => "Bağlantı Hatası",
        }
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
    /// Active configuration synchronized from the engine.
    pub config: RetraceConfig,
    /// Whether the active configuration snapshot has been hydrated from `retrace-engine`.
    pub config_loaded: bool,
    /// Up to [`MAX_RECENT_CLIPS`] newest indexed clips for the dashboard grid.
    pub recent_clips: Vec<ClipRecord>,
    /// Clip selected from the dashboard (handed off to the Clips tab).
    pub selected_clip_id: Option<i64>,
    /// Active global hotkey conflict banner message, if any.
    pub hotkey_conflict: Option<String>,
    /// Active encoder fallback banner message, if any.
    pub encoder_fallback: Option<String>,
    /// Optional diagnostic detail accompanying the latest recovery state change.
    pub last_recovery_detail: Option<String>,
    /// Confirmation notice text for the most recently saved clip.
    pub last_saved_clip_notice: Option<String>,
    /// Last command or IPC error banner shown to the user.
    pub last_error_banner: Option<String>,
    /// Monotonic counter incremented on every [`EngineEvent::ClipSaved`] notification.
    pub last_saved_seq: u64,
    /// Whether a manual `SaveReplay` command is currently awaiting engine completion.
    pub save_in_flight: bool,
    /// Whether a `StartBuffer`/`StopBuffer` command is currently awaiting confirmation.
    pub buffer_toggle_in_flight: bool,
    /// Expected post-toggle [`ReplayState`] so stale pre-toggle ticks do not clear in-flight state.
    pub pending_buffer_target: Option<ReplayState>,
}

impl UiAppState {
    /// Creates an initial disconnected view-model with default configuration and empty telemetry.
    pub fn new_disconnected() -> Self {
        Self {
            active_tab: AppTab::Dashboard,
            connection_status: ConnectionStatus::Disconnected,
            telemetry: EngineTelemetry::default(),
            config: RetraceConfig::default(),
            config_loaded: false,
            recent_clips: Vec::new(),
            selected_clip_id: None,
            hotkey_conflict: None,
            encoder_fallback: None,
            last_recovery_detail: None,
            last_saved_clip_notice: None,
            last_error_banner: None,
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
                self.save_in_flight = false;
                let label = if app_name.trim().is_empty() {
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Klip")
                        .to_string()
                } else {
                    app_name.trim().to_string()
                };
                self.last_saved_clip_notice = Some(format!(
                    "✓ {label} kaydedildi • {} • {}",
                    format_duration_ms(duration_ms),
                    format_bytes(size_bytes)
                ));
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
                let req = short_backend_label(requested);
                let act = short_backend_label(active);
                self.encoder_fallback =
                    Some(format!("Kodlayıcı yedeğe geçti: {req} → {act} ({reason})"));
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

    /// Replaces the active configuration snapshot received from `retrace-engine`.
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

    /// Returns `true` when quick config edits are safe (connected and engine config hydrated).
    #[inline]
    pub fn can_edit_quick_settings(&self) -> bool {
        self.connection_status.is_connected() && self.config_loaded
    }

    /// Updates the dashboard's recent clips list, capping it to [`MAX_RECENT_CLIPS`] (`4`).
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

    /// Updates the IPC connection status, resetting hydration and transient in-flight flags on disconnect.
    pub fn set_connection_status(&mut self, status: ConnectionStatus) {
        if !status.is_connected() {
            self.config_loaded = false;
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
        self.last_error_banner = None;
    }

    /// Dismisses the saved clip confirmation notice.
    pub fn dismiss_saved_notice(&mut self) {
        self.last_saved_clip_notice = None;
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

    /// Returns the active global hotkey conflict diagnostic text, if any.
    #[inline]
    pub fn hotkey_conflict_banner(&self) -> Option<&str> {
        self.hotkey_conflict.as_deref()
    }

    /// Returns the active hardware encoder fallback diagnostic text, if any.
    #[inline]
    pub fn encoder_fallback_banner(&self) -> Option<&str> {
        self.encoder_fallback.as_deref()
    }

    /// Returns `true` when connected and the background replay buffer is actively capturing.
    #[inline]
    pub fn is_buffering(&self) -> bool {
        self.connection_status.is_connected()
            && matches!(self.telemetry.state, ReplayState::Buffering)
    }

    /// Returns the uppercase Turkish status headline for the dashboard hero bar.
    #[inline]
    pub fn status_headline(&self) -> &'static str {
        if !self.connection_status.is_connected() {
            return "BAĞLANTI BEKLENİYOR";
        }
        match self.telemetry.state {
            ReplayState::Buffering => "REPLAY TAMPONU AKTİF",
            ReplayState::Recovering => "TOPARLANIYOR",
            ReplayState::Error => "HATA",
            ReplayState::Stopped => "TAMPON DURDURULDU",
        }
    }

    /// Returns the configured primary save-replay hotkey chord (e.g. `"Alt+F10"`).
    #[inline]
    pub fn save_hotkey(&self) -> &str {
        self.config.hotkeys.save_replay.as_str()
    }

    /// Formats the RAM ring buffer fill summary (e.g. `"60/60 sn (134 MB RAM)"`).
    pub fn formatted_buffer_summary(&self) -> String {
        let buffered = rounded_non_negative_u64(self.telemetry.buffered_secs);
        let ram_mb = rounded_non_negative_u64(self.telemetry.buffer_ram_mb);
        format!(
            "{buffered}/{} sn ({ram_mb} MB RAM)",
            self.telemetry.target_secs
        )
    }

    /// Formats the single-line hardware telemetry summary shown below the dashboard hero bar.
    pub fn formatted_hardware_line(&self) -> String {
        let summary = self.formatted_buffer_summary();
        let gpu_segment = match (
            self.telemetry.active_gpu_name.as_deref(),
            self.telemetry.active_backend,
            self.telemetry.active_codec,
        ) {
            (Some(gpu), Some(backend), Some(codec)) => {
                format!("GPU: {gpu} ({} {codec})", short_backend_label(backend))
            }
            (Some(gpu), Some(backend), None) => {
                format!("GPU: {gpu} ({})", short_backend_label(backend))
            }
            (Some(gpu), None, Some(codec)) => format!("GPU: {gpu} ({codec})"),
            (Some(gpu), None, None) => format!("GPU: {gpu}"),
            (None, _, _) => "GPU: Bekleniyor".to_string(),
        };

        if self.telemetry.width > 0 && self.telemetry.height > 0 && self.telemetry.fps > 0 {
            let res = format_resolution(self.telemetry.width, self.telemetry.height);
            format!(
                "{gpu_segment} • {res} {} FPS • Tampon: {summary}",
                self.telemetry.fps
            )
        } else {
            format!("{gpu_segment} • Tampon: {summary}")
        }
    }

    /// Returns the normalized ring buffer fill progress in `0.0..=1.0`.
    pub fn buffer_fill_ratio(&self) -> f32 {
        if self.telemetry.target_secs == 0 || !self.telemetry.buffered_secs.is_finite() {
            return 0.0;
        }
        (self.telemetry.buffered_secs.max(0.0) / self.telemetry.target_secs as f32).clamp(0.0, 1.0)
    }

    /// Returns the preset quick-select duration chips `(seconds, Turkish label)`.
    #[inline]
    pub const fn quick_duration_chips() -> &'static [(u32, &'static str)] {
        QUICK_DURATION_CHIPS
    }

    /// Returns the localized Turkish label for the active audio track mode.
    #[inline]
    pub fn audio_mode_label(&self) -> &'static str {
        match self.telemetry.audio_mode {
            AudioMode::SingleMix => "Tek Kanal",
            AudioMode::MultiTrack => "Çok Kanallı (OBS)",
        }
    }

    /// Returns a concise display label for the currently configured capture monitor.
    pub fn active_monitor_label(&self) -> String {
        match &self.config.video.capture_target {
            CaptureTarget::PrimaryMonitor => "Monitör 1".to_string(),
            CaptureTarget::MonitorId(id) if id.trim().is_empty() => "Monitör 1".to_string(),
            CaptureTarget::MonitorId(id) => id.clone(),
        }
    }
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
            format!("{mb:.1} MB")
        }
    } else {
        format!("{:.1} GB", b / GB)
    }
}

/// Formats video pixel dimensions into standard shorthand (`720p`, `1080p`, `1440p`, `2160p`) or `W×H`.
pub fn format_resolution(width: u32, height: u32) -> String {
    match (width, height) {
        (0, _) | (_, 0) => "—".to_string(),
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

/// Formats a clip card's duration and size subtitle (e.g. `"01:00 • 42 MB"`).
pub fn format_clip_subtitle(clip: &ClipRecord) -> String {
    format!(
        "{} • {}",
        format_duration_ms(clip.duration_ms),
        format_bytes(clip.size_bytes)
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
