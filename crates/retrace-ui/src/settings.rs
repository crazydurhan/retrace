//! Headless settings editor view-model (`Simple`/`Advanced` modes).
//!
//! Intentionally decoupled from GPUI rendering so validation, saving, OS gating, hardware
//! capability filtering, hotkey chord capture, and 6-track audio routing logic can be tested
//! without a display server or GPU via `cargo test -p retrace-ui`.

use std::fmt::Display;
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

use retrace_config::{
    AudioMode, AudioSourceConfig, BITRATE_KBPS_RANGE, CQP_RANGE, ConfigValidationError,
    DURATION_SECS_RANGE, MAX_AUDIO_TRACKS, MAX_MEMORY_MB_RANGE, NOTIFICATION_DURATION_MS_RANGE,
    RetraceConfig, SettingsMode, validate_config,
};
use retrace_core::{
    AudioDeviceInfo, CaptureTarget, EncoderBackendKind, EncoderCapability, GpuAdapterInfo,
    GpuVendor, MonitorInfo, VideoCodec, tr,
};
use serde_json::Value;

use crate::trouble::Problem;

/// How long after a change it is saved, so that a quick series is saved once.
const SAVE_DELAY: Duration = Duration::from_millis(500);

/// The same while the user types. Half a number may be valid, and a shorter replay length would
/// drop what is in memory.
const TYPING_DELAY: Duration = Duration::from_millis(2_500);

/// Says which Windows can record the sound of one app.
pub fn process_loopback_needs() -> &'static str {
    tr(
        "Recording the sound of one app needs Windows 11, or build 20348 or later.",
        "Tek bir uygulamanın sesini kaydetmek için Windows 11 ya da en az 20348 derlemesi gerekir.",
    )
}

/// The settings sections rendered in the left navigation rail.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsSection {
    #[default]
    General,
    Appearance,
    Video,
    Encoder,
    Audio,
    ReplayBuffer,
    AutoClips,
    Hotkeys,
    Notifications,
    Updates,
}

impl SettingsSection {
    /// Ordered list of all settings sections.
    pub const ALL: [Self; 10] = [
        Self::General,
        Self::Appearance,
        Self::Video,
        Self::Encoder,
        Self::Audio,
        Self::ReplayBuffer,
        Self::AutoClips,
        Self::Hotkeys,
        Self::Notifications,
        Self::Updates,
    ];

