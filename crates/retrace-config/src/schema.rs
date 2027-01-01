use std::fmt;
use std::path::PathBuf;

use retrace_core::{
    AudioCodec, CaptureTarget, ContainerFormat, EncoderBackendKind, RateControl, VideoCodec, tr,
};
use serde::{Deserialize, Serialize};

/// Current configuration schema version written to `config.toml`.
pub const CURRENT_CONFIG_VERSION: u32 = 1;

/// Maximum number of independent audio tracks supported in Multi-Track mode.
pub const MAX_AUDIO_TRACKS: usize = 6;

/// Settings presentation complexity toggle.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsMode {
    /// Curated presets for instant zero-friction usage.
    #[default]
    Simple,
    /// Full encoder, audio routing, and capture controls.
    Advanced,
}

impl fmt::Display for SettingsMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Simple => f.write_str(tr("Simple", "Basit")),
            Self::Advanced => f.write_str(tr("Advanced", "Gelişmiş")),
        }
    }
}

/// Top-level persistent Retrace configuration (`config.toml`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RetraceConfig {
    /// Schema version (currently [`CURRENT_CONFIG_VERSION`]).
    pub version: u32,
    /// Simple vs Advanced settings view mode.
    pub settings_mode: SettingsMode,
    /// Application lifecycle and localization preferences.
    pub general: GeneralConfig,
    /// Graphical user interface customization preferences (theme, accent, density, corners).
    pub ui: UiConfig,
    /// Monitor capture, frame rate, scaling, and HDR tone-mapping settings.
    pub video: VideoConfig,
    /// Hardware video encoder selection, rate control, and backend-specific knobs.
    pub encoder: EncoderConfig,
    /// Audio capture mode (SingleMix vs 6-track MultiTrack) and source routing.
    pub audio: AudioConfig,
    /// RAM ring buffer limits and saved clip container/output settings.
    pub replay: ReplayConfig,
    /// Global hotkey bindings.
    pub hotkeys: HotkeyConfig,
    /// Click-through corner notification pill and audio chime preferences.
    pub notifications: NotificationConfig,
    /// Clips that are saved without a key press.
    pub auto_clips: AutoClipsConfig,
    /// Recordings of whole games.
    pub match_recording: MatchRecordingConfig,
    /// Clips that are uploaded to be shared by link.
    pub sharing: SharingConfig,
}

impl Default for RetraceConfig {
    fn default() -> Self {
        Self {
            version: CURRENT_CONFIG_VERSION,
            settings_mode: SettingsMode::Simple,
            general: GeneralConfig::default(),
            ui: UiConfig::default(),
            video: VideoConfig::default(),
            encoder: EncoderConfig::default(),
            audio: AudioConfig::default(),
            replay: ReplayConfig::default(),
            hotkeys: HotkeyConfig::default(),
            notifications: NotificationConfig::default(),
            auto_clips: AutoClipsConfig::default(),
            match_recording: MatchRecordingConfig::default(),
            sharing: SharingConfig::default(),
        }
    }
}

/// The hotkey for marking a moment, unless the user chooses another.
pub(crate) const DEFAULT_MARK_HOTKEY: &str = "Ctrl+Alt+K";

impl RetraceConfig {
    /// The hotkeys that work with these settings. The one for marking a moment is only needed while
    /// matches are recorded, and its default gives way to a hotkey that the user chose.
    pub fn active_hotkeys(&self) -> HotkeyConfig {
        let mut hotkeys = self.hotkeys.clone();
        if !self.match_recording.enabled || crate::validate::is_mark_hotkey_taken(&hotkeys) {
            hotkeys.mark_moment.clear();
        }
        hotkeys
    }
}

/// Games whose own reports save a clip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoClipsConfig {
    /// Put a file into the folder of Counter-Strike 2 so that it reports its rounds.
    pub cs2: bool,
    /// Kills in one round that are worth a clip (`1..=5`).
    pub cs2_min_kills: u32,
    /// Put a file into the folder of Dota 2 so that it reports the user's kills.
    pub dota2: bool,
    /// Kills soon after each other that are worth a clip (`1..=5`).
    pub dota2_min_kills: u32,
    /// Ask League of Legends for the user's kills during a match.
    pub lol: bool,
    /// Kills soon after each other that are worth a clip (`1..=5`).
    pub lol_min_kills: u32,
    /// Space for automatic clips in GB. Over it, a new one deletes the oldest. `0` is no limit.
    pub max_gb: u32,
}

