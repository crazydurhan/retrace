//! Platform-independent background replay engine orchestrator, multi-client IPC server,
//! non-blocking clip flush pipeline, gallery registration, and live telemetry state.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::Local;
use retrace_buffer::ReplayRingBuffer;
use retrace_config::{ConfigStore, RetraceConfig, validate_config};
use retrace_core::{
    AudioDeviceInfo, AudioTrackMetadata, ClockUs, CodecExtradata, EncodedAudioPacket,
    EncodedVideoPacket, EncoderBackendKind, EncoderCapability, GpuAdapterInfo, Language,
    MonitorInfo, Notifier, ReplayState, RetraceError, SaveNotification, VideoCodec, file_size,
    set_language, tr,
};
use retrace_gallery::{GalleryStore, MATCHES_FOLDER};
use retrace_ipc::{
    EngineEvent, EngineTelemetry, IpcConnection, IpcEndpoint, IpcError, IpcMessage, IpcRequest,
    IpcResponse, IpcServer,
};
use retrace_media::ClipMuxer;
use tokio::sync::{broadcast, watch};

use crate::auto_clip::Playing;
use crate::filename::unique_clip_path;
use crate::match_recorder::{self, MatchRecorder};

/// Capacity of the internal [`EngineEvent`] broadcast bus shared across all connected IPC clients.
const EVENT_BUS_CAPACITY: usize = 256;

/// Age from which an unfinished file is certainly not being written any more.
const LEFTOVER_MIN_AGE: Duration = Duration::from_secs(3_600);

/// How long the end of the engine waits for the file of a match.
const CLOSE_MATCH_WITHIN: Duration = Duration::from_secs(10);

/// The disk is almost full when two of the largest clips do not fit, but never above this.
const MAX_LOW_SPACE_MB: u64 = 4 * 1024;

/// Free space below which the disk is almost full, when a clip can take `max_clip_mb`.
pub(crate) fn low_space_bytes(max_clip_mb: u32) -> u64 {
    (u64::from(max_clip_mb) * 2).min(MAX_LOW_SPACE_MB) * 1024 * 1024
}

/// Enumerated local graphics, encoder, monitor, and audio hardware capabilities.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HardwareInventory {
    /// Enumerated hardware GPU adapters.
    pub adapters: Vec<GpuAdapterInfo>,
    /// Enumerated hardware video encoder capabilities.
    pub encoders: Vec<EncoderCapability>,
    /// Enumerated display monitors.
    pub monitors: Vec<MonitorInfo>,
    /// Enumerated audio input and output endpoints.
    pub audio_devices: Vec<AudioDeviceInfo>,
    /// Whether per-application WASAPI Process Loopback is supported on this host OS.
    pub process_loopback_supported: bool,
}

/// Platform and capture/encode lifecycle hooks consumed by [`EngineOrchestrator`].
///
/// Implemented by the real Windows DXGI/NVENC/HMFT/WASAPI runtime in `main.rs` and by
/// [`NullHardwareProvider`] or mock implementations in Linux headless runs and E2E tests.
pub trait EngineHardwareProvider: Send + Sync {
    /// Queries local graphics, encoder, display, and audio hardware capabilities.
    fn list_hardware(&self) -> HardwareInventory {
        HardwareInventory::default()
    }

    /// Returns the name of the currently active foreground application or game.
    fn active_app_name(&self) -> String {
        crate::filename::FALLBACK_APP_NAME.to_string()
    }

    /// Starts the underlying platform capture, video encoding, and audio capture pipeline.
    fn start_buffer(&self) -> Result<(), RetraceError> {
        Ok(())
    }

    /// Stops the underlying platform capture, video encoding, and audio capture pipeline.
    fn stop_buffer(&self) -> Result<(), RetraceError> {
        Ok(())
    }

    /// Applies an updated [`RetraceConfig`] to live hardware pipelines (hotkeys, capture, audio).
    fn apply_config(&self, _config: &RetraceConfig) -> Result<(), RetraceError> {
        Ok(())
    }

    /// Opens the configured clips directory in the OS file manager.
    fn open_clips_folder(&self, dir: &Path) -> Result<(), RetraceError> {
        std::fs::create_dir_all(dir)?;
        Ok(())
    }

    /// Free space on the drive of `dir`, if it is known.
    fn free_bytes(&self, _dir: &Path) -> Option<u64> {
        None
    }

    /// Whether the user muted the microphone.
    fn mic_muted(&self) -> bool {
        false
    }

    /// Toggles microphone mute state on the active audio pipeline, returning the new mute state.
    fn toggle_mic_mute(&self) -> Result<bool, RetraceError> {
        Ok(false)
    }

    /// Safely probes whether a global hotkey chord is available for registration without hooks
    /// or process inspection. Returns `(available, optional_reason)`.
    fn check_hotkey_availability(&self, _hotkey: &str) -> (bool, Option<String>) {
        (true, None)
    }
}

/// Lightweight default [`EngineHardwareProvider`] for headless Linux daemons and tests.
#[derive(Debug, Clone)]
pub struct NullHardwareProvider {
    app_name: String,
    inventory: HardwareInventory,
}

impl Default for NullHardwareProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl NullHardwareProvider {
    /// Creates a provider reporting `"Desktop"` and an empty [`HardwareInventory`].
    pub fn new() -> Self {
        Self {
            app_name: crate::filename::FALLBACK_APP_NAME.to_string(),
            inventory: HardwareInventory::default(),
        }
    }

    /// Creates a provider reporting a fixed active foreground application name.
    pub fn with_app_name(app_name: impl Into<String>) -> Self {
        Self {
            app_name: app_name.into(),
            inventory: HardwareInventory::default(),
        }
    }

    /// Creates a provider reporting custom mock hardware inventory and app name.
    pub fn with_inventory(app_name: impl Into<String>, inventory: HardwareInventory) -> Self {
        Self {
            app_name: app_name.into(),
            inventory,
        }
    }
}

impl EngineHardwareProvider for NullHardwareProvider {
    fn list_hardware(&self) -> HardwareInventory {
        self.inventory.clone()
    }

    fn active_app_name(&self) -> String {
        self.app_name.clone()
    }
}

