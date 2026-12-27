//! Headless settings editor view-model (`Simple`/`Advanced` modes).
//!
//! Intentionally decoupled from GPUI rendering so validation, OS gating, hardware capability
//! filtering, dirty tracking, hotkey chord capture, and 6-track audio routing logic can be
//! tested without a display server or GPU via `cargo test -p retrace-ui`.

use retrace_config::{
    AudioMode, AudioSourceConfig, ConfigValidationError, MAX_AUDIO_TRACKS, RetraceConfig,
    SettingsMode, validate_config,
};
use retrace_core::{
    AudioDeviceInfo, EncoderBackendKind, EncoderCapability, GpuAdapterInfo, GpuVendor, MonitorInfo,
    VideoCodec,
};

/// Tooltip and diagnostic message explaining the Windows OS requirement for Process Loopback.
pub const PROCESS_LOOPBACK_MIN_OS_TOOLTIP: &str =
    "Per-app audio capture requires Windows build 20348 or later, such as Windows 11.";

/// Roadmap label displayed when an AMD GPU is detected in V1.
pub const V1_1_AMD_AMF_LABEL: &str = "AMD AMF, planned";

/// Roadmap label displayed when an Intel GPU is detected in V1.
pub const V1_1_INTEL_ONEVPL_LABEL: &str = "Intel oneVPL, planned";

/// The 8 settings sections rendered in the left navigation rail.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsSection {
    #[default]
    General,
    Appearance,
    Video,
    Encoder,
    Audio,
    ReplayBuffer,
    Hotkeys,
    Notifications,
}

impl SettingsSection {
    /// Ordered list of all 8 settings sections.
    pub const ALL: [Self; 8] = [
        Self::General,
        Self::Appearance,
        Self::Video,
        Self::Encoder,
        Self::Audio,
        Self::ReplayBuffer,
        Self::Hotkeys,
        Self::Notifications,
    ];

    /// Localized Turkish section title.
    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Video => "Video",
            Self::Encoder => "Encoder",
            Self::Audio => "Audio",
            Self::ReplayBuffer => "Replay buffer",
            Self::Hotkeys => "Hotkeys",
            Self::Notifications => "Notifications",
        }
    }

    /// Concise Turkish description shown beneath the section header.
    #[inline]
    pub const fn description(self) -> &'static str {
        match self {
            Self::General => "Startup behavior and system tray.",
            Self::Appearance => "Surface, signal color, density, corners, and what the pages show.",
            Self::Video => "Monitor, resolution, frame rate, and HDR conversion.",
            Self::Encoder => "Hardware encoder, codec, rate control, and backend options.",
            Self::Audio => "Single mixed track by default, or six tracks with per-app routing.",
            Self::ReplayBuffer => "Replay length, memory limit, file format, and output folder.",
            Self::Hotkeys => "Global hotkeys with a conflict check.",
            Self::Notifications => "Corner notification and save sound.",
        }
    }

    /// Config validation field prefix belonging to this section.
    #[inline]
    pub const fn field_prefix(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Appearance => "ui",
            Self::Video => "video",
            Self::Encoder => "encoder",
            Self::Audio => "audio",
            Self::ReplayBuffer => "replay",
            Self::Hotkeys => "hotkeys",
            Self::Notifications => "notifications",
        }
    }
}

/// Hardware capabilities returned by `IpcRequest::ListHardware`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HardwareInventory {
    pub adapters: Vec<GpuAdapterInfo>,
    pub encoders: Vec<EncoderCapability>,
    pub monitors: Vec<MonitorInfo>,
    pub audio_devices: Vec<AudioDeviceInfo>,
    pub process_loopback_supported: bool,
    pub loaded: bool,
}

impl HardwareInventory {
    /// Builds a hydrated [`HardwareInventory`] from an `IpcResponse::Hardware` payload.
    pub fn from_ipc(
        adapters: Vec<GpuAdapterInfo>,
        encoders: Vec<EncoderCapability>,
        monitors: Vec<MonitorInfo>,
        audio_devices: Vec<AudioDeviceInfo>,
        process_loopback_supported: bool,
    ) -> Self {
        Self {
            adapters,
            encoders,
            monitors,
            audio_devices,
            process_loopback_supported,
            loaded: true,
        }
    }

