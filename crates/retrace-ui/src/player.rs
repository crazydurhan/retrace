//! Decoupled clip gallery filtering, lossless GOP trim state, background video player controller,
//! Windows D3D11VA/WASAPI playback helpers, and file-manager/clipboard actions.
//!
//! Pure state types ([`TrimRangeState`], [`ClipsFilterState`], [`PlayerSnapshot`]) and the
//! [`ClipPlayerController`] background worker run cleanly without a display server or GPU so
//! unit and integration tests execute headlessly.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chrono::Local;
use gpui_kit::RenderImage;
use image::{Frame, RgbaImage};
use retrace_core::{ClockUs, RetraceError, decimal, tr};
use retrace_gallery::{ClipRecord, GalleryFilter, GalleryStore, parse_timestamp_from_filename};
use retrace_media::{
    AudioExportMode, ClipDecoder, DecodedVideoFrame, LosslessTrimmer, ProbedAudioTrack,
    TrimProgress, TrimVideo,
};
use smallvec::smallvec;

use crate::library::recorded_at;

/// Minimum allowed trim selection window in milliseconds (`500 ms`), unless the clip itself is
/// shorter than `500 ms`.
pub const MIN_TRIM_WINDOW_MS: u64 = 500;

/// Default target bitrate in kbps for single-track stereo AAC-LC audio downmix exports.
pub const DEFAULT_DOWNMIX_BITRATE_KBPS: u32 = 192;

/// What Discord accepts in one message without a subscription.
pub const DISCORD_MAX_BYTES: u64 = 10_000_000;

/// Largest frame that is drawn. Larger ones take too long to upload 60 times a second.
pub const MAX_FRAME_SIZE: (u32, u32) = (2560, 1440);

/// Lag threshold past which frame sleeping is skipped to catch up gently.
const FRAME_LATE_SKIP_SLEEP_US: i64 = 50_000;

/// Lag threshold past which the playback clock origin is resynchronized to avoid fast-forward.
const FRAME_RESYNC_ORIGIN_US: i64 = 250_000;

/// Snapshot returned from a background `GalleryStore` query.
#[derive(Debug, Clone, Default)]
pub struct GallerySnapshot {
    /// Filtered clips ordered newest-first.
    pub clips: Vec<ClipRecord>,
    /// Every app with clips and how many it has, sorted by name and regardless of the filter.
    pub apps: Vec<(String, u64)>,
}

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

    /// Converts this UI filter state into a [`GalleryFilter`] for [`GalleryStore::query`].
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

    /// Builds the [`AudioExportMode`] passed to [`LosslessTrimmer::trim_clip`]. A single track is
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

    /// Returns the requested start timestamp in microseconds for [`LosslessTrimmer::trim_clip`].
    #[inline]
    pub fn start_us(&self) -> ClockUs {
        ClockUs(
            i64::try_from(self.start_ms)
                .unwrap_or(i64::MAX)
                .saturating_mul(1_000),
        )
    }

    /// Returns the requested end timestamp in microseconds for [`LosslessTrimmer::trim_clip`].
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

/// Path for a trimmed copy next to `src`, such as `<stem>_trimmed.<ext>`, or
/// `<stem>_trimmed_2.<ext>` if that is taken.
pub fn next_trimmed_path(src: &Path) -> PathBuf {
    let extension = src.extension().and_then(|ext| ext.to_str());
    next_copy_path(src, "trimmed", extension.unwrap_or_default())
}

/// Path for a copy for Discord next to `src`. It is always an MP4.
pub fn next_discord_path(src: &Path) -> PathBuf {
    next_copy_path(src, "discord", "mp4")
}

/// A sibling of `src` that does not exist yet, with `suffix` added to the name.
fn next_copy_path(src: &Path, suffix: &str, extension: &str) -> PathBuf {
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("clip");
    let extension = if extension.is_empty() {
        "mp4"
    } else {
        extension
    };
    std::iter::once(format!("{stem}_{suffix}.{extension}"))
        .chain((2..).map(|number: u32| format!("{stem}_{suffix}_{number}.{extension}")))
        .map(|name| src.with_file_name(name))
        .find(|path| !path.exists())
        .expect("there are more numbers than files")
}

/// Playback lifecycle state exposed in [`PlayerSnapshot`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum PlayerStatus {
    /// No clip loaded.
    #[default]
    Idle,
    /// Opening and probing a clip on the background decode thread.
    Loading,
    /// Actively decoding and pacing frames (and audio on Windows).
    Playing,
    /// Clip loaded and paused (showing current decoded preview frame).
    Paused,
    /// Reached end-of-stream.
    Ended,
    /// Failed to open or decode the clip.
    Error(String),
}

/// Immutable snapshot of player state read by the GPUI render loop and headless tests.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerSnapshot {
    /// Current playback state.
    pub status: PlayerStatus,
    /// Filesystem path of the currently loaded (or loading/errored) clip.
    pub loaded_path: Option<PathBuf>,
    /// Current presentation timestamp in milliseconds.
    pub position_ms: u64,
    /// Total clip duration in milliseconds.
    pub duration_ms: u64,
    /// Decoded video frame width in pixels.
    pub width: u32,
    /// Decoded video frame height in pixels.
    pub height: u32,
    /// Nominal clip frame rate in FPS.
    pub fps: f32,
    /// Canonical video codec short name (e.g. `"h264"`, `"hevc"`, `"av1"`).
    pub codec_name: String,
    /// Whether hardware acceleration (D3D11VA on Windows) is active in the decoder.
    pub hw_accel_active: bool,
    /// Discovered audio tracks in container order.
    pub audio_tracks: Vec<ProbedAudioTrack>,
    /// Active audio tracks included in live preview mixing.
    pub enabled_tracks: Vec<u8>,
    /// User-selected playback volume in `0.0..=1.0`.
    pub volume: f32,
    /// Whether live preview audio is muted.
    pub muted: bool,
}

impl PlayerSnapshot {
    /// Creates an initial idle snapshot with default `100%` unmuted volume.
    pub fn idle() -> Self {
        Self {
            status: PlayerStatus::Idle,
            loaded_path: None,
            position_ms: 0,
            duration_ms: 0,
            width: 0,
            height: 0,
            fps: 0.0,
            codec_name: String::new(),
            hw_accel_active: false,
            audio_tracks: Vec::new(),
            enabled_tracks: Vec::new(),
            volume: 1.0,
            muted: false,
        }
    }

    /// Returns the effective audio output gain (`0.0` when muted or non-finite, else clamped `0.0..=1.0`).
    #[inline]
    pub fn effective_volume(&self) -> f32 {
        if self.muted || !self.volume.is_finite() {
            0.0
        } else {
            self.volume.clamp(0.0, 1.0)
        }
    }

    /// Returns the normalized playhead progress in `0.0..=1.0`.
    pub fn progress_ratio(&self) -> f32 {
        if self.duration_ms == 0 {
            return 0.0;
        }
        (self.position_ms as f64 / self.duration_ms as f64).clamp(0.0, 1.0) as f32
    }

