//! WASAPI multi-source audio capture manager, endpoint enumeration, arbitrary PCM format
//! normalization, default-device hot-swap (`IMMNotificationClient`), and `AudioCapturePipeline`
//! implementation.
//!
//! Pure PCM format conversion ([`convert_pcm_bytes_to_stereo_f32`]) and audio configuration
//! validation ([`validate_audio_capture_config`]) compile on all platforms for native Linux TDD.
//! `enumerate_audio_devices`, `qpc_now_us`, `WasapiCaptureManager`, and its alias
//! `WasapiAudioPipeline` are gated behind `#[cfg(windows)]`.

use std::f32::consts::FRAC_1_SQRT_2;
use std::time::Duration;

use retrace_config::{AudioConfig, AudioSourceConfig};
use retrace_core::{AudioCodec, RetraceError};

use crate::mixer::soft_clip;

/// Raw PCM sample encoding delivered by a WASAPI shared-mode audio endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PcmSampleFormat {
    /// 32-bit IEEE 754 floating-point samples (`-1.0..=1.0`).
    F32,
    /// 16-bit signed little-endian integer samples.
    I16,
    /// 24-bit signed little-endian tightly packed (3 bytes per sample).
    I24Packed,
    /// 24-bit valid samples left-aligned inside a 32-bit container (4 bytes per sample).
    I24In32,
    /// 32-bit signed little-endian integer samples.
    I32,
}

impl PcmSampleFormat {
    /// Returns the number of bytes occupied by a single channel sample in this format.
    #[inline]
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::I16 => 2,
            Self::I24Packed => 3,
            Self::F32 | Self::I24In32 | Self::I32 => 4,
        }
    }
}

/// Converts raw little-endian PCM bytes (`1`, `2`, `4`, `6`, `8`, or `N` channels in
/// `I16` / `I24Packed` / `I24In32` / `I32` / `F32`) into interleaved stereo `f32` samples.
///
/// - **Mono (1 ch):** duplicates the single channel identically to Left and Right.
/// - **Stereo (2 ch):** copies Left and Right directly.
/// - **Surround (5.1 / 7.1 / multi-channel):** applies ITU-R BS.775 stereo downmixing
///   (`L = FL + 0.7071*FC + 0.7071*BL (+ 0.7071*SL)`,
///   `R = FR + 0.7071*FC + 0.7071*BR (+ 0.7071*SR)`), ignoring LFE (channel 3) to prevent
///   clipping distortion and applying [`soft_clip`] on downmixed outputs.
pub fn convert_pcm_bytes_to_stereo_f32(
    raw: &[u8],
    format: PcmSampleFormat,
    channels: u16,
) -> Vec<f32> {
    let ch = usize::from(channels);
    if ch == 0 || raw.is_empty() {
        return Vec::new();
    }

    let bps = format.bytes_per_sample();
    let frame_bytes = ch.saturating_mul(bps);
    if frame_bytes == 0 || raw.len() < frame_bytes {
        return Vec::new();
    }

    let frames = raw.len() / frame_bytes;
    let mut out = Vec::with_capacity(frames * 2);

    for frame_chunk in raw.chunks_exact(frame_bytes) {
        let sample_at = |channel_idx: usize| -> f32 {
            let offset = channel_idx * bps;
            decode_single_sample(&frame_chunk[offset..offset + bps], format)
        };

        let (l, r) = match ch {
            1 => {
                let mono = sample_at(0);
                (mono, mono)
            }
            2 => (sample_at(0), sample_at(1)),
            3 => {
                // L, R, C
                let c = sample_at(2) * FRAC_1_SQRT_2;
                (soft_clip(sample_at(0) + c), soft_clip(sample_at(1) + c))
            }
            4 => {
                // Quad: FL, FR, BL, BR
                let l = sample_at(0) + sample_at(2) * FRAC_1_SQRT_2;
                let r = sample_at(1) + sample_at(3) * FRAC_1_SQRT_2;
                (soft_clip(l), soft_clip(r))
            }
            5 => {
                // FL, FR, FC, BL, BR
                let c = sample_at(2) * FRAC_1_SQRT_2;
                let l = sample_at(0) + c + sample_at(3) * FRAC_1_SQRT_2;
                let r = sample_at(1) + c + sample_at(4) * FRAC_1_SQRT_2;
                (soft_clip(l), soft_clip(r))
            }
            6 | 7 => {
                // 5.1: FL(0), FR(1), FC(2), LFE(3), BL(4), BR(5)
                let c = sample_at(2) * FRAC_1_SQRT_2;
                let l = sample_at(0) + c + sample_at(4) * FRAC_1_SQRT_2;
                let r = sample_at(1) + c + sample_at(5) * FRAC_1_SQRT_2;
                (soft_clip(l), soft_clip(r))
            }
            _ => {
                // 7.1+: FL(0), FR(1), FC(2), LFE(3), BL(4), BR(5), SL(6), SR(7)
                let c = sample_at(2) * FRAC_1_SQRT_2;
                let l =
                    sample_at(0) + c + sample_at(4) * FRAC_1_SQRT_2 + sample_at(6) * FRAC_1_SQRT_2;
                let r =
                    sample_at(1) + c + sample_at(5) * FRAC_1_SQRT_2 + sample_at(7) * FRAC_1_SQRT_2;
                (soft_clip(l), soft_clip(r))
            }
        };

        out.push(l);
        out.push(r);
    }

    out
}

#[inline]
fn decode_single_sample(bytes: &[u8], format: PcmSampleFormat) -> f32 {
    match format {
        PcmSampleFormat::F32 => {
            let v = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            if v.is_finite() { v } else { 0.0 }
        }
        PcmSampleFormat::I16 => {
            let v = i16::from_le_bytes([bytes[0], bytes[1]]);
            f32::from(v) / 32_768.0
        }
        PcmSampleFormat::I24Packed => {
            // Sign-extend 24-bit signed little-endian integer into i32 by shifting into high 24 bits.
            let raw = (i32::from(bytes[0]) << 8)
                | (i32::from(bytes[1]) << 16)
                | (i32::from(bytes[2]) << 24);
            (raw >> 8) as f32 / 8_388_608.0
        }
        PcmSampleFormat::I24In32 | PcmSampleFormat::I32 => {
            let v = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            (v as f64 / 2_147_483_648.0) as f32
        }
    }
}

/// Time until a sound device is tried again after `failures` failed attempts in a row. A new or
/// changed device ends the wait early, so a missing one need not be looked for all the time.
pub fn reconnect_wait(failures: u32) -> Duration {
    Duration::from_millis(250 << failures.saturating_sub(1).min(4))
}