    /// Iterates over WASAPI capture endpoints (microphones/line-in).
    pub fn input_devices(&self) -> impl Iterator<Item = &AudioDeviceInfo> {
        self.audio_devices.iter().filter(|d| d.is_input)
    }

    /// Iterates over WASAPI render endpoints (speakers/headphones).
    pub fn output_devices(&self) -> impl Iterator<Item = &AudioDeviceInfo> {
        self.audio_devices.iter().filter(|d| !d.is_input)
    }

    /// Returns `true` if any enumerated GPU adapter matches `vendor`.
    pub fn has_vendor(&self, vendor: GpuVendor) -> bool {
        self.adapters.iter().any(|a| a.vendor == vendor)
    }

    /// Resolves the vendor for a given adapter LUID, falling back to [`GpuVendor::Unknown`].
    pub fn adapter_vendor(&self, adapter_luid: Option<u64>) -> GpuVendor {
        if let Some(luid) = adapter_luid
            && let Some(adapter) = self.adapters.iter().find(|a| a.luid == luid)
        {
            return adapter.vendor;
        }
        self.adapters
            .first()
            .map_or(GpuVendor::Unknown, |a| a.vendor)
    }

    /// Returns candidate encoder backends (including V1.1 roadmap entries for AMD/Intel GPUs)
    /// for the selected adapter LUID (or across all discovered adapters when `None`).
    pub fn available_backends_for_adapter(
        &self,
        adapter_luid: Option<u64>,
    ) -> Vec<(EncoderBackendKind, GpuVendor)> {
        let mut out: Vec<(EncoderBackendKind, GpuVendor)> = Vec::new();
        let relevant_adapters: Vec<&GpuAdapterInfo> = match adapter_luid {
            Some(luid) => self.adapters.iter().filter(|a| a.luid == luid).collect(),
            None => self.adapters.iter().collect(),
        };

        let primary_vendor = relevant_adapters
            .first()
            .map_or(GpuVendor::Unknown, |a| a.vendor);

        // Include discovered V1 backends first.
        let has_nvenc = self.encoders.iter().any(|cap| {
            cap.backend == EncoderBackendKind::NvencNative
                && adapter_luid.is_none_or(|l| cap.adapter_luid == l)
        });
        if has_nvenc {
            out.push((EncoderBackendKind::NvencNative, GpuVendor::Nvidia));
        }

        // Media Foundation HMFT is the universal V1 baseline across NVIDIA, AMD, and Intel.
        out.push((EncoderBackendKind::MediaFoundationHmft, primary_vendor));

        // Surface V1.1 roadmap backends clearly whenever AMD or Intel hardware is detected.
        if relevant_adapters.iter().any(|a| a.vendor == GpuVendor::Amd) {
            out.push((EncoderBackendKind::AmfNative, GpuVendor::Amd));
        }
        if relevant_adapters
            .iter()
            .any(|a| a.vendor == GpuVendor::Intel)
        {
            out.push((EncoderBackendKind::OneVplNative, GpuVendor::Intel));
        }

        out
    }

    /// Returns supported video codecs for the selected adapter and backend in canonical order
    /// (`H.264`, `HEVC`, `AV1`). Returns all three when hardware inventory is empty or unloaded.
    pub fn codecs_for_backend(
        &self,
        adapter_luid: Option<u64>,
        backend: Option<EncoderBackendKind>,
    ) -> Vec<VideoCodec> {
        let canonical = [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1];
        if !self.loaded || self.encoders.is_empty() {
            return canonical.to_vec();
        }

        let found: Vec<VideoCodec> = canonical
            .into_iter()
            .filter(|codec| {
                self.encoders.iter().any(|cap| {
                    cap.codec == *codec
                        && adapter_luid.is_none_or(|l| cap.adapter_luid == l)
                        && backend.is_none_or(|b| cap.backend == b)
                })
            })
            .collect();

        if found.is_empty() {
            canonical.to_vec()
        } else {
            found
        }
    }
}