    /// Returns `true` while actively playing back video frames.
    #[inline]
    pub fn is_playing(&self) -> bool {
        matches!(self.status, PlayerStatus::Playing)
    }
}

/// Turns a decoded frame into an image GPUI can draw. Returns `None` if its size and pixels do not
/// match.
pub fn frame_to_render_image(frame: DecodedVideoFrame) -> Option<Arc<RenderImage>> {
    let mut pixels = frame.rgba;
    // GPUI expects BGRA.
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let img = RgbaImage::from_raw(frame.width, frame.height, pixels)?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(img)])))
}

/// Scales interleaved `f32` PCM samples by `gain` (clamped to `0.0..=1.0`; non-finite maps to
/// `0.0`), soft-clamps samples to `-1.0..=1.0`, and writes little-endian `f32` bytes to `out_bytes`.
pub fn scale_f32_samples_into(samples: &[f32], gain: f32, out_bytes: &mut Vec<u8>) {
    let safe_gain = if gain.is_finite() {
        gain.clamp(0.0, 1.0)
    } else {
        0.0
    };
    out_bytes.clear();
    out_bytes.reserve(samples.len() * 4);
    if safe_gain <= 0.0 {
        out_bytes.resize(samples.len() * 4, 0);
        return;
    }
    for &sample in samples {
        let s = if sample.is_finite() {
            (sample * safe_gain).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        out_bytes.extend_from_slice(&s.to_le_bytes());
    }
}

/// Bounded-growth ring queue of interleaved `f32` PCM samples used by the audio render worker.
///
/// Consumed samples are drained from the front immediately after device submission so long
/// playback sessions never accumulate dead prefix memory.
#[derive(Debug, Default)]
pub struct AudioSampleQueue {
    samples: VecDeque<f32>,
}

impl AudioSampleQueue {
    /// Creates an empty sample queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the number of queued scalar `f32` samples.
    #[inline]
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// Returns `true` when no samples are queued.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Appends interleaved PCM samples to the back of the queue.
    pub fn push_samples(&mut self, samples: &[f32]) {
        self.samples.extend(samples.iter().copied());
    }

    /// Clears all queued samples without retaining stale audio.
    pub fn clear(&mut self) {
        self.samples.clear();
    }

    /// Copies up to `count` leading samples into `dst` (reusing `dst`'s allocation) without
    /// consuming them yet so failed device writes can be retried cleanly.
    pub fn peek_into(&self, count: usize, dst: &mut Vec<f32>) -> usize {
        let n = count.min(self.samples.len());
        dst.clear();
        dst.reserve(n);
        dst.extend(self.samples.iter().take(n).copied());
        n
    }

    /// Discards up to `count` leading samples after they have been accepted by the audio device.
    pub fn consume(&mut self, count: usize) {
        let n = count.min(self.samples.len());
        drop(self.samples.drain(..n));
    }

    /// Returns the backing `VecDeque` allocation capacity in scalar `f32` samples.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.samples.capacity()
    }
}

enum PlayerCommand {
    Load(PathBuf),
    Play,
    Pause,
    SeekMs(u64),
    /// Draws the frame on screen again after [`SharedPlayerState::frame_size`] changed.
    Resize,
    SetVolume(f32),
    SetMuted(bool),
    ToggleAudioTrack(u8),
    SetEnabledTracks(Vec<u8>),
    Stop,
    StopAndAck(mpsc::SyncSender<()>),
    Shutdown,
}

/// Cloneable handle that lets background tasks (such as clip deletion) stop the player and confirm
/// that its file is closed, and lets the layout report the size of the video.
#[derive(Clone)]
pub struct PlayerHandle {
    tx: Option<mpsc::Sender<PlayerCommand>>,
    shared: Arc<SharedPlayerState>,
}

impl PlayerHandle {
    /// Sets how many pixels the video has on screen, so frames are decoded in that size.
    pub fn set_frame_size(&self, width: u32, height: u32) {
        let size = (
            width.clamp(1, MAX_FRAME_SIZE.0),
            height.clamp(1, MAX_FRAME_SIZE.1),
        );
        let changed = self
            .shared
            .frame_size
            .lock()
            .is_ok_and(|mut current| std::mem::replace(&mut *current, size) != size);
        if changed && let Some(tx) = &self.tx {
            let _ = tx.send(PlayerCommand::Resize);
        }
    }

    /// Enqueues `StopAndAck` synchronously on the caller's thread and returns a receiver that
    /// resolves strictly after `ClipDecoder` (and its OS file handle) has been dropped.
    pub fn enqueue_stop(&self) -> Option<mpsc::Receiver<()>> {
        self.shared.clear_frame();
        let tx = self.tx.as_ref()?;
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        tx.send(PlayerCommand::StopAndAck(ack_tx)).ok()?;
        Some(ack_rx)
    }

    /// Stops playback, waits until the background worker has dropped `ClipDecoder` (closing the
    /// underlying OS file handle), clears the pending frame, and resets state to
    /// [`PlayerStatus::Idle`].
    pub fn stop_and_wait(&self) {
        if let Some(ack_rx) = self.enqueue_stop() {
            let _ = ack_rx.recv();
        }
    }
}

struct SharedPlayerState {
    snapshot: Mutex<PlayerSnapshot>,
    latest_frame: Mutex<Option<Arc<RenderImage>>>,
    frame_size: Mutex<(u32, u32)>,
    gain_bits: AtomicU32,
}

impl SharedPlayerState {
    fn new() -> Self {
        Self {
            snapshot: Mutex::new(PlayerSnapshot::idle()),
            latest_frame: Mutex::new(None),
            frame_size: Mutex::new((1280, 720)),
            gain_bits: AtomicU32::new(1.0_f32.to_bits()),
        }
    }

    fn update_snapshot(&self, f: impl FnOnce(&mut PlayerSnapshot)) {
        if let Ok(mut guard) = self.snapshot.lock() {
            f(&mut guard);
            self.gain_bits
                .store(guard.effective_volume().to_bits(), Ordering::Relaxed);
        }
    }

    fn snapshot(&self) -> PlayerSnapshot {
        self.snapshot
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| PlayerSnapshot::idle())
    }

    fn frame_size(&self) -> (u32, u32) {
        self.frame_size.lock().map_or(MAX_FRAME_SIZE, |size| *size)
    }

    fn store_frame(&self, frame: DecodedVideoFrame) {
        let image = frame_to_render_image(frame);
        if let Ok(mut guard) = self.latest_frame.lock() {
            *guard = image;
        }
    }

    fn take_frame(&self) -> Option<Arc<RenderImage>> {
        self.latest_frame.lock().ok().and_then(|mut g| g.take())
    }

    fn clear_frame(&self) {
        if let Ok(mut guard) = self.latest_frame.lock() {
            *guard = None;
        }
    }
}

/// Manages background clip decoding (D3D11VA hardware decode on Windows with automatic software
/// fallback) and live multi-track WASAPI audio preview playback.
pub struct ClipPlayerController {
    tx: Option<mpsc::Sender<PlayerCommand>>,
    shared: Arc<SharedPlayerState>,
    worker: Option<JoinHandle<()>>,
}

