//! Platform-independent 6-track audio mixer and QPC drift compensator.
//!
//! Operates on interleaved stereo 48 kHz `f32` audio blocks (default 1024 stereo frames =
//! 2048 interleaved samples matching one AAC-LC frame). Supports both [`AudioMode::SingleMix`]
//! (all configured sources summed into Track 0) and [`AudioMode::MultiTrack`] (up to 6
//! independent stereo tracks routed through each source's `[bool; 6]` matrix).
//!
//! Disconnected, muted, or short/missing source blocks never stall or truncate active output
//! tracks — missing samples are seamlessly replaced with `0.0` silence.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use retrace_config::{AudioConfig, AudioMode, AudioSourceConfig, MAX_AUDIO_TRACKS};
use retrace_core::{AudioCodec, AudioTrackMetadata, ClockUs};

use crate::aac_encoder::build_aac_lc_audio_specific_config;

/// Canonical internal mixer sample rate in Hz (48 kHz).
pub const MIXER_SAMPLE_RATE: u32 = 48_000;

/// Canonical internal mixer channel count (stereo).
pub const MIXER_CHANNELS: u16 = 2;

/// Number of stereo sample frames per AAC-LC encoding block (1024 frames = 21.333 ms @ 48 kHz).
pub const AAC_FRAME_SAMPLES: usize = 1024;

/// Number of interleaved `f32` samples per default stereo AAC-LC block (`1024 * 2 = 2048`).
pub const AAC_BLOCK_LEN: usize = AAC_FRAME_SAMPLES * (MIXER_CHANNELS as usize);

/// Lower bound on the dynamic QPC drift compensation resampling ratio (`-0.5%`).
pub const DRIFT_RATIO_MIN: f64 = 0.995;

/// Upper bound on the dynamic QPC drift compensation resampling ratio (`+0.5%`).
pub const DRIFT_RATIO_MAX: f64 = 1.005;

/// Default per-source jitter-buffer pre-roll target in milliseconds (30 ms = 1440 frames @ 48 kHz).
pub const JITTER_TARGET_MS: u32 = 30;

/// Default per-source jitter-buffer high-water ceiling in milliseconds (65 ms = 3120 frames @ 48 kHz).
pub const JITTER_HIGH_WATER_MS: u32 = 65;

/// Maximum sliding-window duration in microseconds for continuous QPC clock-drift measurement (2 s).
pub const DRIFT_WINDOW_MAX_US: i64 = 2_000_000;

/// Minimum inter-packet silence gap in microseconds that re-anchors the QPC drift window (50 ms).
pub const DRIFT_GAP_MIN_REANCHOR_US: i64 = 50_000;

/// Linear region knee threshold for [`soft_clip`]. Signals within `[-0.95, 0.95]` pass through
/// bit-transparently with zero harmonic distortion; peaks above `0.95` saturate smoothly via
/// `tanh` into `[-1.0, 1.0]`.
const SOFT_CLIP_KNEE: f32 = 0.95;

/// Hysteresis factor for closing the microphone noise gate (~3 dB below open threshold).
const NOISE_GATE_HYSTERESIS: f32 = 0.707_106_77;

/// Exponential smoothing factor for drift ratio updates to avoid audible pitch wobble.
const DRIFT_SLEW_ALPHA: f64 = 0.25;

/// Deadband in stereo frames around `SourceJitterBuffer::target_frames` where queue-depth
/// steering stays idle (~2.7 ms at 48 kHz) to prevent pitch wobble on normal sawtooth cycles.
const QUEUE_DEPTH_DEADBAND_FRAMES: f64 = 128.0;

/// Converts decibels (`dB`) to a linear amplitude gain multiplier (`10^(db / 20)`).
///
/// Non-finite values and values at or below `-120.0 dB` map cleanly to `0.0`.
#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() || db <= -120.0 {
        return 0.0;
    }
    10.0_f32.powf(db / 20.0)
}

/// Applies C1-continuous soft clipping bounded strictly within `[-1.0, 1.0]`.
///
/// - Non-finite inputs (`NaN`, `±inf`) are sanitized to `0.0`.
/// - Values with `|x| <= 0.95` pass through unchanged (unity transparency).
/// - Values with `|x| > 0.95` compress smoothly toward `±1.0` using `tanh`.
#[inline]
pub fn soft_clip(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    let abs = sample.abs();
    if abs <= SOFT_CLIP_KNEE {
        return sample;
    }
    let headroom = 1.0 - SOFT_CLIP_KNEE;
    let shaped = SOFT_CLIP_KNEE + headroom * ((abs - SOFT_CLIP_KNEE) / headroom).tanh();
    (sample.signum() * shaped).clamp(-1.0, 1.0)
}

/// One source's captured stereo `f32` PCM block delivered to [`AudioTrackMixer::mix_block`].
#[derive(Debug, Clone, PartialEq)]
pub struct SourcePcmBlock {
    /// Zero-based index matching [`AudioConfig::sources`].
    pub source_index: usize,
    /// Interleaved stereo float32 samples (`L0, R0, L1, R1, ...`).
    pub samples: Vec<f32>,
    /// Indicates that the capture source is currently disconnected, invalidated, or
    /// reconnecting; the mixer treats the block as `0.0` silence without stalling.
    pub disconnected: bool,
}

