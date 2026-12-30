//! Starts and stops recording when the orchestrator asks for it.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread::{self, JoinHandle};

use retrace_audio_win::{enumerate_audio_devices, supports_process_loopback};
use retrace_capture_win::{enumerate_adapters, enumerate_monitors};
use retrace_config::{AudioConfig, RetraceConfig};
use retrace_core::{RetraceError, tr};
use retrace_encode_win::probe_gpu_encoders_with_adapters;
use retrace_engine::autostart;
use retrace_engine::crash_restart;
use retrace_engine::hotkey::GlobalHotkeyService;
use retrace_engine::mic_mute::MicMute;
use retrace_engine::orchestrator::{EngineHandle, EngineHardwareProvider, HardwareInventory};
use retrace_engine::tray::open_clips_folder;

use super::foreground::query_foreground_app_name;
use super::recorder::{ComMtaGuard, Recorder};

pub(super) struct ActiveCaptureWorker {
    stop_flag: Arc<AtomicBool>,
    audio_settings: mpsc::Sender<AudioConfig>,
    handle: Option<JoinHandle<()>>,
}

impl ActiveCaptureWorker {
    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}

impl Drop for ActiveCaptureWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) struct WindowsHardwareRuntime {
    shared_config: Arc<RwLock<RetraceConfig>>,
    engine_handle: Mutex<Option<EngineHandle>>,
    hotkey_service: Mutex<Option<Arc<GlobalHotkeyService>>>,
    lifecycle_lock: Mutex<()>,
    worker: Mutex<Option<ActiveCaptureWorker>>,
    shutting_down: AtomicBool,
    mic_mute: MicMute,
}

impl WindowsHardwareRuntime {
    pub(super) fn new(shared_config: Arc<RwLock<RetraceConfig>>, mic_mute: MicMute) -> Self {
        Self {
            shared_config,
            engine_handle: Mutex::new(None),
            hotkey_service: Mutex::new(None),
            lifecycle_lock: Mutex::new(()),
            worker: Mutex::new(None),
            shutting_down: AtomicBool::new(false),
            mic_mute,
        }
    }

    pub(super) fn begin_shutdown(&self) {
        self.shutting_down.store(true, Ordering::Release);
        crash_restart::disarm();
    }