/// Validates an [`AudioConfig`] before starting the WASAPI capture and encoding pipeline.
///
/// Enforces:
/// - Supported sample rate (`44_100` or `48_000` Hz)
/// - Supported V1 audio codec ([`AudioCodec::Aac`])
/// - At most 1 [`AudioSourceConfig::DesktopLoopback`] specifying `exclude_process_name`
/// - Non-blank process names on `AppProcessInclude` and `exclude_process_name`
pub fn validate_audio_capture_config(cfg: &AudioConfig) -> Result<(), RetraceError> {
    if cfg.sample_rate != 48_000 && cfg.sample_rate != 44_100 {
        return Err(RetraceError::Config(format!(
            "unsupported audio sample_rate {} (expected 48000 or 44100 Hz)",
            cfg.sample_rate
        )));
    }

    if cfg.codec != AudioCodec::Aac {
        return Err(RetraceError::Unsupported(format!(
            "audio codec {} is not yet supported by retrace-audio-win (use AudioCodec::Aac)",
            cfg.codec
        )));
    }

    let mut excluded_desktop_count = 0usize;
    for (idx, source) in cfg.sources.iter().enumerate() {
        match source {
            AudioSourceConfig::DesktopLoopback {
                exclude_process_name: Some(name),
                ..
            } => {
                if name.trim().is_empty() {
                    return Err(RetraceError::Config(format!(
                        "audio.sources[{idx}].exclude_process_name must not be blank"
                    )));
                }
                excluded_desktop_count += 1;
            }
            AudioSourceConfig::AppProcessInclude { process_name, .. }
                if process_name.trim().is_empty() =>
            {
                return Err(RetraceError::Config(format!(
                    "audio.sources[{idx}].process_name must not be empty"
                )));
            }
            _ => {}
        }
    }

    if excluded_desktop_count > 1 {
        return Err(RetraceError::Config(format!(
            "at most 1 DesktopLoopback source may specify exclude_process_name \
             (found {excluded_desktop_count})"
        )));
    }

    Ok(())
}

#[cfg(windows)]
mod win_impl {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use retrace_config::{AudioConfig, AudioSourceConfig};
    use retrace_core::{
        AudioCapturePipeline, AudioDeviceInfo, AudioTrackMetadata, ClockUs, EncodedAudioPacket,
        RetraceError,
    };
    use wasapi::{
        AudioCaptureClient, AudioClient, DeviceEnumerator, DeviceEventCallbacks, Direction, Handle,
        Role, SampleType, StreamMode, WasapiError, WaveFormat,
    };
    use windows::Win32::Foundation::{E_INVALIDARG, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Media::Audio::{
        AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_RESOURCES_INVALIDATED,
        AUDCLNT_E_SERVICE_NOT_RUNNING,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

    use super::reconnect_wait;
    use crate::aac_encoder::AacTrackEncoder;
    use crate::mixer::{
        AAC_FRAME_SAMPLES, AudioTrackMixer, BlockClock, BlockTick, DriftCompensator,
        MIXER_CHANNELS, SourceJitterBuffer, SourcePcmBlock,
    };
    use crate::os_gate::supports_process_loopback;
    use crate::process_loopback::{
        ProcessLoopbackMode, activate_process_loopback_client, find_process_id_by_name,
    };
    use crate::wasapi_capture::{
        PcmSampleFormat, convert_pcm_bytes_to_stereo_f32, validate_audio_capture_config,
    };

    /// Maximum buffered encoded audio packets retained before dropping oldest if caller stalls.
    const MAX_QUEUED_AUDIO_PACKETS: usize = 16_384;

    /// Shared-mode WASAPI capture buffer duration in 100-ns units (100 ms = 5x headroom over
    /// `WASAPI_EVENT_WAIT_MS` with zero latency penalty in shared mode).
    const WASAPI_SHARED_BUFFER_HNS: i64 = 1_000_000;

    /// Wait timeout on WASAPI event handles so silent loopback streams never block shutdown or
    /// default-device hot-swap checks.
    const WASAPI_EVENT_WAIT_MS: u32 = 20;

    /// The same while nothing plays. Sound that starts again ends the wait at once.
    const WASAPI_SILENT_WAIT_MS: u32 = 50;

    /// Sleep interval used when falling back to `StreamMode::PollingShared`.
    const WASAPI_POLLING_SLEEP_MS: u32 = 5;

    /// Blocks in a row (about a second) an encoder may reject before the pipeline gives up.
    const MAX_FAILED_BLOCKS: u32 = 47;

    /// A stream that ends sooner than this counts as a failed attempt.
    const STABLE_STREAM: Duration = Duration::from_secs(5);

    /// Interval for polling target process launch/exit in process loopback sources.
    const PROCESS_POLL_INTERVAL: Duration = Duration::from_millis(500);

    /// RAII guard for COM multi-threaded apartment initialization on worker threads.
    struct ComMtaGuard {
        should_uninit: bool,
    }

    impl ComMtaGuard {
        fn enter() -> Result<Self, RetraceError> {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                // Thread is already COM-initialized (e.g. STA on a UI/test thread); do not uninit.
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                Err(RetraceError::Audio(format!(
                    "CoInitializeEx(COINIT_MULTITHREADED) failed: {hr:?}"
                )))
            }
        }
    }

    impl Drop for ComMtaGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    /// Returns the current monotonic Windows QueryPerformanceCounter (QPC) timestamp in
    /// microseconds, matching `retrace_capture_win::qpc_now_us()` for exact A/V clock alignment.
    pub fn qpc_now_us() -> ClockUs {
        let mut freq = 0i64;
        let mut count = 0i64;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut freq);
            let _ = QueryPerformanceCounter(&mut count);
        }
        if freq <= 0 {
            return ClockUs::ZERO;
        }
        let micros = (i128::from(count) * i128::from(ClockUs::MICROS_PER_SEC)) / i128::from(freq);
        ClockUs(micros.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
    }