/// Metadata returned when a replay buffer snapshot finishes flushing and registering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedReplayInfo {
    /// Final atomic clip path on disk.
    pub path: PathBuf,
    /// Active foreground application name recorded in filename and gallery metadata.
    pub app_name: String,
    /// Recorded clip duration in milliseconds.
    pub duration_ms: u64,
    /// Final clip file size on disk in bytes.
    pub size_bytes: u64,
}

/// Startup parameters for [`EngineOrchestrator::bind`].
pub struct EngineOrchestratorOptions {
    /// Initial active [`RetraceConfig`].
    pub config: RetraceConfig,
    /// Filesystem path where `config.toml` is persisted atomically on `UpdateConfig`.
    pub config_path: PathBuf,
    /// Local IPC endpoint (Windows Named Pipe or Unix Domain Socket).
    pub ipc_endpoint: IpcEndpoint,
    /// Path to the SQLite gallery metadata database (`gallery.db`).
    pub gallery_db_path: PathBuf,
    /// Directory storing cached JPEG gallery thumbnails.
    pub thumb_cache_dir: PathBuf,
    /// Where a clip goes when the folder that the user chose cannot be written to, best first.
    pub fallback_dirs: Vec<PathBuf>,
    /// Initial video codec extradata used to seed [`ReplayRingBuffer`].
    pub initial_video_extradata: CodecExtradata,
    /// Initial audio track descriptors used to seed [`ReplayRingBuffer`].
    pub initial_audio_tracks: Vec<AudioTrackMetadata>,
    /// Notification sink invoked on clip saves, hotkey conflicts, encoder fallbacks, and errors.
    pub notifier: Arc<dyn Notifier>,
    /// Platform hardware/capture lifecycle provider.
    pub hardware: Arc<dyn EngineHardwareProvider>,
    /// Interval between periodic [`EngineEvent::TelemetryTick`] broadcasts.
    pub telemetry_tick_interval: Duration,
}

/// What to save.
#[derive(Debug, Default, Clone, Copy)]
struct ClipPart {
    /// `None` for the length that the user chose.
    duration_secs: Option<u32>,
    /// How long before now the clip ends.
    skipped_us: ClockUs,
    /// `None` for the app in front.
    app_name: Option<&'static str>,
    /// Kills that it is saved for without a key press.
    auto_kills: Option<u32>,
}

struct EngineState {
    ring_buffer: Arc<Mutex<ReplayRingBuffer>>,
    matches: MatchRecorder,
    gallery: Arc<Mutex<GalleryStore>>,
    config: Arc<RwLock<RetraceConfig>>,
    config_path: PathBuf,
    notifier: Arc<dyn Notifier>,
    hardware: Arc<dyn EngineHardwareProvider>,
    event_tx: broadcast::Sender<EngineEvent>,
    telemetry: Arc<RwLock<EngineTelemetry>>,
    /// Held while recording starts or stops, so that the hardware and the reported state agree.
    lifecycle: Mutex<()>,
    /// Held while a clip is written. Several at once would only slow each other and the game down.
    save_turn: Arc<Mutex<()>>,
    /// Where clips go when the chosen folder cannot be written to.
    fallback_dirs: Vec<PathBuf>,
    /// Whether the user knows that the disk is almost full.
    low_space_reported: AtomicBool,
    shutdown_tx: watch::Sender<bool>,
    /// Told whenever the settings change.
    config_tx: watch::Sender<()>,
}

impl EngineState {
    fn current_telemetry(&self) -> EngineTelemetry {
        let stats = {
            let rb = self.ring_buffer.lock().unwrap_or_else(|e| e.into_inner());
            rb.stats()
        };
        let (target_secs, audio_mode) = {
            let cfg = self.config.read().unwrap_or_else(|e| e.into_inner());
            (cfg.replay.duration_secs, cfg.audio.mode)
        };
        let mut tel = self
            .telemetry
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        tel.buffered_secs = (stats.buffered_duration_us as f64 / 1_000_000.0) as f32;
        tel.memory_limited = stats.memory_limited;
        tel.target_secs = target_secs;
        tel.buffer_ram_mb = (stats.memory_bytes as f64 / (1024.0 * 1024.0)) as f32;
        tel.audio_mode = audio_mode;
        tel.mic_muted = self.hardware.mic_muted();
        tel
    }

    fn is_stopped(&self) -> bool {
        let telemetry = self.telemetry.read().unwrap_or_else(|e| e.into_inner());
        telemetry.state == ReplayState::Stopped
    }

    fn set_replay_state(&self, state: ReplayState, detail: Option<String>) {
        let changed = {
            let mut tel = self.telemetry.write().unwrap_or_else(|e| e.into_inner());
            let prev = tel.state;
            tel.state = state;
            if state == ReplayState::Stopped {
                tel.width = 0;
                tel.height = 0;
                tel.fps = 0;
                tel.hdr_tonemap_active = false;
                tel.optimus_bridge_active = false;
            }
            prev != state || detail.is_some()
        };

        if changed {
            let _ = self
                .event_tx
                .send(EngineEvent::RecoveryStateChanged { state, detail });
        }
    }

    fn report_hotkey_conflict(&self, hotkey: String, reason: String) {
        {
            let mut tel = self.telemetry.write().unwrap_or_else(|e| e.into_inner());
            tel.hotkey_conflict = Some(format!("{hotkey}: {reason}"));
        }
        self.notifier.notify_hotkey_conflict(&hotkey, &reason);
        let _ = self
            .event_tx
            .send(EngineEvent::HotkeyConflict { hotkey, reason });
    }

    fn clear_hotkey_conflict(&self) {
        let mut tel = self.telemetry.write().unwrap_or_else(|e| e.into_inner());
        tel.hotkey_conflict = None;
    }

    fn report_encoder_fallback(
        &self,
        requested: EncoderBackendKind,
        active: EncoderBackendKind,
        reason: String,
    ) {
        {
            let mut tel = self.telemetry.write().unwrap_or_else(|e| e.into_inner());
            tel.active_backend = Some(active);
        }
        self.notifier
            .notify_encoder_fallback(requested, active, &reason);
        let _ = self.event_tx.send(EngineEvent::EncoderFallback {
            requested,
            active,
            reason,
        });
    }