/// One mixed stereo output block emitted for an active track (`0..6`).
#[derive(Debug, Clone, PartialEq)]
pub struct MixedTrackPcm {
    /// Zero-based track index (`0..6`).
    pub track_index: u8,
    /// Monotonic presentation timestamp for the start of this block.
    pub pts_us: ClockUs,
    /// Interleaved stereo float32 samples (`block_frames * 2`), strictly bounded in `[-1.0, 1.0]`.
    pub samples: Vec<f32>,
}

/// Simple stateful stereo noise gate with hysteresis, smooth hold frames, and click-free
/// attack/release ramps.
#[derive(Debug, Clone)]
struct NoiseGateState {
    open_threshold: f32,
    close_threshold: f32,
    hold_frames: usize,
    attack_step: f32,
    release_step: f32,
    is_open: bool,
    hold_remaining: usize,
    envelope: f32,
}

impl NoiseGateState {
    fn new(threshold_db: f32, sample_rate: u32) -> Self {
        let open_threshold = db_to_linear(threshold_db);
        let close_threshold = open_threshold * NOISE_GATE_HYSTERESIS;
        let sr = sample_rate.max(1) as usize;
        // 100 ms hold prevents clipping word tails during brief pauses.
        let hold_frames = (sr / 10).max(1);
        // ~2 ms attack (96 frames @ 48 kHz) opens cleanly without clicks.
        let attack_frames = (sr / 500).max(1) as f32;
        // ~50 ms release (2400 frames @ 48 kHz) fades out smoothly.
        let release_frames = (sr / 20).max(1) as f32;

        Self {
            open_threshold,
            close_threshold,
            hold_frames,
            attack_step: 1.0 / attack_frames,
            release_step: 1.0 / release_frames,
            is_open: false,
            hold_remaining: 0,
            envelope: 0.0,
        }
    }

    #[inline]
    fn process_frame(&mut self, l: f32, r: f32) -> (f32, f32) {
        let level = l.abs().max(r.abs());
        if level >= self.open_threshold {
            self.is_open = true;
            self.hold_remaining = self.hold_frames;
        } else if self.is_open {
            if level >= self.close_threshold {
                self.hold_remaining = self.hold_frames;
            } else if self.hold_remaining > 0 {
                self.hold_remaining -= 1;
            } else {
                self.is_open = false;
            }
        }

        if self.is_open {
            self.envelope = (self.envelope + self.attack_step).min(1.0);
        } else {
            self.envelope = (self.envelope - self.release_step).max(0.0);
        }

        (l * self.envelope, r * self.envelope)
    }

    fn advance_silence(&mut self, frames: usize) {
        for _ in 0..frames {
            let _ = self.process_frame(0.0, 0.0);
        }
    }
}

#[derive(Debug, Clone)]
struct MixerSourceState {
    is_microphone: bool,
    linear_gain: f32,
    muted: bool,
    tracks: [bool; MAX_AUDIO_TRACKS],
    noise_gate: Option<NoiseGateState>,
}

/// Multi-source, up-to-6-track stereo audio mixer implementing Retrace's SingleMix and
/// MultiTrack routing matrix.
#[derive(Debug, Clone)]
pub struct AudioTrackMixer {
    mode: AudioMode,
    codec: AudioCodec,
    sample_rate: u32,
    bitrate_kbps: u32,
    block_frames: usize,
    track_names: [String; MAX_AUDIO_TRACKS],
    sources: Vec<MixerSourceState>,
    active_tracks: Vec<u8>,
}

impl AudioTrackMixer {
    /// Creates a new mixer configured from `cfg` using the default 1024-frame AAC block size.
    pub fn new(cfg: &AudioConfig) -> Self {
        Self::with_block_frames(cfg, AAC_FRAME_SAMPLES)
    }

    /// Creates a new mixer configured from `cfg` with a custom per-block stereo frame count.
    pub fn with_block_frames(cfg: &AudioConfig, block_frames: usize) -> Self {
        let sample_rate = if cfg.sample_rate == 0 {
            MIXER_SAMPLE_RATE
        } else {
            cfg.sample_rate
        };
        let block_frames = block_frames.max(1);

        let sources: Vec<MixerSourceState> = cfg
            .sources
            .iter()
            .map(|src| {
                let (is_microphone, noise_gate) = match src {
                    AudioSourceConfig::Microphone { noise_gate_db, .. } => (
                        true,
                        noise_gate_db.map(|db| NoiseGateState::new(db, sample_rate)),
                    ),
                    AudioSourceConfig::DesktopLoopback { .. }
                    | AudioSourceConfig::AppProcessInclude { .. } => (false, None),
                };
                MixerSourceState {
                    is_microphone,
                    linear_gain: db_to_linear(src.gain_db()),
                    muted: src.muted(),
                    tracks: *src.tracks(),
                    noise_gate,
                }
            })
            .collect();

        let active_tracks = compute_active_tracks(cfg.mode, &sources);

        Self {
            mode: cfg.mode,
            codec: cfg.codec,
            sample_rate,
            bitrate_kbps: cfg.bitrate_kbps,
            block_frames,
            track_names: cfg.track_names.clone(),
            sources,
            active_tracks,
        }
    }