    /// Enumerates all active Windows WASAPI audio render (output) and capture (input) endpoints
    /// via `IMMDeviceEnumerator`, marking the current system default output and input devices.
    pub fn enumerate_audio_devices() -> Result<Vec<AudioDeviceInfo>, RetraceError> {
        let _com = ComMtaGuard::enter()?;
        let enumerator = DeviceEnumerator::new()
            .map_err(|e| RetraceError::Audio(format!("DeviceEnumerator::new failed: {e}")))?;

        let mut devices = Vec::new();
        for (direction, is_input) in [(Direction::Render, false), (Direction::Capture, true)] {
            let default_id = enumerator
                .get_default_device(direction)
                .ok()
                .and_then(|dev| dev.get_id().ok());

            let Ok(collection) = enumerator.get_device_collection(direction) else {
                continue;
            };
            let count = collection.get_nbr_devices().unwrap_or(0);
            for idx in 0..count {
                let Ok(dev) = collection.get_device_at_index(idx) else {
                    continue;
                };
                let Ok(id) = dev.get_id() else {
                    continue;
                };
                let name = dev
                    .get_friendlyname()
                    .or_else(|_| dev.get_description())
                    .unwrap_or_else(|_| id.clone());
                let is_default = default_id.as_deref() == Some(id.as_str());
                devices.push(AudioDeviceInfo {
                    id,
                    name,
                    is_input,
                    is_default,
                });
            }
        }

        Ok(devices)
    }

    fn detect_pcm_format(wavefmt: &WaveFormat) -> Result<PcmSampleFormat, RetraceError> {
        let subformat = wavefmt
            .get_subformat()
            .map_err(|e| RetraceError::Audio(format!("unsupported WASAPI mix subformat: {e}")))?;
        let container_bits = wavefmt.get_bitspersample();
        let valid_bits = wavefmt.get_validbitspersample();
        match (subformat, container_bits, valid_bits) {
            (SampleType::Float, 32, _) => Ok(PcmSampleFormat::F32),
            (SampleType::Int, 16, _) => Ok(PcmSampleFormat::I16),
            (SampleType::Int, 24, _) => Ok(PcmSampleFormat::I24Packed),
            (SampleType::Int, 32, 24) => Ok(PcmSampleFormat::I24In32),
            (SampleType::Int, 32, _) => Ok(PcmSampleFormat::I32),
            _ => Err(RetraceError::Audio(format!(
                "unsupported WASAPI PCM format: subformat={subformat:?}, bits={container_bits}, valid={valid_bits}"
            ))),
        }
    }

    fn is_device_invalidated_error(err: &WasapiError) -> bool {
        if let WasapiError::Windows(win_err) = err {
            let code = win_err.code();
            return code == AUDCLNT_E_DEVICE_INVALIDATED
                || code == AUDCLNT_E_SERVICE_NOT_RUNNING
                || code == AUDCLNT_E_RESOURCES_INVALIDATED;
        }
        false
    }

    fn is_invalid_arg_error(err: &WasapiError) -> bool {
        matches!(err, WasapiError::Windows(win_err) if win_err.code() == E_INVALIDARG)
    }

    /// Thread-safe per-source jitter-buffered channel bridging a WASAPI capture worker thread
    /// and the QPC-paced mixer thread.
    struct SourceChannel {
        inner: Mutex<SourceJitterBuffer>,
    }

    impl SourceChannel {
        fn new(sample_rate: u32) -> Self {
            Self {
                inner: Mutex::new(SourceJitterBuffer::new(sample_rate, AAC_FRAME_SAMPLES)),
            }
        }

        fn set_connected(&self, connected: bool) {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.set_connected(connected);
        }

        fn push_samples(&self, samples: &[f32]) {
            if samples.is_empty() {
                return;
            }
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let trimmed = guard.push_stereo(samples);
            if trimmed > 0 {
                tracing::debug!(
                    trimmed_frames = trimmed,
                    "trimmed excess audio jitter backlog above high-water ceiling"
                );
            }
        }

        fn queue_depth_error_frames(&self) -> f64 {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.queue_depth_error_frames()
        }

        fn pop_block(&self, source_index: usize) -> SourcePcmBlock {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.pop_block(source_index)
        }
    }

    /// RAII wrapper around an initialized WASAPI capture session enforcing safe Win32
    /// teardown ordering on normal exit, reconnect, early `continue`, and unwind:
    /// 1. `Drop::drop` stops the active stream (if started).
    /// 2. `capture_client` (`IAudioCaptureClient`) drops first.
    /// 3. `audio_client` (`IAudioClient`) drops second (detaching any registered event handle).
    /// 4. `h_event` (`wasapi::Handle` -> `CloseHandle`) drops LAST, ensuring the Win32 event
    ///    handle stays valid until `IAudioClient` is completely released.
    struct ActiveWasapiCapture {
        capture_client: AudioCaptureClient,
        audio_client: AudioClient,
        h_event: Option<Handle>,
        started: bool,
    }

    impl ActiveWasapiCapture {
        fn initialize(
            audio_client: AudioClient,
            is_event_driven: bool,
        ) -> Result<Self, WasapiError> {
            // Intermediate guard ensures `audio_client` still drops BEFORE `h_event` even if
            // `get_audiocaptureclient()` fails after `set_get_eventhandle()` succeeds.
            struct EventHandleGuard {
                audio_client: AudioClient,
                h_event: Option<Handle>,
            }

            let h_event = if is_event_driven {
                Some(audio_client.set_get_eventhandle()?)
            } else {
                None
            };
            let guard = EventHandleGuard {
                audio_client,
                h_event,
            };
            let capture_client = guard.audio_client.get_audiocaptureclient()?;
            Ok(Self {
                capture_client,
                audio_client: guard.audio_client,
                h_event: guard.h_event,
                started: false,
            })
        }

        fn start(&mut self) -> Result<(), WasapiError> {
            self.audio_client.start_stream()?;
            self.started = true;
            Ok(())
        }

        #[inline]
        fn capture_client(&self) -> &AudioCaptureClient {
            &self.capture_client
        }

        fn wait_for_packets(&self, timeout_ms: u32) {
            if let Some(ref ev) = self.h_event {
                let _ = ev.wait_for_event(timeout_ms);
            } else {
                thread::sleep(Duration::from_millis(u64::from(
                    timeout_ms.min(WASAPI_POLLING_SLEEP_MS),
                )));
            }
        }
    }

    impl Drop for ActiveWasapiCapture {
        fn drop(&mut self) {
            if self.started {
                let _ = self.audio_client.stop_stream();
                self.started = false;
            }
            // Fields then drop strictly in declaration order:
            // capture_client -> audio_client -> h_event.
        }
    }

    struct DeviceGenerations {
        render_default_gen: AtomicU64,
        capture_default_gen: AtomicU64,
        device_state_gen: AtomicU64,
    }

    impl DeviceGenerations {
        fn new() -> Self {
            Self {
                render_default_gen: AtomicU64::new(0),
                capture_default_gen: AtomicU64::new(0),
                device_state_gen: AtomicU64::new(0),
            }
        }