/// Decoupled editor state for the Retrace Settings view.
#[derive(Debug, Clone)]
pub struct SettingsEditorState {
    /// Editable draft configuration modified by UI controls.
    pub draft: RetraceConfig,
    /// Last configuration snapshot confirmed saved by `retrace-engine`.
    pub saved: RetraceConfig,
    /// Currently selected left-rail settings section.
    pub section: SettingsSection,
    /// Whether the host OS supports WASAPI Process Loopback (Win10 21H2+ Build 20348 / Win11).
    pub process_loopback_supported: bool,
    /// Discovered GPUs, hardware encoders, monitors, and audio endpoints.
    pub hardware: HardwareInventory,
    /// Active field-level validation errors from [`validate_config`].
    pub validation_errors: Vec<ConfigValidationError>,
    /// `true` when `draft` diverges from `saved`.
    pub dirty: bool,
    /// `true` while an `IpcRequest::UpdateConfig` request is awaiting engine acknowledgement.
    pub save_in_flight: bool,
    /// Inline confirmation or error notice rendered in the sticky bottom bar.
    pub status_notice: Option<(bool, String)>,
}

impl SettingsEditorState {
    /// Constructs a new clean settings editor seeded with `cfg` and OS loopback capability.
    pub fn new(cfg: RetraceConfig, process_loopback_supported: bool) -> Self {
        let mut editor = Self {
            draft: cfg.clone(),
            saved: cfg,
            section: SettingsSection::General,
            process_loopback_supported,
            hardware: HardwareInventory {
                process_loopback_supported,
                ..HardwareInventory::default()
            },
            validation_errors: Vec::new(),
            dirty: false,
            save_in_flight: false,
            status_notice: None,
        };
        editor.refresh_validation();
        editor
    }

    /// Updates `saved` from an engine config snapshot without clobbering a dirty user draft.
    pub fn hydrate_from_engine(&mut self, cfg: RetraceConfig) {
        self.saved = cfg.clone();
        if !self.dirty {
            self.draft = cfg;
            self.refresh_validation();
        } else {
            self.sync_dirty();
        }
    }

    /// Marks an `UpdateConfig` request as persisted by `retrace-engine`.
    ///
    /// Keeps `dirty = true` if the user continued editing `draft` while the save was in flight.
    pub fn mark_saved(&mut self, committed: RetraceConfig) {
        self.save_in_flight = false;
        self.saved = committed;
        self.sync_dirty();
        self.status_notice = Some((false, "Settings saved and applied.".to_string()));
    }

    /// Clears `save_in_flight` and surfaces a save failure notice.
    pub fn mark_save_failed(&mut self, message: impl Into<String>) {
        self.save_in_flight = false;
        self.status_notice = Some((true, message.into()));
    }

    /// Updates discovered hardware capabilities and refreshes OS Process Loopback gating.
    pub fn apply_hardware(&mut self, hw: HardwareInventory) {
        self.process_loopback_supported = hw.process_loopback_supported;
        self.hardware = hw;
    }

    /// Recomputes `dirty` by comparing `draft` against `saved`.
    #[inline]
    pub fn sync_dirty(&mut self) {
        self.dirty = self.draft != self.saved;
    }

    /// Re-runs [`validate_config`] on `draft` and updates `validation_errors` and `dirty`.
    pub fn refresh_validation(&mut self) {
        self.sync_dirty();
        self.validation_errors = match validate_config(&self.draft) {
            Ok(()) => Vec::new(),
            Err(errs) => errs,
        };
    }

    /// Validates `draft` before sending `IpcRequest::UpdateConfig` over IPC.
    pub fn validate_before_apply(&mut self) -> Result<&RetraceConfig, &[ConfigValidationError]> {
        self.refresh_validation();
        if self.validation_errors.is_empty() {
            Ok(&self.draft)
        } else {
            Err(&self.validation_errors)
        }
    }