    /// Returns the number of stereo frames produced per mixed block (default `1024`).
    #[inline]
    pub const fn block_frames(&self) -> usize {
        self.block_frames
    }

    /// Returns the number of interleaved `f32` samples produced per mixed block (`block_frames * 2`).
    #[inline]
    pub const fn block_len(&self) -> usize {
        self.block_frames * (MIXER_CHANNELS as usize)
    }

    /// Returns the mixer's operating sample rate in Hz.
    #[inline]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Returns the sorted list of zero-based active track indices (`0..6`).
    #[inline]
    pub fn active_track_indices(&self) -> &[u8] {
        &self.active_tracks
    }

    /// Builds [`AudioTrackMetadata`] descriptors for all active tracks in ascending index order.
    pub fn active_track_metadata(&self) -> Vec<AudioTrackMetadata> {
        let extradata: Arc<[u8]> = match self.codec {
            AudioCodec::Aac => Arc::from(build_aac_lc_audio_specific_config(
                self.sample_rate,
                MIXER_CHANNELS,
            )),
            AudioCodec::Opus => Arc::from([]),
        };

        self.active_tracks
            .iter()
            .map(|&track_index| {
                let raw_name = &self.track_names[track_index as usize];
                let name = if raw_name.trim().is_empty() {
                    format!("Track {}", track_index + 1)
                } else {
                    raw_name.clone()
                };
                AudioTrackMetadata {
                    track_index,
                    name,
                    codec: self.codec,
                    sample_rate: self.sample_rate,
                    channels: MIXER_CHANNELS,
                    bitrate_kbps: self.bitrate_kbps,
                    extradata: Arc::clone(&extradata),
                }
            })
            .collect()
    }

    /// Sets the mute state of all configured microphone sources without altering active tracks.
    pub fn set_mic_muted(&mut self, muted: bool) {
        for src in &mut self.sources {
            if src.is_microphone {
                src.muted = muted;
            }
        }
    }

    /// Sets the mute state of a specific source by index. Out-of-bounds indices are ignored.
    pub fn set_source_muted(&mut self, source_index: usize, muted: bool) {
        if let Some(src) = self.sources.get_mut(source_index) {
            src.muted = muted;
        }
    }

    /// Updates a specific source's gain in decibels. Out-of-bounds indices are ignored.
    pub fn set_source_gain_db(&mut self, source_index: usize, gain_db: f32) {
        if let Some(src) = self.sources.get_mut(source_index) {
            src.linear_gain = db_to_linear(gain_db);
        }
    }

    /// Mixes one synchronized time slice (`block_pts_us`) across all configured sources into
    /// one [`MixedTrackPcm`] per active track.
    ///
    /// - In [`AudioMode::SingleMix`], all sources sum into Track 0.
    /// - In [`AudioMode::MultiTrack`], each source sums into every active track marked `true`
    ///   in its `[bool; 6]` routing matrix.
    /// - Sources that are muted, marked `disconnected: true`, omitted from `inputs`, or provide
    ///   fewer than `block_len()` samples cleanly contribute `0.0` silence without stalling or
    ///   shortening any output track.
    pub fn mix_block(
        &mut self,
        inputs: &[SourcePcmBlock],
        block_pts_us: ClockUs,
    ) -> Vec<MixedTrackPcm> {
        if self.active_tracks.is_empty() {
            return Vec::new();
        }

        let block_len = self.block_len();
        let mut accumulators: Vec<Vec<f32>> = self
            .active_tracks
            .iter()
            .map(|_| vec![0.0_f32; block_len])
            .collect();

        for (src_idx, src) in self.sources.iter_mut().enumerate() {
            let matched = inputs.iter().find(|b| b.source_index == src_idx);

            let samples = match matched {
                Some(block) if !block.disconnected && !src.muted => block.samples.as_slice(),
                _ => {
                    // Advance noise gate state smoothly during silence/disconnect/mute.
                    if let Some(gate) = src.noise_gate.as_mut() {
                        gate.advance_silence(self.block_frames);
                    }
                    continue;
                }
            };

            // Determine which accumulator slots this source feeds.
            let mut target_slots = [false; MAX_AUDIO_TRACKS];
            let mut has_target = false;
            match self.mode {
                AudioMode::SingleMix => {
                    target_slots[0] = true;
                    has_target = true;
                }
                AudioMode::MultiTrack => {
                    for (slot_idx, &track_idx) in self.active_tracks.iter().enumerate() {
                        if src.tracks[track_idx as usize] {
                            target_slots[slot_idx] = true;
                            has_target = true;
                        }
                    }
                }
            }

            if !has_target {
                if let Some(gate) = src.noise_gate.as_mut() {
                    gate.advance_silence(self.block_frames);
                }
                continue;
            }

            let gain = src.linear_gain;
            let available_frames = samples.len() / (MIXER_CHANNELS as usize);

            for frame in 0..self.block_frames {
                let (mut l, mut r) = if frame < available_frames {
                    let base = frame * 2;
                    let raw_l = samples[base];
                    let raw_r = samples[base + 1];
                    (
                        if raw_l.is_finite() { raw_l } else { 0.0 },
                        if raw_r.is_finite() { raw_r } else { 0.0 },
                    )
                } else {
                    (0.0, 0.0)
                };

                if let Some(gate) = src.noise_gate.as_mut() {
                    (l, r) = gate.process_frame(l, r);
                }

                l *= gain;
                r *= gain;

                if l == 0.0 && r == 0.0 {
                    continue;
                }

                let base = frame * 2;
                for (slot_idx, acc) in accumulators.iter_mut().enumerate() {
                    if target_slots[slot_idx] {
                        acc[base] += l;
                        acc[base + 1] += r;
                    }
                }
            }
        }

        self.active_tracks
            .iter()
            .copied()
            .zip(accumulators)
            .map(|(track_index, mut samples)| {
                for s in &mut samples {
                    *s = soft_clip(*s);
                }
                MixedTrackPcm {
                    track_index,
                    pts_us: block_pts_us,
                    samples,
                }
            })
            .collect()
    }
}