        /// Changes whenever Windows reports anything about the sound devices.
        fn total(&self) -> u64 {
            [
                &self.render_default_gen,
                &self.capture_default_gen,
                &self.device_state_gen,
            ]
            .map(|counter| counter.load(Ordering::Acquire))
            .iter()
            .sum()
        }
    }

    enum OpenedCaptureStream {
        Device {
            client: AudioClient,
            wavefmt: WaveFormat,
            format: PcmSampleFormat,
            is_event_driven: bool,
            follows_default_render: bool,
            follows_default_capture: bool,
            /// When `DesktopLoopback` requested `exclude_process_name` on Build 20348+ but
            /// the excluded app wasn't running yet, track it so we hot-switch once it launches.
            pending_exclude_process: Option<String>,
        },
        ProcessLoopback {
            client: AudioClient,
            wavefmt: WaveFormat,
            format: PcmSampleFormat,
            is_event_driven: bool,
            target_process_name: String,
            target_pid: u32,
        },
    }

    fn open_device_capture_client(
        enumerator: &DeviceEnumerator,
        direction: Direction,
        device_id: Option<&str>,
    ) -> Result<(AudioClient, WaveFormat, PcmSampleFormat, bool), RetraceError> {
        let device = match device_id {
            Some(id) if !id.trim().is_empty() => enumerator
                .get_device(id)
                .map_err(|e| RetraceError::Audio(format!("WASAPI get_device({id}) failed: {e}")))?,
            _ => enumerator.get_default_device(direction).map_err(|e| {
                RetraceError::Audio(format!(
                    "WASAPI get_default_device({direction:?}) failed: {e}"
                ))
            })?,
        };

        let mut client = device
            .get_iaudioclient()
            .map_err(|e| RetraceError::Audio(format!("Device::get_iaudioclient failed: {e}")))?;
        let wavefmt = client
            .get_mixformat()
            .map_err(|e| RetraceError::Audio(format!("AudioClient::get_mixformat failed: {e}")))?;
        let pcm_format = detect_pcm_format(&wavefmt)?;

        // Shared event-driven mode on the device's native mix format with a 100 ms buffer
        // (zero latency penalty in shared mode; 5x overrun headroom over the 20 ms wait).
        // For Direction::Render devices, initialize_client(..., Direction::Capture, ...)
        // automatically adds AUDCLNT_STREAMFLAGS_LOOPBACK.
        let events_mode = StreamMode::EventsShared {
            autoconvert: false,
            buffer_duration_hns: WASAPI_SHARED_BUFFER_HNS,
        };
        match client.initialize_client(&wavefmt, Direction::Capture, events_mode, None) {
            Ok(()) => Ok((client, wavefmt, pcm_format, true)),
            Err(err) if is_invalid_arg_error(&err) => {
                tracing::debug!(
                    ?direction,
                    %err,
                    "WASAPI EventsShared returned E_INVALIDARG; falling back to PollingShared"
                );
                // Re-activate a clean IAudioClient before retrying Initialize in PollingShared.
                drop(client);
                let mut poll_client = device.get_iaudioclient().map_err(|e| {
                    RetraceError::Audio(format!("Device::get_iaudioclient(polling) failed: {e}"))
                })?;
                let poll_mode = StreamMode::PollingShared {
                    autoconvert: false,
                    buffer_duration_hns: WASAPI_SHARED_BUFFER_HNS,
                };
                poll_client
                    .initialize_client(&wavefmt, Direction::Capture, poll_mode, None)
                    .map_err(|e| {
                        RetraceError::Audio(format!(
                            "AudioClient::initialize_client(PollingShared) failed: {e}"
                        ))
                    })?;
                Ok((poll_client, wavefmt, pcm_format, false))
            }
            Err(err) => Err(RetraceError::Audio(format!(
                "AudioClient::initialize_client failed: {err}"
            ))),
        }
    }

    fn open_process_loopback_stream(
        pid: u32,
        mode: ProcessLoopbackMode,
        target_sample_rate: u32,
    ) -> Result<(AudioClient, WaveFormat, PcmSampleFormat, bool), RetraceError> {
        let mut client = activate_process_loopback_client(pid, mode)?;
        let desired_fmt = WaveFormat::new(
            32,
            32,
            SampleType::Float,
            target_sample_rate as usize,
            usize::from(MIXER_CHANNELS),
            None,
        );
        // Process loopback virtual endpoints require explicit WaveFormat and Shared Capture mode.
        let stream_mode = StreamMode::EventsShared {
            autoconvert: true,
            buffer_duration_hns: WASAPI_SHARED_BUFFER_HNS,
        };
        if let Err(err) =
            client.initialize_client(&desired_fmt, Direction::Capture, stream_mode, None)
        {
            tracing::debug!(
                pid,
                ?mode,
                %err,
                "process loopback initialize_client(EventsShared, autoconvert=true) failed; retrying"
            );
            drop(client);
            let mut retry_client = activate_process_loopback_client(pid, mode)?;
            if let Err(retry_err) = retry_client.initialize_client(
                &desired_fmt,
                Direction::Capture,
                StreamMode::EventsShared {
                    autoconvert: false,
                    buffer_duration_hns: WASAPI_SHARED_BUFFER_HNS,
                },
                None,
            ) {
                if is_invalid_arg_error(&retry_err) {
                    tracing::debug!(
                        pid,
                        ?mode,
                        %retry_err,
                        "process loopback EventsShared returned E_INVALIDARG; falling back to PollingShared"
                    );
                    drop(retry_client);
                    let mut poll_client = activate_process_loopback_client(pid, mode)?;
                    poll_client
                        .initialize_client(
                            &desired_fmt,
                            Direction::Capture,
                            StreamMode::PollingShared {
                                autoconvert: true,
                                buffer_duration_hns: WASAPI_SHARED_BUFFER_HNS,
                            },
                            None,
                        )
                        .map_err(|e| {
                            RetraceError::Audio(format!(
                                "process loopback initialize_client(PollingShared) failed (pid={pid}): {e}"
                            ))
                        })?;
                    return Ok((poll_client, desired_fmt, PcmSampleFormat::F32, false));
                }
                return Err(RetraceError::Audio(format!(
                    "process loopback initialize_client failed (pid={pid}): {retry_err}"
                )));
            }
            return Ok((retry_client, desired_fmt, PcmSampleFormat::F32, true));
        }
        Ok((client, desired_fmt, PcmSampleFormat::F32, true))
    }