impl Default for AutoClipsConfig {
    fn default() -> Self {
        Self {
            cs2: false,
            cs2_min_kills: 3,
            dota2: false,
            dota2_min_kills: 3,
            lol: false,
            lol_min_kills: 3,
            max_gb: 10,
        }
    }
}

/// Recording of whole games to the disk, next to the replay in memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MatchRecordingConfig {
    /// Record every game from start to end.
    pub enabled: bool,
    /// Put a file into the folders of Counter-Strike 2 and Dota 2 so that they report when a match
    /// starts and when the user kills someone, and ask League of Legends for the kills. It has no
    /// effect without `enabled`.
    pub kill_marks: bool,
    /// Space for matches in GB. Over it, the oldest is deleted. `0` is no limit.
    pub max_gb: u32,
}

impl Default for MatchRecordingConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            kill_marks: true,
            max_gb: 50,
        }
    }
}

/// What is uploaded when a clip is shared by link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SharingConfig {
    /// Size limit of the uploaded copy in MB. `0` uploads the video as it was recorded.
    pub max_mb: u32,
}

impl Default for SharingConfig {
    fn default() -> Self {
        // Discord plays videos of other sites up to about 100 MB, but not reliably near that.
        Self { max_mb: 80 }
    }
}

/// General application startup and localization preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    /// Register per-user Windows auto-start under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
    pub start_with_windows: bool,
    /// Automatically start the background replay buffer when `retrace-engine` launches.
    pub auto_start_buffer: bool,
    /// Record only while a game runs. Takes precedence over `auto_start_buffer`.
    pub record_in_games: bool,
    /// Start silently into the system tray without opening the UI window.
    pub start_minimized: bool,
    /// Ask GitHub for a newer version when the window opens.
    pub check_for_updates: bool,
    /// Download a newer version that was found, without installing it.
    pub download_updates: bool,
    /// When a downloaded version is installed.
    pub install_updates: InstallUpdates,
    /// Preferred UI language code (`"auto"`, `"tr"`, `"en"`).
    pub language: String,
    /// Whether the window has shown its first setup. A file without this value comes from a
    /// version before there was one, so its owner has long set Retrace up.
    #[serde(default = "already_set_up")]
    pub setup_done: bool,
}

const fn already_set_up() -> bool {
    true
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            start_with_windows: false,
            auto_start_buffer: true,
            record_in_games: false,
            start_minimized: true,
            check_for_updates: true,
            download_updates: true,
            install_updates: InstallUpdates::default(),
            language: "auto".to_string(),
            setup_done: false,
        }
    }
}

/// Visual surface theme preset for the Retrace desktop interface.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreset {
    /// Green-grey equipment panels (default). Shown as "Studio"; the serialized name is
    /// kept so existing config files keep loading.
    #[default]
    Obsidian,
    /// Near-black surfaces tuned for OLED displays.
    MidnightOled,
    /// Lifted, lighter grey surfaces.
    SlateDark,
}

impl fmt::Display for ThemePreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Obsidian => f.write_str(tr("Studio", "Stüdyo")),
            Self::MidnightOled => f.write_str(tr("Black", "Siyah")),
            Self::SlateDark => f.write_str(tr("Slate", "Gri")),
        }
    }
}

/// Signal color marking recording held in memory. Controls never use it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentColor {
    /// Signal yellow (default). Configs that stored the retired indigo or violet accents
    /// load as this color.
    #[default]
    #[serde(alias = "indigo", alias = "violet")]
    Signal,
    Emerald,
    Sky,
    Coral,
    Rose,
}

impl fmt::Display for AccentColor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Signal => f.write_str(tr("Yellow", "Sarı")),
            Self::Emerald => f.write_str(tr("Green", "Yeşil")),
            Self::Sky => f.write_str(tr("Blue", "Mavi")),
            Self::Coral => f.write_str(tr("Orange", "Turuncu")),
            Self::Rose => f.write_str(tr("Pink", "Pembe")),
        }
    }
}

