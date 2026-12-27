//! `retrace-engine` background daemon executable.
//!
//! - On Windows (`#[cfg(windows)]`): acquires `Local\RetraceEngineSingleton` single-instance mutex,
//!   wires DXGI DDA1 / WGC monitor capture, NVENC / Media Foundation HMFT hardware video encoding,
//!   WASAPI multi-source audio + MF AAC encoding, global `RegisterHotKey` + `WM_INPUT` listener,
//!   anti-cheat-safe layered toast pill overlay, WASAPI chime player, and system tray icon into
//!   [`retrace_engine::EngineOrchestrator`].
//! - On Unix/Linux (`#[cfg(not(windows))]`): runs a headless IPC daemon over Unix Domain Socket
//!   handling `Ctrl-C` and `ShutdownEngine` gracefully.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};

use retrace_config::{ConfigLoadStatus, ConfigStore, RetraceConfig, default_config_path};
use retrace_core::{CodecExtradata, LOG_DIR_NAME, RetraceError, init_logging};
use retrace_ipc::default_endpoint;

fn default_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA")
            && !appdata.is_empty()
        {
            return PathBuf::from(appdata).join("Retrace");
        }
        PathBuf::from("Retrace")
    }

    #[cfg(not(windows))]
    {
        if let Some(xdg_data) = std::env::var_os("XDG_DATA_HOME")
            && !xdg_data.is_empty()
        {
            return PathBuf::from(xdg_data).join("retrace");
        }
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("retrace");
        }
        PathBuf::from(".retrace")
    }
}

fn load_initial_config(config_path: &Path) -> RetraceConfig {
    match ConfigStore::load_or_default(config_path) {
        Ok((cfg, ConfigLoadStatus::Loaded)) => {
            tracing::info!(path = %config_path.display(), "loaded Retrace configuration");
            cfg
        }
        Ok((cfg, ConfigLoadStatus::Defaulted)) => {
            tracing::info!(
                path = %config_path.display(),
                "no config.toml found; using defaults"
            );
            cfg
        }
        Ok((cfg, ConfigLoadStatus::RecoveredFromCorrupt)) => {
            tracing::warn!(
                path = %config_path.display(),
                "corrupt config.toml was backed up and restored to defaults"
            );
            cfg
        }
        Err(err) => {
            tracing::error!(
                path = %config_path.display(),
                error = %err,
                "failed to load config.toml; falling back to defaults"
            );
            RetraceConfig::default()
        }
    }
}

fn placeholder_video_extradata(cfg: &RetraceConfig) -> CodecExtradata {
    CodecExtradata::new(
        cfg.encoder.codec,
        cfg.video.output_width.unwrap_or(1920),
        cfg.video.output_height.unwrap_or(1080),
        cfg.video.fps.max(1),
        1,
        Vec::<u8>::new(),
    )
}

fn main() {
    init_logging("retrace-engine", &default_data_dir().join(LOG_DIR_NAME));

    #[cfg(windows)]
    let result = std::panic::catch_unwind(|| run_blocking(win_main::run())).unwrap_or_else(|_| {
        retrace_engine::crash_restart::ended_by_panic();
        std::process::exit(101);
    });
    #[cfg(not(windows))]
    let result = run_blocking(unix_main::run());

    if let Err(err) = result {
        tracing::error!(error = %err, "retrace-engine exited with error");
        std::process::exit(1);
    }
}

fn run_blocking(
    engine: impl Future<Output = Result<(), RetraceError>>,
) -> Result<(), RetraceError> {
    tokio::runtime::Runtime::new()?.block_on(engine)
}

#[cfg(not(windows))]
mod unix_main {
    use std::sync::Arc;
    use std::time::Duration;

    use retrace_core::{RetraceError, TracingNotifier};
    use retrace_engine::{EngineOrchestrator, EngineOrchestratorOptions, NullHardwareProvider};

    use super::{
        default_config_path, default_data_dir, default_endpoint, load_initial_config,
        placeholder_video_extradata,
    };

    pub async fn run() -> Result<(), RetraceError> {
        let config_path = default_config_path();
        let config = load_initial_config(&config_path);
        let data_dir = default_data_dir();
        let gallery_db_path = data_dir.join("gallery.db");
        let thumb_cache_dir = data_dir.join("thumbs");
        let endpoint = default_endpoint();

        let orchestrator = EngineOrchestrator::bind(EngineOrchestratorOptions {
            initial_video_extradata: placeholder_video_extradata(&config),
            initial_audio_tracks: Vec::new(),
            config,
            config_path,
            ipc_endpoint: endpoint.clone(),
            gallery_db_path,
            thumb_cache_dir,
            fallback_dirs: retrace_config::fallback_output_dirs(),
            notifier: Arc::new(TracingNotifier),
            hardware: Arc::new(NullHardwareProvider::new()),
            telemetry_tick_interval: Duration::from_secs(1),
        })
        .await?;

        let handle = orchestrator.handle();
        let sync_handle = handle.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(err) = sync_handle.sync_gallery() {
                tracing::debug!(error = %err, "initial gallery sync skipped");
            }
        });

        let ctrl_c_handle = handle.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                tracing::info!("received Ctrl-C; shutting down retrace-engine");
                ctrl_c_handle.request_shutdown();
            }
        });

        tracing::info!(endpoint = %endpoint, "retrace-engine headless daemon listening");
        orchestrator.run().await
    }
}