    /// Returns `true` when the engine is connected, initial config is hydrated, and no save is
    /// currently in flight (preventing unhydrated defaults from overwriting `config.toml`).
    #[inline]
    pub fn can_save_to_engine(&self, connected: bool, config_loaded: bool) -> bool {
        connected && config_loaded && !self.save_in_flight
    }

    /// Returns `true` when `Save & Apply` should be enabled.
    #[inline]
    pub fn can_apply(&self, connected: bool, config_loaded: bool) -> bool {
        self.can_save_to_engine(connected, config_loaded) && self.dirty
    }

    /// Returns the first validation error matching `field_prefix` on exact or `.`/`[` boundaries.
    pub fn field_error(&self, field_prefix: &str) -> Option<&str> {
        if let Some(exact) = self
            .validation_errors
            .iter()
            .find(|e| e.field == field_prefix)
        {
            return Some(exact.message.as_str());
        }
        self.validation_errors
            .iter()
            .find(|e| {
                e.field
                    .strip_prefix(field_prefix)
                    .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('['))
            })
            .map(|e| e.message.as_str())
    }

    /// Counts active validation errors belonging to `section`.
    pub fn section_error_count(&self, section: SettingsSection) -> usize {
        let prefix = section.field_prefix();
        self.validation_errors
            .iter()
            .filter(|e| {
                e.field == prefix
                    || e.field
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('['))
            })
            .count()
    }

    /// Returns `true` when `Advanced` mode is active.
    #[inline]
    pub fn is_advanced(&self) -> bool {
        matches!(self.draft.settings_mode, SettingsMode::Advanced)
    }

    /// Switches between `Simple` and `Advanced` modes.
    pub fn set_settings_mode(&mut self, mode: SettingsMode) {
        self.draft.settings_mode = mode;
        self.sync_dirty();
    }

    /// Switches audio mode between `SingleMix` and `MultiTrack`.
    pub fn set_audio_mode(&mut self, mode: AudioMode) {
        self.draft.audio.mode = mode;
        self.refresh_validation();
    }

    /// Returns `true` when the 6-track routing matrix and Process Loopback controls should show.
    ///
    /// Shown whenever the user opts into `Multi-Track (6 Tracks)` or enables `Advanced` mode.
    #[inline]
    pub fn show_audio_track_matrix(&self) -> bool {
        self.draft.audio.mode == AudioMode::MultiTrack || self.is_advanced()
    }

    /// Lists logical field keys visible for `section` under the current `Simple`/`Advanced` mode.
    pub fn visible_fields_for_section(&self, section: SettingsSection) -> Vec<&'static str> {
        let adv = self.is_advanced();
        match section {
            SettingsSection::General => {
                vec![
                    "start_with_windows",
                    "record_when",
                    "start_minimized",
                    "check_for_updates",
                ]
            }
            SettingsSection::Appearance => vec![
                "theme_preset",
                "accent_color",
                "density",
                "corner_radius",
                "clips_layout",
                "show_telemetry_badges",
                "show_recent_clips",
            ],
            SettingsSection::Video => {
                let mut fields = vec!["capture_target", "fps", "output_resolution"];
                if adv {
                    fields.extend(["output_width", "output_height", "capture_cursor"]);
                }
                fields
            }
            SettingsSection::Encoder => {
                let mut fields = vec!["preferred_adapter_luid", "codec", "quality_preset"];
                if adv {
                    fields.extend([
                        "backend",
                        "rate_control",
                        "cqp",
                        "bitrate_kbps",
                        "max_bitrate_kbps",
                        "keyframe_interval_secs",
                        "nvenc.preset",
                        "nvenc.tuning",
                        "nvenc.multipass",
                        "nvenc.lookahead",
                        "nvenc.psycho_visual_aq",
                        "nvenc.b_frames",
                        "hmft.quality_vs_speed",
                        "hmft.low_latency",
                        "hmft.b_frames",
                        "hmft.profile",
                    ]);
                }
                fields
            }
            SettingsSection::Audio => {
                let mut fields = vec!["mode", "desktop_device", "mic_device", "mic_mute"];
                if self.show_audio_track_matrix() {
                    fields.extend(["track_matrix", "process_loopback"]);
                }
                if adv {
                    fields.extend([
                        "codec",
                        "sample_rate",
                        "bitrate_kbps",
                        "track_names",
                        "mic_noise_gate_db",
                    ]);
                }
                fields
            }
            SettingsSection::ReplayBuffer => {
                let mut fields = vec!["duration_secs", "container", "output_dir", "max_clips_gb"];
                if adv {
                    fields.extend(["max_memory_mb", "filename_template"]);
                }
                fields
            }
            SettingsSection::Hotkeys => {
                let mut fields = vec!["save_replay", "save_last"];
                if adv {
                    fields.extend(["toggle_buffer", "toggle_mic_mute", "use_raw_input_fallback"]);
                }
                fields
            }
            SettingsSection::Notifications => {
                let mut fields = vec!["overlay_enabled", "corner", "chime_enabled"];
                if adv {
                    fields.extend(["duration_ms", "chime_volume"]);
                }
                fields
            }
        }
    }

    /// Returns `true` strictly when the host OS supports WASAPI Process Loopback (Build 20348+).
    #[inline]
    pub fn can_add_process_loopback(&self) -> bool {
        self.process_loopback_supported
    }

    /// Returns the explanatory tooltip when Process Loopback is disabled on older Windows 10 builds.
    #[inline]
    pub fn process_loopback_tooltip(&self) -> Option<&'static str> {
        if self.process_loopback_supported {
            None
        } else {
            Some(PROCESS_LOOPBACK_MIN_OS_TOOLTIP)
        }
    }

    /// Returns the user-facing Turkish label for an encoder backend, surfacing V1.1 roadmap notes
    /// for native AMD AMF and Intel oneVPL.
    #[inline]
    pub fn encoder_backend_label(kind: EncoderBackendKind, vendor: GpuVendor) -> &'static str {
        match (kind, vendor) {
            (EncoderBackendKind::NvencNative, _) => "NVENC (Native)",
            (EncoderBackendKind::AmfNative, _) => V1_1_AMD_AMF_LABEL,
            (EncoderBackendKind::OneVplNative, _) => V1_1_INTEL_ONEVPL_LABEL,
            (EncoderBackendKind::MediaFoundationHmft, GpuVendor::Nvidia) => {
                "Media Foundation HMFT (NVIDIA)"
            }
            (EncoderBackendKind::MediaFoundationHmft, GpuVendor::Amd) => {
                "Media Foundation HMFT (AMD)"
            }
            (EncoderBackendKind::MediaFoundationHmft, GpuVendor::Intel) => {
                "Media Foundation HMFT (Intel)"
            }
            (EncoderBackendKind::MediaFoundationHmft, GpuVendor::Unknown) => {
                "Media Foundation HMFT"
            }
        }
    }

    /// Returns `true` for encoder backends active in V1 (`NVENC` and `Media Foundation HMFT`).
    #[inline]
    pub fn is_backend_selectable_v1(kind: EncoderBackendKind) -> bool {
        matches!(
            kind,
            EncoderBackendKind::NvencNative | EncoderBackendKind::MediaFoundationHmft
        )
    }

    /// Appends a per-application WASAPI Process Loopback include source when OS-supported.
    pub fn add_app_process_include(&mut self, process_name: String) -> Result<(), &'static str> {
        if !self.process_loopback_supported {
            return Err(PROCESS_LOOPBACK_MIN_OS_TOOLTIP);
        }
        let trimmed = process_name.trim();
        if trimmed.is_empty() {
            return Err("Enter an app process name (e.g. Chat.exe).");
        }
        let duplicate = self.draft.audio.sources.iter().any(|src| {
            matches!(
                src,
                AudioSourceConfig::AppProcessInclude { process_name: existing, .. }
                    if existing.eq_ignore_ascii_case(trimmed)
            )
        });
        if duplicate {
            return Err("This app is already an audio source.");
        }
        let mut tracks = [false; MAX_AUDIO_TRACKS];
        tracks[0] = true;
        self.draft
            .audio
            .sources
            .push(AudioSourceConfig::AppProcessInclude {
                process_name: trimmed.to_string(),
                gain_db: 0.0,
                muted: false,
                tracks,
            });
        self.refresh_validation();
        Ok(())
    }

    /// Removes an [`AudioSourceConfig::AppProcessInclude`] source by index.
    ///
    /// Primary `DesktopLoopback` and `Microphone` sources are preserved so users cannot
    /// accidentally remove core capture inputs.
    pub fn remove_app_process_include(&mut self, source_idx: usize) -> Result<(), &'static str> {
        match self.draft.audio.sources.get(source_idx) {
            Some(AudioSourceConfig::AppProcessInclude { .. }) => {
                self.draft.audio.sources.remove(source_idx);
                self.refresh_validation();
                Ok(())
            }
            Some(_) => Err("The main system audio and microphone sources cannot be removed."),
            None => Err("Audio source not found."),
        }
    }

    /// Sets or clears the single excluded process tree on the primary `DesktopLoopback` source.
    ///
    /// Setting `Some(...)` is strictly gated by `process_loopback_supported`. Clearing (`None`) is
    /// permitted even on older Windows builds so imported configs can be remediated cleanly.
    pub fn set_desktop_exclude_process(
        &mut self,
        process_name: Option<String>,
    ) -> Result<(), &'static str> {
        let normalized = process_name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if normalized.is_some() && !self.process_loopback_supported {
            return Err(PROCESS_LOOPBACK_MIN_OS_TOOLTIP);
        }

        let mut assigned = false;
        for source in &mut self.draft.audio.sources {
            if let AudioSourceConfig::DesktopLoopback {
                exclude_process_name,
                ..
            } = source
            {
                if !assigned {
                    *exclude_process_name = normalized.clone();
                    assigned = true;
                } else {
                    // Enforce Windows native rule: at most 1 excluded process tree.
                    *exclude_process_name = None;
                }
            }
        }
        if !assigned {
            return Err("Desktop audio source not found.");
        }
        self.refresh_validation();
        Ok(())
    }

    /// Toggles routing of `source_idx` onto audio track `track_idx` (`0..6`).
    pub fn toggle_source_track(&mut self, source_idx: usize, track_idx: usize) {
        if track_idx >= MAX_AUDIO_TRACKS {
            return;
        }
        if let Some(source) = self.draft.audio.sources.get_mut(source_idx) {
            let slot = &mut source.tracks_mut()[track_idx];
            *slot = !*slot;
            self.refresh_validation();
        }
    }

    /// Sets mute state for an audio source by index.
    pub fn set_source_muted(&mut self, source_idx: usize, muted: bool) {
        if let Some(source) = self.draft.audio.sources.get_mut(source_idx) {
            match source {
                AudioSourceConfig::DesktopLoopback { muted: m, .. }
                | AudioSourceConfig::Microphone { muted: m, .. }
                | AudioSourceConfig::AppProcessInclude { muted: m, .. } => *m = muted,
            }
            self.refresh_validation();
        }
    }

    /// Sets gain in dB for an audio source by index.
    pub fn set_source_gain_db(&mut self, source_idx: usize, gain_db: f32) {
        if let Some(source) = self.draft.audio.sources.get_mut(source_idx) {
            match source {
                AudioSourceConfig::DesktopLoopback { gain_db: g, .. }
                | AudioSourceConfig::Microphone { gain_db: g, .. }
                | AudioSourceConfig::AppProcessInclude { gain_db: g, .. } => *g = gain_db,
            }
            self.refresh_validation();
        }
    }

    /// Sets optional device ID on a `DesktopLoopback` or `Microphone` source.
    pub fn set_source_device_id(&mut self, source_idx: usize, device_id: Option<String>) {
        if let Some(source) = self.draft.audio.sources.get_mut(source_idx) {
            match source {
                AudioSourceConfig::DesktopLoopback { device_id: id, .. }
                | AudioSourceConfig::Microphone { device_id: id, .. } => *id = device_id,
                AudioSourceConfig::AppProcessInclude { .. } => {}
            }
            self.refresh_validation();
        }
    }

    /// Sets optional microphone noise gate threshold in dBFS.
    pub fn set_mic_noise_gate_db(&mut self, source_idx: usize, gate_db: Option<f32>) {
        if let Some(AudioSourceConfig::Microphone { noise_gate_db, .. }) =
            self.draft.audio.sources.get_mut(source_idx)
        {
            *noise_gate_db = gate_db;
            self.refresh_validation();
        }
    }

    /// Reverts `draft` back to the last confirmed `saved` configuration.
    pub fn reset_draft(&mut self) {
        self.draft = self.saved.clone();
        self.validation_errors.clear();
        self.dirty = false;
        self.status_notice = None;
    }

    /// Returns a compact Turkish display name for an audio source row.
    pub fn audio_source_label(source: &AudioSourceConfig) -> String {
        match source {
            AudioSourceConfig::DesktopLoopback { .. } => "System audio".to_string(),
            AudioSourceConfig::Microphone { .. } => "Microphone".to_string(),
            AudioSourceConfig::AppProcessInclude { process_name, .. } => {
                format!("App: {process_name}")
            }
        }
    }

    /// Returns the excluded desktop process name configured on the first `DesktopLoopback` source.
    pub fn desktop_exclude_process(&self) -> Option<&str> {
        self.draft.audio.sources.iter().find_map(|src| match src {
            AudioSourceConfig::DesktopLoopback {
                exclude_process_name,
                ..
            } => exclude_process_name.as_deref(),
            _ => None,
        })
    }

    /// Formats a preview filename for the configured `replay.filename_template` and `container`.
    pub fn filename_preview(&self) -> String {
        let rendered = self
            .draft
            .replay
            .filename_template
            .replace("{date}", "2026-12-26")
            .replace("{time}", "22-14-05")
            .replace("{app}", "Valorant");
        format!("{rendered}.{}", self.draft.replay.container.extension())
    }
}