    fn open_source_stream(
        enumerator: &DeviceEnumerator,
        source: &AudioSourceConfig,
        target_sample_rate: u32,
        process_loopback_ok: bool,
    ) -> Result<Option<OpenedCaptureStream>, RetraceError> {
        match source {
            AudioSourceConfig::DesktopLoopback {
                device_id,
                exclude_process_name,
                ..
            } => {
                if let Some(proc_name) = exclude_process_name {
                    if process_loopback_ok {
                        if let Some(pid) = find_process_id_by_name(proc_name)? {
                            let (client, wavefmt, format, is_event_driven) =
                                open_process_loopback_stream(
                                    pid,
                                    ProcessLoopbackMode::ExcludeTree,
                                    target_sample_rate,
                                )?;
                            return Ok(Some(OpenedCaptureStream::ProcessLoopback {
                                client,
                                wavefmt,
                                format,
                                is_event_driven,
                                target_process_name: proc_name.clone(),
                                target_pid: pid,
                            }));
                        }
                        // Excluded app is not running yet -> capture standard desktop loopback
                        // and monitor for launch so we hot-switch automatically.
                        let (client, wavefmt, format, is_event_driven) =
                            open_device_capture_client(
                                enumerator,
                                Direction::Render,
                                device_id.as_deref(),
                            )?;
                        return Ok(Some(OpenedCaptureStream::Device {
                            client,
                            wavefmt,
                            format,
                            is_event_driven,
                            follows_default_render: device_id.is_none(),
                            follows_default_capture: false,
                            pending_exclude_process: Some(proc_name.clone()),
                        }));
                    }
                    tracing::warn!(
                        process = proc_name,
                        "WASAPI Process Loopback unsupported on this Windows build; \
                         capturing full Desktop Loopback without process exclusion"
                    );
                }

                let (client, wavefmt, format, is_event_driven) = open_device_capture_client(
                    enumerator,
                    Direction::Render,
                    device_id.as_deref(),
                )?;
                Ok(Some(OpenedCaptureStream::Device {
                    client,
                    wavefmt,
                    format,
                    is_event_driven,
                    follows_default_render: device_id.is_none(),
                    follows_default_capture: false,
                    pending_exclude_process: None,
                }))
            }
            AudioSourceConfig::Microphone { device_id, .. } => {
                let (client, wavefmt, format, is_event_driven) = open_device_capture_client(
                    enumerator,
                    Direction::Capture,
                    device_id.as_deref(),
                )?;
                Ok(Some(OpenedCaptureStream::Device {
                    client,
                    wavefmt,
                    format,
                    is_event_driven,
                    follows_default_render: false,
                    follows_default_capture: device_id.is_none(),
                    pending_exclude_process: None,
                }))
            }
            AudioSourceConfig::AppProcessInclude { process_name, .. } => {
                if !process_loopback_ok {
                    return Ok(None);
                }
                let Some(pid) = find_process_id_by_name(process_name)? else {
                    return Ok(None);
                };
                let (client, wavefmt, format, is_event_driven) = open_process_loopback_stream(
                    pid,
                    ProcessLoopbackMode::IncludeTree,
                    target_sample_rate,
                )?;
                Ok(Some(OpenedCaptureStream::ProcessLoopback {
                    client,
                    wavefmt,
                    format,
                    is_event_driven,
                    target_process_name: process_name.clone(),
                    target_pid: pid,
                }))
            }
        }
    }

    fn sleep_interruptible(
        duration: Duration,
        stop_flag: &AtomicBool,
        gens: &DeviceGenerations,
        seen_gen: u64,
    ) {
        let end = Instant::now() + duration;
        while !stop_flag.load(Ordering::Acquire) {
            if gens.total() != seen_gen {
                break;
            }
            let Some(rem) = end.checked_duration_since(Instant::now()) else {
                break;
            };
            thread::sleep(rem.min(Duration::from_millis(50)));
        }
    }