impl Default for ClipPlayerController {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipPlayerController {
    /// Spawns the background decode/playback controller in [`PlayerStatus::Idle`].
    pub fn new() -> Self {
        let shared = Arc::new(SharedPlayerState::new());
        let (tx, rx) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("retrace-clip-player".to_string())
            .spawn(move || player_worker_loop(rx, worker_shared))
            .ok();

        Self {
            tx: Some(tx),
            shared,
            worker,
        }
    }

    fn send(&self, cmd: PlayerCommand) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(cmd);
        }
    }

    /// Loads `path` on the background decode thread (preferring D3D11VA on Windows) and displays
    /// the first decoded preview frame.
    pub fn load(&self, path: PathBuf) {
        self.send(PlayerCommand::Load(path));
    }

    /// Starts or resumes playback (restarting from `0` when currently [`PlayerStatus::Ended`]).
    pub fn play(&self) {
        self.send(PlayerCommand::Play);
    }

    /// Pauses playback while preserving buffered decoded audio so resuming does not drift.
    pub fn pause(&self) {
        self.send(PlayerCommand::Pause);
    }

    /// Toggles between playing and paused states.
    pub fn toggle_play_pause(&self) {
        if self.snapshot().is_playing() {
            self.pause();
        } else {
            self.play();
        }
    }

    /// Seeks to the nearest keyframe at or before `ms` and updates the displayed preview frame.
    pub fn seek_ms(&self, ms: u64) {
        self.send(PlayerCommand::SeekMs(ms));
    }

    /// Sets live audio preview volume in `0.0..=1.0`.
    pub fn set_volume(&self, volume: f32) {
        let safe = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.shared.update_snapshot(|s| s.volume = safe);
        self.send(PlayerCommand::SetVolume(safe));
    }

    /// Mutes or unmutes live audio preview playback.
    pub fn set_muted(&self, muted: bool) {
        self.shared.update_snapshot(|s| s.muted = muted);
        self.send(PlayerCommand::SetMuted(muted));
    }

    /// Toggles mute state.
    pub fn toggle_mute(&self) {
        let next = !self.snapshot().muted;
        self.set_muted(next);
    }

    /// Toggles whether logical audio track `track_idx` is mixed into live preview playback.
    pub fn toggle_audio_track(&self, track_idx: u8) {
        self.shared.update_snapshot(|s| {
            if let Some(pos) = s.enabled_tracks.iter().position(|&t| t == track_idx) {
                s.enabled_tracks.remove(pos);
            } else {
                s.enabled_tracks.push(track_idx);
                s.enabled_tracks.sort_unstable();
            }
        });
        self.send(PlayerCommand::ToggleAudioTrack(track_idx));
    }

    /// Replaces the set of logical audio tracks mixed into live preview playback.
    pub fn set_enabled_tracks(&self, mut tracks: Vec<u8>) {
        tracks.sort_unstable();
        tracks.dedup();
        self.shared
            .update_snapshot(|s| s.enabled_tracks = tracks.clone());
        self.send(PlayerCommand::SetEnabledTracks(tracks));
    }

    /// Unloads the current clip, clears the preview frame, and returns to [`PlayerStatus::Idle`].
    pub fn stop(&self) {
        self.shared.clear_frame();
        self.send(PlayerCommand::Stop);
    }

    /// Enqueues `StopAndAck` synchronously on the caller's thread and returns a receiver that
    /// resolves strictly after `ClipDecoder` (and its OS file handle) has been dropped.
    pub fn enqueue_stop(&self) -> Option<mpsc::Receiver<()>> {
        self.handle().enqueue_stop()
    }

    /// Stops playback and blocks until the background worker has dropped `ClipDecoder` and
    /// closed its underlying OS file handle.
    pub fn stop_and_wait(&self) {
        if let Some(ack_rx) = self.enqueue_stop() {
            let _ = ack_rx.recv();
        }
    }

    /// Returns a cloneable [`PlayerHandle`] for background tasks and the layout.
    pub fn handle(&self) -> PlayerHandle {
        PlayerHandle {
            tx: self.tx.clone(),
            shared: Arc::clone(&self.shared),
        }
    }

    /// Takes the most recently decoded video frame if one is pending since the last call.
    pub fn take_latest_frame(&self) -> Option<Arc<RenderImage>> {
        self.shared.take_frame()
    }

    /// Returns a cloned snapshot of current player metadata and transport state.
    pub fn snapshot(&self) -> PlayerSnapshot {
        self.shared.snapshot()
    }
}

impl Drop for ClipPlayerController {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(PlayerCommand::Shutdown);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn pts_us_to_ms(pts_us: ClockUs) -> u64 {
    if pts_us.0 <= 0 {
        0
    } else {
        (pts_us.0 as u64) / 1_000
    }
}

struct PlayerSession {
    decoder: ClipDecoder,
    frame_size: (u32, u32),
    enabled_tracks: Vec<u8>,
    has_audio: bool,
    audio_eof: bool,
    duration_ms: u64,
    origin: Instant,
    origin_pts_us: i64,
    last_pts_us: i64,
    playing: bool,
    ended: bool,
    pending_frame: Option<DecodedVideoFrame>,
    overflow_audio: Option<Vec<f32>>,
}

impl PlayerSession {
    fn reset_clock(&mut self, pts_us: i64) {
        self.origin = Instant::now();
        self.origin_pts_us = pts_us;
        self.last_pts_us = pts_us;
    }

    /// Applies the size of the video on screen and draws a still frame again in it.
    fn resize(&mut self, shared: &SharedPlayerState) {
        let size = shared.frame_size();
        if self.frame_size == size {
            return;
        }
        self.frame_size = size;
        self.decoder.set_max_frame_size(size.0, size.1);
        if self.playing && !self.ended {
            return;
        }
        match self.decoder.last_video_frame() {
            Ok(Some(frame)) => {
                // The last decoded frame may have been waiting for its turn when playback paused.
                if self.pending_frame.take().is_some() {
                    self.last_pts_us = frame.pts_us.0.max(0);
                    let pos_ms = pts_us_to_ms(frame.pts_us);
                    shared.update_snapshot(|s| s.position_ms = pos_ms);
                }
                shared.store_frame(frame);
            }
            Ok(None) => {}
            Err(err) => tracing::warn!(error = %err, "failed to redraw the frame in a new size"),
        }
    }