    /// Mutes the microphone or turns it on again, and says which.
    fn toggle_mic_mute(&self) -> Result<bool, RetraceError> {
        let muted = self.hardware.toggle_mic_mute()?;
        let recorded = {
            let cfg = self.config.read().unwrap_or_else(|e| e.into_inner());
            cfg.audio.records_microphone()
        };
        let (title, text) = match (muted, recorded) {
            (true, _) => (
                tr("Microphone muted", "Mikrofon kapatıldı"),
                tr("Your voice is not recorded.", "Sesin kaydedilmiyor."),
            ),
            (false, true) => (
                tr("Microphone on", "Mikrofon açıldı"),
                tr(
                    "Your voice is recorded again.",
                    "Sesin yeniden kaydediliyor.",
                ),
            ),
            (false, false) => (
                tr("Microphone on", "Mikrofon açıldı"),
                tr(
                    "But the sound settings leave it out of clips.",
                    "Ama ses ayarlarında kapalı, kliplere girmiyor.",
                ),
            ),
        };
        self.notifier.notify_info(title, text);
        let now = self.current_telemetry();
        let _ = self.event_tx.send(EngineEvent::TelemetryTick(now));
        Ok(muted)
    }

    fn start_buffer(&self) -> Result<(), RetraceError> {
        let _lifecycle = self.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        self.start_buffer_locked()
    }

    fn stop_buffer(&self) -> Result<(), RetraceError> {
        let _lifecycle = self.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        self.stop_buffer_locked()
    }

    fn toggle_buffer(&self) -> Result<ReplayState, RetraceError> {
        let _lifecycle = self.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_stopped() {
            self.start_buffer_locked()?;
            if !*self.shutdown_tx.borrow() {
                return Ok(ReplayState::Buffering);
            }
        } else {
            self.stop_buffer_locked()?;
        }
        Ok(ReplayState::Stopped)
    }

    fn start_buffer_locked(&self) -> Result<(), RetraceError> {
        if *self.shutdown_tx.borrow() {
            return Ok(());
        }
        let prev_state = self
            .telemetry
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .state;
        // Set Buffering BEFORE launching the capture worker so an immediate worker transition to
        // Recovering is never overwritten back to Buffering.
        self.set_replay_state(ReplayState::Buffering, None);
        if let Err(err) = self.hardware.start_buffer() {
            let revert_state = if prev_state == ReplayState::Stopped {
                ReplayState::Stopped
            } else {
                ReplayState::Error
            };
            self.set_replay_state(revert_state, Some(err.explain()));
            return Err(err);
        }
        Ok(())
    }

    fn stop_buffer_locked(&self) -> Result<(), RetraceError> {
        self.hardware.stop_buffer()?;
        self.matches.end_match();
        {
            let mut rb = self.ring_buffer.lock().unwrap_or_else(|e| e.into_inner());
            rb.clear();
        }
        self.set_replay_state(ReplayState::Stopped, None);
        Ok(())
    }

    fn update_config(&self, new_cfg: RetraceConfig) -> Result<(), (String, String)> {
        if let Err(errors) = validate_config(&new_cfg) {
            let detail = errors
                .into_iter()
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
                .join("; ");
            return Err(("INVALID_CONFIG".to_string(), detail));
        }

        if let Err(err) = crate::hotkey::parse_hotkey_chord(&new_cfg.hotkeys.save_replay) {
            return Err((
                "INVALID_CONFIG".to_string(),
                format!("hotkeys.save_replay: {err}"),
            ));
        }
        if let Some(ref toggle) = new_cfg.hotkeys.toggle_buffer
            && let Err(err) = crate::hotkey::parse_hotkey_chord(toggle)
        {
            return Err((
                "INVALID_CONFIG".to_string(),
                format!("hotkeys.toggle_buffer: {err}"),
            ));
        }
        if let Some(ref mute) = new_cfg.hotkeys.toggle_mic_mute
            && let Err(err) = crate::hotkey::parse_hotkey_chord(mute)
        {
            return Err((
                "INVALID_CONFIG".to_string(),
                format!("hotkeys.toggle_mic_mute: {err}"),
            ));
        }
        for entry in &new_cfg.hotkeys.save_last {
            if let Err(err) = crate::hotkey::parse_hotkey_chord(&entry.hotkey) {
                return Err((
                    "INVALID_CONFIG".to_string(),
                    format!("hotkeys.save_last.{}: {err}", entry.secs),
                ));
            }
        }

        if let Err(err) = ConfigStore::save_atomic(&self.config_path, &new_cfg) {
            tracing::warn!(error = %err, "settings not saved");
            let err = RetraceError::from(err);
            return Err((err.code().to_string(), err.explain()));
        }
        set_language(Language::from_setting(&new_cfg.general.language));

        {
            let mut cfg_guard = self.config.write().unwrap_or_else(|e| e.into_inner());
            *cfg_guard = new_cfg.clone();
        }
        self.config_tx.send_replace(());

        {
            let mut rb = self.ring_buffer.lock().unwrap_or_else(|e| e.into_inner());
            let max_bytes = (new_cfg.replay.max_memory_mb as usize).saturating_mul(1024 * 1024);
            rb.set_limits(new_cfg.replay.duration_secs, max_bytes);
        }

        {
            let mut tel = self.telemetry.write().unwrap_or_else(|e| e.into_inner());
            tel.target_secs = new_cfg.replay.duration_secs;
            tel.audio_mode = new_cfg.audio.mode;
        }

        if let Err(err) = self.hardware.apply_config(&new_cfg) {
            tracing::warn!(error = %err, "settings saved but not applied");
            return Err(("APPLY_CONFIG_FAILED".to_string(), err.explain()));
        }

        Ok(())
    }

    async fn save_replay(
        self: &Arc<Self>,
        duration_override_secs: Option<u32>,
    ) -> Result<SavedReplayInfo, RetraceError> {
        let part = ClipPart {
            duration_secs: duration_override_secs,
            ..ClipPart::default()
        };
        match self.save_part(part).await {
            Ok(saved) => Ok(saved),
            Err(err) => {
                tracing::warn!(error = %err, "clip not saved");
                self.notifier
                    .notify_error(tr("Clip not saved", "Klip kaydedilemedi"), &err.explain());
                Err(err)
            }
        }
    }

