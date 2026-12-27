//! Plays the sound of the preview.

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