    fn seek_and_preview(&mut self, target_ms: u64, shared: &SharedPlayerState) {
        let clamped_ms = target_ms.min(self.duration_ms);
        let target_us = ClockUs(
            i64::try_from(clamped_ms)
                .unwrap_or(i64::MAX)
                .saturating_mul(1_000),
        );
        if let Err(err) = self.decoder.seek_us(target_us) {
            tracing::warn!(error = %err, target_ms = clamped_ms, "clip seek failed");
            return;
        }
        self.pending_frame = None;
        self.overflow_audio = None;
        self.audio_eof = !self.has_audio;
        self.ended = false;

        match self.decoder.next_video_frame() {
            Ok(Some(frame)) => {
                let pts_us = frame.pts_us.0.max(0);
                let pos_ms = pts_us_to_ms(frame.pts_us);
                self.reset_clock(pts_us);
                shared.store_frame(frame);
                shared.update_snapshot(|s| {
                    s.position_ms = pos_ms;
                    s.status = if self.playing {
                        PlayerStatus::Playing
                    } else {
                        PlayerStatus::Paused
                    };
                });
            }
            Ok(None) => {
                self.reset_clock(target_us.0);
                shared.update_snapshot(|s| {
                    s.position_ms = clamped_ms;
                    s.status = PlayerStatus::Ended;
                });
                self.playing = false;
                self.ended = true;
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to decode frame after seek");
            }
        }
    }
}

fn stop_session(
    session: &mut Option<PlayerSession>,
    audio_out: &Option<audio::AudioOutput>,
    shared: &SharedPlayerState,
) {
    // Drop `PlayerSession` / `ClipDecoder` first so the OS file handle is closed before returning
    // or sending any `StopAndAck` signal.
    *session = None;
    if let Some(out) = audio_out {
        out.clear();
    }
    shared.clear_frame();
    shared.update_snapshot(|s| {
        s.status = PlayerStatus::Idle;
        s.loaded_path = None;
        s.position_ms = 0;
        s.duration_ms = 0;
        s.width = 0;
        s.height = 0;
        s.fps = 0.0;
        s.codec_name.clear();
        s.hw_accel_active = false;
        s.audio_tracks.clear();
    });
}

/// Skips a seek or a clip that a later command already replaces, so that holding down an arrow key
/// does not queue up work. A command that comes after and does something else goes to `held`.
fn skip_replaced(
    mut command: PlayerCommand,
    rx: &mpsc::Receiver<PlayerCommand>,
    held: &mut Option<PlayerCommand>,
) -> PlayerCommand {
    use PlayerCommand::{Load, SeekMs};
    while matches!(command, SeekMs(_) | Load(_)) {
        let Ok(next) = rx.try_recv() else {
            break;
        };
        if !matches!(
            (&command, &next),
            (SeekMs(_), SeekMs(_) | Load(_)) | (Load(_), Load(_))
        ) {
            *held = Some(next);
            break;
        }
        command = next;
    }
    command
}

fn player_worker_loop(rx: mpsc::Receiver<PlayerCommand>, shared: Arc<SharedPlayerState>) {
    let mut audio_out: Option<audio::AudioOutput> = None;
    let mut session: Option<PlayerSession> = None;
    let mut tracked_tracks: Option<Vec<u8>> = None;
    let mut held: Option<PlayerCommand> = None;

    loop {
        let is_playing = session.as_ref().is_some_and(|s| s.playing && !s.ended);

        let cmd = if let Some(command) = held.take() {
            Some(command)
        } else if is_playing {
            let wait = match session
                .as_ref()
                .and_then(|s| s.pending_frame.as_ref().map(|f| (s, f.pts_us.0.max(0))))
            {
                None => Duration::ZERO,
                Some((s, pts_us)) => {
                    let due_us = pts_us.saturating_sub(s.origin_pts_us).max(0);
                    let elapsed_us = s.origin.elapsed().as_micros() as i64;
                    let rem_us = due_us - elapsed_us;
                    if rem_us <= 1_500 {
                        Duration::ZERO
                    } else {
                        Duration::from_micros((rem_us as u64).clamp(1_000, 8_000))
                    }
                }
            };
            match rx.recv_timeout(wait) {
                Ok(c) => Some(c),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break,
            }
        };

        if let Some(command) = cmd {
            let mut should_exit = false;
            match skip_replaced(command, &rx, &mut held) {
                PlayerCommand::Shutdown => {
                    should_exit = true;
                }
                PlayerCommand::Stop => {
                    stop_session(&mut session, &audio_out, &shared);
                }
                PlayerCommand::StopAndAck(ack) => {
                    stop_session(&mut session, &audio_out, &shared);
                    let _ = ack.send(());
                }
                PlayerCommand::Load(path) => {
                    session = None;
                    if let Some(out) = &audio_out {
                        out.clear();
                    }
                    shared.clear_frame();
                    shared.update_snapshot(|s| {
                        s.status = PlayerStatus::Loading;
                        s.loaded_path = Some(path.clone());
                        s.position_ms = 0;
                        s.duration_ms = 0;
                        s.width = 0;
                        s.height = 0;
                        s.fps = 0.0;
                        s.codec_name.clear();
                        s.hw_accel_active = false;
                        s.audio_tracks.clear();
                    });

                    match ClipDecoder::open(&path, true) {
                        Ok(mut decoder) => {
                            let frame_size = shared.frame_size();
                            decoder.set_max_frame_size(frame_size.0, frame_size.1);
                            let info = decoder.probe_info();
                            let default_tracks: Vec<u8> =
                                info.audio_tracks.iter().map(|t| t.track_index).collect();
                            let has_audio = !info.audio_tracks.is_empty();
                            if has_audio && audio_out.is_none() {
                                audio_out = audio::AudioOutput::try_spawn(Arc::clone(&shared));
                            }

                            let mut new_session = PlayerSession {
                                decoder,
                                frame_size,
                                enabled_tracks: default_tracks.clone(),
                                has_audio,
                                audio_eof: !has_audio,
                                duration_ms: info.duration_ms,
                                origin: Instant::now(),
                                origin_pts_us: 0,
                                last_pts_us: 0,
                                playing: false,
                                ended: false,
                                pending_frame: None,
                                overflow_audio: None,
                            };

                            let first_pos_ms = match new_session.decoder.next_video_frame() {
                                Ok(Some(frame)) => {
                                    let pos = pts_us_to_ms(frame.pts_us);
                                    new_session.reset_clock(frame.pts_us.0.max(0));
                                    shared.store_frame(frame);
                                    pos
                                }
                                Ok(None) => {
                                    new_session.ended = true;
                                    0
                                }
                                Err(err) => {
                                    tracing::warn!(error = %err, "initial preview frame decode failed");
                                    0
                                }
                            };

                            let initial_status = if new_session.ended {
                                PlayerStatus::Ended
                            } else {
                                PlayerStatus::Paused
                            };
                            tracked_tracks = Some(default_tracks.clone());

                            shared.update_snapshot(|s| {
                                s.status = initial_status;
                                s.loaded_path = Some(path);
                                s.position_ms = first_pos_ms;
                                s.duration_ms = info.duration_ms;
                                s.width = info.width;
                                s.height = info.height;
                                s.fps = info.fps;
                                s.codec_name = info.codec_name;
                                s.hw_accel_active = info.hw_accel_active;
                                s.audio_tracks = info.audio_tracks;
                                s.enabled_tracks = default_tracks;
                            });
                            session = Some(new_session);
                        }
                        Err(err) => {
                            shared.update_snapshot(|s| {
                                s.status = PlayerStatus::Error(err.explain());
                                s.loaded_path = Some(path);
                            });
                        }
                    }
                }
                PlayerCommand::Play => {
                    if let Some(sess) = session.as_mut() {
                        if sess.ended {
                            if let Some(out) = &audio_out {
                                out.clear();
                            }
                            sess.playing = true;
                            sess.seek_and_preview(0, &shared);
                        } else {
                            sess.playing = true;
                            sess.reset_clock(sess.last_pts_us);
                            if let Some(out) = &audio_out {
                                out.resume();
                            }
                            shared.update_snapshot(|s| s.status = PlayerStatus::Playing);
                        }
                    }
                }
                PlayerCommand::Pause => {
                    if let Some(sess) = session.as_mut() {
                        sess.playing = false;
                        // Preserve `sess.overflow_audio` and pause the audio stream without
                        // clearing its buffered queue so Pause -> Resume does not drop audio
                        // or introduce cumulative A/V drift.
                        if let Some(out) = &audio_out {
                            out.pause();
                        }
                        if !sess.ended {
                            shared.update_snapshot(|s| s.status = PlayerStatus::Paused);
                        }
                    }
                }
                PlayerCommand::SeekMs(ms) => {
                    if let Some(sess) = session.as_mut() {
                        if let Some(out) = &audio_out {
                            out.clear();
                        }
                        sess.seek_and_preview(ms, &shared);
                    }
                }
                PlayerCommand::Resize => {
                    if let Some(sess) = session.as_mut() {
                        sess.resize(&shared);
                    }
                }
                PlayerCommand::SetVolume(vol) => {
                    shared.update_snapshot(|s| s.volume = vol);
                }
                PlayerCommand::SetMuted(muted) => {
                    shared.update_snapshot(|s| s.muted = muted);
                }
                PlayerCommand::ToggleAudioTrack(idx) => {
                    let tracks = tracked_tracks.get_or_insert_with(Vec::new);
                    if let Some(pos) = tracks.iter().position(|&t| t == idx) {
                        tracks.remove(pos);
                    } else {
                        tracks.push(idx);
                        tracks.sort_unstable();
                    }
                    if let Some(sess) = session.as_mut() {
                        sess.enabled_tracks = tracks.clone();
                    }
                    shared.update_snapshot(|s| s.enabled_tracks = tracks.clone());
                }
                PlayerCommand::SetEnabledTracks(mut tracks) => {
                    tracks.sort_unstable();
                    tracks.dedup();
                    tracked_tracks = Some(tracks.clone());
                    if let Some(sess) = session.as_mut() {
                        sess.enabled_tracks = tracks.clone();
                    }
                    shared.update_snapshot(|s| s.enabled_tracks = tracks);
                }
            }
            if should_exit {
                break;
            }
            // Drain any burst of queued commands immediately before decoding the next frame.
            continue;
        }

        let Some(sess) = session.as_mut() else {
            continue;
        };
        if !sess.playing || sess.ended {
            continue;
        }

        // Feed live audio chunks ahead of video pacing without dropping samples when full.
        if let Some(out) = &audio_out
            && !sess.audio_eof
        {
            for _ in 0..4 {
                if let Some(pending) = sess.overflow_audio.take() {
                    if let Err(returned) = out.try_push(pending) {
                        sess.overflow_audio = Some(returned);
                        break;
                    }
                    continue;
                }
                match sess.decoder.decode_audio_chunk(&sess.enabled_tracks) {
                    Ok(Some(chunk)) => {
                        if let Err(returned) = out.try_push(chunk) {
                            sess.overflow_audio = Some(returned);
                            break;
                        }
                    }
                    Ok(None) => {
                        sess.audio_eof = true;
                        break;
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "audio preview chunk decode stopped");
                        sess.audio_eof = true;
                        break;
                    }
                }
            }
        }

        if sess.pending_frame.is_none() {
            match sess.decoder.next_video_frame() {
                Ok(Some(frame)) => {
                    sess.pending_frame = Some(frame);
                }
                Ok(None) => {
                    sess.playing = false;
                    sess.ended = true;
                    shared.update_snapshot(|s| s.status = PlayerStatus::Ended);
                    continue;
                }
                Err(err) => {
                    sess.playing = false;
                    shared.update_snapshot(|s| s.status = PlayerStatus::Error(err.explain()));
                    continue;
                }
            }
        }

        let Some(frame_pts_us) = sess.pending_frame.as_ref().map(|f| f.pts_us.0.max(0)) else {
            continue;
        };
        let elapsed_us = sess.origin.elapsed().as_micros() as i64;
        let due_us = frame_pts_us.saturating_sub(sess.origin_pts_us).max(0);
        let delta_us = due_us - elapsed_us;

        if delta_us > 1_500 {
            // Still early for this frame; wait briefly on the next iteration.
            continue;
        }

        if delta_us < -FRAME_RESYNC_ORIGIN_US {
            sess.reset_clock(frame_pts_us);
        } else if delta_us < -FRAME_LATE_SKIP_SLEEP_US {
            tracing::trace!(lag_us = -delta_us, "video preview slightly behind clock");
        }

        if let Some(frame) = sess.pending_frame.take() {
            let pos_ms = pts_us_to_ms(frame.pts_us);
            sess.last_pts_us = frame_pts_us;
            shared.store_frame(frame);
            shared.update_snapshot(|s| s.position_ms = pos_ms);
        }
    }
}

