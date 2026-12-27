//! Embedded confirmation chime WAV parser, volume scaler, and non-blocking Windows WASAPI
//! shared-mode playback worker.

use retrace_core::RetraceError;

/// Embedded 48 kHz 16-bit stereo PCM WAV confirmation chime (`assets/chime.wav`).
pub const EMBEDDED_CHIME_WAV: &[u8] = include_bytes!("../assets/chime.wav");

/// Its counterpart for when something went wrong, in the same format.
pub const EMBEDDED_ALERT_WAV: &[u8] = include_bytes!("../assets/alert.wav");

/// What a sound tells the user, who may not see the notification in a full-screen game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    /// A clip was saved.
    Saved,
    /// Something went wrong, such as a clip that could not be saved.
    Problem,
}

/// Decoded 16-bit signed linear PCM WAV payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedWavPcm {
    /// Sample rate in Hz (e.g. `48_000`).
    pub sample_rate: u32,
    /// Number of interleaved audio channels (e.g. `2` for stereo).
    pub channels: u16,
    /// Bits per sample (always `16`).
    pub bits_per_sample: u16,
    /// Interleaved signed 16-bit PCM samples.
    pub samples_i16: Vec<i16>,
}

/// Parses a standard RIFF/WAVE 16-bit linear PCM (`audio_format == 1`) byte slice.
pub fn parse_pcm16_wav(bytes: &[u8]) -> Result<ParsedWavPcm, RetraceError> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(RetraceError::Audio(
            "invalid WAV header (missing RIFF/WAVE signature)".to_string(),
        ));
    }

    let mut pos = 12usize;
    let mut fmt_info: Option<(u32, u16, u16)> = None;
    let mut pcm_data: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;

        let Some(chunk_end) = pos.checked_add(chunk_size) else {
            return Err(RetraceError::Audio("WAV chunk size overflow".to_string()));
        };
        if chunk_end > bytes.len() {
            return Err(RetraceError::Audio(
                "WAV chunk extends past end of buffer".to_string(),
            ));
        }

        let chunk = &bytes[pos..chunk_end];
        match chunk_id {
            b"fmt " => {
                if chunk.len() < 16 {
                    return Err(RetraceError::Audio("WAV fmt chunk too short".to_string()));
                }
                let audio_format = u16::from_le_bytes([chunk[0], chunk[1]]);
                let channels = u16::from_le_bytes([chunk[2], chunk[3]]);
                let sample_rate = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                let bits_per_sample = u16::from_le_bytes([chunk[14], chunk[15]]);
                if audio_format != 1 {
                    return Err(RetraceError::Audio(format!(
                        "unsupported WAV audio format {audio_format} (expected PCM = 1)"
                    )));
                }
                if bits_per_sample != 16 {
                    return Err(RetraceError::Audio(format!(
                        "unsupported WAV bit depth {bits_per_sample} (expected 16-bit PCM)"
                    )));
                }
                if channels == 0 || sample_rate == 0 {
                    return Err(RetraceError::Audio(
                        "WAV fmt chunk has zero channels or sample_rate".to_string(),
                    ));
                }
                fmt_info = Some((sample_rate, channels, bits_per_sample));
            }
            b"data" => {
                pcm_data = Some(chunk);
            }
            _ => {}
        }

        // RIFF chunks are word-aligned (2-byte padded if odd length).
        pos = chunk_end + (chunk_size & 1);
    }

    let (sample_rate, channels, bits_per_sample) = fmt_info
        .ok_or_else(|| RetraceError::Audio("WAV missing required fmt chunk".to_string()))?;
    let data = pcm_data
        .ok_or_else(|| RetraceError::Audio("WAV missing required data chunk".to_string()))?;

    let frame_bytes = usize::from(channels) * 2;
    let usable_len = (data.len() / frame_bytes) * frame_bytes;
    let mut samples_i16 = Vec::with_capacity(usable_len / 2);
    for &[lo, hi] in data[..usable_len].as_chunks::<2>().0 {
        samples_i16.push(i16::from_le_bytes([lo, hi]));
    }

    Ok(ParsedWavPcm {
        sample_rate,
        channels,
        bits_per_sample,
        samples_i16,
    })
}

/// Scales 16-bit PCM samples by `volume` clamped to `0.0..=1.0` (non-finite values map to `0.0`).
pub fn scale_pcm16_volume(samples: &[i16], volume: f32) -> Vec<i16> {
    let gain = if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if gain <= 0.0 {
        return vec![0i16; samples.len()];
    }
    samples
        .iter()
        .map(|&s| {
            let scaled = (f32::from(s) * gain).round();
            scaled.clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
        })
        .collect()
}