/// Which global hotkey binding slot is currently listening for a key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyCaptureSlot {
    /// Primary clip-save hotkey (`hotkeys.save_replay`).
    SaveReplay,
    /// Optional hotkeys for a fixed length (`hotkeys.save_last`).
    SaveLast30,
    SaveLast60,
    SaveLast300,
    /// Optional start/stop buffer toggle (`hotkeys.toggle_buffer`).
    ToggleBuffer,
    /// Optional microphone mute toggle (`hotkeys.toggle_mic_mute`).
    ToggleMicMute,
}

impl HotkeyCaptureSlot {
    /// Slots that save a fixed length, shortest first.
    pub const SAVE_LAST: [Self; 3] = [Self::SaveLast30, Self::SaveLast60, Self::SaveLast300];

    /// Seconds saved by a fixed-length slot.
    pub const fn save_last_secs(self) -> Option<u32> {
        match self {
            Self::SaveLast30 => Some(30),
            Self::SaveLast60 => Some(60),
            Self::SaveLast300 => Some(300),
            _ => None,
        }
    }

    /// Whether this hotkey slot may be cleared to `None`.
    #[inline]
    pub const fn is_optional(self) -> bool {
        !matches!(self, Self::SaveReplay)
    }

    /// Config validation field path for this slot.
    #[inline]
    pub const fn field_key(self) -> &'static str {
        match self {
            Self::SaveReplay => "hotkeys.save_replay",
            Self::SaveLast30 => "hotkeys.save_last.30",
            Self::SaveLast60 => "hotkeys.save_last.60",
            Self::SaveLast300 => "hotkeys.save_last.300",
            Self::ToggleBuffer => "hotkeys.toggle_buffer",
            Self::ToggleMicMute => "hotkeys.toggle_mic_mute",
        }
    }
}

