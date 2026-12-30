//! The player of the Clips page: decodes on a thread of its own and hands over frames.

#[cfg(windows)]
mod audio;
mod clip_files;
mod selection;
#[cfg(any(windows, test))]
mod stretch;
mod timeline;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gpui_kit::RenderImage;
use image::{Frame, RgbaImage};
use retrace_core::{ClockUs, RetraceError};
use retrace_media::{ClipDecoder, DecodedVideoFrame, ProbedAudioTrack};
use smallvec::smallvec;

#[cfg(windows)]
pub(crate) use self::clip_files::normalize_win_path;
pub use self::clip_files::{
    DISCORD_MAX_BYTES, GallerySnapshot, TrimRequest, copy_files_to_clipboard,
    delete_clips_from_store, forget_missing_clips, join_and_register_clips, load_gallery_snapshot,
    next_cut_path, next_discord_path, next_joined_path, next_trimmed_path, rename_clip,
    reveal_in_file_manager, set_clips_kept, strip_windows_verbatim_prefix, trim_and_register_clip,
};
pub use self::selection::{
    ClipGroup, ClipsFilterState, DEFAULT_DOWNMIX_BITRATE_KBPS, MIN_TRIM_WINDOW_MS, TrimRangeState,
    format_timestamp_ms,
};
pub use self::timeline::{KILL_LEAD_MS, TimelineView, next_kill_stop};

/// Largest frame that is drawn. Larger ones take too long to upload 60 times a second.
pub const MAX_FRAME_SIZE: (u32, u32) = (2560, 1440);

/// How fast clips can play.
pub const SPEEDS: [f32; 5] = [0.25, 0.5, 1.0, 1.5, 2.0];

/// Most frames a second that are drawn when a clip plays faster.
const FAST_FPS: f64 = 60.0;

/// Lag threshold past which frame sleeping is skipped to catch up gently.
const FRAME_LATE_SKIP_SLEEP_US: i64 = 50_000;

/// Lag threshold past which the playback clock origin is resynchronized to avoid fast-forward.
const FRAME_RESYNC_ORIGIN_US: i64 = 250_000;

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
    /// One of [`SPEEDS`]. It stays the same from clip to clip.
    pub speed: f32,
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
            speed: 1.0,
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
    SetSpeed(f32),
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
    speed_bits: AtomicU32,
}

impl SharedPlayerState {
    fn new() -> Self {
        Self {
            snapshot: Mutex::new(PlayerSnapshot::idle()),
            latest_frame: Mutex::new(None),
            frame_size: Mutex::new((1280, 720)),
            gain_bits: AtomicU32::new(1.0_f32.to_bits()),
            speed_bits: AtomicU32::new(1.0_f32.to_bits()),
        }
    }

    fn update_snapshot(&self, f: impl FnOnce(&mut PlayerSnapshot)) {
        if let Ok(mut guard) = self.snapshot.lock() {
            f(&mut guard);
            self.gain_bits
                .store(guard.effective_volume().to_bits(), Ordering::Relaxed);
        }
    }

    fn speed(&self) -> f32 {
        f32::from_bits(self.speed_bits.load(Ordering::Relaxed))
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

    /// Plays faster or slower from now on.
    pub fn set_speed(&self, speed: f32) {
        let speed = speed.clamp(SPEEDS[0], SPEEDS[SPEEDS.len() - 1]);
        self.shared.update_snapshot(|s| s.speed = speed);
        self.send(PlayerCommand::SetSpeed(speed));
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
    speed: f64,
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

    /// Where the clip should be now.
    fn clock_us(&self) -> i64 {
        self.origin_pts_us + (self.origin.elapsed().as_micros() as f64 * self.speed) as i64
    }

    /// Time until a frame is due, which is negative for one that is late.
    fn due_in_us(&self, pts_us: i64) -> i64 {
        let pts_us = pts_us.max(self.origin_pts_us);
        ((pts_us - self.clock_us()) as f64 / self.speed) as i64
    }

    fn set_speed(&mut self, speed: f32) {
        (self.origin_pts_us, self.origin) = (self.clock_us(), Instant::now());
        self.speed = f64::from(speed);
    }

    /// Decodes the next frame to show. A faster clip has more frames than the screen can show, and
    /// leaving them out also lets a slow computer keep up with the sound.
    fn next_frame(&mut self) -> Result<Option<DecodedVideoFrame>, RetraceError> {
        if self.speed <= 1.0 {
            return self.decoder.next_video_frame();
        }
        // Frame times are rounded, so one may come a little early.
        let apart_us = (1_000_000.0 * self.speed / FAST_FPS) as i64 - 2_000;
        let from_us = (self.last_pts_us + apart_us).max(self.clock_us());
        self.decoder.next_video_frame_from(ClockUs(from_us))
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
                    let rem_us = s.due_in_us(pts_us);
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
                                speed: f64::from(shared.speed()),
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
                PlayerCommand::SetSpeed(speed) => {
                    shared.speed_bits.store(speed.to_bits(), Ordering::Relaxed);
                    shared.update_snapshot(|s| s.speed = speed);
                    if let Some(sess) = session.as_mut() {
                        sess.set_speed(speed);
                    }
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
            match sess.next_frame() {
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
        let delta_us = sess.due_in_us(frame_pts_us);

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

#[cfg(test)]
mod tests {
    use std::path::Path;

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
