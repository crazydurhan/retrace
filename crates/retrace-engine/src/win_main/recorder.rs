//! The thread that captures the screen and hands frames to the encoder.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use retrace_audio_win::WasapiCaptureManager;
use retrace_capture_win::{
    AdapterTopology, CaptureBackend, CaptureError, CaptureSessionConfig, CaptureSupervisor,
    EncodeDeviceTarget, FramePacer, TickAction, TransferMode, create_capture_d3d11_device,
    enumerate_adapters, enumerate_monitors, is_screen_withheld, qpc_now_us, select_monitor,
};
use retrace_config::{AudioConfig, RetraceConfig};
use retrace_core::{
    ClockUs, EncodedAudioPacket, EncoderBackendKind, GpuVendor, ReplayState, RetraceError,
    VideoFrame, tr,
};
use retrace_encode_win::{EncoderFactory, EncoderInitParams, WindowsEncoderProvider};
use retrace_engine::orchestrator::EngineHandle;
use retrace_engine::pipeline_health::{
    EncodeWatchdog, NewFrameCounter, OutageAlert, RebuildPolicy,
};
use retrace_engine::sound_keeper::{SoundKeeper, SoundNews};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

use super::capture::{WinCaptureBackend, find_dxgi_adapter_by_luid};

pub(super) struct ComMtaGuard {
    should_uninit: bool,
}

