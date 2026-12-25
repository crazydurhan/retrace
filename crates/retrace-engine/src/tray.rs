//! System tray icon status model, RGBA badge generator, and Windows `tray-icon` controller.

use retrace_core::ReplayState;
use retrace_ipc::EngineTelemetry;

/// Visual status reflected by the system tray icon dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrayStatus {
    /// Background replay buffer is active and healthy (Green).
    Buffering,
    /// Capture or encoder is recovering after display/device reset (Amber).
    Recovering,
    /// A global hotkey registration conflict is active (Amber).
    HotkeyConflict,
    /// Background replay buffering is stopped (Gray).
    Stopped,
}

impl TrayStatus {
    /// Derives the tray indicator status from live [`EngineTelemetry`].
    pub fn from_telemetry(telemetry: &EngineTelemetry) -> Self {
        match telemetry.state {
            ReplayState::Stopped => Self::Stopped,
            ReplayState::Recovering | ReplayState::Error => Self::Recovering,
            ReplayState::Buffering => {
                if telemetry.hotkey_conflict.is_some() {
                    Self::HotkeyConflict
                } else {
                    Self::Buffering
                }
            }
        }
    }

    /// Returns the indicator RGB color for this status.
    #[inline]
    pub const fn indicator_rgb(self) -> (u8, u8, u8) {
        match self {
            Self::Buffering => (34, 197, 94), // Emerald Green
            Self::Recovering | Self::HotkeyConflict => (245, 158, 11), // Amber
            Self::Stopped => (148, 163, 184), // Cool Gray
        }
    }
}

/// User actions triggered from the system tray icon or its context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrayAction {
    /// Launch or focus the sibling `retrace-ui.exe` desktop window (`"Retrace'i Aç"`).
    OpenUi,
    /// Flush and save the replay buffer immediately (`"Şimdi Kaydet (Alt+F10)"`).
    SaveReplay,
    /// Start or stop background replay buffering (`"Tamponu Durdur/Başlat"`).
    ToggleBuffer,
    /// Open the configured clips directory in Explorer (`"Klip Klasörünü Aç"`).
    OpenClipsFolder,
    /// Gracefully shut down `retrace-engine` (`"Çıkış"`).
    Exit,
}

/// Formats a concise Turkish tooltip reflecting current engine state.
pub fn format_tray_tooltip(telemetry: &EngineTelemetry) -> String {
    match TrayStatus::from_telemetry(telemetry) {
        TrayStatus::Buffering => format!(
            "Retrace • Kaydediliyor ({:.0} sn • {:.1} MB)",
            telemetry.buffered_secs, telemetry.buffer_ram_mb
        ),
        TrayStatus::Recovering => "Retrace • Yakalama kurtarılıyor...".to_string(),
        TrayStatus::HotkeyConflict => "Retrace • Kısayol çakışması tespit edildi".to_string(),
        TrayStatus::Stopped => "Retrace • Tampon durduruldu".to_string(),
    }
}

