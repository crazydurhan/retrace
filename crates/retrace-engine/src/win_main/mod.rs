//! The engine on Windows: starts everything and shuts it down again.

mod capture;
mod foreground;
mod hardware;
mod notifier;
mod recorder;

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use retrace_config::{InstallUpdates, RetraceConfig};
use retrace_core::{Language, Notifier, ReplayState, RetraceError, set_language, tr, update};
use retrace_engine::crash_restart::{self, Cause, Takeover};
use retrace_engine::hotkey::{GlobalHotkeyService, HotkeyAction, HotkeyEvent};
use retrace_engine::mic_mute::MicMute;
use retrace_engine::orchestrator::{
    EngineHardwareProvider, EngineOrchestrator, EngineOrchestratorOptions,
};
use retrace_engine::startup_settings;
use retrace_engine::tray::{
    TrayAction, TrayController, TrayStatus, format_tray_tooltip, spawn_retrace_ui,
};
use retrace_engine::{auto_clip, autostart};
use retrace_ipc::EngineEvent;
use tokio::sync::broadcast;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, INFINITE, WaitForSingleObject,
};
use windows::core::{PCWSTR, w};

use self::foreground::record_in_games;
use self::hardware::WindowsHardwareRuntime;
use self::notifier::WindowsNotifier;
use super::{default_config_path, default_data_dir, default_endpoint, placeholder_video_extradata};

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
            if unsafe { WaitForSingleObject(HANDLE(raw as *mut _), INFINITE) } == WAIT_OBJECT_0 {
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
    if std::env::args_os().any(|arg| arg == auto_clip::REMOVE_FILES_ARG) {
        auto_clip::remove_game_files(auto_clip::steam_folder().as_deref());
        return Ok(());
    }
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

    if let Err(err) = crash_restart::arm(crash_restart::MIN_UPTIME, crash_restart::start_successor)
    {
        tracing::warn!(error = %err, "the engine will not start again after a crash");
    }

    let config_path = default_config_path();
    let (mut config, settings_problem) = startup_settings::load(&config_path);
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
    let hotkey_cfg = config.active_hotkeys();

    let shared_config = Arc::new(RwLock::new(config.clone()));
    let notifier: Arc<dyn Notifier> = Arc::new(WindowsNotifier::new(Arc::clone(&shared_config)));
    let data_dir = default_data_dir();
    let mic_mute = MicMute::new(&data_dir, takeover.is_some());
    let hardware = Arc::new(WindowsHardwareRuntime::new(
        Arc::clone(&shared_config),
        mic_mute,
    ));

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
    if let Some(problem) = settings_problem {
        let (title, text) = problem.describe();
        handle.notify_error(title, text);
    }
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
                                                            if let Err(err) = hk_handle.toggle_mic_mute() {
                                                                tracing::warn!(error = %err, "hotkey ToggleMicMute failed");
                                                            }
                                                        }
                                                        HotkeyEvent::Triggered(HotkeyAction::MarkMoment) => {
                                                            hk_handle.mark_moment();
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
    background_tasks.push(tokio::spawn(auto_clip::run(
        handle.clone(),
        auto_clip::steam_folder(),
        auto_clip::Timing::default(),
    )));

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