    /// Tells the user, once, that the disk for the clips is almost full. This may wait for a
    /// sleeping or disconnected drive.
    fn check_free_space(&self) {
        let (dir, max_clip_mb) = {
            let cfg = self.config.read().unwrap_or_else(|e| e.into_inner());
            (cfg.replay.output_dir.clone(), cfg.replay.max_memory_mb)
        };
        let Some(free) = self.hardware.free_bytes(&dir) else {
            return;
        };
        let low = free < low_space_bytes(max_clip_mb);
        if self.low_space_reported.swap(low, Ordering::Relaxed) || !low {
            return;
        }
        let left = file_size(free);
        tracing::warn!(dir = %dir.display(), free, "the disk for the clips is almost full");
        self.notifier.notify_error(
            &tr!(
                "Only {left} left for clips",
                "Klipler için {left} yer kaldı"
            ),
            tr(
                "Free some space, or choose a folder on another drive.",
                "Biraz yer aç ya da başka bir sürücüde klasör seç.",
            ),
        );
    }

    /// Deletes the oldest clips when they take more space than the user allows. Automatic clips
    /// have a limit of their own, so that they never cost the user a clip they saved themselves.
    async fn enforce_clip_limit(&self, newest: &Path, automatic: bool) {
        let limit_gb = {
            let cfg = self.config.read().unwrap_or_else(|e| e.into_inner());
            if automatic {
                Some(cfg.auto_clips.max_gb).filter(|&gb| gb > 0)
            } else {
                cfg.replay.max_clips_gb
            }
        };
        let Some(limit_gb) = limit_gb else {
            return;
        };
        let gallery = Arc::clone(&self.gallery);
        let newest = newest.to_path_buf();
        let result = tokio::task::spawn_blocking(move || {
            let mut store = gallery.lock().unwrap_or_else(|e| e.into_inner());
            let max_bytes = u64::from(limit_gb) * 1024 * 1024 * 1024;
            if automatic {
                store.delete_oldest_automatic(max_bytes, &newest)
            } else {
                store.delete_oldest_recorded(max_bytes, &newest)
            }
        })
        .await;
        match result {
            Ok(Ok(_)) => {}
            Ok(Err(err)) => tracing::warn!(error = %err, "could not delete old clips"),
            Err(err) => tracing::warn!(error = %err, "deleting old clips failed"),
        }
    }

    async fn save_part(self: &Arc<Self>, part: ClipPart) -> Result<SavedReplayInfo, RetraceError> {
        if let Some(0) = part.duration_secs {
            return Err(RetraceError::InvalidArgument(
                "duration_override_secs must be greater than 0".to_string(),
            ));
        }

        let (requested_secs, output_dir, container, template) = {
            let cfg = self.config.read().unwrap_or_else(|e| e.into_inner());
            (
                part.duration_secs.unwrap_or(cfg.replay.duration_secs),
                cfg.replay.output_dir.clone(),
                cfg.replay.container,
                cfg.replay.filename_template.clone(),
            )
        };

        // O(1) Arc-cloned snapshot so capture/encode threads are never stalled during disk I/O.
        let snapshot = {
            let rb = self.ring_buffer.lock().unwrap_or_else(|e| e.into_inner());
            rb.snapshot_part(requested_secs, part.skipped_us)
        };
        let snapshot = match snapshot {
            Err(RetraceError::NoKeyframeAvailable) if self.is_stopped() => {
                return Err(RetraceError::NotRecording);
            }
            snapshot => snapshot?,
        };

        let hardware = Arc::clone(&self.hardware);
        let save_turn = Arc::clone(&self.save_turn);
        let gallery = Arc::clone(&self.gallery);
        let fallback_dirs = self.fallback_dirs.clone();

        // Everything that can block runs inside spawn_blocking. That also keeps the turn until the
        // clip is written, even when the caller stops waiting for it.
        let (saved_meta, other_dir) = tokio::task::spawn_blocking(
            move || -> Result<(SavedReplayInfo, Option<PathBuf>), RetraceError> {
                let raw_app_name = part
                    .app_name
                    .map_or_else(|| hardware.active_app_name(), str::to_string);
                let app_name = {
                    let trimmed = raw_app_name.trim();
                    if trimmed.is_empty() {
                        crate::filename::FALLBACK_APP_NAME.to_string()
                    } else {
                        trimmed.to_string()
                    }
                };

                let pressed_at = Local::now().naive_local();

                // The clip and its name are already those of the moment the key was pressed.
                let _turn = save_turn.lock().unwrap_or_else(|e| e.into_inner());
                let write_to = |dir: &Path| {
                    std::fs::create_dir_all(dir)?;
                    let path = unique_clip_path(dir, &template, &app_name, container, pressed_at);
                    ClipMuxer::write_snapshot_atomic(&snapshot, container, &path)
                };
                let (meta, other_dir) = match write_to(&output_dir) {
                    Ok(meta) => (meta, None),
                    // The moment cannot be repeated, so the clip goes wherever it can.
                    Err(err) => {
                        let dir = output_dir.display();
                        tracing::warn!(%dir, error = %err, "trying another folder");
                        let mut others = fallback_dirs.iter().filter(|dir| **dir != output_dir);
                        others
                            .find_map(|dir| Some((write_to(dir).ok()?, Some(dir.clone()))))
                            .ok_or(err)?
                    }
                };
                {
                    let mut store = gallery.lock().unwrap_or_else(|e| e.into_inner());
                    // The clip is already safe on disk. The next gallery sync picks it up, so an
                    // indexing problem must not be reported as a failed save.
                    let added = match part.auto_kills {
                        Some(kills) => store.register_automatic_clip(&meta.path, &app_name, kills),
                        None => store.register_recorded_clip(&meta.path, &app_name),
                    };
                    if let Err(err) = added {
                        tracing::warn!(
                            path = %meta.path.display(),
                            error = %err,
                            "clip saved but not added to the gallery"
                        );
                    }
                }
                let saved = SavedReplayInfo {
                    path: meta.path,
                    app_name,
                    duration_ms: meta.duration_ms,
                    size_bytes: meta.size_bytes,
                };
                Ok((saved, other_dir))
            },
        )
        .await
        .map_err(|join_err| {
            RetraceError::Media(format!(
                "replay flush worker panicked or cancelled: {join_err}"
            ))
        })??;

        let notification = SaveNotification {
            path: saved_meta.path.clone(),
            app_name: saved_meta.app_name.clone(),
            duration_ms: saved_meta.duration_ms,
            size_bytes: saved_meta.size_bytes,
            auto_kills: part.auto_kills,
        };
        self.notifier.notify_clip_saved(&notification);
        let in_chosen_dir = other_dir.is_none();
        if let Some(dir) = other_dir {
            let dir = dir.display();
            self.notifier.notify_error(
                tr("Saved in another folder", "Başka klasöre kaydedildi"),
                &tr!(
                    "The chosen folder cannot be used. The clip is in {dir}",
                    "Seçtiğin klasör kullanılamıyor. Klip burada: {dir}",
                ),
            );
        }
        self.enforce_clip_limit(&saved_meta.path, part.auto_kills.is_some())
            .await;
        if in_chosen_dir {
            let state = Arc::clone(self);
            let _ = tokio::task::spawn_blocking(move || state.check_free_space()).await;
        }

        let _ = self.event_tx.send(EngineEvent::ClipSaved {
            path: saved_meta.path.clone(),
            app_name: saved_meta.app_name.clone(),
            duration_ms: saved_meta.duration_ms,
            size_bytes: saved_meta.size_bytes,
        });

        Ok(saved_meta)
    }
}