/// Layout spacing density preset for cards, bars, and controls.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiDensity {
    #[default]
    Comfortable,
    Compact,
}

impl fmt::Display for UiDensity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Comfortable => f.write_str(tr("Comfortable", "Rahat")),
            Self::Compact => f.write_str(tr("Compact", "Sıkı")),
        }
    }
}

/// Corner roundness style applied across cards, panels, pills, and buttons.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CornerRadiusStyle {
    Sharp,
    #[default]
    Standard,
    Rounded,
}

impl fmt::Display for CornerRadiusStyle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sharp => f.write_str(tr("Sharp", "Keskin")),
            Self::Standard => f.write_str(tr("Standard", "Standart")),
            Self::Rounded => f.write_str(tr("Rounded", "Yuvarlak")),
        }
    }
}

/// When a new version that was downloaded is installed. Either way, never while the user plays.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallUpdates {
    /// When the user asks for it.
    #[default]
    OnRequest,
    /// When the engine starts or quits, so that no recording is lost.
    OnStartOrQuit,
}

impl fmt::Display for InstallUpdates {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OnRequest => f.write_str(tr("When I ask for it", "Ben isteyince")),
            Self::OnStartOrQuit => f.write_str(tr(
                "When Retrace starts or quits",
                "Retrace açılırken ya da kapanırken",
            )),
        }
    }
}

/// What the Clips page opens with.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipsLayout {
    /// Large thumbnails on the whole page.
    #[default]
    Grid,
    /// A list next to the player.
    List,
}

impl fmt::Display for ClipsLayout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Grid => f.write_str(tr("Grid", "Izgara")),
            Self::List => f.write_str(tr("List", "Liste")),
        }
    }
}

/// Persistent GUI appearance and dashboard layout customization preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// Background and surface theme preset.
    pub theme_preset: ThemePreset,
    /// Signal color marking recording held in memory.
    pub accent_color: AccentColor,
    /// Spacing density across views.
    pub density: UiDensity,
    /// Card and control corner roundness.
    pub corner_radius: CornerRadiusStyle,
    /// Show HDR conversion and hybrid GPU status on the dashboard.
    pub show_telemetry_badges: bool,
    /// Show the recent clips strip on the dashboard.
    pub show_recent_clips: bool,
    /// What the Clips page opens with.
    pub clips_layout: ClipsLayout,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme_preset: ThemePreset::Obsidian,
            accent_color: AccentColor::Signal,
            density: UiDensity::Comfortable,
            corner_radius: CornerRadiusStyle::Standard,
            show_telemetry_badges: true,
            show_recent_clips: true,
            clips_layout: ClipsLayout::Grid,
        }
    }
}

/// Single-monitor video capture and HDR-to-SDR preprocessing settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoConfig {
    /// Target capture frame rate (`15..=240`, default `60`).
    pub fps: u32,
    /// Optional scaled output width in pixels (`None` keeps native monitor resolution).
    pub output_width: Option<u32>,
    /// Optional scaled output height in pixels (`None` keeps native monitor resolution).
    pub output_height: Option<u32>,
    /// Include the mouse cursor in captured frames.
    pub capture_cursor: bool,
    /// Monitor capture target (placed last so non-unit variants serialize cleanly in TOML).
    pub capture_target: CaptureTarget,
}

impl Default for VideoConfig {
    fn default() -> Self {
        Self {
            fps: 60,
            output_width: None,
            output_height: None,
            capture_cursor: true,
            capture_target: CaptureTarget::PrimaryMonitor,
        }
    }
}