impl ComMtaGuard {
    pub(super) fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let should_uninit = hr == S_OK || hr == S_FALSE;
        if !should_uninit && hr != RPC_E_CHANGED_MODE {
            tracing::warn!(?hr, "CoInitializeEx(MTA) failed on capture worker thread");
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

/// Records until it is stopped. Holds what has to outlive a single video session: the sound,
/// and what the user was told.
pub(super) struct Recorder {
    cfg: Arc<RetraceConfig>,
    handle: EngineHandle,
    stop_flag: Arc<AtomicBool>,
    mic_muted: Arc<AtomicBool>,
    new_audio_settings: mpsc::Receiver<AudioConfig>,
    sound: SoundKeeper<WasapiCaptureManager, OpenSound>,
    sound_packets: Vec<EncodedAudioPacket>,
    outage: OutageAlert,
    records_stand_in: bool,
}

pub(super) type OpenSound = fn(&AudioConfig) -> Result<WasapiCaptureManager, RetraceError>;

impl Recorder {
    pub(super) fn new(
        cfg: RetraceConfig,
        handle: EngineHandle,
        stop_flag: Arc<AtomicBool>,
        mic_muted: Arc<AtomicBool>,
        new_audio_settings: mpsc::Receiver<AudioConfig>,
    ) -> Self {
        let open_sound: OpenSound = |config| WasapiCaptureManager::new(config.clone());
        Self {
            sound: SoundKeeper::new(cfg.audio.clone(), open_sound),
            outage: OutageAlert::new(cfg.video.fps),
            cfg: Arc::new(cfg),
            handle,
            stop_flag,
            mic_muted,
            new_audio_settings,
            sound_packets: Vec::new(),
            records_stand_in: false,
        }
    }

    pub(super) fn run(&mut self) {
        let mut policy = RebuildPolicy::default();

        loop {
            self.wait_for_screen();
            if self.is_stopping() {
                break;
            }
            let mut recorded_packets = 0u32;
            // A panic must not leave the engine reporting "Buffering" with no worker behind it.
            let result = catch_unwind(AssertUnwindSafe(|| self.record(&mut recorded_packets)))
                .unwrap_or_else(|_| {
                    Err(RetraceError::Capture(
                        "the recording worker stopped unexpectedly".to_string(),
                    ))
                });
            let Err(err) = result else {
                break;
            };
            if self.is_stopping() {
                break;
            }

            let reason = err.explain();
            self.handle
                .set_replay_state(ReplayState::Recovering, Some(reason.clone()));
            if is_screen_withheld() {
                tracing::info!(error = %err, "capture/encode pipeline lost with the screen");
                continue;
            }
            let step = policy.on_failure(recorded_packets, self.cfg.video.fps);
            tracing::warn!(
                error = %err,
                backoff_ms = step.backoff.as_millis() as u64,
                "capture/encode pipeline interrupted; recovering automatically"
            );
            let has_to_know = if step.keeps_failing {
                self.outage.on_hopeless()
            } else {
                self.outage.on_waiting(step.backoff)
            };
            if has_to_know {
                self.tell_interrupted(&reason);
            }
            self.pause(step.backoff);
        }
    }

    fn is_stopping(&self) -> bool {
        self.stop_flag.load(Ordering::Acquire)
    }

    /// Waits while the screen is locked, since opening a pipeline would fail or end up with
    /// a poorer way to capture. Returns after half a minute in case it only looks locked.
    fn wait_for_screen(&mut self) {
        const STEP: Duration = Duration::from_millis(500);
        const MAX_STEPS: u32 = 60;

        for step in 0..MAX_STEPS {
            if self.is_stopping() || !is_screen_withheld() {
                return;
            }
            if step == 0 {
                tracing::info!("the screen is locked or off; recording waits for it");
                self.handle.set_replay_state(ReplayState::Recovering, None);
            }
            self.outage.on_locked();
            self.pump_sound();
            self.pause(STEP);
        }
    }

    /// Waits for `time`, or until the recording is stopped.
    fn pause(&self, time: Duration) {
        // The short pauses pace the frames, and only a sleep is precise enough for that.
        if time <= Duration::from_millis(10) {
            thread::sleep(time);
            return;
        }
        let end = Instant::now() + time;
        while !self.is_stopping() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            thread::park_timeout(left);
        }
    }

    /// Moves the recorded sound into the replay and applies changes to the sound settings.
    fn pump_sound(&mut self) {
        if let Some(config) = self.new_audio_settings.try_iter().last() {
            self.sound.set_config(config);
        }
        self.sound
            .set_mic_muted(self.mic_muted.load(Ordering::Acquire));

        match self.sound.poll(Instant::now(), &mut self.sound_packets) {
            Some(SoundNews::Tracks(tracks)) => self.handle.update_audio_tracks(tracks),
            Some(SoundNews::Lost(err)) => self.handle.notify_error(
                tr("Recording without sound", "Ses olmadan kaydediliyor"),
                &err.explain(),
            ),
            Some(SoundNews::Back) => self.handle.notify_info(
                tr("The sound is back", "Ses geri geldi"),
                tr(
                    "New clips have sound again.",
                    "Yeni klipler yine sesli olacak.",
                ),
            ),
            None => {}
        }
        for pkt in self.sound_packets.drain(..) {
            self.handle.push_audio_packet(pkt);
        }
    }

    fn tell_interrupted(&self, reason: &str) {
        self.handle
            .notify_error(tr("Recording interrupted", "Kayıt kesildi"), reason);
    }

    /// Tells the user when the primary monitor starts or stops to stand in for the chosen one.
    fn report_monitor(&mut self, capture: &WinCaptureBackend) {
        let stand_in = capture.records_stand_in();
        if std::mem::replace(&mut self.records_stand_in, stand_in) == stand_in {
            return;
        }
        let (title, message) = if stand_in {
            (
                tr("Recording the primary monitor", "Ana monitör kaydediliyor"),
                tr(
                    "The monitor you chose is not connected.",
                    "Seçtiğin monitör bağlı değil.",
                ),
            )
        } else {
            (
                tr(
                    "Recording your monitor again",
                    "Yine senin monitörün kaydediliyor",
                ),
                tr(
                    "The monitor you chose is connected.",
                    "Seçtiğin monitör yeniden bağlandı.",
                ),
            )
        };
        self.handle.notify_info(title, message);
    }

    /// Runs one video session: opens capture and encoder and records until the recording is
    /// stopped or one of them fails for good.
    fn record(&mut self, recorded_packets: &mut u32) -> Result<(), RetraceError> {
        let cfg = Arc::clone(&self.cfg);
        let handle = self.handle.clone();
        let adapters = enumerate_adapters()?;
        let monitors = enumerate_monitors()?;
        let target_monitor = select_monitor(&monitors, &cfg.video.capture_target)
            .ok_or_else(|| RetraceError::Capture("no screen is connected".to_string()))?;

        let encode_luid = cfg
            .encoder
            .preferred_adapter_luid
            .filter(|luid| adapters.iter().any(|a| a.luid == *luid))
            .or_else(|| {
                adapters
                    .iter()
                    .find(|a| a.vendor == GpuVendor::Nvidia)
                    .map(|a| a.luid)
            })
            .unwrap_or(target_monitor.adapter_luid);

        let (encode_adapter, gpu_name) = find_dxgi_adapter_by_luid(encode_luid)?;
        let (encode_device, encode_context) = create_capture_d3d11_device(&encode_adapter)?;
        let encode_target = EncodeDeviceTarget {
            adapter_luid: encode_luid,
            device: encode_device.clone(),
            context: encode_context,
        };

        let fps = cfg.video.fps.max(1);
        let session_cfg = CaptureSessionConfig {
            target: cfg.video.capture_target.clone(),
            output_width: cfg.video.output_width,
            output_height: cfg.video.output_height,
            target_fps: fps,
            acquire_timeout_ms: (1_000 / fps).clamp(4, 33),
            capture_cursor: cfg.video.capture_cursor,
        };

        let mut capture = WinCaptureBackend::open(session_cfg, encode_target)?;
        self.report_monitor(&capture);
        let active_mon = capture.monitor().clone();
        let (out_width, out_height) = capture.output_dimensions();

        let mut provider = WindowsEncoderProvider::with_probed_capabilities(encode_device)?;
        let init_params = EncoderInitParams {
            width: out_width,
            height: out_height,
            fps_num: fps,
            fps_den: 1,
            adapter_luid: Some(encode_luid),
        };
        let (mut encoder, report) = EncoderFactory::build_with_fallback_and_params(
            &mut provider,
            &cfg.encoder,
            &init_params,
        )?;

        if let Some(reason) = report.fallback_reason {
            let requested = report
                .requested_backend
                .unwrap_or(EncoderBackendKind::NvencNative);
            handle.report_encoder_fallback(requested, report.active_backend, reason);
        }

        let mut last_extradata = encoder.extradata();
        handle.update_video_extradata(last_extradata.clone());

        let optimus_active = AdapterTopology::resolve(active_mon.adapter_luid, encode_luid)
            != TransferMode::SameAdapterZeroCopy;
        handle.update_pipeline_telemetry(
            Some(gpu_name.clone()),
            Some(encoder.backend()),
            Some(encoder.codec()),
            out_width,
            out_height,
            fps,
            capture.is_hdr_active(),
            optimus_active,
        );

        let mut supervisor = CaptureSupervisor::new(100, 500);
        let mut pacer = FramePacer::new(fps);
        let mut watchdog = EncodeWatchdog::new(fps);
        let mut new_frames = NewFrameCounter::default();
        handle.report_new_frames(0);
        let mut last_state = ReplayState::Buffering;
        let mut last_hdr = capture.is_hdr_active();
        let mut last_resyncs = 0u64;
        let mut pending_idr = true;
        let mut last_idr_pts: Option<ClockUs> = None;
        let mut pending_frame: Option<VideoFrame> = None;
        let gop_interval_us = i64::from(cfg.encoder.keyframe_interval_secs.max(1)) * 1_000_000;

        while !self.is_stopping() {
            self.pump_sound();

            let tick = pacer.next_tick_due(qpc_now_us());
            let resyncs = pacer.resync_count();
            if resyncs > last_resyncs {
                handle.record_dropped_frames(resyncs - last_resyncs);
                last_resyncs = resyncs;
            }

            if pending_frame.is_none() {
                let timeout_ms = match tick {
                    TickAction::Wait(rem) => (rem.as_millis() as u32).clamp(1, 16),
                    TickAction::EmitFrame(_) => 0,
                };
                capture.set_acquire_timeout_ms(timeout_ms);
                let step = supervisor.poll_next(&mut capture);
                if matches!(step.last_error, Some(CaptureError::DeviceRemoved)) {
                    return Err(RetraceError::DeviceLost);
                }
                if step.state != last_state {
                    last_state = step.state;
                    handle.set_replay_state(step.state, None);
                }
                if step.is_hdr_active != last_hdr {
                    last_hdr = step.is_hdr_active;
                    handle.update_pipeline_telemetry(
                        Some(gpu_name.clone()),
                        Some(encoder.backend()),
                        Some(encoder.codec()),
                        out_width,
                        out_height,
                        fps,
                        last_hdr,
                        optimus_active,
                    );
                }
                if step.request_idr_keyframe {
                    encoder.request_keyframe();
                    pending_idr = true;
                    self.report_monitor(&capture);
                }
                if step.backoff_ms > 0 {
                    let wait = Duration::from_millis(step.backoff_ms);
                    if step.screen_withheld {
                        self.outage.on_locked();
                    } else if self.outage.on_waiting(wait) {
                        let reason = tr(
                            "The screen cannot be recorded right now. Retrace keeps trying.",
                            "Ekran şu anda kaydedilemiyor. Retrace denemeyi sürdürüyor.",
                        );
                        handle.set_replay_state(step.state, Some(reason.to_string()));
                        self.tell_interrupted(reason);
                    }
                    self.pause(wait);
                    continue;
                }
                pending_frame = step.frame;
                if let TickAction::Wait(rem) = tick
                    && pending_frame.is_none()
                    && capture.is_wgc()
                {
                    self.pause(rem.min(Duration::from_millis(4)));
                }
            } else if let TickAction::Wait(rem) = tick {
                // A fresh frame is already staged for the upcoming pacer slot; sleep the
                // remaining interval instead of burning GPU converting surplus frames.
                self.pause(rem.min(Duration::from_millis(8)));
            }

            let TickAction::EmitFrame(emit_pts) = tick else {
                continue;
            };

            if let Some(count) = new_frames.on_frame(emit_pts, pending_frame.is_some()) {
                handle.report_new_frames(count);
            }
            let frame_opt = match pending_frame.take() {
                Some(mut f) => {
                    f.pts_us = emit_pts;
                    Some(f)
                }
                None => capture.repeat_last_frame(emit_pts),
            };

            let Some(frame) = frame_opt else {
                continue;
            };

            // The screen became larger than the recording, so the encoder has to start over.
            if frame.width != out_width || frame.height != out_height {
                return Err(RetraceError::Capture(format!(
                    "capture output geometry changed ({out_width}x{out_height} -> {}x{}); rebuilding encoder",
                    frame.width, frame.height
                )));
            }

            let periodic_idr = last_idr_pts
                .is_none_or(|prev| emit_pts.0.saturating_sub(prev.0) >= gop_interval_us);
            let force_keyframe = pending_idr || periodic_idr;

            let submitted_at = Instant::now();
            match encoder.encode(&frame, force_keyframe) {
                Ok(packets) => {
                    if force_keyframe {
                        pending_idr = false;
                        last_idr_pts = Some(emit_pts);
                    }
                    let current_extradata = encoder.extradata();
                    if current_extradata != last_extradata {
                        handle.update_video_extradata(current_extradata.clone());
                        last_extradata = current_extradata;
                    }
                    if packets.is_empty() {
                        if watchdog.on_silence() {
                            return Err(RetraceError::Encoder(
                                "the video encoder stopped producing output".to_string(),
                            ));
                        }
                    } else {
                        watchdog.on_output();
                    }
                    for pkt in packets {
                        handle.push_video_packet(pkt);
                        // After a rebuild, report "Buffering" only once video is really arriving.
                        if *recorded_packets == 0 {
                            handle.set_replay_state(last_state, None);
                        }
                        *recorded_packets = recorded_packets.saturating_add(1);
                        if self.outage.on_packet() {
                            handle.notify_info(
                                tr("Recording again", "Kayıt geri geldi"),
                                tr("Clips can be saved again.", "Yeniden klip kaydedebilirsin."),
                            );
                        }
                    }
                }
                Err(RetraceError::DeviceLost) => return Err(RetraceError::DeviceLost),
                Err(err) => {
                    handle.record_dropped_frames(1);
                    let give_up = watchdog.on_error(submitted_at.elapsed());
                    if watchdog.is_first_error() {
                        tracing::warn!(error = %err, "video encoder frame submission failed");
                    }
                    if give_up {
                        return Err(err);
                    }
                }
            }
        }

        // Clean shutdown flush.
        if let Ok(tail) = encoder.flush() {
            for pkt in tail {
                handle.push_video_packet(pkt);
            }
        }

        Ok(())
    }
}
