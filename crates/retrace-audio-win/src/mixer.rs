//! Platform-independent 6-track OBS-style audio mixer and QPC drift compensator.
//!
//! Operates on interleaved stereo 48 kHz `f32` audio blocks (default 1024 stereo frames =
//! 2048 interleaved samples matching one AAC-LC frame). Supports both [`AudioMode::SingleMix`]
//! (all configured sources summed into Track 0) and [`AudioMode::MultiTrack`] (up to 6
//! independent stereo tracks routed through each source's `[bool; 6]` matrix).
//!
//! Disconnected, muted, or short/missing source blocks never stall or truncate active output
//! tracks — missing samples are seamlessly replaced with `0.0` silence.

use std::sync::Arc;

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

/// Linear region knee threshold for [`soft_clip`]. Signals within `[-0.95, 0.95]` pass through
/// bit-transparently with zero harmonic distortion; peaks above `0.95` saturate smoothly via
/// `tanh` into `[-1.0, 1.0]`.
const SOFT_CLIP_KNEE: f32 = 0.95;

/// Hysteresis factor for closing the microphone noise gate (~3 dB below open threshold).
const NOISE_GATE_HYSTERESIS: f32 = 0.707_106_77;

/// Exponential smoothing factor for drift ratio updates to avoid audible pitch wobble.
const DRIFT_SLEW_ALPHA: f64 = 0.25;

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
/// OBS-style MultiTrack routing matrix.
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
/// Also supports base sample-rate conversion (for example `44.1 kHz -> 48 kHz` or
/// `96 kHz -> 48 kHz`) in the same boundary-continuous linear interpolation pass so audio
/// streams maintain zero clicks across consecutive blocks.
#[derive(Debug, Clone)]
pub struct DriftCompensator {
    input_sample_rate: u32,
    output_sample_rate: u32,
    drift_ratio: f64,
    phase: f64,
    prev_frame: [f32; 2],
    has_prev: bool,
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

    /// Resets drift ratio and interpolation phase (e.g. after a device hot-swap or reconnect).
    pub fn reset(&mut self) {
        self.drift_ratio = 1.0;
        self.phase = 0.0;
        self.prev_frame = [0.0, 0.0];
        self.has_prev = false;
    }
}