fn compute_active_tracks(mode: AudioMode, sources: &[MixerSourceState]) -> Vec<u8> {
    if sources.is_empty() {
        return Vec::new();
    }
    match mode {
        AudioMode::SingleMix => vec![0],
        AudioMode::MultiTrack => (0..MAX_AUDIO_TRACKS)
            .filter(|&t| sources.iter().any(|s| s.tracks[t]))
            .map(|t| t as u8)
            .collect(),
    }
}

/// Tracks monotonic QPC elapsed time against observed audio sample frames and resamples
/// interleaved stereo `f32` audio with a drift ratio strictly bounded within
/// `0.995..=1.005` (`±0.5%`).
///
/// Combines:
/// - A bounded sliding QPC window ([`DRIFT_WINDOW_MAX_US`] = 2 s) with a tight silence-gap
///   re-anchor threshold (`max(packet_duration_us * 3, 50_000)` us) so short 50–240 ms WASAPI
///   loopback pauses between game sounds or voice utterances never pin the drift ratio.
/// - Optional [`SourceJitterBuffer`] queue-depth error steering so post-spike backlog drains
///   smoothly back to target without ratcheting A/V latency.
/// - Base sample-rate conversion (for example `44.1 kHz -> 48 kHz` or `96 kHz -> 48 kHz`) in
///   the same boundary-continuous linear interpolation pass.
#[derive(Debug, Clone)]
pub struct DriftCompensator {
    input_sample_rate: u32,
    output_sample_rate: u32,
    drift_ratio: f64,
    phase: f64,
    prev_frame: [f32; 2],
    has_prev: bool,
    clock_window: VecDeque<(ClockUs, u64)>,
    window_total_frames: u64,
    last_packet_qpc: Option<ClockUs>,
}

impl DriftCompensator {
    /// Creates a compensator for a source already matching the target sample rate
    /// (typically `48_000` Hz).
    pub fn new(sample_rate_hz: u32) -> Self {
        Self::with_sample_rates(sample_rate_hz, sample_rate_hz)
    }

    /// Creates a compensator that converts `input_sample_rate_hz` into `output_sample_rate_hz`
    /// while applying dynamic QPC clock drift correction bounded to `±0.5%`.
    pub fn with_sample_rates(input_sample_rate_hz: u32, output_sample_rate_hz: u32) -> Self {
        Self {
            input_sample_rate: input_sample_rate_hz.max(1),
            output_sample_rate: output_sample_rate_hz.max(1),
            drift_ratio: 1.0,
            phase: 0.0,
            prev_frame: [0.0, 0.0],
            has_prev: false,
            clock_window: VecDeque::with_capacity(256),
            window_total_frames: 0,
            last_packet_qpc: None,
        }
    }

    /// Computes the tight silence-gap re-anchor threshold in microseconds for a WASAPI packet
    /// carrying `packet_frames` at `input_sample_rate_hz`:
    /// `max(packet_duration_us * 3, DRIFT_GAP_MIN_REANCHOR_US)`.
    #[inline]
    pub const fn gap_reanchor_threshold_us(packet_frames: u32, input_sample_rate_hz: u32) -> i64 {
        let sr = if input_sample_rate_hz == 0 {
            MIXER_SAMPLE_RATE as u64
        } else {
            input_sample_rate_hz as u64
        };
        let pkt_us = (packet_frames as u64).saturating_mul(1_000_000) / sr;
        let triple = pkt_us.saturating_mul(3);
        if triple > DRIFT_GAP_MIN_REANCHOR_US as u64 {
            triple as i64
        } else {
            DRIFT_GAP_MIN_REANCHOR_US
        }
    }

    /// Returns the current dynamic drift correction factor (strictly within `0.995..=1.005`).
    #[inline]
    pub const fn drift_ratio(&self) -> f64 {
        self.drift_ratio
    }

