//! The trimmed range of a clip and the filter of the clip list.

use retrace_core::{ClockUs, decimal, tr};
use retrace_gallery::GalleryFilter;
use retrace_media::AudioExportMode;

/// Minimum allowed trim selection window in milliseconds (`500 ms`), unless the clip itself is
/// shorter than `500 ms`.
pub const MIN_TRIM_WINDOW_MS: u64 = 500;

/// Default target bitrate in kbps for single-track stereo AAC-LC audio downmix exports.
pub const DEFAULT_DOWNMIX_BITRATE_KBPS: u32 = 192;

/// Decoupled sidebar search and application filter state for the Clip Gallery.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClipsFilterState {
    /// Free-text substring matched against clip filename or application name.
    pub search_query: String,
    /// Optional exact application filter (`None` means `All`).
    pub selected_app: Option<String>,
}

impl ClipsFilterState {
    /// Updates the search text.
    pub fn set_search_query(&mut self, query: impl Into<String>) {
        self.search_query = query.into();
    }

    /// Updates the selected application filter, normalizing blank strings to `None`.
    pub fn set_selected_app(&mut self, app: Option<String>) {
        self.selected_app = app.and_then(|s| {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        });
    }

    /// Whether the filter can leave out clips.
    pub fn is_active(&self) -> bool {
        !self.search_query.trim().is_empty() || self.selected_app.is_some()
    }

    /// Clears both search query and application filter.
    pub fn clear(&mut self) {
        self.search_query.clear();
        self.selected_app = None;
    }

    /// Converts this UI filter state into a [`GalleryFilter`] for `GalleryStore::query`.
    pub fn to_gallery_filter(&self) -> GalleryFilter {
        let search = {
            let trimmed = self.search_query.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        };
        let app_name = self.selected_app.as_deref().and_then(|app| {
            let trimmed = app.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        });
        GalleryFilter {
            search,
            app_name,
            limit: usize::MAX,
            offset: 0,
        }
    }
}

/// Interactive GOP-snapped trim range and multi-track export configuration for the selected clip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrimRangeState {
    /// Total clip duration in milliseconds.
    pub duration_ms: u64,
    /// Requested trim start timestamp in milliseconds.
    pub start_ms: u64,
    /// Requested trim end timestamp in milliseconds.
    pub end_ms: u64,
    /// Display names of audio tracks present in the clip (in container order).
    pub track_names: Vec<String>,
    /// Per-track inclusion toggles controlling both live preview audio and trim export.
    pub enabled_tracks: Vec<bool>,
    /// Whether to downmix selected tracks into a single stereo AAC stream for easy sharing.
    pub downmix_to_stereo: bool,
    /// Whether to start at the exact frame, which re-encodes the video.
    pub exact: bool,
}

impl TrimRangeState {
    /// Creates default trim state spanning the full clip with all tracks enabled and stereo
    /// Share-ready single stereo AAC downmix selected by default.
    pub fn for_clip(duration_ms: u64, track_names: Vec<String>) -> Self {
        let enabled_tracks = vec![true; track_names.len()];
        Self {
            duration_ms,
            start_ms: 0,
            end_ms: duration_ms,
            track_names,
            enabled_tracks,
            downmix_to_stereo: true,
            exact: false,
        }
    }

    #[inline]
    fn min_window_ms(&self) -> u64 {
        self.duration_ms.min(MIN_TRIM_WINDOW_MS)
    }

    /// Sets the trim start timestamp, clamping strictly within `[0, duration_ms]` while keeping
    /// at least [`MIN_TRIM_WINDOW_MS`] (or the full clip duration when shorter).
    pub fn set_start_ms(&mut self, ms: u64) {
        let max_start = self.end_ms.saturating_sub(self.min_window_ms());
        self.start_ms = ms.min(max_start).min(self.duration_ms);
    }

    /// Sets the trim end timestamp, clamping strictly within `[0, duration_ms]` while keeping
    /// at least [`MIN_TRIM_WINDOW_MS`] (or the full clip duration when shorter).
    pub fn set_end_ms(&mut self, ms: u64) {
        let min_end = self
            .start_ms
            .saturating_add(self.min_window_ms())
            .min(self.duration_ms);
        self.end_ms = ms.clamp(min_end, self.duration_ms);
    }