#[cfg(windows)]
mod audio {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc;
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

    use super::{AudioSampleQueue, SharedPlayerState, scale_f32_samples_into};

    const SAMPLE_RATE: usize = 48_000;
    const CHANNELS: usize = 2;
    const CHANNEL_CAP: usize = 12;

    enum AudioMsg {
        Samples(u64, Vec<f32>),
        Pause,
        Resume,
        Clear,
        Shutdown,
    }

    struct ComMtaGuard {
        should_uninit: bool,
    }

    impl ComMtaGuard {
        fn enter() -> Self {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let should_uninit = hr == S_OK || hr == S_FALSE;
            if !should_uninit && hr != RPC_E_CHANGED_MODE {
                tracing::warn!(?hr, "CoInitializeEx(MTA) failed on preview audio thread");
            }
            Self { should_uninit }
        }
    }

    impl Drop for ComMtaGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    pub struct AudioOutput {
        tx: Option<mpsc::SyncSender<AudioMsg>>,
        generation: Arc<AtomicU64>,
        paused: Arc<AtomicBool>,
        worker: Option<JoinHandle<()>>,
    }

    impl AudioOutput {
        pub fn try_spawn(shared: Arc<SharedPlayerState>) -> Option<Self> {
            let (tx, rx) = mpsc::sync_channel(CHANNEL_CAP);
            let generation = Arc::new(AtomicU64::new(0));
            let paused = Arc::new(AtomicBool::new(false));
            let worker_gen = Arc::clone(&generation);
            let worker_paused = Arc::clone(&paused);
            let worker = thread::Builder::new()
                .name("retrace-player-audio".to_string())
                .spawn(move || wasapi_render_loop(rx, shared, worker_gen, worker_paused))
                .ok()?;
            Some(Self {
                tx: Some(tx),
                generation,
                paused,
                worker: Some(worker),
            })
        }