/// Hardware video encoder configuration and vendor-specific advanced options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EncoderConfig {
    /// Optional explicit encoder backend (`None` auto-selects best available hardware backend).
    pub backend: Option<EncoderBackendKind>,
    /// Video compression codec (`H264`, `Hevc`, `Av1`).
    pub codec: VideoCodec,
    /// Bitrate / quality rate-control strategy (`Cbr`, `Vbr`, `Cqp`).
    pub rate_control: RateControl,
    /// Constant Quantization Parameter for `RateControl::Cqp` (`1..=51`, default `20`).
    pub cqp: u8,
    /// Target bitrate in kbps for `Cbr`/`Vbr` (`1_000..=200_000`, default `20_000`).
    pub bitrate_kbps: u32,
    /// Optional peak bitrate cap in kbps for `Vbr` (`None` uses encoder default).
    pub max_bitrate_kbps: Option<u32>,
    /// Keyframe (IDR) interval in seconds (`1..=10`, default `2`).
    pub keyframe_interval_secs: u32,
    /// Optional explicit DXGI adapter LUID (`None` auto-selects optimal GPU).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "opt_luid_serde"
    )]
    pub preferred_adapter_luid: Option<u64>,
    /// Native NVIDIA NVENC advanced options.
    pub nvenc: NvencOptions,
    /// Native AMD AMF advanced options (active in V1.1).
    pub amf: AmfOptions,
    /// Native Intel oneVPL / QSV advanced options (active in V1.1).
    pub onevpl: OneVplOptions,
    /// Universal Windows Media Foundation Hardware MFT options.
    pub hmft: HmftOptions,
}

impl Default for EncoderConfig {
    fn default() -> Self {
        Self {
            backend: None,
            codec: VideoCodec::Hevc,
            rate_control: RateControl::Cqp,
            cqp: 20,
            bitrate_kbps: 20_000,
            max_bitrate_kbps: None,
            keyframe_interval_secs: 2,
            preferred_adapter_luid: None,
            nvenc: NvencOptions::default(),
            amf: AmfOptions::default(),
            onevpl: OneVplOptions::default(),
            hmft: HmftOptions::default(),
        }
    }
}

/// NVIDIA NVENC quality/speed preset (`P1` fastest through `P7` highest quality).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NvencPreset {
    P1,
    P2,
    P3,
    P4,
    #[default]
    P5,
    P6,
    P7,
}

impl fmt::Display for NvencPreset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::P1 => write!(f, "P1"),
            Self::P2 => write!(f, "P2"),
            Self::P3 => write!(f, "P3"),
            Self::P4 => write!(f, "P4"),
            Self::P5 => write!(f, "P5"),
            Self::P6 => write!(f, "P6"),
            Self::P7 => write!(f, "P7"),
        }
    }
}

/// NVIDIA NVENC tuning info mode.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NvencTuning {
    #[default]
    HighQuality,
    LowLatency,
    UltraLowLatency,
}

impl fmt::Display for NvencTuning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HighQuality => write!(f, "High Quality"),
            Self::LowLatency => write!(f, "Low Latency"),
            Self::UltraLowLatency => write!(f, "Ultra Low Latency"),
        }
    }
}

/// NVIDIA NVENC multipass encoding mode.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NvencMultipass {
    Disabled,
    #[default]
    QuarterResolution,
    FullResolution,
}

impl fmt::Display for NvencMultipass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled => write!(f, "Disabled"),
            Self::QuarterResolution => write!(f, "Quarter Resolution"),
            Self::FullResolution => write!(f, "Full Resolution"),
        }
    }
}

/// NVIDIA NVENC (`nvEncodeAPI64.dll`) hardware encoder options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NvencOptions {
    pub preset: NvencPreset,
    pub tuning: NvencTuning,
    pub multipass: NvencMultipass,
    pub lookahead: bool,
    pub psycho_visual_aq: bool,
    pub b_frames: u8,
}

impl Default for NvencOptions {
    fn default() -> Self {
        Self {
            preset: NvencPreset::P5,
            tuning: NvencTuning::HighQuality,
            multipass: NvencMultipass::QuarterResolution,
            lookahead: false,
            psycho_visual_aq: true,
            b_frames: 2,
        }
    }
}

/// AMD AMF quality preset (scheduled for native V1.1 backend).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AmfQualityPreset {
    Speed,
    #[default]
    Balanced,
    Quality,
    HighQuality,
}

/// AMD AMF usage scenario (scheduled for native V1.1 backend).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AmfUsage {
    #[default]
    Transcoding,
    UltraLowLatency,
    LowLatency,
    HighQuality,
}

/// AMD AMF (`amfrt64.dll`) options reserved for native V1.1 activation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AmfOptions {
    pub quality_preset: AmfQualityPreset,
    pub usage: AmfUsage,
    pub pre_analysis: bool,
    pub vbaq: bool,
    pub b_frames: u8,
}