    fn run_source_capture_worker(
        source_index: usize,
        source: AudioSourceConfig,
        target_sample_rate: u32,
        channel: Arc<SourceChannel>,
        gens: Arc<DeviceGenerations>,
        stop_flag: Arc<AtomicBool>,
    ) -> Result<(), RetraceError> {
        let _com = ComMtaGuard::enter()?;

        let process_loopback_ok = supports_process_loopback();
        if !process_loopback_ok && matches!(source, AudioSourceConfig::AppProcessInclude { .. }) {
            tracing::warn!(
                source_index,
                "AppProcessInclude source disabled: host OS is below Windows 10 Build 20348"
            );
            channel.set_connected(false);
            return Ok(());
        }

        let enumerator = DeviceEnumerator::new()
            .map_err(|e| RetraceError::Audio(format!("DeviceEnumerator::new failed: {e}")))?;

        let mut raw_buf = Vec::<u8>::new();
        let mut failures = 0u32;

        while !stop_flag.load(Ordering::Acquire) {
            let render_gen_at_open = gens.render_default_gen.load(Ordering::Acquire);
            let capture_gen_at_open = gens.capture_default_gen.load(Ordering::Acquire);
            let gen_at_open = gens.total();

            let opened = match open_source_stream(
                &enumerator,
                &source,
                target_sample_rate,
                process_loopback_ok,
            ) {
                Ok(Some(stream)) => stream,
                Ok(None) => {
                    channel.set_connected(false);
                    sleep_interruptible(PROCESS_POLL_INTERVAL, &stop_flag, &gens, gen_at_open);
                    continue;
                }
                Err(err) => {
                    failures = failures.saturating_add(1);
                    tracing::debug!(source_index, %err, "WASAPI open source failed; retrying");
                    channel.set_connected(false);
                    sleep_interruptible(reconnect_wait(failures), &stop_flag, &gens, gen_at_open);
                    continue;
                }
            };

            let (
                audio_client,
                wavefmt,
                pcm_format,
                is_event_driven,
                follows_default_render,
                follows_default_capture,
                pending_exclude_process,
                process_watch,
            ) = match opened {
                OpenedCaptureStream::Device {
                    client,
                    wavefmt,
                    format,
                    is_event_driven,
                    follows_default_render,
                    follows_default_capture,
                    pending_exclude_process,
                } => (
                    client,
                    wavefmt,
                    format,
                    is_event_driven,
                    follows_default_render,
                    follows_default_capture,
                    pending_exclude_process,
                    None,
                ),
                OpenedCaptureStream::ProcessLoopback {
                    client,
                    wavefmt,
                    format,
                    is_event_driven,
                    target_process_name,
                    target_pid,
                } => (
                    client,
                    wavefmt,
                    format,
                    is_event_driven,
                    false,
                    false,
                    None,
                    Some((target_process_name, target_pid)),
                ),
            };

            let mut active = match ActiveWasapiCapture::initialize(audio_client, is_event_driven) {
                Ok(cap) => cap,
                Err(err) => {
                    failures = failures.saturating_add(1);
                    tracing::warn!(source_index, %err, "WASAPI capture client initialization failed");
                    channel.set_connected(false);
                    sleep_interruptible(reconnect_wait(failures), &stop_flag, &gens, gen_at_open);
                    continue;
                }
            };

            if let Err(err) = active.start() {
                failures = failures.saturating_add(1);
                tracing::warn!(source_index, %err, "WASAPI start_stream failed");
                drop(active);
                channel.set_connected(false);
                sleep_interruptible(reconnect_wait(failures), &stop_flag, &gens, gen_at_open);
                continue;
            }

            let input_rate = wavefmt.get_samplespersec();
            let input_channels = wavefmt.get_nchannels();
            let block_align = wavefmt.get_blockalign() as usize;
            let mut drift = DriftCompensator::with_sample_rates(input_rate, target_sample_rate);
            let opened_at = Instant::now();
            let mut last_process_check = opened_at;

            channel.set_connected(true);

            let mut need_reconnect = false;
            let mut wait_ms = WASAPI_EVENT_WAIT_MS;
            while !stop_flag.load(Ordering::Acquire) && !need_reconnect {
                if follows_default_render
                    && gens.render_default_gen.load(Ordering::Acquire) != render_gen_at_open
                {
                    tracing::info!(
                        source_index,
                        "default render device changed; hot-swapping loopback stream"
                    );
                    need_reconnect = true;
                    break;
                }
                if follows_default_capture
                    && gens.capture_default_gen.load(Ordering::Acquire) != capture_gen_at_open
                {
                    tracing::info!(
                        source_index,
                        "default capture device changed; hot-swapping microphone stream"
                    );
                    need_reconnect = true;
                    break;
                }

                // Periodically check whether an excluded/included process started, exited, or changed PID.
                if last_process_check.elapsed() >= PROCESS_POLL_INTERVAL {
                    last_process_check = Instant::now();
                    if let Some(ref proc_name) = pending_exclude_process
                        && find_process_id_by_name(proc_name).ok().flatten().is_some()
                    {
                        tracing::info!(
                            source_index,
                            process = proc_name,
                            "excluded app launched; switching DesktopLoopback to ExcludeTree"
                        );
                        need_reconnect = true;
                        break;
                    }
                    if let Some((ref proc_name, active_pid)) = process_watch
                        && find_process_id_by_name(proc_name).ok().flatten() != Some(active_pid)
                    {
                        tracing::info!(
                            source_index,
                            process = proc_name,
                            old_pid = active_pid,
                            "process loopback target exited or restarted; reconnecting"
                        );
                        need_reconnect = true;
                        break;
                    }
                }

                // Short timeout ensures silent loopback endpoints never block shutdown or hot-swap.
                active.wait_for_packets(wait_ms);
                wait_ms = WASAPI_SILENT_WAIT_MS;

                loop {
                    let next_frames = match active.capture_client().get_next_packet_size() {
                        Ok(Some(n)) => n,
                        Ok(None) => 0,
                        Err(err) if is_device_invalidated_error(&err) => {
                            tracing::warn!(
                                source_index,
                                %err,
                                "WASAPI endpoint invalidated; emitting silence during reconnect"
                            );
                            need_reconnect = true;
                            break;
                        }
                        Err(err) => {
                            tracing::warn!(
                                source_index,
                                %err,
                                "WASAPI get_next_packet_size failed; reconnecting"
                            );
                            need_reconnect = true;
                            break;
                        }
                    };
                    if next_frames == 0 {
                        break;
                    }

                    let needed_bytes = (next_frames as usize).saturating_mul(block_align);
                    if raw_buf.len() < needed_bytes {
                        raw_buf.resize(needed_bytes, 0);
                    }

                    match active
                        .capture_client()
                        .read_from_device(&mut raw_buf[..needed_bytes])
                    {
                        Ok((frames_read, buf_info)) => {
                            if frames_read == 0 {
                                continue;
                            }
                            wait_ms = WASAPI_EVENT_WAIT_MS;
                            let now_qpc = qpc_now_us();
                            let bytes_read = (frames_read as usize).saturating_mul(block_align);
                            let stereo_f32 = convert_pcm_bytes_to_stereo_f32(
                                &raw_buf[..bytes_read],
                                pcm_format,
                                input_channels,
                            );

                            let queue_err = channel.queue_depth_error_frames();
                            drift.observe_packet(
                                now_qpc,
                                frames_read,
                                buf_info.flags.data_discontinuity,
                                queue_err,
                            );

                            let resampled = drift.resample_stereo(&stereo_f32);
                            channel.push_samples(&resampled);
                        }
                        Err(err) if is_device_invalidated_error(&err) => {
                            tracing::warn!(
                                source_index,
                                %err,
                                "WASAPI read invalidated; emitting silence during reconnect"
                            );
                            need_reconnect = true;
                            break;
                        }
                        Err(err) => {
                            tracing::warn!(
                                source_index,
                                %err,
                                "WASAPI read_from_device failed; reconnecting"
                            );
                            need_reconnect = true;
                            break;
                        }
                    }
                }
            }

            // Explicit drop stops the stream and releases capture_client -> audio_client -> h_event
            // strictly in order before marking disconnected or sleeping for reconnect.
            drop(active);
            channel.set_connected(false);
            if need_reconnect && !stop_flag.load(Ordering::Acquire) {
                let wait = if opened_at.elapsed() >= STABLE_STREAM {
                    failures = 0;
                    Duration::from_millis(50)
                } else {
                    failures = failures.saturating_add(1);
                    reconnect_wait(failures)
                };
                sleep_interruptible(wait, &stop_flag, &gens, gens.total());
            }
        }
        Ok(())
    }