    /// Returns the effective input frames consumed per output frame produced
    /// (`(input_sample_rate / output_sample_rate) * drift_ratio`).
    #[inline]
    pub fn effective_step(&self) -> f64 {
        (f64::from(self.input_sample_rate) / f64::from(self.output_sample_rate)) * self.drift_ratio
    }

    /// Updates the dynamic drift ratio by comparing monotonic QPC elapsed microseconds
    /// (`qpc_elapsed_us`) against total observed input sample frames (`observed_input_frames`).
    ///
    /// Returns the updated drift ratio, strictly bounded within
    /// [`DRIFT_RATIO_MIN`]..=[`DRIFT_RATIO_MAX`] (`0.995..=1.005`).
    pub fn update_clock(&mut self, qpc_elapsed_us: i64, observed_input_frames: u64) -> f64 {
        if qpc_elapsed_us <= 0 {
            return self.drift_ratio;
        }
        let expected_frames = (qpc_elapsed_us as f64) * f64::from(self.input_sample_rate)
            / (ClockUs::MICROS_PER_SEC as f64);
        // Stabilize startup jitter with a 100 ms effective floor denominator.
        let denom = expected_frames.max(f64::from(self.input_sample_rate) * 0.1);
        let err_ratio = (observed_input_frames as f64 - expected_frames) / denom;
        let target = (1.0 + err_ratio).clamp(DRIFT_RATIO_MIN, DRIFT_RATIO_MAX);

        self.drift_ratio = (self.drift_ratio * (1.0 - DRIFT_SLEW_ALPHA)
            + target * DRIFT_SLEW_ALPHA)
            .clamp(DRIFT_RATIO_MIN, DRIFT_RATIO_MAX);
        self.drift_ratio
    }

    /// Gently steers the dynamic drift ratio (within `±0.5%`) from a [`SourceJitterBuffer`]
    /// queue-depth error (`smoothed_depth_frames - target_frames`).
    ///
    /// Positive error (excess backlog) nudges `drift_ratio > 1.0` to drain backlog smoothly;
    /// negative error (thin headroom) nudges `drift_ratio < 1.0` to rebuild margin.
    pub fn update_from_queue_depth(&mut self, queue_depth_error_frames: f64) -> f64 {
        let queue_offset =
            Self::queue_error_to_ratio_offset(queue_depth_error_frames, self.output_sample_rate);
        let target = (1.0 + queue_offset).clamp(DRIFT_RATIO_MIN, DRIFT_RATIO_MAX);
        self.drift_ratio = (self.drift_ratio * (1.0 - DRIFT_SLEW_ALPHA)
            + target * DRIFT_SLEW_ALPHA)
            .clamp(DRIFT_RATIO_MIN, DRIFT_RATIO_MAX);
        self.drift_ratio
    }

    /// Records one captured WASAPI packet arriving at monotonic QPC timestamp `now_qpc`,
    /// updating the bounded 2-second sliding drift window and optional jitter-buffer queue
    /// steering while re-anchoring cleanly across silence gaps (`> max(3 * pkt_us, 50 ms)`)
    /// or `AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY`.
    ///
    /// Returns the updated drift ratio strictly bounded within
    /// [`DRIFT_RATIO_MIN`]..=[`DRIFT_RATIO_MAX`].
    pub fn observe_packet(
        &mut self,
        now_qpc: ClockUs,
        packet_frames: u32,
        discontinuity: bool,
        queue_depth_error_frames: f64,
    ) -> f64 {
        if packet_frames == 0 {
            return self.drift_ratio;
        }

        let reanchor_us = Self::gap_reanchor_threshold_us(packet_frames, self.input_sample_rate);
        let gap_exceeded = self.last_packet_qpc.is_some_and(|prev| {
            let delta = now_qpc.0.saturating_sub(prev.0);
            delta < 0 || delta > reanchor_us
        });

        if self.clock_window.is_empty() || gap_exceeded || discontinuity {
            self.clock_window.clear();
            self.clock_window.push_back((now_qpc, 0));
            self.window_total_frames = 0;
            self.last_packet_qpc = Some(now_qpc);
            return self.update_from_queue_depth(queue_depth_error_frames);
        }

        let frames_u64 = u64::from(packet_frames);
        self.clock_window.push_back((now_qpc, frames_u64));
        self.window_total_frames = self.window_total_frames.saturating_add(frames_u64);
        self.last_packet_qpc = Some(now_qpc);

        // Keep window bounded to DRIFT_WINDOW_MAX_US (2 s) so transient jitter ages out cleanly.
        while self.clock_window.len() > 2
            && now_qpc.0.saturating_sub(self.clock_window[1].0.0) >= DRIFT_WINDOW_MAX_US
        {
            self.clock_window.pop_front();
            if let Some(new_anchor) = self.clock_window.front_mut() {
                self.window_total_frames = self.window_total_frames.saturating_sub(new_anchor.1);
                new_anchor.1 = 0;
            }
        }

        let clock_err_ratio = if let Some(&(anchor_qpc, _)) = self.clock_window.front() {
            let elapsed_us = now_qpc.0.saturating_sub(anchor_qpc.0);
            if elapsed_us > 0 {
                let expected = (elapsed_us as f64) * f64::from(self.input_sample_rate)
                    / (ClockUs::MICROS_PER_SEC as f64);
                // 250 ms floor denominator damps single-packet OS scheduling jitter.
                let denom = expected.max(f64::from(self.input_sample_rate) * 0.25);
                ((self.window_total_frames as f64 - expected) / denom).clamp(-0.005, 0.005)
            } else {
                0.0
            }
        } else {
            0.0
        };

        let queue_offset =
            Self::queue_error_to_ratio_offset(queue_depth_error_frames, self.output_sample_rate);
        let target = (1.0 + clock_err_ratio + queue_offset).clamp(DRIFT_RATIO_MIN, DRIFT_RATIO_MAX);
        self.drift_ratio = (self.drift_ratio * (1.0 - DRIFT_SLEW_ALPHA)
            + target * DRIFT_SLEW_ALPHA)
            .clamp(DRIFT_RATIO_MIN, DRIFT_RATIO_MAX);
        self.drift_ratio
    }