impl Default for AmfOptions {
    fn default() -> Self {
        Self {
            quality_preset: AmfQualityPreset::Balanced,
            usage: AmfUsage::Transcoding,
            pre_analysis: false,
            vbaq: true,
            b_frames: 2,
        }
    }
}

/// Intel oneVPL / Quick Sync target usage (`Tu1` highest quality through `Tu7` fastest).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OneVplTargetUsage {
    Tu1,
    Tu2,
    Tu3,
    #[default]
    Tu4,
    Tu5,
    Tu6,
    Tu7,
}

/// Intel oneVPL-specific constant quality rate-control override.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OneVplRateControl {
    Icq,
    LaIcq,
}

/// Intel oneVPL / QSV (`libvpl`) options reserved for native V1.1 activation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OneVplOptions {
    pub target_usage: OneVplTargetUsage,
    pub rate_control_override: Option<OneVplRateControl>,
    pub lookahead_depth: u8,
    pub b_frames: u8,
}

impl Default for OneVplOptions {
    fn default() -> Self {
        Self {
            target_usage: OneVplTargetUsage::Tu4,
            rate_control_override: None,
            lookahead_depth: 0,
            b_frames: 2,
        }
    }
}

/// Video bitstream profile hint for Media Foundation HMFT.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoProfile {
    #[default]
    Auto,
    Main,
    High,
    Main10,
}

/// Universal Windows Media Foundation Hardware MFT options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HmftOptions {
    /// `CODECAPI_AVEncCommonQualityVsSpeed` value (`0..=100`, default `50`).
    pub quality_vs_speed: u8,
    /// Enables `CODECAPI_AVLowLatencyMode`.
    pub low_latency: bool,
    pub b_frames: u8,
    pub profile: VideoProfile,
}

impl Default for HmftOptions {
    fn default() -> Self {
        Self {
            quality_vs_speed: 50,
            low_latency: false,
            b_frames: 2,
            profile: VideoProfile::Auto,
        }
    }
}

/// Audio track organization mode.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioMode {
    /// Mix all enabled sources into a single stereo track (Track 1).
    #[default]
    SingleMix,
    /// Multi-track audio routing (up to 6 independent stereo tracks).
    MultiTrack,
}

impl fmt::Display for AudioMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SingleMix => write!(f, "Single Mix"),
            Self::MultiTrack => write!(f, "Multi-Track"),
        }
    }
}

const fn default_track_one_only() -> [bool; MAX_AUDIO_TRACKS] {
    [true, false, false, false, false, false]
}

fn default_track_names() -> [String; MAX_AUDIO_TRACKS] {
    [
        "Track 1".to_string(),
        "Track 2".to_string(),
        "Track 3".to_string(),
        "Track 4".to_string(),
        "Track 5".to_string(),
        "Track 6".to_string(),
    ]
}

/// Individual audio capture source with gain, mute, and 6-track routing matrix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AudioSourceConfig {
    /// System output loopback via WASAPI, with optional single excluded process tree.
    DesktopLoopback {
        /// Optional WASAPI render device ID (`None` follows system default playback device).
        #[serde(default)]
        device_id: Option<String>,
        /// Optional single process name excluded via `PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE`.
        #[serde(default)]
        exclude_process_name: Option<String>,
        /// Source gain adjustment in dB (`-60.0..=24.0`, default `0.0`).
        #[serde(default)]
        gain_db: f32,
        /// Mute flag.
        #[serde(default)]
        muted: bool,
        /// 6-track routing matrix (`tracks[i]` routes to Track `i + 1`).
        #[serde(default = "default_track_one_only")]
        tracks: [bool; MAX_AUDIO_TRACKS],
    },
    /// Microphone or line-in capture endpoint via WASAPI.
    Microphone {
        /// Optional WASAPI capture device ID (`None` follows system default microphone).
        #[serde(default)]
        device_id: Option<String>,
        /// Optional noise gate threshold in dBFS (`-96.0..=0.0`; `None` disables gate).
        #[serde(default)]
        noise_gate_db: Option<f32>,
        /// Source gain adjustment in dB (`-60.0..=24.0`, default `0.0`).
        #[serde(default)]
        gain_db: f32,
        /// Mute flag.
        #[serde(default)]
        muted: bool,
        /// 6-track routing matrix (`tracks[i]` routes to Track `i + 1`).
        #[serde(default = "default_track_one_only")]
        tracks: [bool; MAX_AUDIO_TRACKS],
    },
    /// Per-application audio source via WASAPI `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE`.
    AppProcessInclude {
        /// Target process executable name (e.g. `"VoiceApp.exe"` or `"Game.exe"`).
        process_name: String,
        /// Source gain adjustment in dB (`-60.0..=24.0`, default `0.0`).
        #[serde(default)]
        gain_db: f32,
        /// Mute flag.
        #[serde(default)]
        muted: bool,
        /// 6-track routing matrix (`tracks[i]` routes to Track `i + 1`).
        #[serde(default = "default_track_one_only")]
        tracks: [bool; MAX_AUDIO_TRACKS],
    },
}