    fn run_mixer_encode_thread(
        cfg: AudioConfig,
        source_channels: Vec<Arc<SourceChannel>>,
        packet_queue: Arc<Mutex<VecDeque<EncodedAudioPacket>>>,
        mic_mute_override: Arc<AtomicI8>,
        gens: Arc<DeviceGenerations>,
        stop_flag: Arc<AtomicBool>,
        ready_tx: mpsc::SyncSender<Result<Vec<AudioTrackMetadata>, RetraceError>>,
    ) -> Result<(), RetraceError> {
        let _com = match ComMtaGuard::enter() {
            Ok(g) => g,
            Err(err) => {
                let _ = ready_tx.send(Err(err));
                return Ok(());
            }
        };

        // Keep IMMNotificationClient registration alive on this MTA thread for default-device hot-swap.
        let _notification_reg = DeviceEnumerator::new().ok().and_then(|enumerator| {
            let mut callbacks = DeviceEventCallbacks::new();
            let gens_default = Arc::clone(&gens);
            callbacks.set_default_device_callback(move |direction, role, _id| {
                // Only react to Console role changes because `get_default_device` opens `eConsole`.
                if role != Role::Console {
                    return;
                }
                match direction {
                    Direction::Render => {
                        gens_default
                            .render_default_gen
                            .fetch_add(1, Ordering::Release);
                    }
                    Direction::Capture => {
                        gens_default
                            .capture_default_gen
                            .fetch_add(1, Ordering::Release);
                    }
                }
            });
            let gens_state = Arc::clone(&gens);
            callbacks.set_device_state_callback(move |_id, _state| {
                gens_state.device_state_gen.fetch_add(1, Ordering::Release);
            });
            enumerator.register_notification_callback(callbacks).ok()
        });

        let mut mixer = AudioTrackMixer::new(&cfg);
        let mut metadata = mixer.active_track_metadata();
        let mut encoders = Vec::with_capacity(metadata.len());

        for track in &mut metadata {
            match AacTrackEncoder::new(track.track_index, track.sample_rate, track.bitrate_kbps) {
                Ok(enc) => {
                    track.extradata = enc.extradata();
                    encoders.push(enc);
                }
                Err(err) => {
                    let _ = ready_tx.send(Err(err));
                    return Ok(());
                }
            }
        }

        if ready_tx.send(Ok(metadata)).is_err() {
            return Ok(());
        }

        let mut clock = BlockClock::new(qpc_now_us(), mixer.block_frames(), mixer.sample_rate());
        let mut source_blocks = Vec::with_capacity(source_channels.len());
        let mut failed_blocks = 0u32;

        while !stop_flag.load(Ordering::Acquire) {
            // Pace cleanly on monotonic QPC so emitted audio matches real-time 48 kHz cadence.
            let (block_pts_us, after_gap) = match clock.next_tick(qpc_now_us()) {
                BlockTick::Wait(remaining) => {
                    // A block is 21 ms, so stopping never waits longer than that.
                    thread::sleep(remaining);
                    continue;
                }
                BlockTick::Mix { start, after_gap } => (start, after_gap),
            };
            if after_gap {
                tracing::info!("sound goes on after a long stall");
                restart_encoders(&mut encoders, &mixer.active_track_metadata())?;
            }

            let mic_override = mic_mute_override.load(Ordering::Acquire);
            if mic_override == 0 {
                mixer.set_mic_muted(false);
            } else if mic_override == 1 {
                mixer.set_mic_muted(true);
            }

            source_blocks.clear();
            for (idx, chan) in source_channels.iter().enumerate() {
                source_blocks.push(chan.pop_block(idx));
            }

            let mixed_tracks = mixer.mix_block(&source_blocks, block_pts_us);
            let mut failure = None;
            for (mixed, encoder) in mixed_tracks.iter().zip(encoders.iter_mut()) {
                match encoder.encode_block(mixed) {
                    Ok(packets) if !packets.is_empty() => {
                        push_encoded_packets(&packet_queue, packets);
                    }
                    Ok(_) => {}
                    Err(err) => failure = Some((mixed.track_index, err)),
                }
            }
            let Some((track_index, err)) = failure else {
                failed_blocks = 0;
                continue;
            };
            failed_blocks += 1;
            if failed_blocks == 1 {
                tracing::warn!(track_index, %err, "AAC track encoding failed");
            }
            if failed_blocks >= MAX_FAILED_BLOCKS {
                return Err(err);
            }
        }

        // Flush remaining buffered AAC frames cleanly on shutdown before RAII IMFShutdown drop.
        for encoder in &mut encoders {
            match encoder.flush() {
                Ok(packets) if !packets.is_empty() => {
                    push_encoded_packets(&packet_queue, packets);
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::debug!(
                        track_index = encoder.track_index(),
                        %err,
                        "AAC encoder flush on shutdown failed"
                    );
                }
            }
        }
        Ok(())
    }

    /// An encoder may count time by its samples, and then its packets would stay in the past
    /// after a gap. A new one starts at the time of its first block.
    fn restart_encoders(
        encoders: &mut [AacTrackEncoder],
        tracks: &[AudioTrackMetadata],
    ) -> Result<(), RetraceError> {
        for (encoder, track) in encoders.iter_mut().zip(tracks) {
            *encoder =
                AacTrackEncoder::new(track.track_index, track.sample_rate, track.bitrate_kbps)?;
        }
        Ok(())
    }

    fn push_encoded_packets(
        queue: &Mutex<VecDeque<EncodedAudioPacket>>,
        packets: Vec<EncodedAudioPacket>,
    ) {
        let mut guard = queue.lock().unwrap_or_else(|e| e.into_inner());
        for pkt in packets {
            if guard.len() >= MAX_QUEUED_AUDIO_PACKETS {
                guard.pop_front();
            }
            guard.push_back(pkt);
        }
    }

    type Worker = JoinHandle<Result<(), RetraceError>>;

    struct RunningWorkers {
        stop_flag: Arc<AtomicBool>,
        mixer_thread: Option<Worker>,
        capture_threads: Vec<Worker>,
    }

    impl RunningWorkers {
        /// Returns the error of a thread that ended by itself, which leaves its sound silent.
        fn failure(&mut self) -> Option<RetraceError> {
            let ended = self
                .mixer_thread
                .take_if(|t| t.is_finished())
                .into_iter()
                .chain(self.capture_threads.extract_if(.., |t| t.is_finished()));
            ended
                .filter_map(|thread| match thread.join() {
                    Ok(result) => result.err(),
                    Err(_) => Some(RetraceError::Audio(
                        "a sound thread stopped unexpectedly".to_string(),
                    )),
                })
                .last()
        }
    }