    #[inline]
    fn queue_error_to_ratio_offset(depth_error_frames: f64, output_sample_rate: u32) -> f64 {
        if !depth_error_frames.is_finite() {
            return 0.0;
        }
        let abs_err = depth_error_frames.abs();
        if abs_err <= QUEUE_DEPTH_DEADBAND_FRAMES {
            return 0.0;
        }
        let excess = (abs_err - QUEUE_DEPTH_DEADBAND_FRAMES).copysign(depth_error_frames);
        // Smoothly steer excess backlog back to target within ±0.5% over ~0.5 s horizon.
        let horizon_frames = f64::from(output_sample_rate.max(1)) * 0.5;
        (excess / horizon_frames).clamp(-0.005, 0.005)
    }

    /// Resamples one interleaved stereo `f32` block seamlessly across consecutive calls
    /// without boundary discontinuities.
    pub fn resample_stereo(&mut self, interleaved_stereo: &[f32]) -> Vec<f32> {
        let frames = interleaved_stereo.len() / 2;
        if frames == 0 {
            return Vec::new();
        }

        let step = self.effective_step();
        let last_idx_f = (frames - 1) as f64;
        let estimated_out_frames = ((frames as f64) / step).ceil() as usize + 2;
        let mut out = Vec::with_capacity(estimated_out_frames * 2);

        while self.phase <= last_idx_f {
            let (l, r) = if self.phase < 0.0 {
                let t = (self.phase + 1.0).clamp(0.0, 1.0) as f32;
                let a = if self.has_prev {
                    self.prev_frame
                } else {
                    [interleaved_stereo[0], interleaved_stereo[1]]
                };
                let b = [interleaved_stereo[0], interleaved_stereo[1]];
                (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t)
            } else {
                let idx = self.phase.floor() as usize;
                let t = (self.phase - idx as f64) as f32;
                let base = idx * 2;
                if idx + 1 < frames && t > 0.0 {
                    let a0 = interleaved_stereo[base];
                    let a1 = interleaved_stereo[base + 1];
                    let b0 = interleaved_stereo[base + 2];
                    let b1 = interleaved_stereo[base + 3];
                    (a0 + (b0 - a0) * t, a1 + (b1 - a1) * t)
                } else {
                    (interleaved_stereo[base], interleaved_stereo[base + 1])
                }
            };
            out.push(l);
            out.push(r);
            self.phase += step;
        }

        let last_base = (frames - 1) * 2;
        self.prev_frame = [
            interleaved_stereo[last_base],
            interleaved_stereo[last_base + 1],
        ];
        self.has_prev = true;
        self.phase -= frames as f64;
        out
    }

    /// Resets drift ratio, sliding clock window, and interpolation phase (e.g. after a device
    /// hot-swap or reconnect).
    pub fn reset(&mut self) {
        self.drift_ratio = 1.0;
        self.phase = 0.0;
        self.prev_frame = [0.0, 0.0];
        self.has_prev = false;
        self.clock_window.clear();
        self.window_total_frames = 0;
        self.last_packet_qpc = None;
    }
}

/// What the mixing thread does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockTick {
    /// The current block is not complete yet.
    Wait(Duration),
    /// Mix the block that starts at `start`.
    Mix {
        start: ClockUs,
        /// The block does not follow the previous one: the computer slept in between.
        after_gap: bool,
    },
}

/// Real-time schedule of the mixed audio blocks, on the clock the video uses.
///
/// A short stall is caught up block by block, so the sound has no hole. After a long one, such as
/// sleep, there is nothing to catch up on and the schedule goes on from the current time.
#[derive(Debug, Clone)]
pub struct BlockClock {
    origin_us: ClockUs,
    next_block: u64,
    block_frames: u64,
    sample_rate: u64,
}

impl BlockClock {
    const MAX_CATCH_UP_US: i64 = 5 * ClockUs::MICROS_PER_SEC;

    /// Starts a schedule whose first block begins at `now`.
    pub fn new(now: ClockUs, block_frames: usize, sample_rate: u32) -> Self {
        Self {
            origin_us: now,
            next_block: 0,
            block_frames: block_frames.max(1) as u64,
            sample_rate: u64::from(sample_rate.max(1)),
        }
    }