/// Generates a crisp `size x size` straight-alpha RGBA icon featuring a dark circular Retrace
/// badge and a glowing status dot (Green = Buffering, Amber = Recovering/Conflict, Gray = Stopped).
pub fn generate_status_icon_rgba(status: TrayStatus, size: u32) -> Vec<u8> {
    let dim = size.max(1) as usize;
    let mut rgba = vec![0u8; dim * dim * 4];
    let center = (dim as f32) * 0.5;
    let outer_r = center - 1.0;
    let ring_outer = outer_r * 0.72;
    let ring_inner = outer_r * 0.48;
    let (ir, ig, ib) = status.indicator_rgb();

    // Status dot sits prominently in the bottom-right quadrant.
    let dot_cx = center + outer_r * 0.42;
    let dot_cy = center + outer_r * 0.42;
    let dot_r = (outer_r * 0.36).max(2.5);

    for y in 0..dim {
        let py = y as f32 + 0.5;
        for x in 0..dim {
            let px = x as f32 + 0.5;
            let dx = px - center;
            let dy = py - center;
            let dist = (dx * dx + dy * dy).sqrt();

            let mut r = 0.0f32;
            let mut g = 0.0f32;
            let mut b = 0.0f32;
            let mut a = 0.0f32;

            // Dark circular badge background (#161922).
            let bg_cov = (outer_r + 0.5 - dist).clamp(0.0, 1.0);
            if bg_cov > 0.0 {
                r = 22.0;
                g = 25.0;
                b = 34.0;
                a = bg_cov;

                // Crisp replay loop ring inside the badge.
                let ring_cov = ((ring_outer + 0.5 - dist).clamp(0.0, 1.0))
                    * ((dist - ring_inner + 0.5).clamp(0.0, 1.0));
                if ring_cov > 0.0 {
                    r = r + (238.0 - r) * ring_cov;
                    g = g + (242.0 - g) * ring_cov;
                    b = b + (250.0 - b) * ring_cov;
                }
            }

            // Status indicator dot with dark halo for contrast.
            let ddx = px - dot_cx;
            let ddy = py - dot_cy;
            let ddist = (ddx * ddx + ddy * ddy).sqrt();
            let halo_cov = (dot_r + 1.6 - ddist).clamp(0.0, 1.0);
            if halo_cov > 0.0 {
                r = r + (14.0 - r) * halo_cov;
                g = g + (16.0 - g) * halo_cov;
                b = b + (22.0 - b) * halo_cov;
                a = a.max(halo_cov);
            }
            let dot_cov = (dot_r + 0.4 - ddist).clamp(0.0, 1.0);
            if dot_cov > 0.0 {
                r = r + (f32::from(ir) - r) * dot_cov;
                g = g + (f32::from(ig) - g) * dot_cov;
                b = b + (f32::from(ib) - b) * dot_cov;
                a = a.max(dot_cov);
            }

            let idx = (y * dim + x) * 4;
            rgba[idx] = r.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    rgba
}

#[cfg(windows)]
mod win_impl {
    use std::path::Path;
    use std::process::Command;
    use std::sync::{Arc, Mutex, mpsc as std_mpsc};
    use std::thread::{self, JoinHandle};

    use retrace_core::RetraceError;
    use tokio::sync::mpsc;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, TrayIconBuilder, TrayIconEvent};
    use windows::Win32::Foundation::{LPARAM, RPC_E_CHANGED_MODE, S_FALSE, S_OK, WPARAM};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, KillTimer, MSG, PostThreadMessageW, SetTimer,
        TranslateMessage, WM_QUIT, WM_TIMER, WM_USER,
    };

    use super::{TrayAction, TrayStatus, generate_status_icon_rgba};

    const ICON_SIZE: u32 = 32;
    const WM_TRAY_UPDATE: u32 = WM_USER + 301;
    const TRAY_POLL_TIMER_MS: u32 = 50;

    struct ComStaGuard {
        should_uninit: bool,
    }

    impl ComStaGuard {
        fn enter() -> Self {
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let should_uninit = hr == S_OK || hr == S_FALSE;
            if !should_uninit && hr != RPC_E_CHANGED_MODE {
                tracing::warn!(?hr, "CoInitializeEx(STA) failed on tray thread");
            }
            Self { should_uninit }
        }
    }

    impl Drop for ComStaGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    #[derive(Debug, Clone)]
    struct TrayUpdate {
        status: TrayStatus,
        tooltip: String,
        is_buffering: bool,
        save_hotkey: String,
    }

    /// Windows system tray icon and context menu controller powered by `tray-icon`.
    pub struct TrayController {
        thread_id: u32,
        pending_update: Arc<Mutex<Option<TrayUpdate>>>,
        thread: Option<JoinHandle<()>>,
    }

    impl TrayController {
        /// Starts a dedicated Win32 message-loop thread hosting the Retrace system tray icon
        /// and context menu.
        pub fn start(
            initial_status: TrayStatus,
            save_hotkey: &str,
        ) -> Result<(Self, mpsc::UnboundedReceiver<TrayAction>), RetraceError> {
            let (action_tx, action_rx) = mpsc::unbounded_channel();
            let pending_update = Arc::new(Mutex::new(None));
            let thread_pending = Arc::clone(&pending_update);
            let initial_hotkey = save_hotkey.to_string();
            let (ready_tx, ready_rx) = std_mpsc::sync_channel::<Result<u32, RetraceError>>(1);

            let thread = thread::Builder::new()
                .name("retrace-tray".to_string())
                .spawn(move || {
                    run_tray_thread(
                        initial_status,
                        initial_hotkey,
                        thread_pending,
                        action_tx,
                        ready_tx,
                    );
                })
                .map_err(|e| {
                    RetraceError::Io(std::io::Error::other(format!(
                        "failed to spawn retrace-tray thread: {e}"
                    )))
                })?;

            let thread_id = ready_rx.recv().map_err(|_| {
                RetraceError::Unsupported(
                    "retrace-tray thread exited before initializing tray icon".to_string(),
                )
            })??;

            Ok((
                Self {
                    thread_id,
                    pending_update,
                    thread: Some(thread),
                },
                action_rx,
            ))
        }

        /// Updates the tray icon badge color, tooltip, and dynamic menu labels without blocking.
        pub fn update_status(
            &self,
            status: TrayStatus,
            tooltip: String,
            is_buffering: bool,
            save_hotkey: String,
        ) {
            {
                let mut guard = self
                    .pending_update
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                *guard = Some(TrayUpdate {
                    status,
                    tooltip,
                    is_buffering,
                    save_hotkey,
                });
            }
            if self.thread_id != 0 {
                unsafe {
                    let _ =
                        PostThreadMessageW(self.thread_id, WM_TRAY_UPDATE, WPARAM(0), LPARAM(0));
                }
            }
        }
    }

    impl Drop for TrayController {
        fn drop(&mut self) {
            if self.thread_id != 0 {
                unsafe {
                    let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    /// Launches the sibling `retrace-ui.exe` binary located next to `retrace-engine.exe`.
    pub fn spawn_retrace_ui() -> Result<(), RetraceError> {
        let exe = std::env::current_exe()?;
        let ui_path = exe.with_file_name("retrace-ui.exe");
        let target = if ui_path.exists() {
            ui_path
        } else {
            Path::new("retrace-ui.exe").to_path_buf()
        };
        Command::new(&target).spawn().map_err(|err| {
            RetraceError::Io(std::io::Error::new(
                err.kind(),
                format!("failed to launch '{}': {err}", target.display()),
            ))
        })?;
        Ok(())
    }

    /// Opens `dir` in Windows File Explorer (`explorer.exe`), creating the folder if absent.
    pub fn open_clips_folder(dir: &Path) -> Result<(), RetraceError> {
        std::fs::create_dir_all(dir)?;
        Command::new("explorer.exe").arg(dir).spawn()?;
        Ok(())
    }

    fn build_tray_icon(status: TrayStatus) -> Result<Icon, RetraceError> {
        let rgba = generate_status_icon_rgba(status, ICON_SIZE);
        Icon::from_rgba(rgba, ICON_SIZE, ICON_SIZE)
            .map_err(|e| RetraceError::Unsupported(format!("failed to build tray icon: {e}")))
    }

    fn drain_tray_events(
        action_tx: &mpsc::UnboundedSender<TrayAction>,
        id_open_ui: &tray_icon::menu::MenuId,
        id_save: &tray_icon::menu::MenuId,
        id_toggle: &tray_icon::menu::MenuId,
        id_folder: &tray_icon::menu::MenuId,
        id_exit: &tray_icon::menu::MenuId,
    ) {
        while let Ok(menu_evt) = MenuEvent::receiver().try_recv() {
            if menu_evt.id == *id_open_ui {
                let _ = action_tx.send(TrayAction::OpenUi);
            } else if menu_evt.id == *id_save {
                let _ = action_tx.send(TrayAction::SaveReplay);
            } else if menu_evt.id == *id_toggle {
                let _ = action_tx.send(TrayAction::ToggleBuffer);
            } else if menu_evt.id == *id_folder {
                let _ = action_tx.send(TrayAction::OpenClipsFolder);
            } else if menu_evt.id == *id_exit {
                let _ = action_tx.send(TrayAction::Exit);
            }
        }

        while let Ok(tray_evt) = TrayIconEvent::receiver().try_recv() {
            if matches!(
                tray_evt,
                TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            ) {
                let _ = action_tx.send(TrayAction::OpenUi);
            }
        }
    }

    fn run_tray_thread(
        initial_status: TrayStatus,
        initial_hotkey: String,
        pending_update: Arc<Mutex<Option<TrayUpdate>>>,
        action_tx: mpsc::UnboundedSender<TrayAction>,
        ready_tx: std_mpsc::SyncSender<Result<u32, RetraceError>>,
    ) {
        let _com = ComStaGuard::enter();
        let thread_id = unsafe { GetCurrentThreadId() };

        let item_open_ui = MenuItem::new("Retrace'i Aç", true, None);
        let item_save = MenuItem::new(format!("Şimdi Kaydet ({initial_hotkey})"), true, None);
        let toggle_label = if initial_status == TrayStatus::Stopped {
            "Tamponu Başlat"
        } else {
            "Tamponu Durdur"
        };
        let item_toggle = MenuItem::new(toggle_label, true, None);
        let item_folder = MenuItem::new("Klip Klasörünü Aç", true, None);
        let item_exit = MenuItem::new("Çıkış", true, None);

        let menu = Menu::new();
        let sep1 = PredefinedMenuItem::separator();
        let sep2 = PredefinedMenuItem::separator();
        if let Err(err) = menu.append_items(&[
            &item_open_ui,
            &sep1,
            &item_save,
            &item_toggle,
            &item_folder,
            &sep2,
            &item_exit,
        ]) {
            let _ = ready_tx.send(Err(RetraceError::Unsupported(format!(
                "failed to populate tray menu: {err}"
            ))));
            return;
        }

        let icon = match build_tray_icon(initial_status) {
            Ok(i) => i,
            Err(err) => {
                let _ = ready_tx.send(Err(err));
                return;
            }
        };

        let tray = match TrayIconBuilder::new()
            .with_tooltip("Retrace • Hazır")
            .with_menu(Box::new(menu))
            .with_icon(icon)
            .with_menu_on_left_click(false)
            .build()
        {
            Ok(t) => t,
            Err(err) => {
                let _ = ready_tx.send(Err(RetraceError::Unsupported(format!(
                    "TrayIconBuilder::build failed: {err}"
                ))));
                return;
            }
        };

        let id_open_ui = item_open_ui.id().clone();
        let id_save = item_save.id().clone();
        let id_toggle = item_toggle.id().clone();
        let id_folder = item_folder.id().clone();
        let id_exit = item_exit.id().clone();

        let timer_id = unsafe { SetTimer(None, 0, TRAY_POLL_TIMER_MS, None) };
        let _ = ready_tx.send(Ok(thread_id));

        let mut current_status = initial_status;
        let mut msg = MSG::default();

        loop {
            let rc = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if rc.0 <= 0 {
                break;
            }

            if msg.message == WM_TRAY_UPDATE {
                if let Some(upd) = pending_update
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take()
                {
                    if upd.status != current_status {
                        if let Ok(new_icon) = build_tray_icon(upd.status) {
                            let _ = tray.set_icon(Some(new_icon));
                        }
                        current_status = upd.status;
                    }
                    let _ = tray.set_tooltip(Some(upd.tooltip));
                    item_save.set_text(format!("Şimdi Kaydet ({})", upd.save_hotkey));
                    item_toggle.set_text(if upd.is_buffering {
                        "Tamponu Durdur"
                    } else {
                        "Tamponu Başlat"
                    });
                }
                continue;
            }

            if msg.message == WM_TIMER {
                drain_tray_events(
                    &action_tx,
                    &id_open_ui,
                    &id_save,
                    &id_toggle,
                    &id_folder,
                    &id_exit,
                );
                continue;
            }

            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            drain_tray_events(
                &action_tx,
                &id_open_ui,
                &id_save,
                &id_toggle,
                &id_folder,
                &id_exit,
            );
        }

        if timer_id != 0 {
            unsafe {
                let _ = KillTimer(None, timer_id);
            }
        }
        drop(tray);
    }
}

#[cfg(windows)]
pub use win_impl::{TrayController, open_clips_folder, spawn_retrace_ui};