        pub fn try_push(&self, samples: Vec<f32>) -> Result<(), Vec<f32>> {
            let Some(tx) = &self.tx else {
                return Ok(());
            };
            let current_gen = self.generation.load(Ordering::Acquire);
            match tx.try_send(AudioMsg::Samples(current_gen, samples)) {
                Ok(()) => Ok(()),
                Err(mpsc::TrySendError::Full(AudioMsg::Samples(_, returned))) => Err(returned),
                Err(_) => Ok(()),
            }
        }

        pub fn pause(&self) {
            // Track pause state atomically so Pause never gets lost when the bounded channel is full.
            self.paused.store(true, Ordering::Release);
            if let Some(tx) = &self.tx {
                let _ = tx.try_send(AudioMsg::Pause);
            }
        }

        pub fn resume(&self) {
            self.paused.store(false, Ordering::Release);
            if let Some(tx) = &self.tx {
                let _ = tx.try_send(AudioMsg::Resume);
            }
        }

        pub fn clear(&self) {
            // Bump generation unconditionally so stale queued/active samples are dropped even if
            // the bounded channel is currently full and `try_send(Clear)` cannot enqueue.
            self.paused.store(false, Ordering::Release);
            self.generation.fetch_add(1, Ordering::AcqRel);
            if let Some(tx) = &self.tx {
                let _ = tx.try_send(AudioMsg::Clear);
            }
        }
    }

    impl Drop for AudioOutput {
        fn drop(&mut self) {
            if let Some(tx) = self.tx.take() {
                let _ = tx.send(AudioMsg::Shutdown);
            }
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }

    fn reset_stream_state(
        audio_client: &mut wasapi::AudioClient,
        queue: &mut AudioSampleQueue,
        started: &mut bool,
    ) {
        queue.clear();
        if *started {
            let _ = audio_client.stop_stream();
            *started = false;
        }
        // Always flush the WASAPI hardware buffer even if `Pause` already stopped the stream so
        // a subsequent `Seek`/`Load`/`Stop` cannot emit stale buffered samples on resume.
        let _ = audio_client.reset_stream();
    }

    fn wasapi_render_loop(
        rx: mpsc::Receiver<AudioMsg>,
        shared: Arc<SharedPlayerState>,
        generation: Arc<AtomicU64>,
        paused_flag: Arc<AtomicBool>,
    ) {
        let _com = ComMtaGuard::enter();

        let Ok(enumerator) = DeviceEnumerator::new() else {
            tracing::warn!("WASAPI DeviceEnumerator failed for clip preview");
            return;
        };
        let Ok(device) = enumerator.get_default_device(Direction::Render) else {
            tracing::warn!("WASAPI default render device unavailable for clip preview");
            return;
        };
        let Ok(mut audio_client) = device.get_iaudioclient() else {
            tracing::warn!("WASAPI get_iaudioclient failed for clip preview");
            return;
        };
        let wavefmt = WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE, CHANNELS, None);
        let mode = StreamMode::PollingShared {
            autoconvert: true,
            buffer_duration_hns: 1_500_000, // 150 ms shared render buffer
        };
        if let Err(err) = audio_client.initialize_client(&wavefmt, Direction::Render, mode, None) {
            tracing::warn!(error = %err, "WASAPI initialize_client failed for clip preview");
            return;
        }
        let Ok(render_client) = audio_client.get_audiorenderclient() else {
            tracing::warn!("WASAPI get_audiorenderclient failed for clip preview");
            return;
        };

        let mut started = false;
        let mut local_gen = generation.load(Ordering::Acquire);
        let mut queue = AudioSampleQueue::new();
        let mut scratch = Vec::new();
        let mut pcm_bytes = Vec::new();