    /// Returns the block that is due at `now`, or how long to wait for it.
    pub fn next_tick(&mut self, now: ClockUs) -> BlockTick {
        let due = self.block_start(self.next_block + 1);
        if now < due {
            return BlockTick::Wait(Duration::from_micros((due.0 - now.0) as u64));
        }
        let after_gap = now.0 - due.0 > Self::MAX_CATCH_UP_US;
        if after_gap {
            let block_us = due.0 - self.block_start(self.next_block).0;
            self.origin_us = ClockUs(now.0 - block_us);
            self.next_block = 0;
        }
        let start = self.block_start(self.next_block);
        self.next_block += 1;
        BlockTick::Mix { start, after_gap }
    }

    fn block_start(&self, block: u64) -> ClockUs {
        let offset_us =
            block * self.block_frames * ClockUs::MICROS_PER_SEC as u64 / self.sample_rate;
        self.origin_us.saturating_add(ClockUs(offset_us as i64))
    }
}

/// Platform-independent per-source jitter buffer with pre-roll and anti-ratchet backlog control.
///
/// Decouples asynchronous WASAPI capture pushes (typically 10 ms / 480 frames) from the mixer's
/// fixed 1024-frame (21.33 ms) pull cadence:
/// - **Pre-roll (`buffering` state):** After connect, reconnect, or underrun, holds incoming
///   samples until at least `target_frames` (~30 ms = 1440 frames @ 48 kHz) are buffered while
///   emitting clean silence blocks — eliminating partial-block startup/reconnect dropout clicks.
/// - **Anti-ratchet queue control:** Tracks time-averaged midpoint queue depth relative to
///   `target_frames` so [`DriftCompensator`] smoothly drains transient backlog within `±0.5%`,
///   and trims oldest stereo frames if backlog ever exceeds `high_water_frames` (~65 ms = 3120
///   frames @ 48 kHz) so A/V latency can never ratchet upward.
#[derive(Debug, Clone)]
pub struct SourceJitterBuffer {
    block_frames: usize,
    target_frames: usize,
    high_water_frames: usize,
    samples: VecDeque<f32>,
    connected: bool,
    buffering: bool,
    smoothed_depth_frames: f64,
    stale_preroll_ticks: u8,
}

impl SourceJitterBuffer {
    /// Creates a new jitter buffer for `sample_rate` Hz and `block_frames` stereo frames per
    /// mixer pull (default 1024 frames), targeting [`JITTER_TARGET_MS`] (30 ms) pre-roll and
    /// [`JITTER_HIGH_WATER_MS`] (65 ms) hard backlog ceiling.
    pub fn new(sample_rate: u32, block_frames: usize) -> Self {
        let sr = sample_rate.max(1) as usize;
        let block_frames = block_frames.max(1);
        let target_frames =
            ((sr * (JITTER_TARGET_MS as usize)) / 1000).max(block_frames + block_frames / 3);
        let high_water_frames =
            ((sr * (JITTER_HIGH_WATER_MS as usize)) / 1000).max(target_frames + block_frames);
        Self::with_bounds(block_frames, target_frames, high_water_frames)
    }

    /// Creates a jitter buffer with explicit frame bounds (useful for custom latencies or tests).
    pub fn with_bounds(
        block_frames: usize,
        target_frames: usize,
        high_water_frames: usize,
    ) -> Self {
        let block_frames = block_frames.max(1);
        let target_frames = target_frames.max(block_frames);
        let high_water_frames = high_water_frames.max(target_frames + block_frames);
        Self {
            block_frames,
            target_frames,
            high_water_frames,
            samples: VecDeque::with_capacity(high_water_frames * usize::from(MIXER_CHANNELS)),
            connected: false,
            buffering: true,
            smoothed_depth_frames: target_frames as f64,
            stale_preroll_ticks: 0,
        }
    }

    /// Returns the pre-roll / steady-state target depth in stereo frames.
    #[inline]
    pub const fn target_frames(&self) -> usize {
        self.target_frames
    }

    /// Returns the high-water backlog ceiling in stereo frames above which oldest samples are trimmed.
    #[inline]
    pub const fn high_water_frames(&self) -> usize {
        self.high_water_frames
    }

    /// Returns the current number of queued stereo frames.
    #[inline]
    pub fn queued_frames(&self) -> usize {
        self.samples.len() / usize::from(MIXER_CHANNELS)
    }

    /// Returns `true` while the buffer is accumulating pre-roll frames before draining full blocks.
    #[inline]
    pub const fn is_buffering(&self) -> bool {
        self.buffering
    }

    /// Returns `true` if the underlying capture source is currently marked connected.
    #[inline]
    pub const fn is_connected(&self) -> bool {
        self.connected
    }

    /// Returns the EMA-smoothed steady-state midpoint queue depth in stereo frames.
    #[inline]
    pub const fn smoothed_depth_frames(&self) -> f64 {
        self.smoothed_depth_frames
    }