/// Thread-safe clonable control handle to a running [`EngineOrchestrator`].
#[derive(Clone)]
pub struct EngineHandle {
    state: Arc<EngineState>,
}

impl EngineHandle {
    /// Pushes one compressed video packet into the GOP-aligned replay ring buffer.
    pub fn push_video_packet(&self, pkt: EncodedVideoPacket) {
        let mut rb = self
            .state
            .ring_buffer
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.state.matches.video(&pkt, &rb);
        rb.push_video(pkt);
    }

    /// Pushes one compressed audio packet into the replay ring buffer.
    pub fn push_audio_packet(&self, pkt: EncodedAudioPacket) {
        let mut rb = self
            .state
            .ring_buffer
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.state.matches.audio(&pkt, &rb);
        rb.push_audio(pkt);
    }

    /// Updates cached video codec extradata on the replay ring buffer.
    pub fn update_video_extradata(&self, extradata: CodecExtradata) {
        let mut rb = self
            .state
            .ring_buffer
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        rb.update_extradata(extradata);
        self.state.matches.streams_changed(&rb);
    }

    /// Updates active audio track metadata on the replay ring buffer.
    pub fn update_audio_tracks(&self, tracks: Vec<AudioTrackMetadata>) {
        let mut rb = self
            .state
            .ring_buffer
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        rb.update_audio_tracks(tracks);
        self.state.matches.streams_changed(&rb);
    }

    /// Says which game runs, if whole games are to be recorded. The match ends with the game.
    pub fn set_running_game(&self, name: Option<&str>) {
        self.state.matches.set_game(name);
    }

    /// Says whether the user is in a match of the game `app`, as the game itself tells. Only matches
    /// are recorded then, each into a file of its own.
    pub fn set_playing(&self, app: &'static str, playing: Playing) {
        self.state.matches.set_playing(app, playing);
    }

    /// Marks the present moment of a match of `app` with this many kills of the user.
    pub fn mark_kills(&self, app: &'static str, count: u32) {
        self.state.matches.mark_kills(app, count);
    }

    /// Marks the present moment in the recording of the match for the user, and tells them.
    pub fn mark_moment(&self) {
        if self.state.matches.mark_moment() {
            self.state.notifier.notify_marked();
        } else {
            self.state.notifier.notify_info(
                tr("Nothing to mark", "İşaretlenemedi"),
                tr(
                    "No match is being recorded now.",
                    "Şu an maç kaydı yapılmıyor.",
                ),
            );
        }
    }

    /// Clears all buffered packets from the replay ring buffer.
    pub fn clear_buffer(&self) {
        let mut rb = self
            .state
            .ring_buffer
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        rb.clear();
    }

    /// Transitions engine lifecycle state and broadcasts [`EngineEvent::RecoveryStateChanged`].
    pub fn set_replay_state(&self, state: ReplayState, detail: Option<String>) {
        self.state.set_replay_state(state, detail);
    }

    /// Updates active GPU, encoder, resolution, FPS, HDR tone-map, and Optimus bridge telemetry.
    #[allow(clippy::too_many_arguments)]
    pub fn update_pipeline_telemetry(
        &self,
        active_gpu_name: Option<String>,
        active_backend: Option<EncoderBackendKind>,
        active_codec: Option<VideoCodec>,
        width: u32,
        height: u32,
        fps: u32,
        hdr_tonemap_active: bool,
        optimus_bridge_active: bool,
    ) {
        let mut tel = self
            .state
            .telemetry
            .write()
            .unwrap_or_else(|e| e.into_inner());
        tel.active_gpu_name = active_gpu_name;
        tel.active_backend = active_backend;
        tel.active_codec = active_codec;
        tel.width = width;
        tel.height = height;
        tel.fps = fps;
        tel.hdr_tonemap_active = hdr_tonemap_active;
        tel.optimus_bridge_active = optimus_bridge_active;
    }

    /// Increments the dropped-frames counter reported in [`EngineTelemetry`].
    pub fn record_dropped_frames(&self, delta: u64) {
        if delta == 0 {
            return;
        }
        let mut tel = self
            .state
            .telemetry
            .write()
            .unwrap_or_else(|e| e.into_inner());
        tel.dropped_frames = tel.dropped_frames.saturating_add(delta);
    }

    /// Reports how many different frames a second the recording holds.
    pub fn report_new_frames(&self, per_second: u32) {
        let mut tel = self
            .state
            .telemetry
            .write()
            .unwrap_or_else(|e| e.into_inner());
        tel.new_frames_per_sec = per_second;
    }

    /// Records a global hotkey conflict in telemetry, invokes [`Notifier::notify_hotkey_conflict`],
    /// and broadcasts [`EngineEvent::HotkeyConflict`] to all connected IPC clients.
    pub fn report_hotkey_conflict(&self, hotkey: impl Into<String>, reason: impl Into<String>) {
        self.state
            .report_hotkey_conflict(hotkey.into(), reason.into());
    }

    /// Clears any active global hotkey conflict message from telemetry.
    pub fn clear_hotkey_conflict(&self) {
        self.state.clear_hotkey_conflict();
    }

    /// Records an automatic hardware encoder fallback in telemetry, invokes
    /// [`Notifier::notify_encoder_fallback`], and broadcasts [`EngineEvent::EncoderFallback`].
    pub fn report_encoder_fallback(
        &self,
        requested: EncoderBackendKind,
        active: EncoderBackendKind,
        reason: impl Into<String>,
    ) {
        self.state
            .report_encoder_fallback(requested, active, reason.into());
    }