    /// Enables or disables the audio track at zero-based index `idx` (out-of-bounds ignored).
    pub fn set_track_enabled(&mut self, idx: usize, enabled: bool) {
        if let Some(slot) = self.enabled_tracks.get_mut(idx) {
            *slot = enabled;
        }
    }

    /// Toggles the audio track at zero-based index `idx` (out-of-bounds ignored).
    pub fn toggle_track(&mut self, idx: usize) {
        if let Some(slot) = self.enabled_tracks.get_mut(idx) {
            *slot = !*slot;
        }
    }

    /// Returns whether track `idx` is currently enabled.
    #[inline]
    pub fn is_track_enabled(&self, idx: usize) -> bool {
        self.enabled_tracks.get(idx).copied().unwrap_or(false)
    }

    /// Returns the sorted zero-based logical indices of all currently enabled audio tracks.
    pub fn enabled_track_indices(&self) -> Vec<u8> {
        self.enabled_tracks
            .iter()
            .enumerate()
            .filter_map(|(idx, &enabled)| {
                if enabled {
                    u8::try_from(idx).ok()
                } else {
                    None
                }
            })
            .collect()
    }

    /// Switches between stereo AAC downmix (`true`) and separate stream-copied tracks (`false`).
    pub fn set_downmix_to_stereo(&mut self, downmix: bool) {
        self.downmix_to_stereo = downmix;
    }

    /// Builds the [`AudioExportMode`] passed to `LosslessTrimmer::trim_clip`. A single track is
    /// copied as it is, because encoding it again takes most of the time of a trim.
    pub fn export_audio_mode(&self) -> AudioExportMode {
        let track_indices = self.enabled_track_indices();
        if track_indices.is_empty() {
            AudioExportMode::MuteAll
        } else if self.downmix_to_stereo && track_indices.len() > 1 {
            AudioExportMode::DownmixStereoAac {
                track_indices,
                bitrate_kbps: DEFAULT_DOWNMIX_BITRATE_KBPS,
            }
        } else {
            AudioExportMode::KeepSelectedSeparate { track_indices }
        }
    }

    /// Returns the selected trim window length in milliseconds.
    #[inline]
    pub fn selected_duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }

    /// Returns the requested start timestamp in microseconds for `LosslessTrimmer::trim_clip`.
    #[inline]
    pub fn start_us(&self) -> ClockUs {
        ClockUs(
            i64::try_from(self.start_ms)
                .unwrap_or(i64::MAX)
                .saturating_mul(1_000),
        )
    }

    /// Returns the requested end timestamp in microseconds for `LosslessTrimmer::trim_clip`.
    #[inline]
    pub fn end_us(&self) -> ClockUs {
        ClockUs(
            i64::try_from(self.end_ms)
                .unwrap_or(i64::MAX)
                .saturating_mul(1_000),
        )
    }

    /// Normalized start handle position in `0.0..=1.0`.
    pub fn start_ratio(&self) -> f32 {
        if self.duration_ms == 0 {
            return 0.0;
        }
        (self.start_ms as f64 / self.duration_ms as f64).clamp(0.0, 1.0) as f32
    }

    /// Normalized end handle position in `0.0..=1.0`.
    pub fn end_ratio(&self) -> f32 {
        if self.duration_ms == 0 {
            return 1.0;
        }
        (self.end_ms as f64 / self.duration_ms as f64).clamp(0.0, 1.0) as f32
    }

    /// Formats the selected duration in concise decimal seconds (e.g. `"36.5 s"`).
    pub fn format_selected_duration(&self) -> String {
        let secs = decimal(self.selected_duration_ms() as f64 / 1000.0, 1);
        tr!("{secs} s", "{secs} sn")
    }
}

/// Formats a millisecond timestamp with tenth-second precision (`MM:SS.d` or `HH:MM:SS.d`).
pub fn format_timestamp_ms(ms: u64) -> String {
    let tenths = (ms / 100) % 10;
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{secs:02}.{tenths}")
    } else {
        format!("{mins:02}:{secs:02}.{tenths}")
    }
}