impl AudioSourceConfig {
    /// Returns this source's gain adjustment in decibels.
    #[inline]
    pub fn gain_db(&self) -> f32 {
        match self {
            Self::DesktopLoopback { gain_db, .. }
            | Self::Microphone { gain_db, .. }
            | Self::AppProcessInclude { gain_db, .. } => *gain_db,
        }
    }

    /// Returns whether this source is muted.
    #[inline]
    pub fn muted(&self) -> bool {
        match self {
            Self::DesktopLoopback { muted, .. }
            | Self::Microphone { muted, .. }
            | Self::AppProcessInclude { muted, .. } => *muted,
        }
    }

    /// Returns the 6-track routing matrix for this source.
    #[inline]
    pub fn tracks(&self) -> &[bool; MAX_AUDIO_TRACKS] {
        match self {
            Self::DesktopLoopback { tracks, .. }
            | Self::Microphone { tracks, .. }
            | Self::AppProcessInclude { tracks, .. } => tracks,
        }
    }

    /// Returns a mutable reference to the 6-track routing matrix for this source.
    #[inline]
    pub fn tracks_mut(&mut self) -> &mut [bool; MAX_AUDIO_TRACKS] {
        match self {
            Self::DesktopLoopback { tracks, .. }
            | Self::Microphone { tracks, .. }
            | Self::AppProcessInclude { tracks, .. } => tracks,
        }
    }
}

/// Audio encoding and multi-source routing configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    /// Single mixed stereo track vs up to 6 independent tracks.
    pub mode: AudioMode,
    /// Audio compression codec (`Aac` default, `Opus` optional).
    pub codec: AudioCodec,
    /// Sample rate in Hz (`44_100` or `48_000`, default `48_000`).
    pub sample_rate: u32,
    /// Per-track encoded audio bitrate in kbps (`64..=512`, default `192`).
    pub bitrate_kbps: u32,
    /// Display names for tracks 1–6 (stored in container metadata & player UI).
    pub track_names: [String; MAX_AUDIO_TRACKS],
    /// Configured audio capture sources (placed last for TOML array-of-tables serialization).
    pub sources: Vec<AudioSourceConfig>,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            mode: AudioMode::SingleMix,
            codec: AudioCodec::Aac,
            sample_rate: 48_000,
            bitrate_kbps: 192,
            track_names: default_track_names(),
            sources: vec![
                AudioSourceConfig::DesktopLoopback {
                    device_id: None,
                    exclude_process_name: None,
                    gain_db: 0.0,
                    muted: false,
                    tracks: default_track_one_only(),
                },
                AudioSourceConfig::Microphone {
                    device_id: None,
                    noise_gate_db: None,
                    gain_db: 0.0,
                    muted: false,
                    tracks: default_track_one_only(),
                },
            ],
        }
    }
}

impl AudioConfig {
    /// Whether the microphone is part of new clips.
    pub fn records_microphone(&self) -> bool {
        self.sources
            .iter()
            .any(|source| matches!(source, AudioSourceConfig::Microphone { .. }) && !source.muted())
    }
}