#[cfg(windows)]
mod win_main {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, RwLock, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use retrace_audio_win::{
        WasapiCaptureManager, enumerate_audio_devices, supports_process_loopback,
    };
    use retrace_capture_win::{
        AdapterTopology, CaptureBackend, CaptureError, CaptureSessionConfig, CaptureSupervisor,
        DxgiDda1Capture, EncodeDeviceTarget, FramePacer, TickAction, TransferMode,
        WgcMonitorCapture, connected_screens, create_capture_d3d11_device, enumerate_adapters,
        enumerate_monitors, is_screen_withheld, luid_to_u64, qpc_now_us, select_monitor,
    };
    use retrace_config::{AudioConfig, InstallUpdates, RetraceConfig};
    use retrace_core::{
        CaptureTarget, ClockUs, EncodedAudioPacket, EncoderBackendKind, GpuVendor, Language,
        MonitorInfo, Notifier, ReplayState, RetraceError, SaveNotification, TracingNotifier,
        VideoFrame, set_language, tr, update,
    };
    use retrace_encode_win::{
        EncoderFactory, EncoderInitParams, WindowsEncoderProvider, probe_gpu_encoders_with_adapters,
    };
    use retrace_engine::autostart;
    use retrace_engine::chime::ChimePlayer;
    use retrace_engine::crash_restart::{self, Cause, Takeover};
    use retrace_engine::filename::is_retrace_process;
    use retrace_engine::game_watch::{self, GameFinder, GameWatch, WatchAction};
    use retrace_engine::hotkey::{GlobalHotkeyService, HotkeyAction, HotkeyEvent};
    use retrace_engine::orchestrator::{
        EngineHandle, EngineHardwareProvider, EngineOrchestrator, EngineOrchestratorOptions,
        HardwareInventory,
    };
    use retrace_engine::pipeline_health::{EncodeWatchdog, OutageAlert, RebuildPolicy};
    use retrace_engine::sound_keeper::{SoundKeeper, SoundNews};
    use retrace_engine::toast_pill::{PillAccent, ToastPillOverlay};
    use retrace_engine::tray::{
        TrayAction, TrayController, TrayStatus, format_tray_tooltip, open_clips_folder,
        spawn_retrace_ui,
    };
    use retrace_ipc::EngineEvent;
    use tokio::sync::broadcast;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, RPC_E_CHANGED_MODE, S_FALSE,
        S_OK, WAIT_OBJECT_0,
    };
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, IDXGIAdapter1,
        IDXGIFactory1,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, INFINITE, OpenProcess, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, WaitForSingleObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GW_HWNDNEXT, GetForegroundWindow, GetShellWindow, GetWindow, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    };
    use windows::core::{PCWSTR, PWSTR, w};

    use super::{
        default_config_path, default_data_dir, default_endpoint, load_initial_config,
        placeholder_video_extradata,
    };

    const SINGLETON_MUTEX_NAME: &str = r"Local\RetraceEngineSingleton";

    /// Set by the installer and `scripts/dev.ps1` to make the engine exit cleanly.
    const QUIT_EVENT_NAME: PCWSTR = w!(r"Local\RetraceEngineQuit");

    /// Returns a receiver that resolves when another program asks the engine to quit.
    fn listen_for_quit_request() -> Result<tokio::sync::oneshot::Receiver<()>, RetraceError> {
        let event = unsafe { CreateEventW(None, false, false, QUIT_EVENT_NAME) }
            .map_err(|e| RetraceError::Unsupported(format!("CreateEventW failed: {e}")))?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        // Handles are plain numbers that any thread of the process may use.
        let raw = event.0 as usize;
        thread::Builder::new()
            .name("retrace-quit-request".to_string())
            .spawn(move || {
                // Lives until the process ends when nobody asks, so the event is never closed.
                if unsafe { WaitForSingleObject(HANDLE(raw as *mut _), INFINITE) } == WAIT_OBJECT_0
                {
                    let _ = tx.send(());
                }
            })?;
        Ok(rx)
    }

    struct SingleInstanceMutex(HANDLE);

    impl SingleInstanceMutex {
        fn try_acquire() -> Result<Option<Self>, RetraceError> {
            let wide: Vec<u16> = OsStr::new(SINGLETON_MUTEX_NAME)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }
                .map_err(|e| RetraceError::Unsupported(format!("CreateMutexW failed: {e}")))?;
            let last_err = unsafe { GetLastError() };
            if last_err == ERROR_ALREADY_EXISTS {
                unsafe {
                    let _ = CloseHandle(handle);
                }
                return Ok(None);
            }
            Ok(Some(Self(handle)))
        }
    }

    impl Drop for SingleInstanceMutex {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    struct ComMtaGuard {
        should_uninit: bool,
    }

    impl ComMtaGuard {
        fn enter() -> Self {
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

    struct WindowsNotifier {
        config: Arc<RwLock<RetraceConfig>>,
        toast: Option<ToastPillOverlay>,
        chime: Option<ChimePlayer>,
    }

    impl WindowsNotifier {
        fn new(config: Arc<RwLock<RetraceConfig>>) -> Self {
            let toast = match ToastPillOverlay::new() {
                Ok(t) => Some(t),
                Err(err) => {
                    tracing::warn!(error = %err, "toast pill overlay unavailable");
                    None
                }
            };
            let chime = match ChimePlayer::new() {
                Ok(c) => Some(c),
                Err(err) => {
                    tracing::warn!(error = %err, "WASAPI chime player unavailable");
                    None
                }
            };
            Self {
                config,
                toast,
                chime,
            }
        }

        /// Shows an alert in the corner, for the time the user chose but not under `min_ms`.
        fn alert(&self, accent: PillAccent, min_ms: u32, title: &str, message: &str) {
            let notif_cfg = self
                .config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .notifications
                .clone();
            if notif_cfg.overlay_enabled
                && let Some(toast) = &self.toast
            {
                toast.show_alert(
                    title,
                    message,
                    accent,
                    notif_cfg.corner,
                    notif_cfg.duration_ms.max(min_ms),
                );
            }
        }
    }

    impl Notifier for WindowsNotifier {
        fn notify_clip_saved(&self, notification: &SaveNotification) {
            TracingNotifier.notify_clip_saved(notification);
            let notif_cfg = self
                .config
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .notifications
                .clone();
            if notif_cfg.overlay_enabled
                && let Some(toast) = &self.toast
            {
                toast.show_saved(notification, notif_cfg.corner, notif_cfg.duration_ms);
            }
            if notif_cfg.chime_enabled
                && let Some(chime) = &self.chime
            {
                chime.play(notif_cfg.chime_volume);
            }
        }

        fn notify_error(&self, title: &str, message: &str) {
            TracingNotifier.notify_error(title, message);
            self.alert(PillAccent::Error, 3_000, title, message);
        }

        fn notify_info(&self, title: &str, message: &str) {
            TracingNotifier.notify_info(title, message);
            self.alert(PillAccent::Success, 3_000, title, message);
        }

        fn notify_hotkey_conflict(&self, hotkey: &str, reason: &str) {
            TracingNotifier.notify_hotkey_conflict(hotkey, reason);
            self.alert(
                PillAccent::Warning,
                3_500,
                tr("Shortcut taken", "Kısayol dolu"),
                &tr!(
                    "Another program uses {hotkey}. Choose another one in Retrace.",
                    "{hotkey} tuşunu başka bir program kullanıyor. Retrace'te başka bir kısayol seç.",
                ),
            );
        }

        fn notify_encoder_fallback(
            &self,
            requested: EncoderBackendKind,
            active: EncoderBackendKind,
            reason: &str,
        ) {
            TracingNotifier.notify_encoder_fallback(requested, active, reason);
            self.alert(
                PillAccent::Warning,
                3_500,
                tr("Encoder changed", "Kodlayıcı değişti"),
                &tr!(
                    "{active} instead of {requested}",
                    "{requested} yerine {active}",
                ),
            );
        }
    }

    struct ActiveCaptureWorker {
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

    struct WindowsHardwareRuntime {
        shared_config: Arc<RwLock<RetraceConfig>>,
        engine_handle: Mutex<Option<EngineHandle>>,
        hotkey_service: Mutex<Option<Arc<GlobalHotkeyService>>>,
        lifecycle_lock: Mutex<()>,
        worker: Mutex<Option<ActiveCaptureWorker>>,
        shutting_down: AtomicBool,
        mic_muted: Arc<AtomicBool>,
    }

    impl WindowsHardwareRuntime {
        fn new(shared_config: Arc<RwLock<RetraceConfig>>) -> Self {
            Self {
                shared_config,
                engine_handle: Mutex::new(None),
                hotkey_service: Mutex::new(None),
                lifecycle_lock: Mutex::new(()),
                worker: Mutex::new(None),
                shutting_down: AtomicBool::new(false),
                mic_muted: Arc::new(AtomicBool::new(false)),
            }
        }

        fn begin_shutdown(&self) {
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
            let thread_mic = Arc::clone(&self.mic_muted);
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

        fn attach_engine_handle(&self, handle: EngineHandle) {
            let mut guard = self.engine_handle.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(handle);
        }

        fn attach_hotkey_service(&self, svc: Arc<GlobalHotkeyService>) {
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
        fn detach(&self) {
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

            if prev.hotkeys != config.hotkeys
                && let Some(svc) = self
                    .hotkey_service
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
            {
                if let Some(handle) = self.current_engine_handle() {
                    handle.clear_hotkey_conflict();
                }
                svc.update_config(&config.hotkeys);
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

        fn toggle_mic_mute(&self) -> Result<bool, RetraceError> {
            let prev = self.mic_muted.fetch_xor(true, Ordering::AcqRel);
            let now_muted = !prev;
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
                .hotkeys
                .clone();
            let own_bindings = [
                Some(current_cfg.save_replay.as_str()),
                current_cfg.toggle_buffer.as_deref(),
                current_cfg.toggle_mic_mute.as_deref(),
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

    enum WinCaptureInner {
        Dda(DxgiDda1Capture),
        Wgc(WgcMonitorCapture),
    }

    struct WinCaptureBackend {
        inner: WinCaptureInner,
        next_timeout_ms: u32,
        /// The screen the user chose, unless it is the primary one.
        chosen_screen: Option<String>,
        /// Screens connected when capture was last opened.
        screens: i32,
    }

    impl WinCaptureBackend {
        fn open(
            session_cfg: CaptureSessionConfig,
            encode_target: EncodeDeviceTarget,
        ) -> Result<Self, RetraceError> {
            let default_timeout = session_cfg.acquire_timeout_ms;
            let chosen_screen = match &session_cfg.target {
                CaptureTarget::PrimaryMonitor => None,
                CaptureTarget::MonitorId(id) => Some(id.clone()),
            };
            let screens = connected_screens();
            let inner = match DxgiDda1Capture::new(session_cfg.clone(), Some(encode_target.clone()))
            {
                Ok(dda) => WinCaptureInner::Dda(dda),
                // The fallback may open behind the lock screen, and would then stay in use.
                Err(dda_err) if is_screen_withheld() => return Err(dda_err),
                Err(dda_err) => {
                    tracing::warn!(
                        error = %dda_err,
                        "DxgiDda1Capture initialization failed; falling back to WgcMonitorCapture"
                    );
                    let wgc = WgcMonitorCapture::new(session_cfg, Some(encode_target))?;
                    WinCaptureInner::Wgc(wgc)
                }
            };
            Ok(Self {
                inner,
                next_timeout_ms: default_timeout,
                chosen_screen,
                screens,
            })
        }

        /// Whether the primary screen is recorded because the chosen one is not connected.
        fn records_stand_in(&self) -> bool {
            let chosen = self.chosen_screen.as_ref();
            chosen.is_some_and(|id| *id != self.monitor().id)
        }

        #[inline]
        fn set_acquire_timeout_ms(&mut self, timeout_ms: u32) {
            self.next_timeout_ms = timeout_ms;
        }

        #[inline]
        fn is_wgc(&self) -> bool {
            matches!(self.inner, WinCaptureInner::Wgc(_))
        }

        fn monitor(&self) -> &MonitorInfo {
            match &self.inner {
                WinCaptureInner::Dda(c) => c.monitor(),
                WinCaptureInner::Wgc(c) => c.monitor(),
            }
        }

        fn output_dimensions(&self) -> (u32, u32) {
            match &self.inner {
                WinCaptureInner::Dda(c) => c.output_dimensions(),
                WinCaptureInner::Wgc(c) => c.output_dimensions(),
            }
        }

        fn repeat_last_frame(&self, pts_us: ClockUs) -> Option<VideoFrame> {
            match &self.inner {
                WinCaptureInner::Dda(c) => c.repeat_last_frame(pts_us),
                WinCaptureInner::Wgc(c) => c.repeat_last_frame(pts_us),
            }
        }
    }

    impl CaptureBackend for WinCaptureBackend {
        type Frame = VideoFrame;

        fn acquire_next(&mut self) -> Result<Self::Frame, CaptureError> {
            if self.records_stand_in() && connected_screens() != self.screens {
                // Opening it again finds the chosen screen if that is the new one.
                return Err(CaptureError::AccessLost);
            }
            match &mut self.inner {
                WinCaptureInner::Dda(c) => c.acquire_with_timeout(self.next_timeout_ms),
                WinCaptureInner::Wgc(c) => c.try_acquire_frame(),
            }
        }

        fn reinitialize(&mut self, hdr_hint: Option<bool>) -> Result<(), CaptureError> {
            self.screens = connected_screens();
            match &mut self.inner {
                WinCaptureInner::Dda(c) => c.reinitialize(hdr_hint),
                WinCaptureInner::Wgc(c) => c.reinitialize(hdr_hint),
            }
        }

        fn is_hdr_active(&self) -> bool {
            match &self.inner {
                WinCaptureInner::Dda(c) => c.is_hdr_active(),
                WinCaptureInner::Wgc(c) => c.is_hdr_active(),
            }
        }

        fn is_screen_withheld(&self) -> bool {
            is_screen_withheld()
        }
    }

    fn find_dxgi_adapter_by_luid(
        target_luid: u64,
    ) -> Result<(IDXGIAdapter1, String), RetraceError> {
        let factory: IDXGIFactory1 = unsafe {
            CreateDXGIFactory1()
                .map_err(|e| RetraceError::Capture(format!("CreateDXGIFactory1 failed: {e}")))?
        };

        let mut idx = 0u32;
        let mut fallback: Option<(IDXGIAdapter1, String)> = None;
        loop {
            let adapter = match unsafe { factory.EnumAdapters1(idx) } {
                Ok(a) => a,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => {
                    return Err(RetraceError::Capture(format!(
                        "EnumAdapters1({idx}) failed: {e}"
                    )));
                }
            };
            idx = idx.saturating_add(1);

            let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
                continue;
            };
            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            let luid = luid_to_u64(desc.AdapterLuid);
            let end = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..end]);

            if luid == target_luid {
                return Ok((adapter, name));
            }
            if fallback.is_none() {
                fallback = Some((adapter, name));
            }
        }

        fallback.ok_or_else(|| {
            RetraceError::Capture("no hardware DXGI graphics adapter found".to_string())
        })
    }

    /// Records until it is stopped. Holds what has to outlive a single video session: the sound,
    /// and what the user was told.
    struct Recorder {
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

    type OpenSound = fn(&AudioConfig) -> Result<WasapiCaptureManager, RetraceError>;

    impl Recorder {
        fn new(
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

        fn run(&mut self) {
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
                                    tr(
                                        "Clips can be saved again.",
                                        "Yeniden klip kaydedebilirsin.",
                                    ),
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

    /// Names the app being recorded: the foreground one, or the next window below it when the
    /// clip is saved from Retrace itself.
    fn query_foreground_app_name() -> String {
        /// Bounds the walk, since windows can be reordered while it runs.
        const MAX_WINDOWS: usize = 512;

        let foreground = unsafe { GetForegroundWindow() };
        if foreground.is_invalid() {
            return retrace_engine::FALLBACK_APP_NAME.to_string();
        }
        if let Some(name) = window_app_name(foreground).filter(|n| !is_retrace_process(n)) {
            return name;
        }

        let desktop = unsafe { GetShellWindow() };
        let mut hwnd = foreground;
        for _ in 0..MAX_WINDOWS {
            hwnd = match unsafe { GetWindow(hwnd, GW_HWNDNEXT) } {
                Ok(next) if !next.is_invalid() && next != desktop => next,
                _ => break,
            };
            if is_app_window(hwnd)
                && let Some(name) = window_app_name(hwnd).filter(|n| !is_retrace_process(n))
            {
                return name;
            }
        }
        retrace_engine::FALLBACK_APP_NAME.to_string()
    }

    /// Returns `true` for windows the user can see and would recognize as an app.
    fn is_app_window(hwnd: HWND) -> bool {
        let mut cloaked = 0u32;
        unsafe {
            let _ = DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            );
            cloaked == 0
                && IsWindowVisible(hwnd).as_bool()
                && !IsIconic(hwnd).as_bool()
                && GetWindowTextLengthW(hwnd) > 0
        }
    }

    fn window_app_name(hwnd: HWND) -> Option<String> {
        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }

        if pid != 0
            && let Ok(proc_handle) =
                unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        {
            let mut buf = vec![0u16; 1024];
            let mut size = buf.len() as u32;
            let ok = unsafe {
                QueryFullProcessImageNameW(
                    proc_handle,
                    PROCESS_NAME_WIN32,
                    PWSTR(buf.as_mut_ptr()),
                    &mut size,
                )
            };
            unsafe {
                let _ = CloseHandle(proc_handle);
            }
            if ok.is_ok() && size > 0 {
                let full_path = String::from_utf16_lossy(&buf[..size as usize]);
                if let Some(stem) = Path::new(&full_path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    return Some(stem.to_string());
                }
            }
        }

        // Fallback to window title if process path query is restricted.
        let mut title_buf = vec![0u16; 256];
        let len = unsafe { GetWindowTextW(hwnd, &mut title_buf) };
        if len > 0 {
            let title = String::from_utf16_lossy(&title_buf[..len as usize]);
            let trimmed = title.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }

        None
    }

    /// Starts and stops recording with games while the user wants that.
    async fn record_in_games(handle: EngineHandle) {
        let mut shutdown = handle.subscribe_shutdown();
        let mut ticks = tokio::time::interval(game_watch::POLL_INTERVAL);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut watch = GameWatch::default();
        let mut finder = Some(GameFinder::default());
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = ticks.tick() => {}
            }
            if !handle.get_config().general.record_in_games {
                watch = GameWatch::default();
                continue;
            }
            let mut looking = finder.take().unwrap_or_default();
            let Ok((looked, running)) = tokio::task::spawn_blocking(move || {
                let running = looking.running_game();
                (looking, running)
            })
            .await
            else {
                continue;
            };
            finder = Some(looked);
            // Checked after the lookup, so a manual start or stop in the meantime counts.
            let recording = handle.get_status().state != ReplayState::Stopped;
            let result = match watch.update(Instant::now(), running, recording) {
                Some(WatchAction::Start) => {
                    tracing::info!("a game started, recording");
                    handle.start_buffer_async().await
                }
                Some(WatchAction::Stop) => {
                    tracing::info!("no game is running, recording stopped");
                    handle.stop_buffer_async().await
                }
                None => Ok(()),
            };
            if let Err(err) = result {
                tracing::warn!(error = %err, "could not follow the game");
                handle.notify_error(
                    tr("Could not start recording", "Kayıt başlatılamadı"),
                    &err.explain(),
                );
            }
        }
    }

    /// Lets the window's program install an update that was downloaded, if the user wants that now.
    /// It checks the update, and leaves it alone while a window is open.
    fn install_update_if_wanted(config: &RetraceConfig, when: &str) {
        if config.general.install_updates != InstallUpdates::OnStartOrQuit
            || !update::has_update(&update::updates_dir(&default_data_dir()))
        {
            return;
        }
        let started = std::env::current_exe().and_then(|exe| {
            std::process::Command::new(exe.with_file_name("retrace-ui.exe"))
                .args([update::INSTALL_ARG, when])
                .spawn()
        });
        match started {
            Ok(_) => tracing::info!(when, "a downloaded update may be installed now"),
            Err(err) => tracing::warn!(error = %err, "could not start the update"),
        }
    }

    /// How long an engine that takes over waits for the old one to be gone.
    const TAKEOVER_TIMEOUT: Duration = Duration::from_secs(20);

    pub async fn run() -> Result<(), RetraceError> {
        let args = std::env::args_os().map(|arg| arg.to_string_lossy().into_owned());
        let takeover = crash_restart::takeover(args);
        let mut singleton_guard = SingleInstanceMutex::try_acquire()?;
        let give_up = Instant::now() + TAKEOVER_TIMEOUT;
        while takeover.is_some() && singleton_guard.is_none() && Instant::now() < give_up {
            tokio::time::sleep(Duration::from_millis(100)).await;
            singleton_guard = SingleInstanceMutex::try_acquire()?;
        }
        let Some(singleton_guard) = singleton_guard else {
            tracing::info!("retrace-engine is already running; exiting cleanly");
            return Ok(());
        };
        // Held until the process ends rather than until this function returns: a clip may still be
        // written after that, and the installer waits for this mutex before replacing files.
        std::mem::forget(singleton_guard);

        if let Err(err) =
            crash_restart::arm(crash_restart::MIN_UPTIME, crash_restart::start_successor)
        {
            tracing::warn!(error = %err, "the engine will not start again after a crash");
        }

        let config_path = default_config_path();
        let mut config = load_initial_config(&config_path);
        // The installer and Task Manager change this setting too, so show what Windows will do.
        config.general.start_with_windows = autostart::is_enabled();
        set_language(Language::from_setting(&config.general.language));
        // After a crash the user is probably in a game: open no window, and record as before. After
        // an update the installer opens the window if it was open.
        let open_window = takeover.is_none() && !config.general.start_minimized;
        let auto_start = takeover.map_or(config.general.auto_start_buffer, |t| t.was_recording)
            && !config.general.record_in_games;
        if takeover.is_none() && !open_window {
            install_update_if_wanted(&config, update::WHEN_STARTED);
        }
        let save_hotkey = config.hotkeys.save_replay.clone();
        let hotkey_cfg = config.hotkeys.clone();

        let shared_config = Arc::new(RwLock::new(config.clone()));
        let notifier: Arc<dyn Notifier> =
            Arc::new(WindowsNotifier::new(Arc::clone(&shared_config)));
        let hardware = Arc::new(WindowsHardwareRuntime::new(Arc::clone(&shared_config)));

        let data_dir = default_data_dir();
        let gallery_db_path = data_dir.join("gallery.db");
        let thumb_cache_dir = data_dir.join("thumbs");
        let endpoint = default_endpoint();

        let orchestrator = EngineOrchestrator::bind(EngineOrchestratorOptions {
            initial_video_extradata: placeholder_video_extradata(&config),
            initial_audio_tracks: Vec::new(),
            config,
            config_path,
            ipc_endpoint: endpoint.clone(),
            gallery_db_path,
            thumb_cache_dir,
            fallback_dirs: retrace_config::fallback_output_dirs(),
            notifier,
            hardware: hardware.clone(),
            telemetry_tick_interval: Duration::from_secs(1),
        })
        .await?;

        let handle = orchestrator.handle();
        hardware.attach_engine_handle(handle.clone());

        match listen_for_quit_request() {
            Ok(quit) => {
                let quit_handle = handle.clone();
                let mut quit_shutdown = handle.subscribe_shutdown();
                tokio::spawn(async move {
                    tokio::select! {
                        Ok(()) = quit => {
                            tracing::info!("asked to quit by another program");
                            quit_handle.request_shutdown();
                        }
                        _ = quit_shutdown.changed() => {}
                    }
                });
            }
            Err(err) => tracing::warn!(error = %err, "cannot listen for quit requests"),
        }

        // Background initial gallery sync.
        let sync_handle = handle.clone();
        let sync_task = tokio::task::spawn_blocking(move || {
            if let Err(err) = sync_handle.sync_gallery() {
                tracing::debug!(error = %err, "initial gallery sync skipped");
            }
        });

        let mut background_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
        let toggle_tasks: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>> =
            Arc::new(Mutex::new(Vec::new()));

        // Start Global Hotkey listener (RegisterHotKey + optional WM_INPUT fallback).
        let hotkey_guard = match GlobalHotkeyService::start(&hotkey_cfg) {
            Ok((svc, mut hk_rx)) => {
                let svc = Arc::new(svc);
                hardware.attach_hotkey_service(Arc::clone(&svc));
                let hk_handle = handle.clone();
                let hk_hw = Arc::clone(&hardware);
                let hk_toggle_tasks = Arc::clone(&toggle_tasks);
                let mut hk_shutdown = handle.subscribe_shutdown();
                let task = tokio::spawn(async move {
                    loop {
                        if *hk_shutdown.borrow() {
                            break;
                        }
                        tokio::select! {
                                                    changed = hk_shutdown.changed() => {
                                                        if changed.is_err() || *hk_shutdown.borrow() {
                                                            break;
                                                        }
                                                    }
                                                    maybe_evt = hk_rx.recv() => {
                                                        let Some(evt) = maybe_evt else {
                                                            break;
                                                        };
                                                        match evt {
                                                            HotkeyEvent::Triggered(
                                                                action @ (HotkeyAction::SaveReplay | HotkeyAction::SaveLast(_)),
                                                            ) => {
                                                                let secs = match action {
                                                                    HotkeyAction::SaveLast(secs) => Some(secs),
                                                                    _ => None,
                                                                };
                                                                let save_h = hk_handle.clone();
                                                                tokio::spawn(async move {
                                                                    if let Err(err) = save_h.trigger_save_replay(secs).await {
                                                                        tracing::warn!(error = %err, "hotkey SaveReplay failed");
                                                                    }
                                                                });
                                                            }
                                                            HotkeyEvent::Triggered(HotkeyAction::ToggleBuffer) => {
                                                                if *hk_shutdown.borrow() {
                                                                    break;
                                                                }
                                                                let toggle_h = hk_handle.clone();
                                                                let t = tokio::spawn(async move {
                                                                    if let Err(err) = toggle_h.toggle_buffer_async().await {
                                                                        tracing::warn!(error = %err, "hotkey ToggleBuffer failed");
                                                                        toggle_h.notify_error(
                                                                            tr("Could not start or stop recording", "Kayıt başlatılamadı ya da durdurulamadı"),
                        &err.explain(),
                                                                        );
                                                                    }
                                                                });
                                                                let mut guard = hk_toggle_tasks
                                                                    .lock()
                                                                    .unwrap_or_else(|e| e.into_inner());
                                                                guard.retain(|h| !h.is_finished());
                                                                guard.push(t);
                                                            }
                                                            HotkeyEvent::Triggered(HotkeyAction::ToggleMicMute) => {
                                                                if let Err(err) = hk_hw.toggle_mic_mute() {
                                                                    tracing::warn!(error = %err, "hotkey ToggleMicMute failed");
                                                                }
                                                            }
                                                            HotkeyEvent::Conflict { hotkey, reason, .. } => {
                                                                hk_handle.report_hotkey_conflict(hotkey, reason);
                                                            }
                                                        }
                                                    }
                                                }
                    }
                });
                background_tasks.push(task);
                Some(svc)
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to start GlobalHotkeyService");
                None
            }
        };

        // Harmless when the window itself started the engine: a second one only focuses it.
        if open_window && let Err(err) = spawn_retrace_ui() {
            tracing::warn!(error = %err, "could not open the Retrace window at startup");
        }

        // Start Windows system tray icon and context menu.
        let initial_tray_status = if auto_start {
            TrayStatus::Buffering
        } else {
            TrayStatus::Stopped
        };
        let tray_guard = match TrayController::start(initial_tray_status, &save_hotkey) {
            Ok((tray, mut tray_rx)) => {
                let tray = Arc::new(tray);
                let tray_handle = handle.clone();
                let tray_hw = Arc::clone(&hardware);
                let tray_toggle_tasks = Arc::clone(&toggle_tasks);
                let mut action_shutdown = handle.subscribe_shutdown();
                let action_task = tokio::spawn(async move {
                    loop {
                        if *action_shutdown.borrow() {
                            break;
                        }
                        tokio::select! {
                                                    changed = action_shutdown.changed() => {
                                                        if changed.is_err() || *action_shutdown.borrow() {
                                                            break;
                                                        }
                                                    }
                                                    maybe_action = tray_rx.recv() => {
                                                        let Some(action) = maybe_action else {
                                                            break;
                                                        };
                                                        match action {
                                                            TrayAction::OpenUi => {
                                                                let err_h = tray_handle.clone();
                                                                tokio::spawn(async move {
                                                                    match tokio::task::spawn_blocking(spawn_retrace_ui).await {
                                                                        Ok(Ok(())) => {}
                                                                        Ok(Err(err)) => {
                                                                            tracing::warn!(error = %err, "failed to launch retrace-ui.exe");
                                                                            err_h.notify_error(
                                                                                tr("Could not open Retrace", "Retrace açılamadı"),
                                                                                &err.explain(),
                                                                            );
                                                                        }
                                                                        Err(err) => {
                                                                            tracing::warn!(error = %err, "spawn_retrace_ui task failed");
                                                                        }
                                                                    }
                                                                });
                                                            }
                                                            TrayAction::SaveReplay => {
                                                                let save_h = tray_handle.clone();
                                                                tokio::spawn(async move {
                                                                    if let Err(err) = save_h.trigger_save_replay(None).await {
                                                                        tracing::warn!(error = %err, "tray SaveReplay failed");
                                                                    }
                                                                });
                                                            }
                                                            TrayAction::ToggleBuffer => {
                                                                if *action_shutdown.borrow() {
                                                                    break;
                                                                }
                                                                let toggle_h = tray_handle.clone();
                                                                let t = tokio::spawn(async move {
                                                                    if let Err(err) = toggle_h.toggle_buffer_async().await {
                                                                        tracing::warn!(error = %err, "tray ToggleBuffer failed");
                                                                        toggle_h.notify_error(
                                                                            tr("Could not start or stop recording", "Kayıt başlatılamadı ya da durdurulamadı"),
                        &err.explain(),
                                                                        );
                                                                    }
                                                                });
                                                                let mut guard = tray_toggle_tasks
                                                                    .lock()
                                                                    .unwrap_or_else(|e| e.into_inner());
                                                                guard.retain(|h| !h.is_finished());
                                                                guard.push(t);
                                                            }
                                                            TrayAction::OpenClipsFolder => {
                                                                let dir = tray_handle.get_config().replay.output_dir;
                                                                let hw = Arc::clone(&tray_hw);
                                                                let err_h = tray_handle.clone();
                                                                tokio::spawn(async move {
                                                                    match tokio::task::spawn_blocking(move || hw.open_clips_folder(&dir)).await {
                                                                        Ok(Ok(())) => {}
                                                                        Ok(Err(err)) => {
                                                                            tracing::warn!(error = %err, "tray OpenClipsFolder failed");
                                                                            err_h.notify_error(
                                                                                tr("Could not open the folder", "Klasör açılamadı"),
                                                                                &err.explain(),
                                                                            );
                                                                        }
                                                                        Err(err) => {
                                                                            tracing::warn!(error = %err, "open_clips_folder task failed");
                                                                        }
                                                                    }
                                                                });
                                                            }
                                                            TrayAction::Exit => {
                                                                let config = tray_handle.get_config();
                                                                install_update_if_wanted(&config, update::WHEN_QUIT);
                                                                tray_handle.request_shutdown();
                                                                tray_hw.begin_shutdown();
                                                                let _ = tray_handle.stop_buffer_async().await;
                                                                break;
                                                            }
                                                        }
                                                    }
                                                }
                    }
                });
                background_tasks.push(action_task);

                // Keep tray status dot and tooltip synchronized with live EngineEvents.
                let tray_sync = Arc::clone(&tray);
                let sync_h = handle.clone();
                let mut ev_rx = handle.subscribe_events();
                let mut sync_shutdown = handle.subscribe_shutdown();
                let tray_sync_task = tokio::spawn(async move {
                    loop {
                        if *sync_shutdown.borrow() {
                            break;
                        }
                        tokio::select! {
                            changed = sync_shutdown.changed() => {
                                if changed.is_err() || *sync_shutdown.borrow() {
                                    break;
                                }
                            }
                            evt_res = ev_rx.recv() => {
                                match evt_res {
                                    Ok(EngineEvent::TelemetryTick(tel)) => {
                                        let hk = sync_h.get_config().hotkeys.save_replay;
                                        tray_sync.update_status(
                                            TrayStatus::from_telemetry(&tel),
                                            format_tray_tooltip(&tel),
                                            tel.state != ReplayState::Stopped,
                                            hk,
                                        );
                                    }
                                    Ok(
                                        EngineEvent::RecoveryStateChanged { .. }
                                        | EngineEvent::HotkeyConflict { .. },
                                    ) => {
                                        let tel = sync_h.get_status();
                                        let hk = sync_h.get_config().hotkeys.save_replay;
                                        tray_sync.update_status(
                                            TrayStatus::from_telemetry(&tel),
                                            format_tray_tooltip(&tel),
                                            tel.state != ReplayState::Stopped,
                                            hk,
                                        );
                                    }
                                    Ok(_) => {}
                                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                                        tracing::debug!(
                                            skipped,
                                            "tray sync lagged behind engine event stream"
                                        );
                                        let tel = sync_h.get_status();
                                        let hk = sync_h.get_config().hotkeys.save_replay;
                                        tray_sync.update_status(
                                            TrayStatus::from_telemetry(&tel),
                                            format_tray_tooltip(&tel),
                                            tel.state != ReplayState::Stopped,
                                            hk,
                                        );
                                    }
                                    Err(broadcast::error::RecvError::Closed) => break,
                                }
                            }
                        }
                    }
                });
                background_tasks.push(tray_sync_task);

                Some(tray)
            }
            Err(err) => {
                tracing::warn!(error = %err, "system tray icon unavailable");
                None
            }
        };

        if auto_start && let Err(err) = handle.start_buffer_async().await {
            tracing::error!(error = %err, "failed to auto-start replay buffer");
        }

        if let Some(Takeover {
            cause: Cause::Update,
            was_recording,
        }) = takeover
        {
            tracing::info!(was_recording, "took over after an update");
        }
        if let Some(Takeover {
            cause: Cause::Crash,
            was_recording,
        }) = takeover
        {
            tracing::warn!(was_recording, "took over from an engine that crashed");
            handle.notify_info(
                tr("Retrace restarted", "Retrace yeniden başladı"),
                if was_recording {
                    tr(
                        "It crashed and is recording again. What was in memory is lost.",
                        "Çöktü, yeniden kaydediyor. Bellekteki son anlar silindi.",
                    )
                } else {
                    tr("It had crashed.", "Beklenmedik şekilde kapanmıştı.")
                },
            );
        }

        background_tasks.push(tokio::spawn(record_in_games(handle.clone())));

        tracing::info!(endpoint = %endpoint, "retrace-engine listening");
        let run_result = orchestrator.run().await;

        // Deterministic teardown order:
        // 1. Signal shutdown on both EngineState and WindowsHardwareRuntime so no new
        //    capture worker or ToggleBuffer task can start.
        // 2. Stop capture worker on blocking pool so its EngineHandle drops cleanly.
        // 3. Join (or abort on timeout) all background loops so no more ToggleBuffer tasks spawn.
        // 4. Join (or abort on timeout) all tracked ToggleBuffer tasks.
        // 5. Detach hardware cyclic references (re-joining any remaining worker) before dropping guards.
        handle.request_shutdown();
        hardware.begin_shutdown();
        let stop_hw = Arc::clone(&hardware);
        let _ = tokio::task::spawn_blocking(move || stop_hw.stop_buffer()).await;

        for mut task in background_tasks {
            if tokio::time::timeout(Duration::from_secs(2), &mut task)
                .await
                .is_err()
            {
                task.abort();
                let _ = task.await;
            }
        }
        let pending_toggles = {
            let mut guard = toggle_tasks.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        for mut task in pending_toggles {
            if tokio::time::timeout(Duration::from_secs(2), &mut task)
                .await
                .is_err()
            {
                task.abort();
                let _ = task.await;
            }
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), sync_task).await;

        hardware.detach();
        drop(handle);
        drop(tray_guard);
        drop(hotkey_guard);
        drop(hardware);
        tracing::info!("retrace-engine stopped");
        run_result
    }
}