    /// Flushes the replay buffer into a sanitized clip file, registers it in [`GalleryStore`],
    /// fires [`Notifier::notify_clip_saved`], and broadcasts [`EngineEvent::ClipSaved`].
    pub async fn trigger_save_replay(
        &self,
        duration_override_secs: Option<u32>,
    ) -> Result<SavedReplayInfo, RetraceError> {
        self.state.save_replay(duration_override_secs).await
    }

    /// Saves `length` of an app, up to `ended` ago, because of `kills` in it. If nothing was recorded then, only the caller
    /// learns that, as the user asked for nothing.
    pub async fn save_moment(
        &self,
        app_name: &'static str,
        kills: u32,
        length: Duration,
        ended: Duration,
    ) -> Result<SavedReplayInfo, RetraceError> {
        let part = ClipPart {
            auto_kills: Some(kills),
            duration_secs: Some(length.as_secs_f64().ceil().max(1.0) as u32),
            skipped_us: ClockUs(ended.as_micros().try_into().unwrap_or(i64::MAX)),
            app_name: Some(app_name),
        };
        let result = self.state.save_part(part).await;
        if let Err(err) = &result
            && !matches!(
                err,
                RetraceError::NotRecording | RetraceError::NoKeyframeAvailable
            )
        {
            let title = tr("Clip not saved", "Klip kaydedilemedi");
            self.notify_error(title, &err.explain());
        }
        result
    }

    /// Is told whenever the settings change.
    pub fn subscribe_config(&self) -> watch::Receiver<()> {
        self.state.config_tx.subscribe()
    }

    /// Delivers a non-fatal error alert to the configured [`Notifier`].
    pub fn notify_error(&self, title: &str, message: &str) {
        self.state.notifier.notify_error(title, message);
    }

    /// Delivers good or neutral news to the configured [`Notifier`].
    pub fn notify_info(&self, title: &str, message: &str) {
        self.state.notifier.notify_info(title, message);
    }

    /// Mutes the microphone or turns it on again, tells the user, and returns whether it is muted.
    pub fn toggle_mic_mute(&self) -> Result<bool, RetraceError> {
        self.state.toggle_mic_mute()
    }

    /// Starts background capture and buffering synchronously.
    pub fn start_buffer(&self) -> Result<(), RetraceError> {
        self.state.start_buffer()
    }

    /// Starts background capture and buffering on a blocking pool thread so async workers never stall.
    pub async fn start_buffer_async(&self) -> Result<(), RetraceError> {
        let state = Arc::clone(&self.state);
        let started = tokio::task::spawn_blocking(move || state.start_buffer())
            .await
            .map_err(|e| RetraceError::Capture(format!("start_buffer task failed: {e}")))?;
        if started.is_ok() {
            let state = Arc::clone(&self.state);
            // Not awaited: a sleeping or disconnected drive can take long to answer.
            tokio::task::spawn_blocking(move || state.check_free_space());
        }
        started
    }

    /// Stops background capture and buffering cleanly synchronously.
    pub fn stop_buffer(&self) -> Result<(), RetraceError> {
        self.state.stop_buffer()
    }

    /// Stops background capture and buffering on a blocking pool thread so OS thread joins never
    /// stall Tokio worker threads.
    pub async fn stop_buffer_async(&self) -> Result<(), RetraceError> {
        let state = Arc::clone(&self.state);
        tokio::task::spawn_blocking(move || state.stop_buffer())
            .await
            .map_err(|e| RetraceError::Capture(format!("stop_buffer task failed: {e}")))?
    }

    /// Toggles buffering between [`ReplayState::Stopped`] and [`ReplayState::Buffering`] synchronously.
    pub fn toggle_buffer(&self) -> Result<ReplayState, RetraceError> {
        if self.is_shutdown_requested() {
            return Ok(ReplayState::Stopped);
        }
        self.state.toggle_buffer()
    }

    /// Toggles buffering on a blocking pool thread without stalling async worker threads.
    pub async fn toggle_buffer_async(&self) -> Result<ReplayState, RetraceError> {
        if self.is_shutdown_requested() {
            return Ok(ReplayState::Stopped);
        }
        let handle = self.clone();
        tokio::task::spawn_blocking(move || handle.toggle_buffer())
            .await
            .map_err(|e| RetraceError::Capture(format!("toggle_buffer task failed: {e}")))?
    }

    /// Returns a live [`EngineTelemetry`] snapshot.
    pub fn get_status(&self) -> EngineTelemetry {
        self.state.current_telemetry()
    }

    /// Returns a clone of the active [`RetraceConfig`].
    pub fn get_config(&self) -> RetraceConfig {
        self.state
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns the number of clips currently indexed in the gallery SQLite database.
    pub fn gallery_count(&self) -> Result<usize, RetraceError> {
        let store = self.state.gallery.lock().unwrap_or_else(|e| e.into_inner());
        store.count()
    }

    /// Synchronizes the configured output folder into the gallery SQLite index.
    pub fn sync_gallery(&self) -> Result<retrace_gallery::SyncReport, RetraceError> {
        let output_dir = self.get_config().replay.output_dir;
        std::fs::create_dir_all(&output_dir)?;
        // Reading many new clips takes long, so it has a connection of its own. A clip that is
        // saved meanwhile does not have to wait for it.
        let mut store = {
            let shared = self.state.gallery.lock().unwrap_or_else(|e| e.into_inner());
            GalleryStore::open(shared.db_path(), shared.thumb_cache_dir())?
        };
        for dir in [output_dir.as_path(), store.thumb_cache_dir()] {
            let removed = retrace_media::remove_leftovers(dir, LEFTOVER_MIN_AGE);
            if removed > 0 {
                tracing::info!(dir = %dir.display(), removed, "removed unfinished files");
            }
        }
        let report = store.sync_directory(&output_dir)?;
        let being_written = self.state.matches.being_written();
        store.sync_matches(&output_dir.join(MATCHES_FOLDER), &being_written)?;
        Ok(report)
    }

    /// Subscribes to live [`EngineEvent`] broadcasts.
    pub fn subscribe_events(&self) -> broadcast::Receiver<EngineEvent> {
        self.state.event_tx.subscribe()
    }

    /// Subscribes to the engine shutdown watch signal (`true` once shutdown is requested).
    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.state.shutdown_tx.subscribe()
    }