/// RAM replay ring buffer limits and saved clip output settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReplayConfig {
    /// Target replay duration in seconds (`15..=600`, default `60`).
    pub duration_secs: u32,
    /// Hard RAM ceiling for the compressed ring buffer in MiB (`128..=8192`, default `1024`).
    pub max_memory_mb: u32,
    /// Saved clip container format (`Fmp4` crash-safe default, or `Mkv`).
    pub container: ContainerFormat,
    /// Directory where saved clips are written.
    pub output_dir: PathBuf,
    /// Output filename template (without extension), e.g. `"{date}_{time}_{app}"`.
    pub filename_template: String,
    /// Space for recorded clips in GiB. Above it, saving a clip deletes the oldest ones for good.
    /// `None` keeps everything.
    pub max_clips_gb: Option<u32>,
}

impl Default for ReplayConfig {
    fn default() -> Self {
        Self {
            duration_secs: 60,
            max_memory_mb: 1024,
            container: ContainerFormat::Fmp4,
            output_dir: default_output_dir(),
            filename_template: "{date}_{time}_{app}".to_string(),
            max_clips_gb: None,
        }
    }
}

/// Hotkey that saves a fixed length instead of the whole replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveLastHotkey {
    /// Seconds to save. Limited to what the replay holds.
    pub secs: u32,
    /// Hotkey chord, e.g. `"Ctrl+Alt+1"`.
    pub hotkey: String,
}

/// Global hotkey bindings for replay actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    /// Primary hotkey to flush and save the replay buffer (default `"Ctrl+Alt+R"`).
    pub save_replay: String,
    /// Optional hotkey to start/stop background replay buffering.
    pub toggle_buffer: Option<String>,
    /// Optional hotkey to mute/unmute configured microphone sources.
    pub toggle_mic_mute: Option<String>,
    /// Hotkey that marks the present moment in the recording of a match, or empty for none. See
    /// [`RetraceConfig::active_hotkeys`].
    pub mark_moment: String,
    /// Enable `WM_INPUT` raw-input fallback alongside `RegisterHotKey` on Windows.
    pub use_raw_input_fallback: bool,
    /// Extra hotkeys that save a fixed length, shortest first.
    pub save_last: Vec<SaveLastHotkey>,
}

impl HotkeyConfig {
    /// Hotkey that saves the last `secs` seconds, if one is set.
    pub fn save_last_hotkey(&self, secs: u32) -> Option<&str> {
        self.save_last
            .iter()
            .find(|entry| entry.secs == secs)
            .map(|entry| entry.hotkey.as_str())
    }

    /// Sets or, with `None`, removes the hotkey that saves the last `secs` seconds.
    pub fn set_save_last_hotkey(&mut self, secs: u32, hotkey: Option<String>) {
        self.save_last.retain(|entry| entry.secs != secs);
        if let Some(hotkey) = hotkey {
            self.save_last.push(SaveLastHotkey { secs, hotkey });
            self.save_last.sort_by_key(|entry| entry.secs);
        }
    }
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            save_replay: "Ctrl+Alt+R".to_string(),
            toggle_buffer: None,
            toggle_mic_mute: None,
            mark_moment: DEFAULT_MARK_HOTKEY.to_string(),
            use_raw_input_fallback: true,
            save_last: Vec::new(),
        }
    }
}

/// Screen corner placement for the click-through save notification pill.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationCorner {
    TopLeft,
    #[default]
    TopRight,
    BottomLeft,
    BottomRight,
}

impl fmt::Display for NotificationCorner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TopLeft => write!(f, "Top Left"),
            Self::TopRight => write!(f, "Top Right"),
            Self::BottomLeft => write!(f, "Bottom Left"),
            Self::BottomRight => write!(f, "Bottom Right"),
        }
    }
}

/// Visual and audible save-confirmation feedback settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationConfig {
    /// Display the click-through, non-activating corner notification pill on clip save.
    pub overlay_enabled: bool,
    /// Monitor corner where the pill is displayed (default `TopRight`).
    pub corner: NotificationCorner,
    /// Pill display duration in milliseconds (`500..=10_000`, default `2500`).
    pub duration_ms: u32,
    /// Play a subtle confirmation chime on clip save.
    pub chime_enabled: bool,
    /// Confirmation chime volume in `0.0..=1.0` (default `0.6`).
    pub chime_volume: f32,
}