        loop {
            let latest_gen = generation.load(Ordering::Acquire);
            if latest_gen != local_gen {
                local_gen = latest_gen;
                reset_stream_state(&mut audio_client, &mut queue, &mut started);
            }

            while let Ok(msg) = rx.try_recv() {
                match msg {
                    AudioMsg::Samples(msg_gen, samples) => {
                        let active_gen = generation.load(Ordering::Acquire);
                        if active_gen != local_gen {
                            local_gen = active_gen;
                            reset_stream_state(&mut audio_client, &mut queue, &mut started);
                        }
                        if msg_gen == local_gen {
                            queue.push_samples(&samples);
                        }
                    }
                    AudioMsg::Pause => {
                        if started {
                            let _ = audio_client.stop_stream();
                            started = false;
                        }
                    }
                    AudioMsg::Resume => {}
                    AudioMsg::Clear => {
                        local_gen = generation.load(Ordering::Acquire);
                        reset_stream_state(&mut audio_client, &mut queue, &mut started);
                    }
                    AudioMsg::Shutdown => {
                        if started {
                            let _ = audio_client.stop_stream();
                        }
                        return;
                    }
                }
            }

            if paused_flag.load(Ordering::Acquire) {
                if started {
                    let _ = audio_client.stop_stream();
                    started = false;
                }
                match rx.recv_timeout(Duration::from_millis(20)) {
                    Ok(AudioMsg::Samples(msg_gen, samples)) => {
                        let active_gen = generation.load(Ordering::Acquire);
                        if active_gen != local_gen {
                            local_gen = active_gen;
                            reset_stream_state(&mut audio_client, &mut queue, &mut started);
                        }
                        if msg_gen == local_gen {
                            queue.push_samples(&samples);
                        }
                    }
                    Ok(AudioMsg::Pause)
                    | Ok(AudioMsg::Resume)
                    | Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Ok(AudioMsg::Clear) => {
                        local_gen = generation.load(Ordering::Acquire);
                        reset_stream_state(&mut audio_client, &mut queue, &mut started);
                    }
                    Ok(AudioMsg::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return;
                    }
                }
                continue;
            }

            if queue.is_empty() {
                match rx.recv_timeout(Duration::from_millis(20)) {
                    Ok(AudioMsg::Samples(msg_gen, samples)) => {
                        let active_gen = generation.load(Ordering::Acquire);
                        if active_gen != local_gen {
                            local_gen = active_gen;
                            reset_stream_state(&mut audio_client, &mut queue, &mut started);
                        }
                        if msg_gen == local_gen {
                            queue.push_samples(&samples);
                        }
                    }
                    Ok(AudioMsg::Pause) => {
                        if started {
                            let _ = audio_client.stop_stream();
                            started = false;
                        }
                    }
                    Ok(AudioMsg::Resume) => {}
                    Ok(AudioMsg::Clear) => {
                        local_gen = generation.load(Ordering::Acquire);
                        reset_stream_state(&mut audio_client, &mut queue, &mut started);
                    }
                    Ok(AudioMsg::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                        if started {
                            let _ = audio_client.stop_stream();
                        }
                        return;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                }
            }

            if queue.is_empty() || paused_flag.load(Ordering::Acquire) {
                continue;
            }

            let avail_frames = audio_client.get_available_space_in_frames().unwrap_or(0) as usize;
            if avail_frames == 0 {
                if !started {
                    if audio_client.start_stream().is_ok() {
                        started = true;
                    } else {
                        tracing::warn!("WASAPI start_stream failed for clip preview");
                        return;
                    }
                }
                thread::sleep(Duration::from_millis(5));
                continue;
            }

            let remaining_frames = queue.len() / CHANNELS;
            let frames_to_write = avail_frames.min(remaining_frames);
            if frames_to_write == 0 {
                queue.clear();
                continue;
            }

            let sample_count = frames_to_write * CHANNELS;
            queue.peek_into(sample_count, &mut scratch);
            let gain = f32::from_bits(shared.gain_bits.load(Ordering::Relaxed));
            scale_f32_samples_into(&scratch, gain, &mut pcm_bytes);

            if let Err(err) = render_client.write_to_device(&pcm_bytes, None) {
                tracing::debug!(error = %err, "WASAPI write_to_device failed for clip preview");
                thread::sleep(Duration::from_millis(10));
                continue;
            }

            queue.consume(sample_count);

            if !started {
                if audio_client.start_stream().is_ok() {
                    started = true;
                } else {
                    tracing::warn!("WASAPI start_stream failed for clip preview");
                    return;
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod audio {
    use std::sync::Arc;

    use super::SharedPlayerState;

    pub struct AudioOutput;

    impl AudioOutput {
        pub fn try_spawn(_shared: Arc<SharedPlayerState>) -> Option<Self> {
            None
        }

        pub fn try_push(&self, _samples: Vec<f32>) -> Result<(), Vec<f32>> {
            Ok(())
        }

        pub fn pause(&self) {}

        pub fn resume(&self) {}

        pub fn clear(&self) {}
    }
}

/// Queries the shared SQLite gallery store with optional directory synchronization first.
pub fn load_gallery_snapshot(
    data_dir: &Path,
    filter: &GalleryFilter,
    sync_output_dir: Option<&Path>,
) -> Result<GallerySnapshot, RetraceError> {
    let db_path = data_dir.join("gallery.db");
    let thumb_dir = data_dir.join("thumbs");
    let mut store = GalleryStore::open(&db_path, &thumb_dir)?;
    if let Some(dir) = sync_output_dir
        && dir.is_dir()
        && let Err(err) = store.sync_directory(dir)
    {
        tracing::warn!(dir = %dir.display(), error = %err, "gallery directory sync failed");
    }
    let clips = store.query(filter)?;
    let apps = store.list_apps()?;
    Ok(GallerySnapshot { clips, apps })
}

/// A part of a clip that becomes a clip of its own.
#[derive(Debug, Clone)]
pub struct TrimRequest {
    pub src: PathBuf,
    pub app_name: String,
    pub start_us: ClockUs,
    pub end_us: ClockUs,
    pub audio_mode: AudioExportMode,
    pub video: TrimVideo,
    /// Whether the user named the source. The copy has the same name with an addition.
    pub named: bool,
}

/// Writes the trimmed clip next to its source under a new name and registers it in `gallery.db`.
pub fn trim_and_register_clip(
    data_dir: &Path,
    request: &TrimRequest,
    progress: &TrimProgress,
) -> Result<ClipRecord, RetraceError> {
    let dest = match request.video {
        TrimVideo::Fit { .. } => next_discord_path(&request.src),
        TrimVideo::Copy | TrimVideo::Exact => next_trimmed_path(&request.src),
    };
    let result = LosslessTrimmer::trim(
        &request.src,
        &dest,
        request.start_us,
        request.end_us,
        request.audio_mode.clone(),
        request.video,
        progress,
    )?;
    let mut store = GalleryStore::open(&data_dir.join("gallery.db"), &data_dir.join("thumbs"))?;
    let mut clip = store.register_clip(&result.output_path, &request.app_name)?;
    if request.named {
        store.mark_named(clip.id)?;
        clip.named = true;
    }
    Ok(clip)
}

/// Gives a clip and its file a name. The player must not have the file open.
pub fn rename_clip(
    data_dir: &Path,
    clip: &ClipRecord,
    name: &str,
) -> Result<ClipRecord, RetraceError> {
    let mut store = GalleryStore::open(&data_dir.join("gallery.db"), &data_dir.join("thumbs"))?;
    // A time in the file name is local time. Without one, it has to be universal time.
    let recorded = recorded_at(clip);
    let created_at = parse_timestamp_from_filename(name).unwrap_or_else(|| {
        let local = recorded.and_local_timezone(Local).earliest();
        local.map_or(clip.created_at_unix, |local| local.timestamp())
    });
    store.rename_clip(clip.id, name, created_at)
}

/// Takes clips whose files are gone out of `gallery.db`.
pub fn forget_missing_clips(data_dir: &Path, clip_ids: &[i64]) -> Result<(), RetraceError> {
    let mut store = GalleryStore::open(&data_dir.join("gallery.db"), &data_dir.join("thumbs"))?;
    for &id in clip_ids {
        // The file may be back by now.
        if store
            .get_clip(id)?
            .is_some_and(|clip| !clip.file_path.exists())
        {
            store.delete_clip_with(id, |_| Ok(()))?;
        }
    }
    Ok(())
}

/// Moves clips to the Recycle Bin and takes them out of `gallery.db`. A clip whose file stays, for
/// example because another program has it open, also stays in the gallery.
pub fn delete_clips_from_store(data_dir: &Path, clip_ids: &[i64]) -> Result<(), RetraceError> {
    let mut store = GalleryStore::open(&data_dir.join("gallery.db"), &data_dir.join("thumbs"))?;
    let mut paths = Vec::new();
    for &id in clip_ids {
        paths.extend(store.get_clip(id)?.map(|clip| clip.file_path));
    }
    // All at once, so that Windows has at most one question.
    let moved = move_to_trash(&paths);
    let mut failed = None;
    for &id in clip_ids {
        let deleted = store.delete_clip_with(id, |path| match path.try_exists() {
            Ok(false) => Ok(()),
            Ok(true) => Err(RetraceError::Io(std::io::Error::other(format!(
                "{} is still there",
                path.display()
            )))),
            Err(err) => Err(err.into()),
        });
        failed = failed.or(deleted.err());
    }
    // The system's reason says more than the file that is still there.
    match failed {
        Some(err) => moved.and(Err(err)),
        None => Ok(()),
    }
}

/// Protects clips from automatic deletion, or stops protecting them.
pub fn set_clips_kept(data_dir: &Path, clip_ids: &[i64], kept: bool) -> Result<(), RetraceError> {
    let store = GalleryStore::open(&data_dir.join("gallery.db"), &data_dir.join("thumbs"))?;
    clip_ids.iter().try_for_each(|&id| store.set_kept(id, kept))
}

/// Moves files to the Recycle Bin. Windows asks first when the drive has none and the files would
/// be deleted for good. Other systems delete the files directly.
fn move_to_trash(paths: &[PathBuf]) -> Result<(), RetraceError> {
    let paths: Vec<&PathBuf> = paths.iter().filter(|path| path.exists()).collect();
    if paths.is_empty() {
        return Ok(());
    }

    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::{
            FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
            FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
        };
        use windows::core::PCWSTR;

        let list = double_null_list(&paths);
        let mut op = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: PCWSTR(list.as_ptr()),
            fFlags: (FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_NOERRORUI
                | FOF_SILENT
                | FOF_WANTNUKEWARNING)
                .0 as u16,
            ..Default::default()
        };
        let code = unsafe { SHFileOperationW(&mut op) };
        // The call can report success or cancellation in several ways, so trust the files.
        if paths.iter().any(|path| path.exists()) {
            return Err(RetraceError::Io(std::io::Error::other(format!(
                "not every file was moved to the Recycle Bin (code {code:#x})"
            ))));
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        // One stuck file does not keep the others.
        let removed = paths.into_iter().map(std::fs::remove_file);
        let failed = removed.filter_map(Result::err).next_back();
        failed.map_or(Ok(()), |err| Err(err.into()))
    }
}

/// Paths for the Windows shell: each ends with a zero, and the list ends with one more.
#[cfg(windows)]
fn double_null_list(paths: &[impl AsRef<Path>]) -> Vec<u16> {
    let mut list = Vec::new();
    for path in paths {
        list.extend(normalize_win_path(path.as_ref()).encode_utf16());
        list.push(0);
    }
    list.push(0);
    list
}

/// Strips Windows extended-length verbatim path prefixes (`\\?\UNC\` and `\\?\`).
///
/// Maps `\\?\UNC\server\share\clip.mp4` → `\\server\share\clip.mp4` and
/// `\\?\C:\dir\clip.mp4` → `C:\dir\clip.mp4`.
pub fn strip_windows_verbatim_prefix(text: &str) -> String {
    if let Some(unc_rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc_rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text.to_string()
    }
}

#[cfg(windows)]
pub(crate) fn normalize_win_path(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_windows_verbatim_prefix(&resolved.to_string_lossy())
}

/// Copies files to the Windows clipboard as `CF_HDROP` so users can paste the videos directly into
/// chat apps or File Explorer.
pub fn copy_files_to_clipboard(paths: &[PathBuf]) -> Result<(), RetraceError> {
    if let Some(missing) = paths.iter().find(|path| !path.exists()) {
        return Err(RetraceError::InvalidArgument(format!(
            "file not found: {}",
            missing.display()
        )));
    }

    #[cfg(windows)]
    {
        use std::mem::size_of;
        use std::ptr;

        use windows::Win32::Foundation::{GlobalFree, HANDLE, POINT};
        use windows::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
        };
        use windows::Win32::System::Memory::{GHND, GlobalAlloc, GlobalLock, GlobalUnlock};
        use windows::Win32::System::Ole::CF_HDROP;
        use windows::Win32::UI::Shell::DROPFILES;
        use windows::core::BOOL;

        let wide_chars = double_null_list(paths);
        let header_size = size_of::<DROPFILES>();
        let data_size = wide_chars.len() * size_of::<u16>();
        let total_size = header_size + data_size;

        unsafe {
            let hmem = GlobalAlloc(GHND, total_size)
                .map_err(|e| RetraceError::InvalidArgument(format!("GlobalAlloc failed: {e}")))?;
            let mem_ptr = GlobalLock(hmem).cast::<u8>();
            if mem_ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err(RetraceError::InvalidArgument(
                    "GlobalLock failed".to_string(),
                ));
            }

            let header = DROPFILES {
                pFiles: header_size as u32,
                pt: POINT { x: 0, y: 0 },
                fNC: BOOL(0),
                fWide: BOOL(1),
            };
            ptr::write_unaligned(mem_ptr.cast::<DROPFILES>(), header);
            ptr::copy_nonoverlapping(
                wide_chars.as_ptr().cast::<u8>(),
                mem_ptr.add(header_size),
                data_size,
            );
            let _ = GlobalUnlock(hmem);

            if let Err(err) = OpenClipboard(None) {
                let _ = GlobalFree(Some(hmem));
                return Err(RetraceError::InvalidArgument(format!(
                    "Could not open the clipboard: {err}"
                )));
            }

            if let Err(err) = EmptyClipboard() {
                let _ = CloseClipboard();
                let _ = GlobalFree(Some(hmem));
                return Err(RetraceError::InvalidArgument(format!(
                    "Could not clear the clipboard: {err}"
                )));
            }

            let set_res = SetClipboardData(u32::from(CF_HDROP.0), Some(HANDLE(hmem.0)));
            let _ = CloseClipboard();
            if let Err(err) = set_res {
                // Ownership stays with caller only when SetClipboardData fails.
                let _ = GlobalFree(Some(hmem));
                return Err(RetraceError::InvalidArgument(format!(
                    "Could not copy to the clipboard: {err}"
                )));
            }
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        Err(RetraceError::InvalidArgument(
            "Copying files to the clipboard is only supported on Windows.".to_string(),
        ))
    }
}

/// Reveals `path` in the platform file manager (`explorer.exe /select,"<path>"` on Windows).
pub fn reveal_in_file_manager(path: &Path) -> Result<(), RetraceError> {
    if !path.exists() {
        return Err(RetraceError::InvalidArgument(format!(
            "file not found: {}",
            path.display()
        )));
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        let clean = normalize_win_path(path);
        std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{clean}\""))
            .spawn()
            .map_err(|e| RetraceError::InvalidArgument(format!("Could not start Explorer: {e}")))?;
        Ok(())
    }

    #[cfg(not(windows))]
    {
        let target = path.parent().unwrap_or(path);
        std::process::Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map_err(|e| {
                RetraceError::InvalidArgument(format!("Could not open the folder: {e}"))
            })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_of_several_seeks_or_clips_counts() {
        let next = |first, later: Vec<PlayerCommand>| {
            let (tx, rx) = mpsc::channel();
            later.into_iter().for_each(|c| tx.send(c).unwrap());
            let mut held = None;
            (skip_replaced(first, &rx, &mut held), held, rx)
        };
        let clip = |name: &str| PlayerCommand::Load(PathBuf::from(name));

        let (command, held, _) = next(
            PlayerCommand::SeekMs(1),
            vec![PlayerCommand::SeekMs(2), PlayerCommand::SeekMs(3)],
        );
        assert!(matches!(command, PlayerCommand::SeekMs(3)) && held.is_none());

        let (command, held, _) = next(PlayerCommand::SeekMs(1), vec![clip("a"), clip("b")]);
        assert!(matches!(command, PlayerCommand::Load(path) if path == Path::new("b")));
        assert!(held.is_none());

        // A seek belongs to the clip before it, and nothing else is skipped.
        let (command, held, rx) = next(clip("a"), vec![PlayerCommand::SeekMs(5), clip("b")]);
        assert!(matches!(command, PlayerCommand::Load(path) if path == Path::new("a")));
        assert!(matches!(held, Some(PlayerCommand::SeekMs(5))));
        assert!(rx.try_recv().is_ok());
        let (command, held, _) = next(PlayerCommand::Play, vec![PlayerCommand::Pause]);
        assert!(matches!(command, PlayerCommand::Play) && held.is_none());
    }
}