/// Result of translating a raw key press into a global hotkey binding update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyCaptureOutcome {
    /// A valid canonical chord string ready for `retrace-config` and `retrace-engine`.
    Captured(String),
    /// User pressed bare `Escape` to cancel recording without changing the binding.
    Cancel,
    /// User pressed bare `Backspace`/`Delete` to clear an optional binding.
    Clear,
    /// User pressed only a modifier key (`Ctrl`/`Alt`/`Shift`/`Win`); keep listening.
    IgnoreModifierOnly,
    /// Key cannot be represented as a global hotkey.
    Unrecognized(String),
}

/// Live OS availability probe state reported by `retrace-engine`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyAvailabilityState {
    Checking,
    Available,
    Conflict(String),
}

/// Translates a GPUI `Keystroke` (`key` + modifier flags) into a canonical chord string
/// matching `retrace-config`'s validator and `retrace-engine`'s `parse_hotkey_chord`.
pub fn format_keystroke_chord(
    key: &str,
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
) -> HotkeyCaptureOutcome {
    let lower = key.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return HotkeyCaptureOutcome::IgnoreModifierOnly;
    }

    match lower.as_str() {
        "control" | "ctrl" | "leftcontrol" | "rightcontrol" | "alt" | "leftalt" | "rightalt"
        | "shift" | "leftshift" | "rightshift" | "platform" | "super" | "meta" | "win"
        | "leftwin" | "rightwin" | "function" | "capslock" | "numlock" => {
            return HotkeyCaptureOutcome::IgnoreModifierOnly;
        }
        "escape" | "esc" if !ctrl && !alt && !shift && !win => {
            return HotkeyCaptureOutcome::Cancel;
        }
        "backspace" | "delete" | "del" if !ctrl && !alt && !shift && !win => {
            return HotkeyCaptureOutcome::Clear;
        }
        _ => {}
    }

    let primary = if let Some(num_str) = lower.strip_prefix('f')
        && !num_str.is_empty()
        && num_str.bytes().all(|b| b.is_ascii_digit())
        && let Ok(n) = num_str.parse::<u8>()
        && (1..=24).contains(&n)
    {
        format!("F{n}")
    } else if lower.len() == 1 {
        let ch = lower.chars().next().expect("len == 1");
        if ch.is_ascii_alphabetic() {
            ch.to_ascii_uppercase().to_string()
        } else if ch.is_ascii_digit() {
            ch.to_string()
        } else {
            match ch {
                '-' => "Minus".to_string(),
                '=' => "Equal".to_string(),
                '[' => "BracketLeft".to_string(),
                ']' => "BracketRight".to_string(),
                '\\' => "Backslash".to_string(),
                ';' => "Semicolon".to_string(),
                '\'' => "Quote".to_string(),
                ',' => "Comma".to_string(),
                '.' => "Period".to_string(),
                '/' => "Slash".to_string(),
                '`' | '~' => "Grave".to_string(),
                ' ' => "Space".to_string(),
                _ => return HotkeyCaptureOutcome::Unrecognized(key.to_string()),
            }
        }
    } else {
        match lower.as_str() {
            "space" => "Space",
            "enter" | "return" => "Enter",
            "tab" => "Tab",
            "escape" | "esc" => "Escape",
            "backspace" => "Backspace",
            "insert" => "Insert",
            "delete" => "Delete",
            "home" => "Home",
            "end" => "End",
            "pageup" => "PageUp",
            "pagedown" => "PageDown",
            "up" => "Up",
            "down" => "Down",
            "left" => "Left",
            "right" => "Right",
            "printscreen" | "snapshot" | "prtsc" => "PrintScreen",
            "scrolllock" => "ScrollLock",
            "pause" => "Pause",
            "minus" => "Minus",
            "equal" => "Equal",
            "bracketleft" => "BracketLeft",
            "bracketright" => "BracketRight",
            "backslash" => "Backslash",
            "semicolon" => "Semicolon",
            "quote" => "Quote",
            "comma" => "Comma",
            "period" => "Period",
            "slash" => "Slash",
            "grave" | "backquote" => "Grave",
            _ => return HotkeyCaptureOutcome::Unrecognized(key.to_string()),
        }
        .to_string()
    };

    let mut parts = Vec::with_capacity(5);
    if ctrl {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    if win {
        parts.push("Win");
    }
    parts.push(&primary);

    HotkeyCaptureOutcome::Captured(parts.join("+"))
}