    /// Signals the orchestrator server loop and all connected client tasks to shut down cleanly.
    pub fn request_shutdown(&self) {
        let _ = self.state.shutdown_tx.send(true);
    }

    /// Returns `true` once shutdown has been requested.
    pub fn is_shutdown_requested(&self) -> bool {
        *self.state.shutdown_tx.borrow()
    }
}

/// Core Retrace background engine orchestrator serving multi-client local IPC and coordinating
/// ring-buffer snapshots, atomic clip muxing, gallery registration, and notifications.
pub struct EngineOrchestrator {
    server: IpcServer,
    state: Arc<EngineState>,
    shutdown_rx: watch::Receiver<bool>,
    telemetry_tick_interval: Duration,
}

impl EngineOrchestrator {
    /// Opens [`GalleryStore`], initializes [`ReplayRingBuffer`], and binds the local [`IpcServer`]
    /// so clients can immediately connect once [`Self::run`] starts accepting connections.
    pub async fn bind(options: EngineOrchestratorOptions) -> Result<Self, RetraceError> {
        let (gallery, rebuilt) =
            GalleryStore::open_or_rebuild(&options.gallery_db_path, &options.thumb_cache_dir)?;
        if rebuilt {
            options.notifier.notify_info(
                tr("Clip list rebuilt", "Klip listesi yenilendi"),
                tr(
                    "It was damaged. Your clips are safe, but Always keep is off for all of them.",
                    "Liste bozulmuştu. Kliplerin duruyor ama Hep sakla işaretleri silindi.",
                ),
            );
        }

        let max_bytes = (options.config.replay.max_memory_mb as usize).saturating_mul(1024 * 1024);
        let ring_buffer = ReplayRingBuffer::new(
            options.config.replay.duration_secs,
            max_bytes,
            options.initial_video_extradata,
            options.initial_audio_tracks,
        );

        let server = IpcServer::bind(&options.ipc_endpoint)
            .await
            .map_err(|e| RetraceError::Ipc(e.to_string()))?;

        let (event_tx, _) = broadcast::channel(EVENT_BUS_CAPACITY);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let initial_telemetry = EngineTelemetry {
            state: ReplayState::Stopped,
            target_secs: options.config.replay.duration_secs,
            audio_mode: options.config.audio.mode,
            ..EngineTelemetry::default()
        };

        let gallery = Arc::new(Mutex::new(gallery));
        let config = Arc::new(RwLock::new(options.config));
        let matches = MatchRecorder::new(match_recorder::Host {
            config: Arc::clone(&config),
            gallery: Arc::clone(&gallery),
            notifier: Arc::clone(&options.notifier),
            hardware: Arc::clone(&options.hardware),
        });
        let state = Arc::new(EngineState {
            ring_buffer: Arc::new(Mutex::new(ring_buffer)),
            matches,
            gallery,
            config,
            config_path: options.config_path,
            notifier: options.notifier,
            hardware: options.hardware,
            event_tx,
            telemetry: Arc::new(RwLock::new(initial_telemetry)),
            lifecycle: Mutex::new(()),
            save_turn: Arc::new(Mutex::new(())),
            fallback_dirs: options.fallback_dirs,
            low_space_reported: AtomicBool::new(false),
            shutdown_tx,
            config_tx: watch::Sender::new(()),
        });

        Ok(Self {
            server,
            state,
            shutdown_rx,
            telemetry_tick_interval: options
                .telemetry_tick_interval
                .max(Duration::from_millis(100)),
        })
    }

    /// Returns a clonable [`EngineHandle`] for feeding packets, reporting events, or triggering
    /// saves from capture threads, hotkeys, tray controls, or tests.
    pub fn handle(&self) -> EngineHandle {
        EngineHandle {
            state: Arc::clone(&self.state),
        }
    }

    /// Returns the bound local [`IpcEndpoint`].
    pub fn endpoint(&self) -> &IpcEndpoint {
        self.server.endpoint()
    }

    /// Runs the multi-client IPC accept loop and periodic telemetry broadcast ticker until
    /// [`EngineHandle::request_shutdown`] or [`IpcRequest::ShutdownEngine`] is received.
    pub async fn run(mut self) -> Result<(), RetraceError> {
        let tick_state = Arc::clone(&self.state);
        let mut tick_shutdown = self.shutdown_rx.clone();
        let tick_interval = self.telemetry_tick_interval;
        let ticker_task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(tick_interval);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Skip immediate first tick so newly started orchestrators don't spam events before clients settle.
            interval.tick().await;
            loop {
                tokio::select! {
                    _ = interval.tick() => {
                        let tel = tick_state.current_telemetry();
                        let _ = tick_state.event_tx.send(EngineEvent::TelemetryTick(tel));
                    }
                    changed = tick_shutdown.changed() => {
                        if changed.is_err() || *tick_shutdown.borrow() {
                            break;
                        }
                    }
                }
            }
        });

        let mut client_tasks = Vec::new();

        loop {
            if *self.shutdown_rx.borrow() {
                break;
            }

            tokio::select! {
                changed = self.shutdown_rx.changed() => {
                    if changed.is_err() || *self.shutdown_rx.borrow() {
                        break;
                    }
                }
                accept_res = self.server.accept() => {
                    match accept_res {
                        Ok(conn) => {
                            let client_state = Arc::clone(&self.state);
                            let client_shutdown = self.shutdown_rx.clone();
                            let event_rx = client_state.event_tx.subscribe();
                            let task = tokio::spawn(async move {
                                handle_ipc_connection(conn, client_state, client_shutdown, event_rx)
                                    .await;
                            });
                            client_tasks.push(task);
                            client_tasks.retain(|t: &tokio::task::JoinHandle<()>| !t.is_finished());
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "IPC server accept failed");
                            tokio::time::sleep(Duration::from_millis(25)).await;
                        }
                    }
                }
            }
        }

        let _ = self.state.shutdown_tx.send(true);
        let _ = ticker_task.await;
        for task in client_tasks {
            let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        }
        // A match that is cut off plays too, so a stuck disk does not hold up the end for long.
        // It has a thread of its own because the runtime would wait for one of its threads.
        let state = Arc::clone(&self.state);
        let (tell, closed) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            state.matches.close();
            let _ = tell.send(());
        });
        if tokio::time::timeout(CLOSE_MATCH_WITHIN, closed)
            .await
            .is_err()
        {
            tracing::warn!("the match is not complete, ending anyway");
        }
        Ok(())
    }
}