    fn start_buffer_locked(&self) -> Result<(), RetraceError> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Ok(());
        }
        let Some(handle) = self.current_engine_handle() else {
            return Err(RetraceError::Capture(
                "engine handle not yet attached".to_string(),
            ));
        };
        if handle.is_shutdown_requested() {
            return Ok(());
        }

        let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            return Ok(());
        }

        let cfg = self
            .shared_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop_flag);
        let thread_mic = self.mic_mute.flag();
        let (audio_settings, new_audio_settings) = mpsc::channel();

        let join = thread::Builder::new()
            .name("retrace-capture-encode".to_string())
            .spawn(move || {
                let _com = ComMtaGuard::enter();
                Recorder::new(cfg, handle, thread_stop, thread_mic, new_audio_settings).run();
            })
            .map_err(|e| {
                RetraceError::Capture(format!("failed to spawn capture/encode worker: {e}"))
            })?;

        *guard = Some(ActiveCaptureWorker {
            stop_flag,
            audio_settings,
            handle: Some(join),
        });
        Ok(())
    }

    fn stop_buffer_locked(&self) -> Result<(), RetraceError> {
        let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut worker) = guard.take() {
            worker.stop();
        }
        Ok(())
    }

    pub(super) fn attach_engine_handle(&self, handle: EngineHandle) {
        let mut guard = self.engine_handle.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(handle);
    }

    pub(super) fn attach_hotkey_service(&self, svc: Arc<GlobalHotkeyService>) {
        let mut guard = self
            .hotkey_service
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some(svc);
    }

    fn current_engine_handle(&self) -> Option<EngineHandle> {
        self.engine_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Stops any remaining capture worker and clears cyclic `EngineHandle` and
    /// `GlobalHotkeyService` references on shutdown so all `Arc`s drop deterministically.
    pub(super) fn detach(&self) {
        self.begin_shutdown();
        {
            let _lifecycle = self
                .lifecycle_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let _ = self.stop_buffer_locked();
        }
        let _ = self
            .engine_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let _ = self
            .hotkey_service
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}

impl EngineHardwareProvider for WindowsHardwareRuntime {
    fn list_hardware(&self) -> HardwareInventory {
        let (adapters, encoders) = match probe_gpu_encoders_with_adapters() {
            Ok(pair) => pair,
            Err(_) => (enumerate_adapters().unwrap_or_default(), Vec::new()),
        };
        let monitors = enumerate_monitors().unwrap_or_default();
        let audio_devices = enumerate_audio_devices().unwrap_or_default();
        let process_loopback_supported = supports_process_loopback();
        HardwareInventory {
            adapters,
            encoders,
            monitors,
            audio_devices,
            process_loopback_supported,
        }
    }

    fn active_app_name(&self) -> String {
        query_foreground_app_name()
    }

    fn start_buffer(&self) -> Result<(), RetraceError> {
        let _lifecycle = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crash_restart::set_recording(true);
        self.start_buffer_locked()
    }

    fn stop_buffer(&self) -> Result<(), RetraceError> {
        let _lifecycle = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crash_restart::set_recording(false);
        self.stop_buffer_locked()
    }

    fn apply_config(&self, config: &RetraceConfig) -> Result<(), RetraceError> {
        let prev = {
            let mut guard = self
                .shared_config
                .write()
                .unwrap_or_else(|e| e.into_inner());
            let old = guard.clone();
            *guard = config.clone();
            old
        };

        let hotkeys = config.active_hotkeys();
        if prev.active_hotkeys() != hotkeys
            && let Some(svc) = self
                .hotkey_service
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        {
            if let Some(handle) = self.current_engine_handle() {
                handle.clear_hotkey_conflict();
            }
            svc.update_config(&hotkeys);
        }

        let picture_changed = prev.video != config.video || prev.encoder != config.encoder;

        if !picture_changed && prev.audio != config.audio {
            let worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(worker) = worker.as_ref() {
                let _ = worker.audio_settings.send(config.audio.clone());
            }
        }

        if picture_changed {
            let _lifecycle = self
                .lifecycle_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let was_running = self
                .worker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some();
            if was_running && !self.shutting_down.load(Ordering::Acquire) {
                self.stop_buffer_locked()?;
                self.start_buffer_locked()?;
            }
        }

        autostart::set_enabled(config.general.start_with_windows)
    }

    fn open_clips_folder(&self, dir: &Path) -> Result<(), RetraceError> {
        open_clips_folder(dir)
    }

    fn free_bytes(&self, dir: &Path) -> Option<u64> {
        retrace_core::free_bytes(dir)
    }

    fn mic_muted(&self) -> bool {
        self.mic_mute.is_muted()
    }

    fn toggle_mic_mute(&self) -> Result<bool, RetraceError> {
        let now_muted = self.mic_mute.toggle();
        tracing::info!(muted = now_muted, "toggled microphone mute state");
        Ok(now_muted)
    }

    fn check_hotkey_availability(&self, hotkey: &str) -> (bool, Option<String>) {
        let Ok(candidate) = retrace_engine::hotkey::parse_hotkey_chord(hotkey) else {
            let reason = tr(
                "This is not a valid shortcut.",
                "Bu geçerli bir kısayol değil.",
            );
            return (false, Some(reason.to_string()));
        };
        let current_cfg = self
            .shared_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .active_hotkeys();
        let own_bindings = [
            Some(current_cfg.save_replay.as_str()),
            current_cfg.toggle_buffer.as_deref(),
            current_cfg.toggle_mic_mute.as_deref(),
            Some(current_cfg.mark_moment.as_str()),
        ];
        let save_last = current_cfg.save_last.iter().map(|e| e.hotkey.as_str());
        for bound in own_bindings.into_iter().flatten().chain(save_last) {
            if let Ok(existing) = retrace_engine::hotkey::parse_hotkey_chord(bound)
                && existing.modifiers == candidate.modifiers
                && existing.vk_code == candidate.vk_code
            {
                return (true, None);
            }
        }
        retrace_engine::hotkey::probe_hotkey_availability(hotkey)
    }
}
