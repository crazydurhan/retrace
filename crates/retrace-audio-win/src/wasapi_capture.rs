//! WASAPI multi-source audio capture manager, endpoint enumeration, arbitrary PCM format
//! normalization, default-device hot-swap (`IMMNotificationClient`), and `AudioCapturePipeline`
//! implementation.
//!
//! Pure PCM format conversion ([`convert_pcm_bytes_to_stereo_f32`]) and audio configuration
//! validation ([`validate_audio_capture_config`]) compile on all platforms for native Linux TDD.
//! `enumerate_audio_devices`, `qpc_now_us`, `WasapiCaptureManager`, and its alias
//! `WasapiAudioPipeline` are gated behind `#[cfg(windows)]`.

use std::f32::consts::FRAC_1_SQRT_2;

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
        AudioClient, DeviceEnumerator, DeviceEventCallbacks, Direction, SampleType, StreamMode,
        WasapiError, WaveFormat,
    };
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Media::Audio::{
        AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_RESOURCES_INVALIDATED,
        AUDCLNT_E_SERVICE_NOT_RUNNING,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

    use crate::aac_encoder::AacTrackEncoder;
    use crate::mixer::{
        AAC_FRAME_SAMPLES, AudioTrackMixer, DriftCompensator, MIXER_CHANNELS, SourcePcmBlock,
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

    /// Maximum per-source PCM queue duration (~200 ms) to cap capture-to-mix latency.
    const MAX_SOURCE_QUEUE_MS: usize = 200;

    /// Wait timeout on WASAPI event handles so silent loopback streams never block shutdown or
    /// default-device hot-swap checks.
    const WASAPI_EVENT_WAIT_MS: u32 = 20;

    /// Backoff interval between device/process reconnect attempts.
    const RECONNECT_BACKOFF: Duration = Duration::from_millis(250);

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

    struct SourceChannelState {
        samples: VecDeque<f32>,
        connected: bool,
    }

    struct SourceChannel {
        inner: Mutex<SourceChannelState>,
        max_samples: usize,
    }

    impl SourceChannel {
        fn new(sample_rate: u32) -> Self {
            let max_frames = (sample_rate as usize * MAX_SOURCE_QUEUE_MS) / 1000;
            let max_samples = max_frames.max(AAC_FRAME_SAMPLES * 2) * usize::from(MIXER_CHANNELS);
            Self {
                inner: Mutex::new(SourceChannelState {
                    samples: VecDeque::with_capacity(max_samples),
                    connected: false,
                }),
                max_samples,
            }
        }

        fn set_connected(&self, connected: bool) {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.connected = connected;
            if !connected {
                guard.samples.clear();
            }
        }

        fn push_samples(&self, samples: &[f32]) {
            if samples.is_empty() {
                return;
            }
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.samples.extend(samples.iter().copied());
            if guard.samples.len() > self.max_samples {
                // Keep stereo L/R alignment by draining an even number of oldest samples.
                let excess = guard.samples.len() - self.max_samples;
                let drain_even = excess + (excess & 1);
                let to_drain = drain_even.min(guard.samples.len());
                guard.samples.drain(..to_drain);
            }
        }

        fn pop_block(&self, source_index: usize, block_len: usize) -> SourcePcmBlock {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !guard.connected && guard.samples.is_empty() {
                return SourcePcmBlock {
                    source_index,
                    samples: Vec::new(),
                    disconnected: true,
                };
            }
            let available = guard.samples.len().min(block_len);
            let available_even = available & !1;
            let mut out = Vec::with_capacity(block_len);
            for _ in 0..available_even {
                if let Some(s) = guard.samples.pop_front() {
                    out.push(s);
                }
            }
            // Tail silence padding is handled cleanly both here and by AudioTrackMixer.
            SourcePcmBlock {
                source_index,
                samples: out,
                disconnected: false,
            }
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
    }

    enum OpenedCaptureStream {
        Device {
            client: AudioClient,
            wavefmt: WaveFormat,
            format: PcmSampleFormat,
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
            target_process_name: String,
            target_pid: u32,
        },
    }

    fn open_device_capture_client(
        enumerator: &DeviceEnumerator,
        direction: Direction,
        device_id: Option<&str>,
    ) -> Result<(AudioClient, WaveFormat, PcmSampleFormat), RetraceError> {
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

        // Shared event-driven mode on the device's native mix format (20 ms buffer).
        // For Direction::Render devices, initialize_client(..., Direction::Capture, ...)
        // automatically adds AUDCLNT_STREAMFLAGS_LOOPBACK.
        let mode = StreamMode::EventsShared {
            autoconvert: false,
            buffer_duration_hns: 200_000,
        };
        client
            .initialize_client(&wavefmt, Direction::Capture, mode, None)
            .map_err(|e| {
                RetraceError::Audio(format!("AudioClient::initialize_client failed: {e}"))
            })?;

        Ok((client, wavefmt, pcm_format))
    }

    fn open_process_loopback_stream(
        pid: u32,
        mode: ProcessLoopbackMode,
        target_sample_rate: u32,
    ) -> Result<(AudioClient, WaveFormat, PcmSampleFormat), RetraceError> {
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
            buffer_duration_hns: 0,
        };
        if let Err(err) =
            client.initialize_client(&desired_fmt, Direction::Capture, stream_mode, None)
        {
            tracing::debug!(
                pid,
                ?mode,
                %err,
                "process loopback initialize_client(autoconvert=true) failed; retrying with autoconvert=false"
            );
            client
                .initialize_client(
                    &desired_fmt,
                    Direction::Capture,
                    StreamMode::EventsShared {
                        autoconvert: false,
                        buffer_duration_hns: 0,
                    },
                    None,
                )
                .map_err(|e| {
                    RetraceError::Audio(format!(
                        "process loopback initialize_client failed (pid={pid}): {e}"
                    ))
                })?;
        }
        Ok((client, desired_fmt, PcmSampleFormat::F32))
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
                            let (client, wavefmt, format) = open_process_loopback_stream(
                                pid,
                                ProcessLoopbackMode::ExcludeTree,
                                target_sample_rate,
                            )?;
                            return Ok(Some(OpenedCaptureStream::ProcessLoopback {
                                client,
                                wavefmt,
                                format,
                                target_process_name: proc_name.clone(),
                                target_pid: pid,
                            }));
                        }
                        // Excluded app is not running yet -> capture standard desktop loopback
                        // and monitor for launch so we hot-switch automatically.
                        let (client, wavefmt, format) = open_device_capture_client(
                            enumerator,
                            Direction::Render,
                            device_id.as_deref(),
                        )?;
                        return Ok(Some(OpenedCaptureStream::Device {
                            client,
                            wavefmt,
                            format,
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

                let (client, wavefmt, format) = open_device_capture_client(
                    enumerator,
                    Direction::Render,
                    device_id.as_deref(),
                )?;
                Ok(Some(OpenedCaptureStream::Device {
                    client,
                    wavefmt,
                    format,
                    follows_default_render: device_id.is_none(),
                    follows_default_capture: false,
                    pending_exclude_process: None,
                }))
            }
            AudioSourceConfig::Microphone { device_id, .. } => {
                let (client, wavefmt, format) = open_device_capture_client(
                    enumerator,
                    Direction::Capture,
                    device_id.as_deref(),
                )?;
                Ok(Some(OpenedCaptureStream::Device {
                    client,
                    wavefmt,
                    format,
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
                let (client, wavefmt, format) = open_process_loopback_stream(
                    pid,
                    ProcessLoopbackMode::IncludeTree,
                    target_sample_rate,
                )?;
                Ok(Some(OpenedCaptureStream::ProcessLoopback {
                    client,
                    wavefmt,
                    format,
                    target_process_name: process_name.clone(),
                    target_pid: pid,
                }))
            }
        }
    }

    fn sleep_interruptible(
        duration: Duration,
        stop_flag: &AtomicBool,
        state_gen: &AtomicU64,
        seen_state_gen: u64,
    ) {
        let end = Instant::now() + duration;
        while !stop_flag.load(Ordering::Acquire) {
            if state_gen.load(Ordering::Acquire) != seen_state_gen {
                break;
            }
            let Some(rem) = end.checked_duration_since(Instant::now()) else {
                break;
            };
            thread::sleep(rem.min(Duration::from_millis(25)));
        }
    }

    fn run_source_capture_worker(
        source_index: usize,
        source: AudioSourceConfig,
        target_sample_rate: u32,
        channel: Arc<SourceChannel>,
        gens: Arc<DeviceGenerations>,
        stop_flag: Arc<AtomicBool>,
    ) {
        let _com = match ComMtaGuard::enter() {
            Ok(g) => g,
            Err(err) => {
                tracing::error!(source_index, %err, "WASAPI worker COM initialization failed");
                return;
            }
        };

        let process_loopback_ok = supports_process_loopback();
        if !process_loopback_ok && matches!(source, AudioSourceConfig::AppProcessInclude { .. }) {
            tracing::warn!(
                source_index,
                "AppProcessInclude source disabled: host OS is below Windows 10 Build 20348"
            );
            channel.set_connected(false);
            return;
        }

        let enumerator = match DeviceEnumerator::new() {
            Ok(e) => e,
            Err(err) => {
                tracing::error!(source_index, %err, "DeviceEnumerator::new failed in audio worker");
                channel.set_connected(false);
                return;
            }
        };

        let mut raw_buf = Vec::<u8>::new();

        while !stop_flag.load(Ordering::Acquire) {
            let render_gen_at_open = gens.render_default_gen.load(Ordering::Acquire);
            let capture_gen_at_open = gens.capture_default_gen.load(Ordering::Acquire);
            let state_gen_at_open = gens.device_state_gen.load(Ordering::Acquire);

            let opened = match open_source_stream(
                &enumerator,
                &source,
                target_sample_rate,
                process_loopback_ok,
            ) {
                Ok(Some(stream)) => stream,
                Ok(None) => {
                    channel.set_connected(false);
                    sleep_interruptible(
                        PROCESS_POLL_INTERVAL,
                        &stop_flag,
                        &gens.device_state_gen,
                        state_gen_at_open,
                    );
                    continue;
                }
                Err(err) => {
                    tracing::debug!(source_index, %err, "WASAPI open source failed; retrying");
                    channel.set_connected(false);
                    sleep_interruptible(
                        RECONNECT_BACKOFF,
                        &stop_flag,
                        &gens.device_state_gen,
                        state_gen_at_open,
                    );
                    continue;
                }
            };

            let (
                audio_client,
                wavefmt,
                pcm_format,
                follows_default_render,
                follows_default_capture,
                pending_exclude_process,
                process_watch,
            ) = match opened {
                OpenedCaptureStream::Device {
                    client,
                    wavefmt,
                    format,
                    follows_default_render,
                    follows_default_capture,
                    pending_exclude_process,
                } => (
                    client,
                    wavefmt,
                    format,
                    follows_default_render,
                    follows_default_capture,
                    pending_exclude_process,
                    None,
                ),
                OpenedCaptureStream::ProcessLoopback {
                    client,
                    wavefmt,
                    format,
                    target_process_name,
                    target_pid,
                } => (
                    client,
                    wavefmt,
                    format,
                    false,
                    false,
                    None,
                    Some((target_process_name, target_pid)),
                ),
            };

            let h_event = match audio_client.set_get_eventhandle() {
                Ok(ev) => ev,
                Err(err) => {
                    tracing::warn!(source_index, %err, "WASAPI set_get_eventhandle failed");
                    channel.set_connected(false);
                    sleep_interruptible(
                        RECONNECT_BACKOFF,
                        &stop_flag,
                        &gens.device_state_gen,
                        state_gen_at_open,
                    );
                    continue;
                }
            };
            let capture_client = match audio_client.get_audiocaptureclient() {
                Ok(cc) => cc,
                Err(err) => {
                    tracing::warn!(source_index, %err, "WASAPI get_audiocaptureclient failed");
                    channel.set_connected(false);
                    sleep_interruptible(
                        RECONNECT_BACKOFF,
                        &stop_flag,
                        &gens.device_state_gen,
                        state_gen_at_open,
                    );
                    continue;
                }
            };

            if let Err(err) = audio_client.start_stream() {
                tracing::warn!(source_index, %err, "WASAPI start_stream failed");
                channel.set_connected(false);
                sleep_interruptible(
                    RECONNECT_BACKOFF,
                    &stop_flag,
                    &gens.device_state_gen,
                    state_gen_at_open,
                );
                continue;
            }

            let input_rate = wavefmt.get_samplespersec();
            let input_channels = wavefmt.get_nchannels();
            let block_align = wavefmt.get_blockalign() as usize;
            let mut drift = DriftCompensator::with_sample_rates(input_rate, target_sample_rate);
            // Re-anchor QPC drift origin on first packet, after silent loopback pauses (>250ms),
            // or on AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY so idle pauses never skew drift ratio.
            const SILENCE_GAP_REANCHOR_US: i64 = 250_000;
            let mut clock_origin_qpc: Option<ClockUs> = None;
            let mut last_packet_qpc: Option<ClockUs> = None;
            let mut observed_input_frames: u64 = 0;
            let mut last_process_check = Instant::now();

            channel.set_connected(true);

            let mut need_reconnect = false;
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
                let _ = h_event.wait_for_event(WASAPI_EVENT_WAIT_MS);

                loop {
                    let next_frames = match capture_client.get_next_packet_size() {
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

                    match capture_client.read_from_device(&mut raw_buf[..needed_bytes]) {
                        Ok((frames_read, buf_info)) => {
                            if frames_read == 0 {
                                continue;
                            }
                            let now_qpc = qpc_now_us();
                            let bytes_read = (frames_read as usize).saturating_mul(block_align);
                            let stereo_f32 = convert_pcm_bytes_to_stereo_f32(
                                &raw_buf[..bytes_read],
                                pcm_format,
                                input_channels,
                            );

                            let gap_exceeded = last_packet_qpc.is_some_and(|prev| {
                                now_qpc.0.saturating_sub(prev.0) > SILENCE_GAP_REANCHOR_US
                            });
                            if clock_origin_qpc.is_none()
                                || gap_exceeded
                                || buf_info.flags.data_discontinuity
                            {
                                clock_origin_qpc = Some(now_qpc);
                                observed_input_frames = 0;
                            } else {
                                observed_input_frames =
                                    observed_input_frames.saturating_add(u64::from(frames_read));
                                if let Some(origin) = clock_origin_qpc {
                                    let elapsed_us = now_qpc.0.saturating_sub(origin.0);
                                    drift.update_clock(elapsed_us, observed_input_frames);
                                }
                            }
                            last_packet_qpc = Some(now_qpc);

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

            let _ = audio_client.stop_stream();
            channel.set_connected(false);
            if need_reconnect && !stop_flag.load(Ordering::Acquire) {
                let state_now = gens.device_state_gen.load(Ordering::Acquire);
                sleep_interruptible(
                    Duration::from_millis(50),
                    &stop_flag,
                    &gens.device_state_gen,
                    state_now,
                );
            }
        }
    }

    fn run_mixer_encode_thread(
        cfg: AudioConfig,
        source_channels: Vec<Arc<SourceChannel>>,
        packet_queue: Arc<Mutex<VecDeque<EncodedAudioPacket>>>,
        mic_mute_override: Arc<AtomicI8>,
        gens: Arc<DeviceGenerations>,
        stop_flag: Arc<AtomicBool>,
        ready_tx: mpsc::SyncSender<Result<Vec<AudioTrackMetadata>, RetraceError>>,
    ) {
        let _com = match ComMtaGuard::enter() {
            Ok(g) => g,
            Err(err) => {
                let _ = ready_tx.send(Err(err));
                return;
            }
        };

        // Keep IMMNotificationClient registration alive on this MTA thread for default-device hot-swap.
        let _notification_reg = DeviceEnumerator::new().ok().and_then(|enumerator| {
            let mut callbacks = DeviceEventCallbacks::new();
            let gens_default = Arc::clone(&gens);
            callbacks.set_default_device_callback(move |direction, _role, _id| match direction {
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
                    return;
                }
            }
        }

        if ready_tx.send(Ok(metadata)).is_err() {
            return;
        }

        let sample_rate = u64::from(mixer.sample_rate());
        let block_frames = mixer.block_frames() as u64;
        let block_len = mixer.block_len();
        let origin_qpc_us = qpc_now_us();
        let mut block_index: u64 = 0;
        let mut source_blocks = Vec::with_capacity(source_channels.len());

        while !stop_flag.load(Ordering::Acquire) {
            let block_offset_us = ((block_index.saturating_mul(block_frames))
                .saturating_mul(ClockUs::MICROS_PER_SEC as u64)
                / sample_rate) as i64;
            let block_pts_us = ClockUs(origin_qpc_us.0.saturating_add(block_offset_us));

            let next_offset_us = (((block_index + 1).saturating_mul(block_frames))
                .saturating_mul(ClockUs::MICROS_PER_SEC as u64)
                / sample_rate) as i64;
            let next_due_qpc = ClockUs(origin_qpc_us.0.saturating_add(next_offset_us));

            // Pace cleanly on monotonic QPC so emitted audio matches real-time 48 kHz cadence.
            while !stop_flag.load(Ordering::Acquire) {
                let now = qpc_now_us();
                let remaining_us = next_due_qpc.0.saturating_sub(now.0);
                if remaining_us <= 0 {
                    break;
                }
                let sleep_us = (remaining_us as u64).min(5_000);
                thread::sleep(Duration::from_micros(sleep_us));
            }
            if stop_flag.load(Ordering::Acquire) {
                break;
            }

            let mic_override = mic_mute_override.load(Ordering::Acquire);
            if mic_override == 0 {
                mixer.set_mic_muted(false);
            } else if mic_override == 1 {
                mixer.set_mic_muted(true);
            }

            source_blocks.clear();
            for (idx, chan) in source_channels.iter().enumerate() {
                source_blocks.push(chan.pop_block(idx, block_len));
            }

            let mixed_tracks = mixer.mix_block(&source_blocks, block_pts_us);
            for (mixed, encoder) in mixed_tracks.iter().zip(encoders.iter_mut()) {
                match encoder.encode_block(mixed) {
                    Ok(packets) if !packets.is_empty() => {
                        push_encoded_packets(&packet_queue, packets);
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::error!(
                            track_index = mixed.track_index,
                            %err,
                            "AAC track encoding failed"
                        );
                    }
                }
            }

            block_index = block_index.saturating_add(1);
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

    struct RunningWorkers {
        stop_flag: Arc<AtomicBool>,
        mixer_thread: Option<JoinHandle<()>>,
        capture_threads: Vec<JoinHandle<()>>,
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
                    );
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
                        );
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