async fn handle_ipc_connection(
    conn: IpcConnection,
    state: Arc<EngineState>,
    mut shutdown_rx: watch::Receiver<bool>,
    mut event_rx: broadcast::Receiver<EngineEvent>,
) {
    let (mut reader, mut writer) = conn.into_split();

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        tokio::select! {
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            // IpcReader::recv() is explicitly cancel-safe (buffers partial frame reads internally).
            recv_res = reader.recv() => {
                match recv_res {
                    Ok(IpcMessage::Request { id, body }) => {
                        let is_shutdown = matches!(body, IpcRequest::ShutdownEngine);
                        let response = dispatch_request(&state, body).await;
                        if let Err(err) = writer.send(IpcMessage::Response { id, body: response }).await {
                            tracing::debug!(error = %err, "failed to send IPC response");
                            break;
                        }
                        if is_shutdown {
                            let _ = state.shutdown_tx.send(true);
                            break;
                        }
                    }
                    Ok(other) => {
                        tracing::debug!(?other, "ignoring unexpected non-request IPC frame from client");
                    }
                    Err(IpcError::Io(ref io_err))
                        if matches!(
                            io_err.kind(),
                            std::io::ErrorKind::UnexpectedEof
                                | std::io::ErrorKind::BrokenPipe
                                | std::io::ErrorKind::ConnectionReset
                        ) =>
                    {
                        break;
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "IPC client disconnected with error");
                        break;
                    }
                }
            }
            evt_res = event_rx.recv() => {
                match evt_res {
                    Ok(event) => {
                        if let Err(err) = writer.send(IpcMessage::Event(event)).await {
                            tracing::debug!(error = %err, "failed to deliver IPC event to client");
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::debug!(skipped, "IPC client lagged behind engine event stream");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

async fn dispatch_request(state: &Arc<EngineState>, request: IpcRequest) -> IpcResponse {
    match request {
        IpcRequest::GetStatus => IpcResponse::Status(state.current_telemetry()),
        IpcRequest::GetConfig => {
            let cfg = state
                .config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            IpcResponse::Config(cfg)
        }
        IpcRequest::UpdateConfig(new_cfg) => {
            let state = Arc::clone(state);
            match tokio::task::spawn_blocking(move || state.update_config(new_cfg)).await {
                Ok(Ok(())) => IpcResponse::Ok,
                Ok(Err((code, message))) => IpcResponse::error(code, message),
                Err(err) => IpcResponse::error(
                    "UPDATE_CONFIG_FAILED",
                    format!("config update worker failed: {err}"),
                ),
            }
        }
        IpcRequest::SaveReplay {
            duration_override_secs,
        } => match state.save_replay(duration_override_secs).await {
            Ok(saved) => IpcResponse::ReplaySaved {
                path: saved.path,
                duration_ms: saved.duration_ms,
                size_bytes: saved.size_bytes,
            },
            Err(err) => error_to_ipc_response(&err),
        },
        IpcRequest::StartBuffer => {
            let handle = EngineHandle {
                state: Arc::clone(state),
            };
            match handle.start_buffer_async().await {
                Ok(()) => IpcResponse::Ok,
                Err(err) => error_to_ipc_response(&err),
            }
        }
        IpcRequest::StopBuffer => {
            let state = Arc::clone(state);
            match tokio::task::spawn_blocking(move || state.stop_buffer()).await {
                Ok(Ok(())) => IpcResponse::Ok,
                Ok(Err(err)) => error_to_ipc_response(&err),
                Err(err) => IpcResponse::error(
                    "STOP_BUFFER_FAILED",
                    format!("stop_buffer worker failed: {err}"),
                ),
            }
        }
        IpcRequest::ListHardware => {
            let hw = Arc::clone(&state.hardware);
            match tokio::task::spawn_blocking(move || hw.list_hardware()).await {
                Ok(inv) => IpcResponse::Hardware {
                    adapters: inv.adapters,
                    encoders: inv.encoders,
                    monitors: inv.monitors,
                    audio_devices: inv.audio_devices,
                    process_loopback_supported: inv.process_loopback_supported,
                },
                Err(err) => IpcResponse::error(
                    "HARDWARE_PROBE_FAILED",
                    format!("hardware probe task failed: {err}"),
                ),
            }
        }
        IpcRequest::ToggleMicMute => match state.toggle_mic_mute() {
            Ok(_) => IpcResponse::Ok,
            Err(err) => error_to_ipc_response(&err),
        },
        IpcRequest::OpenClipsFolder => {
            let dir = state
                .config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .replay
                .output_dir
                .clone();
            let hw = Arc::clone(&state.hardware);
            match tokio::task::spawn_blocking(move || hw.open_clips_folder(&dir)).await {
                Ok(Ok(())) => IpcResponse::Ok,
                Ok(Err(err)) => error_to_ipc_response(&err),
                Err(err) => IpcResponse::error(
                    "OPEN_FOLDER_FAILED",
                    format!("open_clips_folder worker failed: {err}"),
                ),
            }
        }
        IpcRequest::CheckHotkeyAvailability { hotkey } => {
            if let Err(err) = crate::hotkey::parse_hotkey_chord(&hotkey) {
                return IpcResponse::HotkeyAvailability {
                    hotkey,
                    available: false,
                    reason: Some(err.to_string()),
                };
            }
            let hw = Arc::clone(&state.hardware);
            let probe_key = hotkey.clone();
            match tokio::task::spawn_blocking(move || hw.check_hotkey_availability(&probe_key))
                .await
            {
                Ok((available, reason)) => IpcResponse::HotkeyAvailability {
                    hotkey,
                    available,
                    reason,
                },
                Err(err) => IpcResponse::error(
                    "HOTKEY_PROBE_FAILED",
                    format!("hotkey availability check failed: {err}"),
                ),
            }
        }
        IpcRequest::ShutdownEngine => {
            let state = Arc::clone(state);
            match tokio::task::spawn_blocking(move || state.stop_buffer()).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "error stopping buffer during ShutdownEngine");
                }
                Err(err) => {
                    tracing::warn!(error = %err, "stop_buffer worker panicked during ShutdownEngine");
                }
            }
            IpcResponse::Ok
        }
    }
}

fn error_to_ipc_response(err: &RetraceError) -> IpcResponse {
    IpcResponse::error(err.code(), err.explain())
}