/// Serializes interleaved 16-bit PCM samples into little-endian bytes for audio device submission.
pub fn pcm16_to_le_bytes(samples: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

#[cfg(windows)]
mod win_impl {
    use std::sync::mpsc;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use retrace_core::RetraceError;
    use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

    use super::{
        EMBEDDED_ALERT_WAV, EMBEDDED_CHIME_WAV, ParsedWavPcm, Sound, parse_pcm16_wav,
        pcm16_to_le_bytes, scale_pcm16_volume,
    };

    /// Extra time beyond the length of the sound before playback is given up.
    const PLAYBACK_GRACE: Duration = Duration::from_millis(500);

    struct ComMtaGuard {
        should_uninit: bool,
    }

    impl ComMtaGuard {
        fn enter() -> Self {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let should_uninit = hr == S_OK || hr == S_FALSE;
            if !should_uninit && hr != RPC_E_CHANGED_MODE {
                tracing::warn!(?hr, "CoInitializeEx(MTA) failed on chime playback thread");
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

    /// Non-blocking WASAPI shared-mode player for the embedded sounds.
    pub struct ChimePlayer {
        tx: Option<mpsc::SyncSender<(Sound, f32)>>,
        worker: Option<JoinHandle<()>>,
    }

    impl ChimePlayer {
        /// Pre-parses the sounds and starts a lightweight background WASAPI render
        /// worker thread.
        pub fn new() -> Result<Self, RetraceError> {
            let saved = parse_pcm16_wav(EMBEDDED_CHIME_WAV)?;
            let problem = parse_pcm16_wav(EMBEDDED_ALERT_WAV)?;
            let (tx, rx) = mpsc::sync_channel(2);

            let worker = thread::Builder::new()
                .name("retrace-chime".to_string())
                .spawn(move || {
                    let _com = ComMtaGuard::enter();
                    while let Ok((sound, volume)) = rx.recv() {
                        let wav = match sound {
                            Sound::Saved => &saved,
                            Sound::Problem => &problem,
                        };
                        if let Err(err) = play_wav_once(wav, volume) {
                            tracing::debug!(error = %err, "WASAPI chime playback skipped");
                        }
                    }
                })
                .map_err(|e| {
                    RetraceError::Audio(format!("failed to spawn chime playback thread: {e}"))
                })?;

            Ok(Self {
                tx: Some(tx),
                worker: Some(worker),
            })
        }

        /// Triggers non-blocking playback of `sound` at `volume` (`0.0..=1.0`).
        ///
        /// If two sounds are already queued or volume is zero, returns immediately without blocking.
        pub fn play(&self, sound: Sound, volume: f32) {
            if !volume.is_finite() || volume <= 0.0 {
                return;
            }
            if let Some(tx) = &self.tx {
                let _ = tx.try_send((sound, volume.clamp(0.0, 1.0)));
            }
        }
    }

    impl Drop for ChimePlayer {
        fn drop(&mut self) {
            self.tx.take();
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }

    fn play_wav_once(wav: &ParsedWavPcm, volume: f32) -> Result<(), RetraceError> {
        let scaled = scale_pcm16_volume(&wav.samples_i16, volume);
        let bytes = pcm16_to_le_bytes(&scaled);
        if bytes.is_empty() {
            return Ok(());
        }

        let enumerator = DeviceEnumerator::new()
            .map_err(|e| RetraceError::Audio(format!("WASAPI DeviceEnumerator failed: {e}")))?;
        let device = enumerator
            .get_default_device(Direction::Render)
            .map_err(|e| {
                RetraceError::Audio(format!("WASAPI default render device failed: {e}"))
            })?;
        let mut audio_client = device
            .get_iaudioclient()
            .map_err(|e| RetraceError::Audio(format!("WASAPI get_iaudioclient failed: {e}")))?;

        let wavefmt = WaveFormat::new(
            16,
            16,
            SampleType::Int,
            wav.sample_rate as usize,
            usize::from(wav.channels),
            None,
        );
        let mode = StreamMode::PollingShared {
            autoconvert: true,
            buffer_duration_hns: 2_500_000, // 250 ms
        };
        audio_client
            .initialize_client(&wavefmt, Direction::Render, mode, None)
            .map_err(|e| RetraceError::Audio(format!("WASAPI initialize_client failed: {e}")))?;

        let render_client = audio_client.get_audiorenderclient().map_err(|e| {
            RetraceError::Audio(format!("WASAPI get_audiorenderclient failed: {e}"))
        })?;

        let frame_bytes = usize::from(wav.channels) * 2;
        let mut offset = 0usize;
        let mut started = false;
        let length = Duration::from_secs_f64(
            (bytes.len() / frame_bytes) as f64 / f64::from(wav.sample_rate),
        );
        let deadline = Instant::now() + length + PLAYBACK_GRACE;

        while offset < bytes.len() && Instant::now() < deadline {
            let avail_frames = audio_client.get_available_space_in_frames().unwrap_or(0) as usize;
            if avail_frames > 0 {
                let remaining_frames = (bytes.len() - offset) / frame_bytes;
                let frames_to_write = avail_frames.min(remaining_frames);
                if frames_to_write > 0 {
                    let end = offset + frames_to_write * frame_bytes;
                    render_client
                        .write_to_device(&bytes[offset..end], None)
                        .map_err(|e| {
                            RetraceError::Audio(format!("WASAPI write_to_device failed: {e}"))
                        })?;
                    offset = end;
                }
                if !started {
                    audio_client.start_stream().map_err(|e| {
                        RetraceError::Audio(format!("WASAPI start_stream failed: {e}"))
                    })?;
                    started = true;
                }
            } else {
                thread::sleep(Duration::from_millis(8));
            }
        }

        if started {
            while Instant::now() < deadline {
                let padding = audio_client.get_current_padding().unwrap_or(0);
                if padding == 0 {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            let _ = audio_client.stop_stream();
        }

        Ok(())
    }
}

#[cfg(windows)]
pub use win_impl::ChimePlayer;