    /// Multi-source Windows WASAPI audio capture, 6-track mixer, and Media Foundation AAC-LC
    /// encoding pipeline implementing [`AudioCapturePipeline`].
    ///
    /// Supports:
    /// - System Output Loopback (`DesktopLoopback`) with optional single excluded process tree
    ///   (`PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE` on Windows 10 Build 20348+)
    /// - Microphone capture with optional noise gate and runtime mute hotkey control
    /// - Unlimited included per-app process trees (`AppProcessInclude` via
    ///   `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE` on Windows 10 Build 20348+)
    /// - Automatic default-device hot-swap via `IMMNotificationClient` and
    ///   `AUDCLNT_E_DEVICE_INVALIDATED` recovery emitting silence during reconnect
    /// - Arbitrary endpoint format/sample-rate conversion + bounded `±0.5%` QPC drift compensation
    pub struct WasapiCaptureManager {
        cfg: AudioConfig,
        track_metadata: Vec<AudioTrackMetadata>,
        packet_queue: Arc<Mutex<VecDeque<EncodedAudioPacket>>>,
        /// `-1` = follow initial config, `0` = unmuted override, `1` = muted override.
        mic_mute_override: Arc<AtomicI8>,
        running: Option<RunningWorkers>,
    }

    /// Alias for [`WasapiCaptureManager`] matching engine pipeline naming.
    pub type WasapiAudioPipeline = WasapiCaptureManager;

    impl WasapiCaptureManager {
        /// Creates a new stopped WASAPI capture pipeline validated against `cfg`.
        pub fn new(cfg: AudioConfig) -> Result<Self, RetraceError> {
            validate_audio_capture_config(&cfg)?;
            let mixer = AudioTrackMixer::new(&cfg);
            let track_metadata = mixer.active_track_metadata();
            Ok(Self {
                cfg,
                track_metadata,
                packet_queue: Arc::new(Mutex::new(VecDeque::new())),
                mic_mute_override: Arc::new(AtomicI8::new(-1)),
                running: None,
            })
        }

        /// Returns a reference to the immutable [`AudioConfig`] used by this pipeline.
        #[inline]
        pub fn config(&self) -> &AudioConfig {
            &self.cfg
        }
    }

    impl AudioCapturePipeline for WasapiCaptureManager {
        fn tracks(&self) -> Vec<AudioTrackMetadata> {
            self.track_metadata.clone()
        }

        fn start(&mut self) -> Result<(), RetraceError> {
            if self.running.is_some() {
                return Ok(());
            }

            let stop_flag = Arc::new(AtomicBool::new(false));
            let gens = Arc::new(DeviceGenerations::new());
            let mut source_channels = Vec::with_capacity(self.cfg.sources.len());
            for _ in &self.cfg.sources {
                source_channels.push(Arc::new(SourceChannel::new(self.cfg.sample_rate)));
            }

            let (ready_tx, ready_rx) = mpsc::sync_channel(1);
            let mixer_cfg = self.cfg.clone();
            let mixer_sources = source_channels.clone();
            let mixer_queue = Arc::clone(&self.packet_queue);
            let mixer_mic_mute = Arc::clone(&self.mic_mute_override);
            let mixer_gens = Arc::clone(&gens);
            let mixer_stop = Arc::clone(&stop_flag);

            let mixer_thread = thread::Builder::new()
                .name("retrace-audio-mixer".to_string())
                .spawn(move || {
                    run_mixer_encode_thread(
                        mixer_cfg,
                        mixer_sources,
                        mixer_queue,
                        mixer_mic_mute,
                        mixer_gens,
                        mixer_stop,
                        ready_tx,
                    )
                })
                .map_err(|e| {
                    RetraceError::Audio(format!("failed to spawn audio mixer thread: {e}"))
                })?;

            match ready_rx.recv() {
                Ok(Ok(initialized_tracks)) => {
                    self.track_metadata = initialized_tracks;
                }
                Ok(Err(err)) => {
                    stop_flag.store(true, Ordering::Release);
                    let _ = mixer_thread.join();
                    return Err(err);
                }
                Err(_) => {
                    stop_flag.store(true, Ordering::Release);
                    let _ = mixer_thread.join();
                    return Err(RetraceError::Audio(
                        "audio mixer thread terminated unexpectedly during initialization".into(),
                    ));
                }
            }

            let mut capture_threads = Vec::with_capacity(self.cfg.sources.len());
            for (idx, source) in self.cfg.sources.iter().cloned().enumerate() {
                let chan = Arc::clone(&source_channels[idx]);
                let worker_gens = Arc::clone(&gens);
                let worker_stop = Arc::clone(&stop_flag);
                let target_sr = self.cfg.sample_rate;

                match thread::Builder::new()
                    .name(format!("retrace-wasapi-src-{idx}"))
                    .spawn(move || {
                        run_source_capture_worker(
                            idx,
                            source,
                            target_sr,
                            chan,
                            worker_gens,
                            worker_stop,
                        )
                    }) {
                    Ok(handle) => capture_threads.push(handle),
                    Err(e) => {
                        stop_flag.store(true, Ordering::Release);
                        for handle in capture_threads.drain(..) {
                            let _ = handle.join();
                        }
                        let _ = mixer_thread.join();
                        return Err(RetraceError::Audio(format!(
                            "failed to spawn WASAPI capture worker {idx}: {e}"
                        )));
                    }
                }
            }

            self.running = Some(RunningWorkers {
                stop_flag,
                mixer_thread: Some(mixer_thread),
                capture_threads,
            });
            Ok(())
        }

        fn stop(&mut self) -> Result<(), RetraceError> {
            let Some(mut workers) = self.running.take() else {
                return Ok(());
            };
            workers.stop_flag.store(true, Ordering::Release);
            for handle in workers.capture_threads.drain(..) {
                let _ = handle.join();
            }
            if let Some(mixer) = workers.mixer_thread.take() {
                let _ = mixer.join();
            }
            Ok(())
        }

        fn drain_packets(&mut self) -> Result<Vec<EncodedAudioPacket>, RetraceError> {
            if let Some(err) = self.running.as_mut().and_then(RunningWorkers::failure) {
                return Err(err);
            }
            let mut guard = self.packet_queue.lock().unwrap_or_else(|e| e.into_inner());
            let mut out = Vec::with_capacity(guard.len());
            while let Some(pkt) = guard.pop_front() {
                out.push(pkt);
            }
            Ok(out)
        }

        fn set_mic_muted(&mut self, muted: bool) -> Result<(), RetraceError> {
            self.mic_mute_override
                .store(if muted { 1 } else { 0 }, Ordering::Release);
            Ok(())
        }
    }

    impl Drop for WasapiCaptureManager {
        fn drop(&mut self) {
            let _ = self.stop();
        }
    }
}

#[cfg(windows)]
pub use win_impl::{
    WasapiAudioPipeline, WasapiCaptureManager, enumerate_audio_devices, qpc_now_us,
};