    /// Name of the section.
    pub fn label(self) -> &'static str {
        match self {
            Self::General => tr("General", "Genel"),
            Self::Appearance => tr("Appearance", "Görünüm"),
            Self::Video => tr("Video", "Video"),
            Self::Encoder => tr("Encoder", "Kodlayıcı"),
            Self::Audio => tr("Audio", "Ses"),
            Self::ReplayBuffer => tr("Clips", "Klipler"),
            Self::AutoClips => tr("Automatic clips", "Otomatik klip"),
            Self::Hotkeys => tr("Shortcuts", "Kısayollar"),
            Self::Notifications => tr("Notifications", "Bildirimler"),
            Self::Updates => tr("Updates", "Güncellemeler"),
        }
    }

    /// What the section is for.
    pub fn description(self) -> &'static str {
        match self {
            Self::General => tr("Language and startup.", "Dil ve başlangıç."),
            Self::Appearance => tr(
                "Colors, density, corners, and what the pages show.",
                "Renkler, sıklık, köşeler ve sayfalarda görünenler.",
            ),
            Self::Video => tr(
                "Monitor, resolution, and frame rate.",
                "Monitör, çözünürlük ve kare hızı.",
            ),
            Self::Encoder => tr(
                "Graphics card, codec, and quality.",
                "Ekran kartı, codec ve kalite.",
            ),
            Self::Audio => tr(
                "One mixed track, or six separate ones.",
                "Hepsi tek parçada ya da altı ayrı parçada.",
            ),
            Self::ReplayBuffer => tr(
                "Length, folder, file format, and whole matches.",
                "Uzunluk, klasör, dosya biçimi ve maç kaydı.",
            ),
            Self::AutoClips => tr(
                "Good moments in games are saved without a key press.",
                "Oyundaki iyi anlar sen tuşa basmadan kaydedilir.",
            ),
            Self::Hotkeys => tr(
                "Keys that work in every game and program.",
                "Her oyunda ve programda çalışan tuşlar.",
            ),
            Self::Notifications => tr(
                "What you see and hear when a clip is saved.",
                "Klip kaydedilince çıkan bildirim ve ses.",
            ),
            Self::Updates => tr(
                "Your version, and how Retrace looks for a newer one.",
                "Sürümün ve yenisinin nasıl denetlendiği.",
            ),
        }
    }

    /// What a change here does to the recording in memory.
    pub fn change_note(self) -> Option<&'static str> {
        match self {
            Self::Video | Self::Encoder => Some(tr(
                "A change starts the recording in memory again.",
                "Değişiklik, bellekteki kaydı baştan başlatır.",
            )),
            Self::Audio => Some(tr(
                "A change starts the sound in memory again.",
                "Değişiklik, bellekteki sesi baştan başlatır.",
            )),
            _ => None,
        }
    }

    /// Whether the choices here depend on the connected devices.
    pub fn lists_devices(self) -> bool {
        matches!(self, Self::Video | Self::Encoder | Self::Audio)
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
            Self::AutoClips => "auto_clips",
            Self::Hotkeys => "hotkeys",
            Self::Notifications => "notifications",
            Self::Updates => "updates",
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

    /// Returns the chosen monitor when it is not connected, so that the settings can still show it.
    pub fn missing_monitor<'a>(&self, chosen: &'a CaptureTarget) -> Option<&'a str> {
        match chosen {
            CaptureTarget::MonitorId(id)
                if self.loaded && self.monitors.iter().all(|m| m.id != *id) =>
            {
                Some(id)
            }
            _ => None,
        }
    }

    /// Returns the refresh rate of the recorded monitor when it shows fewer than `fps` frames per
    /// second. A monitor may report one less than its nominal rate, such as 143 for 144.
    pub fn refresh_rate_below(&self, target: &CaptureTarget, fps: u32) -> Option<u32> {
        let hz = self.recorded_monitor(target)?.refresh_hz;
        (hz > 1 && hz + 1 < fps).then_some(hz)
    }

    /// Returns the chosen monitor, or the primary one while that is not connected.
    pub(crate) fn recorded_monitor(&self, target: &CaptureTarget) -> Option<&MonitorInfo> {
        let chosen = match target {
            CaptureTarget::MonitorId(id) => self.monitors.iter().find(|m| m.id == *id),
            CaptureTarget::PrimaryMonitor => None,
        };
        chosen.or_else(|| self.monitors.iter().find(|m| m.is_primary))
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
    /// When to look whether there is something to save.
    save_at: Option<Instant>,
    /// Settings that were not taken, so that they are not sent over and over.
    rejected: Option<RetraceConfig>,
    /// Why the last change did not work.
    pub problem: Option<Problem>,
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
            save_at: None,
            rejected: None,
            problem: None,
        };
        editor.refresh_validation();
        editor
    }

    /// Takes over the settings that the engine uses, and keeps what the user changed since.
    pub fn hydrate_from_engine(&mut self, cfg: RetraceConfig) {
        self.draft = if self.dirty {
            merge(&self.saved, &self.draft, &cfg).unwrap_or_else(|| self.draft.clone())
        } else {
            cfg.clone()
        };
        self.saved = cfg;
        self.refresh_validation();
    }

    /// Notes that the user changed `draft`, which is saved in a moment.
    pub fn changed(&mut self) {
        self.save_in(SAVE_DELAY);
    }

    /// Notes that the user changed `draft` by typing. It is saved when they stop.
    pub fn typed(&mut self) {
        self.save_in(TYPING_DELAY);
    }

    fn save_in(&mut self, delay: Duration) {
        self.problem = None;
        self.refresh_validation();
        self.save_at = Some(Instant::now() + delay);
    }

    /// Saves the last change without waiting for more.
    pub fn save_now(&mut self) {
        if self.save_at.is_some() {
            self.save_at = Some(Instant::now());
        }
    }

    /// The settings to save at `now`, if there are any. Values that are not valid yet are left as
    /// they were saved.
    pub fn due(&mut self, now: Instant) -> Option<RetraceConfig> {
        if self.save_in_flight || self.save_at.is_none_or(|at| now < at) {
            return None;
        }
        self.save_at = None;
        let config = self.savable()?;
        (config != self.saved && Some(&config) != self.rejected.as_ref()).then_some(config)
    }

    /// Puts back what was saved for every value that is not valid.
    pub fn drop_invalid(&mut self) {
        self.draft = self.savable().unwrap_or_else(|| self.saved.clone());
        self.refresh_validation();
    }

    fn savable(&self) -> Option<RetraceConfig> {
        let mut config = self.draft.clone();
        // Values that are only wrong together with others are put back with everything around them.
        for whole_group in [false, true] {
            let Err(errors) = validate_config(&config) else {
                return Some(config);
            };
            let mut value = serde_json::to_value(&config).ok()?;
            let saved = serde_json::to_value(&self.saved).ok()?;
            for error in &errors {
                let field = error.field.as_str();
                if whole_group {
                    let group = field.split_once('.').map_or(field, |(group, _)| group);
                    put_back(&mut value, &saved, group);
                } else {
                    put_back(&mut value, &saved, field);
                    if let Some(partner) = partner(field) {
                        put_back(&mut value, &saved, partner);
                    }
                }
            }
            config = serde_json::from_value(value).ok()?;
        }
        validate_config(&config).is_ok().then_some(config)
    }

    /// Notes that `committed` is saved, and returns the settings before that.
    ///
    /// Keeps `dirty = true` if the user continued editing `draft` while the save was in flight.
    pub fn mark_saved(&mut self, committed: RetraceConfig) -> RetraceConfig {
        self.save_in_flight = false;
        self.rejected = None;
        let before = std::mem::replace(&mut self.saved, committed);
        self.sync_dirty();
        before
    }

    /// Notes that `config` was not taken, and why.
    pub fn mark_save_rejected(&mut self, config: RetraceConfig, problem: Problem) {
        self.save_in_flight = false;
        self.rejected = Some(config);
        self.problem = Some(problem);
    }

    /// Notes that nobody knows whether the settings arrived, so they are sent again.
    pub fn mark_save_lost(&mut self) {
        self.save_in_flight = false;
        self.save_at = Some(Instant::now());
    }

    /// Goes back to `config`, but keeps what the user changed since the last save.
    pub fn restore(&mut self, config: RetraceConfig) {
        self.draft = merge(&self.saved, &self.draft, &config).unwrap_or(config);
        self.changed();
        self.save_now();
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

    /// Says how to correct the first invalid value at `field_prefix` or below it.
    pub fn field_error(&self, field_prefix: &str) -> Option<String> {
        let errors = &self.validation_errors;
        let below = |error: &&ConfigValidationError| {
            error
                .field
                .strip_prefix(field_prefix)
                .is_some_and(|rest| rest.starts_with('.') || rest.starts_with('['))
        };
        errors
            .iter()
            .find(|error| error.field == field_prefix)
            .or_else(|| errors.iter().find(below))
            .map(explain_field)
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
        self.changed();
    }

    /// Switches audio mode between `SingleMix` and `MultiTrack`.
    pub fn set_audio_mode(&mut self, mode: AudioMode) {
        self.draft.audio.mode = mode;
        self.changed();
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
                vec!["start_with_windows", "record_when", "start_minimized"]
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
                fields.push("match_recording.enabled");
                if self.draft.match_recording.enabled {
                    fields.extend([
                        "match_recording.kill_marks",
                        "match_recording.max_gb",
                        "hotkeys.mark_moment",
                    ]);
                }
                if crate::drive::is_available() {
                    fields.push("sharing.max_mb");
                }
                if adv {
                    fields.extend(["max_memory_mb", "filename_template"]);
                }
                fields
            }
            SettingsSection::AutoClips => {
                vec![
                    "cs2",
                    "cs2_min_kills",
                    "dota2",
                    "dota2_min_kills",
                    "lol",
                    "lol_min_kills",
                    "max_gb",
                ]
            }
            SettingsSection::Hotkeys => {
                let mut fields = vec!["save_replay", "save_last"];
                if self.draft.match_recording.enabled {
                    fields.push("mark_moment");
                }
                if adv {
                    fields.extend(["toggle_buffer", "toggle_mic_mute", "use_raw_input_fallback"]);
                }
                fields
            }
            SettingsSection::Updates => {
                vec!["check_for_updates", "download_updates", "install_updates"]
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
            Some(process_loopback_needs())
        }
    }

    /// Name of an encoder backend. AMD AMF and Intel oneVPL are planned for V1.1.
    pub fn encoder_backend_label(kind: EncoderBackendKind, vendor: GpuVendor) -> &'static str {
        match (kind, vendor) {
            (EncoderBackendKind::NvencNative, _) => "NVENC",
            (EncoderBackendKind::AmfNative, _) => tr("AMD AMF, planned", "AMD AMF, planlanıyor"),
            (EncoderBackendKind::OneVplNative, _) => {
                tr("Intel oneVPL, planned", "Intel oneVPL, planlanıyor")
            }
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
            return Err(process_loopback_needs());
        }
        let trimmed = process_name.trim();
        if trimmed.is_empty() {
            return Err(tr(
                "Enter the program's file name, such as Chat.exe.",
                "Programın dosya adını yaz, örneğin Chat.exe.",
            ));
        }
        let duplicate = self.draft.audio.sources.iter().any(|src| {
            matches!(
                src,
                AudioSourceConfig::AppProcessInclude { process_name: existing, .. }
                    if existing.eq_ignore_ascii_case(trimmed)
            )
        });
        if duplicate {
            return Err(tr("This app is already there.", "Bu uygulama zaten var."));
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
        self.changed();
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
                self.changed();
                Ok(())
            }
            Some(_) => Err(tr(
                "System audio and the microphone cannot be removed.",
                "Sistem sesi ve mikrofon çıkarılamaz.",
            )),
            None => Err(tr("This source is gone.", "Bu kaynak artık yok.")),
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
            return Err(process_loopback_needs());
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
            return Err(tr(
                "There is no system audio to leave it out of.",
                "Çıkarılacak bir sistem sesi yok.",
            ));
        }
        self.changed();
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
            self.changed();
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
            self.changed();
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
            self.changed();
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
            self.changed();
        }
    }

    /// Sets optional microphone noise gate threshold in dBFS.
    pub fn set_mic_noise_gate_db(&mut self, source_idx: usize, gate_db: Option<f32>) {
        if let Some(AudioSourceConfig::Microphone { noise_gate_db, .. }) =
            self.draft.audio.sources.get_mut(source_idx)
        {
            *noise_gate_db = gate_db;
            self.changed();
        }
    }

    /// Name of an audio source.
    pub fn audio_source_label(source: &AudioSourceConfig) -> String {
        match source {
            AudioSourceConfig::DesktopLoopback { .. } => {
                tr("System audio", "Sistem sesi").to_string()
            }
            AudioSourceConfig::Microphone { .. } => tr("Microphone", "Mikrofon").to_string(),
            AudioSourceConfig::AppProcessInclude { process_name, .. } => {
                tr!("App: {process_name}", "Uygulama: {process_name}")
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

/// The value that decides whether the one at `field` is valid, if there is one.
fn partner(field: &str) -> Option<&'static str> {
    match field {
        "video.output_width" => Some("video.output_height"),
        "video.output_height" => Some("video.output_width"),
        "encoder.max_bitrate_kbps" => Some("encoder.bitrate_kbps"),
        _ => None,
    }
}

/// Puts the saved value back at `field`, or at the closest part around it that both have.
fn put_back(draft: &mut Value, saved: &Value, field: &str) {
    let (name, rest) = field.split_once(['.', '[']).unwrap_or((field, ""));
    match (draft.get_mut(name), saved.get(name)) {
        (Some(draft), Some(saved)) if !name.is_empty() => put_back(draft, saved, rest),
        _ => *draft = saved.clone(),
    }
}

/// `theirs` with everything that differs between `base` and `mine` taken from `mine`.
fn merge(
    base: &RetraceConfig,
    mine: &RetraceConfig,
    theirs: &RetraceConfig,
) -> Option<RetraceConfig> {
    fn merged(base: &Value, mine: Value, theirs: Value) -> Value {
        match (mine, theirs) {
            (Value::Object(mine), Value::Object(mut theirs)) => {
                for (name, mine) in mine {
                    let base = base.get(&name).unwrap_or(&Value::Null);
                    let value = match theirs.remove(&name) {
                        Some(theirs) => merged(base, mine, theirs),
                        None => mine,
                    };
                    theirs.insert(name, value);
                }
                Value::Object(theirs)
            }
            (mine, theirs) => {
                if mine == *base {
                    theirs
                } else {
                    mine
                }
            }
        }
    }
    let value = |config| serde_json::to_value(config).ok();
    serde_json::from_value(merged(&value(base)?, value(mine)?, value(theirs)?)).ok()
}

/// Says what the field takes.
fn explain_field(error: &ConfigValidationError) -> String {
    fn range<T: Display + PartialOrd>(range: RangeInclusive<T>, unit: &str) -> String {
        let (from, to) = (range.start(), range.end());
        tr!(
            "Enter {from} to {to}{unit}.",
            "{from} ile {to}{unit} arası yaz."
        )
    }
    let text = match error.field.as_str() {
        "replay.duration_secs" => return range(DURATION_SECS_RANGE, tr(" seconds", " saniye")),
        "replay.max_memory_mb" => return range(MAX_MEMORY_MB_RANGE, " MB"),
        "encoder.cqp" => return range(CQP_RANGE, ""),
        "encoder.bitrate_kbps" => return range(BITRATE_KBPS_RANGE, " kbps"),
        "notifications.duration_ms" => return range(NOTIFICATION_DURATION_MS_RANGE, " ms"),
        "encoder.max_bitrate_kbps" => tr(
            "Enter at least the bitrate above, and at most 200000. Leave it empty for the default.",
            "En az yukarıdaki bit hızı, en çok 200000 yaz. Varsayılan için boş bırak.",
        ),
        "video.output_width" | "video.output_height" => tr(
            "Enter even numbers for both width and height, or leave both empty.",
            "Genişlik ve yüksekliğin ikisine de çift sayı yaz ya da ikisini de boş bırak.",
        ),
        "replay.output_dir" => tr("Choose a folder.", "Bir klasör seç."),
        "replay.filename_template" => tr(
            "File names cannot be empty or contain \\ / : * ? \" < > |",
            "Dosya adı boş olamaz ve şunları içeremez: \\ / : * ? \" < > |",
        ),
        field if field.starts_with("hotkeys.") => tr(
            "Another shortcut here already has these keys.",
            "Bu tuşlar buradaki başka bir kısayolda.",
        ),
        // The page offers only valid values for the rest.
        _ => return error.message.clone(),
    };
    text.to_string()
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
    /// Marks a moment of a match (`hotkeys.mark_moment`).
    MarkMoment,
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
            Self::MarkMoment => "hotkeys.mark_moment",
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