    /// Returns the signed queue-depth error in stereo frames (`smoothed_depth - target_frames`)
    /// for feeding [`DriftCompensator::observe_packet`] / [`DriftCompensator::update_from_queue_depth`].
    ///
    /// Returns `0.0` while disconnected or still pre-rolling so startup never distorts drift ratio.
    #[inline]
    pub fn queue_depth_error_frames(&self) -> f64 {
        if !self.connected || self.buffering {
            return 0.0;
        }
        self.smoothed_depth_frames - (self.target_frames as f64)
    }

    /// Updates connection state. Both disconnect and fresh connect enter `buffering = true`
    /// cleanly with an empty queue so startup/reconnect always pre-rolls before draining.
    pub fn set_connected(&mut self, connected: bool) {
        let changed = self.connected != connected;
        self.connected = connected;
        if !connected || changed {
            self.samples.clear();
            self.buffering = true;
            self.smoothed_depth_frames = self.target_frames as f64;
            self.stale_preroll_ticks = 0;
        }
    }

    /// Pushes interleaved stereo `f32` samples from the capture producer into the jitter buffer.
    ///
    /// Preserves stereo L/R alignment, transitions out of pre-roll once `queued_frames >=
    /// target_frames`, and trims oldest stereo frames down to target headroom if queue depth
    /// exceeds `high_water_frames`. Returns the number of stereo frames trimmed (usually `0`).
    pub fn push_stereo(&mut self, interleaved_stereo: &[f32]) -> usize {
        let even_len = interleaved_stereo.len() & !1;
        if even_len == 0 {
            return 0;
        }

        self.samples
            .extend(interleaved_stereo[..even_len].iter().copied());
        self.stale_preroll_ticks = 0;

        if self.buffering && self.queued_frames() >= self.target_frames {
            self.buffering = false;
            self.smoothed_depth_frames = self.target_frames as f64;
        }

        let current_frames = self.queued_frames();
        if current_frames > self.high_water_frames {
            // Trim oldest stereo frames down to target + half-block headroom so the next pull
            // lands right on steady-state midpoint without risking an immediate underrun.
            let trim_target =
                (self.target_frames + self.block_frames / 2).min(self.high_water_frames);
            let drop_frames = current_frames.saturating_sub(trim_target);
            let drop_samples = (drop_frames * usize::from(MIXER_CHANNELS)).min(self.samples.len());
            self.samples.drain(..drop_samples);
            self.smoothed_depth_frames = self.target_frames as f64;
            return drop_frames;
        }

        0
    }

    /// Pulls one synchronized [`SourcePcmBlock`] for the mixer tick (`block_frames` stereo frames).
    ///
    /// - When disconnected: returns `disconnected: true` with empty samples.
    /// - While pre-rolling (`buffering == true`): returns clean silence (`samples: Vec::new()`,
    ///   `disconnected: false`) without draining partial samples.
    /// - On active underrun (`queued_frames < block_frames`): re-enters `buffering = true` and
    ///   emits clean silence instead of draining a partial block with a tail dropout click.
    /// - Otherwise: drains an exact full `block_frames * 2` stereo block and updates smoothed
    ///   midpoint depth for anti-ratchet drift control.
    pub fn pop_block(&mut self, source_index: usize) -> SourcePcmBlock {
        if !self.connected {
            return SourcePcmBlock {
                source_index,
                samples: Vec::new(),
                disconnected: true,
            };
        }

        if self.buffering {
            if self.queued_frames() >= self.target_frames {
                self.buffering = false;
                self.smoothed_depth_frames = self.target_frames as f64;
                self.stale_preroll_ticks = 0;
            } else {
                if !self.samples.is_empty() {
                    self.stale_preroll_ticks = self.stale_preroll_ticks.saturating_add(1);
                    // Discard abandoned sub-preroll fragments if loopback stayed silent for ~85ms.
                    if self.stale_preroll_ticks >= 4 {
                        self.samples.clear();
                        self.stale_preroll_ticks = 0;
                    }
                }
                return SourcePcmBlock {
                    source_index,
                    samples: Vec::new(),
                    disconnected: false,
                };
            }
        }

        let pre_pop_frames = self.queued_frames();
        if pre_pop_frames < self.block_frames {
            // Clean underrun transition: re-enter pre-roll instead of emitting a partial-block click.
            self.buffering = true;
            self.smoothed_depth_frames = self.target_frames as f64;
            self.stale_preroll_ticks = 0;
            return SourcePcmBlock {
                source_index,
                samples: Vec::new(),
                disconnected: false,
            };
        }

        let block_len = self.block_frames * usize::from(MIXER_CHANNELS);
        let mut out = Vec::with_capacity(block_len);
        for _ in 0..block_len {
            if let Some(s) = self.samples.pop_front() {
                out.push(s);
            }
        }

        // Track time-averaged midpoint queue depth across the push/pull sawtooth cycle.
        let midpoint_frames = (pre_pop_frames as f64) - (self.block_frames as f64) * 0.5;
        self.smoothed_depth_frames = self.smoothed_depth_frames * 0.85 + midpoint_frames * 0.15;

        SourcePcmBlock {
            source_index,
            samples: out,
            disconnected: false,
        }
    }
}