impl Default for NotificationConfig {
    fn default() -> Self {
        Self {
            overlay_enabled: true,
            corner: NotificationCorner::TopRight,
            duration_ms: 2_500,
            chime_enabled: true,
            chime_volume: 0.6,
        }
    }
}

/// Returns the platform-appropriate default directory for saved clips.
///
/// - Windows: `%UserProfile%\Videos\Retrace`
/// - Unix/Linux: `$HOME/Videos/Retrace`
pub fn default_output_dir() -> PathBuf {
    #[cfg(windows)]
    let base = std::env::var_os("USERPROFILE").map(PathBuf::from);

    #[cfg(not(windows))]
    let base = std::env::var_os("HOME").map(PathBuf::from);

    match base {
        Some(home) if !home.as_os_str().is_empty() => home.join("Videos").join("Retrace"),
        _ => PathBuf::from("RetraceClips"),
    }
}

/// Returns the folders for a clip when the folder that the user chose cannot be written to, best
/// first. Windows can protect Videos from programs that it does not know, but not the last one.
pub fn fallback_output_dirs() -> Vec<PathBuf> {
    let videos = default_output_dir();
    let home = videos.ancestors().nth(2);
    let own = home.map(|home| home.join("Retrace Clips"));
    [Some(videos.clone()), own].into_iter().flatten().collect()
}

/// Returns the platform-appropriate default path for `config.toml`.
///
/// - Windows: `%AppData%\Retrace\config.toml`
/// - Unix/Linux: `$XDG_CONFIG_HOME/retrace/config.toml` or `$HOME/.config/retrace/config.toml`
pub fn default_config_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA")
            && !appdata.is_empty()
        {
            return PathBuf::from(appdata).join("Retrace").join("config.toml");
        }
        return PathBuf::from("Retrace").join("config.toml");
    }

    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return PathBuf::from(xdg).join("retrace").join("config.toml");
        }
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home)
                .join(".config")
                .join("retrace")
                .join("config.toml");
        }
        PathBuf::from("config.toml")
    }
}

/// Serde helper for `Option<u64>` DXGI adapter LUIDs.
///
/// TOML 1.0 integers are signed 64-bit (`i64`), so `u64` values with the high bit set
/// cannot be serialized as native TOML integers. Serializing as `"0x..."` hex strings
/// supports the entire `0..=u64::MAX` range across both TOML and JSON while still
/// accepting integer literals or decimal/hex strings on deserialization.
mod opt_luid_serde {
    use std::fmt;

    use serde::de::{self, Deserializer, Visitor};
    use serde::ser::Serializer;

    pub fn serialize<S>(value: &Option<u64>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(v) => serializer.serialize_str(&format!("0x{v:016x}")),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct OptLuidVisitor;

        impl<'de> Visitor<'de> for OptLuidVisitor {
            type Value = Option<u64>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a null, unsigned 64-bit integer, or hex/decimal LUID string")
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_some<D2>(self, deserializer: D2) -> Result<Self::Value, D2::Error>
            where
                D2: Deserializer<'de>,
            {
                deserializer.deserialize_any(LuidValueVisitor).map(Some)
            }
        }

        struct LuidValueVisitor;

        impl<'de> Visitor<'de> for LuidValueVisitor {
            type Value = u64;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an unsigned 64-bit integer or hex/decimal string")
            }

            fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
                Ok(v)
            }

            fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                u64::try_from(v)
                    .map_err(|_| E::custom(format!("negative LUID integer is not allowed: {v}")))
            }

            fn visit_str<E>(self, s: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                let trimmed = s.trim();
                if let Some(hex) = trimmed
                    .strip_prefix("0x")
                    .or_else(|| trimmed.strip_prefix("0X"))
                {
                    u64::from_str_radix(hex, 16)
                        .map_err(|_| E::custom(format!("invalid hex LUID: {s}")))
                } else {
                    trimmed
                        .parse::<u64>()
                        .map_err(|_| E::custom(format!("invalid LUID string: {s}")))
                }
            }
        }

        deserializer.deserialize_option(OptLuidVisitor)
    }
}
